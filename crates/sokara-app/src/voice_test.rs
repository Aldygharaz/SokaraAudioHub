//! Asynchronous Voice Test job runner, in-memory audio store, and analysis metrics.
//!
//! Provides non-blocking 5s/10s voice test jobs, real-time progress events,
//! waveform analysis, LUFS-matched A/B audio generation, and in-memory WAV serving.

use crate::event_sender::AppEventSender;
use crate::UserEvent;
use serde::{Deserialize, Serialize};
use sokara_audio::{
    compute_lufs, compute_peak_db, compute_snr_improvement, compute_tone_metrics,
    compute_waveform_peaks, count_clips, create_lufs_matched_with_status, encode_wav_pcm16,
    get_recordings_dir,
};
use std::collections::VecDeque;
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceTestMetrics {
    pub job_id: String,
    pub duration_seconds: u32,
    pub original_lufs: f32,
    pub processed_lufs: f32,
    pub noise_reduction_db: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub difference_db: Option<f32>,
    pub peak_db: f32,
    pub clip_count: usize,
    pub speech_ratio: f32,
    pub valid_speech: bool,
    pub peaks: Vec<f32>,
    pub dry_peaks: Vec<f32>,
    pub tone_low_db: f32,
    pub tone_mid_db: f32,
    pub tone_high_db: f32,
    pub matched_limited: bool,
    /// v23: background level of the RAW mic (quietest 10 % of 10 ms frames, dBFS).
    #[serde(default)]
    pub raw_noise_floor_db: f32,
    /// v23: speech level of the RAW mic (loudest 5 % of frames, dBFS).
    #[serde(default)]
    pub raw_voice_db: f32,
    /// v23: the mic itself is noisy BEFORE Sokara (Windows mic settings, boost, enhancements).
    #[serde(default)]
    pub mic_noisy: bool,
}

/// v23: raw-mic health. Returns (noise_floor_db, voice_db, mic_noisy).
/// Measured on 10 ms frames of the unprocessed recording. A healthy USB mic sits below
/// -60 dBFS between words; Bos' broken state on 2026-11-25 measured -42 dBFS of white noise
/// with speech at -32 dBFS (SNR 9 dB), which no denoiser can turn into clean speech.
pub fn raw_mic_health(raw: &[f32]) -> (f32, f32, bool) {
    let mut e: Vec<f32> = raw
        .as_chunks::<480>()
        .0
        .iter()
        .map(|c| {
            let ms = c.iter().map(|x| x * x).sum::<f32>() / 480.0;
            10.0 * ms.max(1e-18).log10()
        })
        .collect();
    if e.len() < 20 {
        return (-120.0, -120.0, false);
    }
    e.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let floor = e[e.len() / 10];
    let voice = e[e.len() * 95 / 100];
    let noisy = floor > -55.0 && (voice - floor) < 25.0;
    (floor, voice, noisy)
}

pub struct VoiceTestJobData {
    pub job_id: String,
    pub metrics: VoiceTestMetrics,
    pub original_wav: Arc<[u8]>,
    pub processed_wav: Arc<[u8]>,
    pub matched_wav: Arc<[u8]>,
    pub suggested_wav: Option<Arc<[u8]>>,
    pub created_at: Instant,
}

const MAX_JOBS: usize = 1; // D1: keep only the latest test in RAM

/// Thread-safe in-memory store for completed voice tests (max 1 job LRU).
#[derive(Clone)]
pub struct VoiceTestStore {
    jobs: Arc<Mutex<VecDeque<VoiceTestJobData>>>,
    active_cancel_flag: Arc<Mutex<Option<Arc<AtomicBool>>>>,
}

impl Default for VoiceTestStore {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceTestStore {
    pub fn new() -> Self {
        Self {
            jobs: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_JOBS))),
            active_cancel_flag: Arc::new(Mutex::new(None)),
        }
    }

    /// Stores a completed job in memory, retaining at most MAX_JOBS jobs (LRU).
    pub fn store_job(&self, job: VoiceTestJobData) {
        let mut q = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        while q.len() >= MAX_JOBS {
            q.pop_front();
        }
        q.push_back(job);
    }

    /// Clears all completed jobs from in-memory cache to reclaim RAM.
    pub fn clear(&self) {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// Sets or replaces the cancellation flag for the currently active job.
    pub fn set_active_cancel_flag(&self, flag: Arc<AtomicBool>) {
        *self
            .active_cancel_flag
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(flag);
    }

    /// Signals cancellation to the running job, if any.
    pub fn cancel_active_job(&self) {
        if let Some(flag) = self
            .active_cancel_flag
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    /// Retrieves WAV bytes from in-memory cache with strict allowlist validation.
    pub fn get_wav_bytes(&self, job_id: &str, file_type: &str) -> Option<Arc<[u8]>> {
        // Validate job_id format (16 hex chars)
        if job_id.len() != 16 || !job_id.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }

        let q = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let job = q.iter().find(|j| j.job_id == job_id)?;

        match file_type {
            "original.wav" => Some(Arc::clone(&job.original_wav)),
            "processed.wav" => Some(Arc::clone(&job.processed_wav)),
            "original-matched.wav" => Some(Arc::clone(&job.matched_wav)),
            "suggested.wav" => job.suggested_wav.as_ref().map(Arc::clone),
            _ => None,
        }
    }

    /// Saves the job's original and processed WAV files to `%LOCALAPPDATA%\Sokara\recordings`.
    pub fn save_job_to_disk(&self, job_id: &str) -> Result<Vec<String>, String> {
        let q = self.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let job = q
            .iter()
            .find(|j| j.job_id == job_id)
            .ok_or_else(|| format!("Voice test job '{}' not found in memory", job_id))?;

        let rec_dir = get_recordings_dir();
        fs::create_dir_all(&rec_dir).map_err(|e| format!("Failed to create directory: {}", e))?;

        let orig_path = rec_dir.join(format!("sokara_{}_original.wav", job_id));
        let proc_path = rec_dir.join(format!("sokara_{}_processed.wav", job_id));

        fs::write(&orig_path, &job.original_wav[..])
            .map_err(|e| format!("Failed to write original WAV: {}", e))?;
        fs::write(&proc_path, &job.processed_wav[..])
            .map_err(|e| format!("Failed to write processed WAV: {}", e))?;

        Ok(vec![
            orig_path.to_string_lossy().to_string(),
            proc_path.to_string_lossy().to_string(),
        ])
    }
}

/// Generates a random 16-character hex job ID.
pub fn generate_job_id() -> String {
    use std::time::SystemTime;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    let hi = now.as_secs();
    let lo = now.subsec_nanos();
    format!("{:08x}{:08x}", hi as u32, lo)
}

/// Analyzes recorded audio vectors and computes full VoiceTestMetrics.
pub fn analyze_voice_test(
    job_id: String,
    duration_seconds: u32,
    raw: &[f32],
    processed: &[f32],
) -> (VoiceTestMetrics, Vec<u8>, Vec<u8>, Vec<u8>) {
    let original_lufs = compute_lufs(raw, 48000);
    let processed_lufs = compute_lufs(processed, 48000);
    let noise_reduction_db = compute_snr_improvement(raw, processed);
    let peak_db = compute_peak_db(processed);
    let clip_count = count_clips(raw);

    // Compute speech ratio (frames with ITU-R BS.1770 K-weighted LUFS > -45.0 LKFS)
    let kw = sokara_audio::recorder::apply_k_weighting(raw, 48000);
    let total_frames = (kw.len() / 480).max(1);
    let active_speech_frames = kw
        .as_chunks::<480>()
        .0
        .iter()
        .filter(|c| {
            let ms = c.iter().map(|x| x * x).sum::<f32>() / 480.0;
            -0.691 + 10.0 * ms.max(1e-12).log10() > -45.0
        })
        .count();
    let speech_ratio = active_speech_frames as f32 / total_frames as f32;
    let (raw_noise_floor_db, raw_voice_db, mic_noisy) = raw_mic_health(raw);
    let valid_speech = speech_ratio >= 0.15 && original_lufs > -45.0;

    let dry_peaks = compute_waveform_peaks(raw, 200);
    let peaks = compute_waveform_peaks(processed, 200);

    let (matched_raw, matched_limited) =
        create_lufs_matched_with_status(raw, original_lufs, processed_lufs);

    let (tone_low_db, tone_mid_db, tone_high_db) =
        compute_tone_metrics(&matched_raw, processed, 48000);

    let sum_diff_sq: f64 = processed
        .iter()
        .zip(matched_raw.iter())
        .map(|(&p, &m)| {
            let diff = (p - m) as f64;
            diff * diff
        })
        .sum();
    let sum_orig_sq: f64 = matched_raw
        .iter()
        .map(|&m| {
            let val = m as f64;
            val * val
        })
        .sum();

    let difference_db = if sum_orig_sq > 1e-12 {
        (10.0 * (sum_diff_sq / sum_orig_sq).max(1e-12).log10() as f32).clamp(-60.0, 10.0)
    } else {
        -60.0
    };

    let original_wav = encode_wav_pcm16(raw, 48000);
    let processed_wav = encode_wav_pcm16(processed, 48000);
    let matched_wav = encode_wav_pcm16(&matched_raw, 48000);

    let metrics = VoiceTestMetrics {
        job_id,
        duration_seconds,
        original_lufs,
        processed_lufs,
        noise_reduction_db,
        difference_db: Some(difference_db),
        peak_db,
        clip_count,
        speech_ratio,
        valid_speech,
        peaks,
        dry_peaks,
        tone_low_db,
        tone_mid_db,
        tone_high_db,
        matched_limited,
        raw_noise_floor_db,
        raw_voice_db,
        mic_noisy,
    };

    (metrics, original_wav, processed_wav, matched_wav)
}

/// Spawns a background thread running the voice test recording and analysis job.
#[allow(clippy::too_many_arguments)]
pub fn spawn_voice_test_job(
    job_id: String,
    seconds: u32,
    cancel_flag: Arc<AtomicBool>,
    is_engine_running: bool,
    lease: sokara_audio::recorder::RecorderLease,
    p_snapshot: sokara_core::DspParamsSnapshot,
    input_dev_id: Option<String>,
    proxy: AppEventSender,
    vt_store: VoiceTestStore,
) {
    std::thread::Builder::new()
        .name("sokara-voicetest".into())
        .spawn(move || {
            let _lease = lease; // released when the job thread ends (any return path)
            let shared_recorder = std::sync::Arc::clone(_lease.recorder());
            sokara_audio::set_background_thread();
            let mut snap = p_snapshot.clone();
            snap.bypass = false;
            snap.mute = false;

            let raw = if is_engine_running {
                shared_recorder.start_recording(seconds);
                let deadline = Instant::now() + Duration::from_secs(seconds as u64 + 4);
                let mut timed_out_raw: Option<Vec<f32>> = None;
                while !shared_recorder.is_finished() {
                    if Instant::now() > deadline {
                        let (r, _) = shared_recorder.drain_recorded();
                        if r.len() >= 48_000 {
                            timed_out_raw = Some(r);
                            break;
                        } else {
                            let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                                serde_json::json!({
                                    "jobId": job_id,
                                    "phase": "error",
                                    "error": "Recording stopped because the audio engine stopped. Please try again.",
                                })
                                .to_string(),
                            ));
                            return;
                        }
                    }

                    if cancel_flag.load(Ordering::SeqCst) {
                        shared_recorder.cancel();
                        let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                            serde_json::json!({
                                "jobId": job_id,
                                "phase": "cancelled",
                                "progress": 0.0,
                            })
                            .to_string(),
                        ));
                        return;
                    }

                    let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                        serde_json::json!({
                            "jobId": job_id,
                            "phase": "recording",
                            "progress": shared_recorder.progress(),
                            "levelDb": shared_recorder.recent_peak_db(),
                        })
                        .to_string(),
                    ));
                    std::thread::sleep(Duration::from_millis(100));
                }
                if let Some(r) = timed_out_raw {
                    r
                } else {
                    let (r, _) = shared_recorder.drain_recorded();
                    r
                }
            } else {
                let mut cap = match crate::control::StandaloneCapture::start(
                    input_dev_id.as_deref(),
                    seconds,
                ) {
                    Ok(c) => c,
                    Err(e) => {
                        let error_msg = if e == "NO_INPUT_DEVICE" {
                            "No microphone found. Plug in your mic or pick it in Input.".to_string()
                        } else {
                            e
                        };
                        let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                            serde_json::json!({
                                "jobId": job_id,
                                "phase": "error",
                                "error": error_msg,
                            })
                            .to_string(),
                        ));
                        return;
                    }
                };

                while !cap.is_done() {
                    if cancel_flag.load(Ordering::SeqCst) {
                        cap.cancel();
                        let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                            serde_json::json!({
                                "jobId": job_id,
                                "phase": "cancelled",
                                "progress": 0.0,
                            })
                            .to_string(),
                        ));
                        return;
                    }

                    let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                        serde_json::json!({
                            "jobId": job_id,
                            "phase": "recording",
                            "progress": cap.progress(),
                            "levelDb": cap.recent_peak_db(),
                        })
                        .to_string(),
                    ));
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }

                match cap.finish() {
                    Ok(r) => r,
                    Err(e) => {
                        let error_msg = if e == "NO_INPUT_DEVICE" {
                            "No microphone found. Plug in your mic or pick it in Input.".to_string()
                        } else {
                            e
                        };
                        let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                            serde_json::json!({
                                "jobId": job_id,
                                "phase": "error",
                                "error": error_msg,
                            })
                            .to_string(),
                        ));
                        return;
                    }
                }
            };

            // P5: Check for digital silence (mic muted or Windows privacy block) before offline processing
            let peak = raw.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            if peak < 3.0e-4 {
                // about -70 dBFS: pure digital silence
                let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                    serde_json::json!({
                        "jobId": job_id,
                        "phase": "error",
                        "error": "Sokara only received silence from the microphone. Check that the mic is not muted and that Windows Settings > Privacy & security > Microphone > \"Let desktop apps access your microphone\" is On.",
                    })
                    .to_string(),
                ));
                return;
            }

            if cancel_flag.load(Ordering::SeqCst) {
                return;
            }

            let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                serde_json::json!({
                    "jobId": job_id,
                    "phase": "analyzing",
                    "progress": 1.0,
                })
                .to_string(),
            ));

            let processed = crate::control::process_offline_warm(&raw, &snap);
            let (metrics, orig_wav, proc_wav, matched_wav) =
                analyze_voice_test(job_id.clone(), seconds, &raw, &processed);
            vt_store.store_job(VoiceTestJobData {
                job_id: job_id.clone(),
                metrics: metrics.clone(),
                original_wav: orig_wav.into(),
                processed_wav: proc_wav.into(),
                matched_wav: matched_wav.into(),
                suggested_wav: None,
                created_at: Instant::now(),
            });
            let _ = proxy.send_event(UserEvent::VoiceTestEvent(
                serde_json::json!({
                    "jobId": job_id,
                    "phase": "done",
                    "progress": 1.0,
                    "metrics": metrics,
                })
                .to_string(),
            ));
        })
        .expect("Failed to spawn voice test thread");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_job_id_format() {
        let id = generate_job_id();
        assert_eq!(id.len(), 16);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_voice_test_store_lru_and_security() {
        let store = VoiceTestStore::new();

        // Security check: non-16 hex IDs and path traversals must return None
        assert!(store
            .get_wav_bytes("../etc/passwd", "original.wav")
            .is_none());
        assert!(store.get_wav_bytes("invalid_id", "original.wav").is_none());
        assert!(store
            .get_wav_bytes("0123456789abcdef", "arbitrary_file.txt")
            .is_none());

        // Store 4 jobs into LRU store (capacity 1)
        for i in 1..=4 {
            let j_id = format!("{:016x}", i);
            let job = VoiceTestJobData {
                job_id: j_id.clone(),
                metrics: VoiceTestMetrics {
                    job_id: j_id,
                    duration_seconds: 5,
                    original_lufs: -20.0,
                    processed_lufs: -18.0,
                    noise_reduction_db: 15.0,
                    peak_db: -1.0,
                    clip_count: 0,
                    speech_ratio: 0.5,
                    valid_speech: true,
                    difference_db: None,
                    peaks: vec![0.5; 200],
                    dry_peaks: vec![0.5; 200],
                    tone_low_db: 0.0,
                    tone_mid_db: 0.0,
                    tone_high_db: 0.0,
                    matched_limited: false,
                    raw_noise_floor_db: -80.0,
                    raw_voice_db: -20.0,
                    mic_noisy: false,
                },
                original_wav: vec![1, 2, 3].into(),
                processed_wav: vec![4, 5, 6].into(),
                matched_wav: vec![7, 8, 9].into(),
                suggested_wav: None,
                created_at: Instant::now(),
            };
            store.store_job(job);
        }

        // Jobs 1..=3 should have been evicted (LRU capacity 1)
        for i in 1..=3 {
            assert!(store
                .get_wav_bytes(&format!("{:016x}", i), "original.wav")
                .is_none());
        }

        // Job 4 must be present and retrievable
        let id4 = format!("{:016x}", 4);
        let orig = store.get_wav_bytes(&id4, "original.wav");
        assert_eq!(orig.as_deref(), Some(&[1, 2, 3][..]));
        let proc = store.get_wav_bytes(&id4, "processed.wav");
        assert_eq!(proc.as_deref(), Some(&[4, 5, 6][..]));
        let match_w = store.get_wav_bytes(&id4, "original-matched.wav");
        assert_eq!(match_w.as_deref(), Some(&[7, 8, 9][..]));

        // Clear must empty the store
        store.clear();
        assert!(store.get_wav_bytes(&id4, "original.wav").is_none());
    }

    #[test]
    fn test_analyze_silence_gives_invalid_speech() {
        let raw = vec![0.0f32; 48000 * 5];
        let processed = vec![0.0f32; 48000 * 5];
        let (metrics, orig_wav, proc_wav, matched_wav) =
            analyze_voice_test("0123456789abcdef".to_string(), 5, &raw, &processed);

        assert!(!metrics.valid_speech);
        assert_eq!(metrics.clip_count, 0);
        assert_eq!(metrics.peaks.len(), 200);
        assert_eq!(metrics.dry_peaks.len(), 200);
        assert!(!orig_wav.is_empty());
        assert!(!proc_wav.is_empty());
        assert!(!matched_wav.is_empty());
    }

    #[test]
    fn voice_test_ab_differs_even_when_bypass_on() {
        let mut snap = sokara_core::PresetConfig::get(sokara_core::PresetId::Natural).to_snapshot();
        snap.bypass = true;
        snap.mute = true;

        let mut raw = vec![0.0f32; 48000];
        let mut seed = 42u32;
        for (i, s) in raw.iter_mut().enumerate() {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = ((seed >> 8) as f32 / 16777216.0 - 0.5) * 0.05;
            let sine = (2.0 * std::f32::consts::PI * 400.0 * (i as f32) / 48000.0).sin() * 0.3;
            *s = sine + noise;
        }

        let mut active_snap = snap.clone();
        active_snap.bypass = false;
        active_snap.mute = false;

        let processed = crate::control::process_offline_warm(&raw, &active_snap);
        assert_ne!(raw, processed, "Processed audio must differ from raw");

        let (metrics, _orig, _proc, _matched) =
            analyze_voice_test("0123456789abcdef".into(), 1, &raw, &processed);
        let diff_db = metrics
            .difference_db
            .expect("differenceDb should be computed");
        assert!(
            diff_db > -20.0,
            "differenceDb must be > -20 dB indicating clear difference, got {:.2} dB",
            diff_db
        );
    }

    #[test]
    fn test_voice_test_recording_timeout_emits_error() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let proxy = AppEventSender::new(tx);
        let recorder = sokara_audio::LiveRecorder::new();
        let lease = recorder.try_acquire().expect("acquire lease");
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let snap = sokara_core::DspParamsSnapshot::default();
        let vt_store = VoiceTestStore::new();

        let job_id = "0123456789abcdef".to_string();
        spawn_voice_test_job(
            job_id.clone(),
            0,
            cancel_flag,
            true, // is_engine_running = true without audio fed to recorder
            lease,
            snap,
            None,
            proxy,
            vt_store.clone(),
        );

        // Sleep 4.5s to allow deadline (0 + 4 = 4s) to trigger timeout
        std::thread::sleep(Duration::from_millis(4500));

        // When timeout triggers with < 48_000 samples, job fails with phase "error" and is not stored
        assert!(
            vt_store.get_wav_bytes(&job_id, "processed.wav").is_none(),
            "Job should have failed on timeout without saving processed wav"
        );
    }

    #[test]
    fn test_silence_detection_peak_threshold() {
        let silent = vec![0.0f32; 48000];
        let peak = silent.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(peak < 3.0e-4);

        let noisy_silence = vec![2.0e-4f32; 48000];
        let peak2 = noisy_silence.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(peak2 < 3.0e-4);

        let quiet_speech = vec![1.0e-3f32; 48000];
        let peak3 = quiet_speech.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(peak3 >= 3.0e-4);
    }

    #[test]
    fn test_v23_raw_mic_health_flags_white_noise_mic() {
        // Bos 2026-11-25: white noise ~-42 dBFS, speech ~-32 dBFS -> must be flagged
        let mut seed: u32 = 12345;
        let mut rnd = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / 16777216.0 - 0.5
        };
        let mut noisy = vec![0.0f32; 48000 * 5];
        for (i, s) in noisy.iter_mut().enumerate() {
            let speech = if (i / 24000) % 2 == 0 {
                0.035 * (i as f32 * 0.03).sin()
            } else {
                0.0
            };
            *s = speech + rnd() * 0.0275; // ~-42 dBFS RMS white noise
        }
        let (floor, _voice, flag) = raw_mic_health(&noisy);
        assert!(floor > -48.0 && floor < -36.0, "floor {floor}");
        assert!(flag);

        // healthy mic: -75 dBFS hiss, speech -20 dBFS
        let mut clean = vec![0.0f32; 48000 * 5];
        for (i, s) in clean.iter_mut().enumerate() {
            let speech = if (i / 24000) % 2 == 0 {
                0.14 * (i as f32 * 0.03).sin()
            } else {
                0.0
            };
            *s = speech + rnd() * 0.0006;
        }
        let (_f, _v, flag2) = raw_mic_health(&clean);
        assert!(!flag2);
    }
}
