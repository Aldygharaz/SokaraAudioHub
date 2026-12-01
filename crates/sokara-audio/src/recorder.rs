//! Audio Recorder and Offline Analysis Utilities.
//!
//! Provides:
//! - Standard 16-bit PCM WAV file writer (zero external dependency)
//! - ITU-R BS.1770 K-weighted LUFS calculator
//! - Peak dBFS and SNR improvement calculations
//! - Real-time thread-safe audio recorder tap

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

use rtrb::{Consumer, Producer, RingBuffer};

/// Encodes normalized float audio `[-1.0, 1.0]` into standard 16-bit PCM mono WAV bytes in memory.
pub fn encode_wav_pcm16(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let num_samples = samples.len() as u32;
    let byte_rate = sample_rate * 2; // 1 channel * 2 bytes
    let block_align = 2u16;
    let bits_per_sample = 16u16;
    let data_chunk_size = num_samples * 2;
    let riff_chunk_size = 36 + data_chunk_size;

    let mut buf = Vec::with_capacity(44 + (data_chunk_size as usize));

    // RIFF Header
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_chunk_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");

    // fmt Chunk
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes()); // Subchunk1Size
    buf.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat 1 = PCM
    buf.extend_from_slice(&1u16.to_le_bytes()); // NumChannels 1 = Mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&byte_rate.to_le_bytes());
    buf.extend_from_slice(&block_align.to_le_bytes());
    buf.extend_from_slice(&bits_per_sample.to_le_bytes());

    // data Chunk
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_chunk_size.to_le_bytes());

    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let sample_i16 = (clamped * 32767.0) as i16;
        buf.extend_from_slice(&sample_i16.to_le_bytes());
    }

    buf
}

/// Writes normalized float audio `[-1.0, 1.0]` into standard 16-bit PCM mono WAV file.
pub fn write_wav_pcm16(path: &Path, samples: &[f32], sample_rate: u32) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let bytes = encode_wav_pcm16(samples, sample_rate);
    let mut file = File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    Ok(())
}

/// Computes waveform peaks (normalized 0.0..1.0) into `num_points` buckets for UI waveform rendering.
pub fn compute_waveform_peaks(samples: &[f32], num_points: usize) -> Vec<f32> {
    if samples.is_empty() || num_points == 0 {
        return vec![0.0; num_points];
    }
    let bucket_size = (samples.len() as f32 / num_points as f32).max(1.0);
    let mut peaks = Vec::with_capacity(num_points);
    for i in 0..num_points {
        let start = ((i as f32) * bucket_size) as usize;
        let end = (((i + 1) as f32) * bucket_size).min(samples.len() as f32) as usize;
        let peak = if start < samples.len() {
            samples[start..end.max(start + 1)]
                .iter()
                .copied()
                .fold(0.0f32, |m, s| m.max(s.abs()))
        } else {
            0.0
        };
        peaks.push(peak.clamp(0.0, 1.0));
    }
    peaks
}

/// Creates a loudness-matched version of `original` audio to match `target_lufs`,
/// clamping gain to prevent clipping: `gain_db = (target_lufs - original_lufs).min(-1.0 - peak_db)`.
/// Applies soft saturation near [-1.0, 1.0] to preserve transparency,
/// and returns `(matched_audio, was_limited)`.
pub fn create_lufs_matched_with_status(
    original: &[f32],
    original_lufs: f32,
    target_lufs: f32,
) -> (Vec<f32>, bool) {
    if original.is_empty() || original_lufs <= -70.0 || target_lufs <= -70.0 {
        return (original.to_vec(), false);
    }

    let peak_db = compute_peak_db(original);
    let delta_lufs = target_lufs - original_lufs;
    let max_safe_gain_db = -1.0 - peak_db;
    let gain_db = delta_lufs.min(max_safe_gain_db).clamp(-24.0, 24.0);
    let gain = 10.0f32.powf(gain_db / 20.0);

    let mut was_limited = delta_lufs > max_safe_gain_db;
    let mut out = Vec::with_capacity(original.len());

    for &s in original {
        let scaled = s * gain;
        // Soft clipping if sample exceeds 0.90 to avoid harsh digital square edges
        let sample = if scaled.abs() > 0.90 {
            was_limited = true;
            scaled.tanh()
        } else {
            scaled
        };
        out.push(sample.clamp(-1.0, 1.0));
    }

    (out, was_limited)
}

/// Creates a loudness-matched version of `original` audio to match `target_lufs`.
pub fn create_lufs_matched(original: &[f32], original_lufs: f32, target_lufs: f32) -> Vec<f32> {
    create_lufs_matched_with_status(original, original_lufs, target_lufs).0
}

/// Computes 3-band tone differences (in dB) between processed and original matched audio
/// on voice frames (frames with RMS > 60th percentile).
/// Bands:
/// - Low: 80 - 300 Hz
/// - Mid: 300 - 3000 Hz
/// - High: 3000 - 10000 Hz
pub fn compute_tone_metrics(
    matched_raw: &[f32],
    processed: &[f32],
    sample_rate: u32,
) -> (f32, f32, f32) {
    let frame_len = 480; // 10 ms @ 48 kHz
    let n_frames = (matched_raw.len() / frame_len).min(processed.len() / frame_len);
    if n_frames == 0 {
        return (0.0, 0.0, 0.0);
    }

    // 1. Compute RMS of matched_raw for each frame to determine voice frames
    let mut frame_rms = Vec::with_capacity(n_frames);
    for i in 0..n_frames {
        let chunk = &matched_raw[i * frame_len..(i + 1) * frame_len];
        let sum_sq: f32 = chunk.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / frame_len as f32).sqrt();
        frame_rms.push(rms);
    }

    // 2. Find 60th percentile RMS threshold
    let mut sorted_rms = frame_rms.clone();
    sorted_rms.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p60_idx = ((n_frames as f32) * 0.60) as usize;
    let p60_threshold = sorted_rms[p60_idx.min(n_frames.saturating_sub(1))].max(1e-4);

    // 3. FFT setup (1024-point FFT with Hann window)
    use realfft::RealFftPlanner;
    let fft_size = 1024;
    let mut planner = RealFftPlanner::<f32>::new();
    let plan = planner.plan_fft_forward(fft_size);
    let mut scratch = plan.make_scratch_vec();
    let mut out_matched = plan.make_output_vec();
    let mut out_proc = plan.make_output_vec();

    let mut hann = [0.0f32; 1024];
    for (i, h) in hann.iter_mut().enumerate().take(frame_len) {
        *h = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (frame_len as f32 - 1.0)).cos());
    }

    let mut matched_in = [0.0f32; 1024];
    let mut proc_in = [0.0f32; 1024];

    let mut low_matched = 0.0f64;
    let mut low_proc = 0.0f64;
    let mut mid_matched = 0.0f64;
    let mut mid_proc = 0.0f64;
    let mut high_matched = 0.0f64;
    let mut high_proc = 0.0f64;

    let bin_freq = sample_rate as f32 / fft_size as f32;

    for i in 0..n_frames {
        if frame_rms[i] < p60_threshold {
            continue;
        }

        let m_chunk = &matched_raw[i * frame_len..(i + 1) * frame_len];
        let p_chunk = &processed[i * frame_len..(i + 1) * frame_len];

        matched_in.fill(0.0);
        proc_in.fill(0.0);

        for (j, &s) in m_chunk.iter().enumerate() {
            matched_in[j] = s * hann[j];
        }
        for (j, &s) in p_chunk.iter().enumerate() {
            proc_in[j] = s * hann[j];
        }

        let _ = plan.process_with_scratch(&mut matched_in, &mut out_matched, &mut scratch);
        let _ = plan.process_with_scratch(&mut proc_in, &mut out_proc, &mut scratch);

        for (k, (c_m, c_p)) in out_matched.iter().zip(out_proc.iter()).enumerate() {
            let f = k as f32 * bin_freq;
            let m_mag_sq = (c_m.re * c_m.re + c_m.im * c_m.im) as f64;
            let p_mag_sq = (c_p.re * c_p.re + c_p.im * c_p.im) as f64;

            if (80.0..300.0).contains(&f) {
                low_matched += m_mag_sq;
                low_proc += p_mag_sq;
            } else if (300.0..3000.0).contains(&f) {
                mid_matched += m_mag_sq;
                mid_proc += p_mag_sq;
            } else if (3000.0..=10000.0).contains(&f) {
                high_matched += m_mag_sq;
                high_proc += p_mag_sq;
            }
        }
    }

    let tone_low_db = if low_matched > 1e-12 {
        (10.0 * (low_proc / low_matched).max(1e-12).log10() as f32).clamp(-30.0, 30.0)
    } else {
        0.0
    };
    let tone_mid_db = if mid_matched > 1e-12 {
        (10.0 * (mid_proc / mid_matched).max(1e-12).log10() as f32).clamp(-30.0, 30.0)
    } else {
        0.0
    };
    let tone_high_db = if high_matched > 1e-12 {
        (10.0 * (high_proc / high_matched).max(1e-12).log10() as f32).clamp(-30.0, 30.0)
    } else {
        0.0
    };

    (tone_low_db, tone_mid_db, tone_high_db)
}

/// Counts the number of clipped samples in the audio buffer.
pub fn count_clips(samples: &[f32]) -> usize {
    samples.iter().filter(|&&s| s.abs() >= 0.999).count()
}

/// Applies ITU-R BS.1770 K-weighting pre-filter (Stage 1 High Shelf + Stage 2 RLB High-pass).
#[allow(clippy::excessive_precision)]
pub fn apply_k_weighting(samples: &[f32], sample_rate: u32) -> Vec<f32> {
    if samples.is_empty() {
        return Vec::new();
    }

    // High Shelf filter stage 1 coefficients at 48 kHz
    let (b0_s, b1_s, b2_s, a1_s, a2_s) = if sample_rate == 48000 {
        (
            1.53512485958697f32,
            -2.69169618940638f32,
            1.19839281085285f32,
            -1.69065929318241f32,
            0.73248077421585f32,
        )
    } else {
        (1.0, 0.0, 0.0, 0.0, 0.0)
    };

    // RLB High-pass filter stage 2 coefficients at 48 kHz
    let (b0_h, b1_h, b2_h, a1_h, a2_h) = if sample_rate == 48000 {
        (
            1.0f32,
            -2.0f32,
            1.0f32,
            -1.99004745483398f32,
            0.99007225036621f32,
        )
    } else {
        (1.0, 0.0, 0.0, 0.0, 0.0)
    };

    let mut d1_s = 0.0f32;
    let mut d2_s = 0.0f32;
    let mut d1_h = 0.0f32;
    let mut d2_h = 0.0f32;

    let mut out = Vec::with_capacity(samples.len());
    for &x in samples {
        // Stage 1: High shelf
        let y_s = b0_s * x + d1_s;
        d1_s = b1_s * x - a1_s * y_s + d2_s;
        d2_s = b2_s * x - a2_s * y_s;

        // Stage 2: RLB High pass
        let y_h = b0_h * y_s + d1_h;
        d1_h = b1_h * y_s - a1_h * y_h + d2_h;
        d2_h = b2_h * y_s - a2_h * y_h;

        out.push(y_h);
    }
    out
}

/// Computes ITU-R BS.1770 K-weighted integrated loudness (LUFS) of audio samples.
pub fn compute_lufs(samples: &[f32], sample_rate: u32) -> f32 {
    if samples.is_empty() {
        return -70.0;
    }

    let k_weighted = apply_k_weighting(samples, sample_rate);
    let sum_sq: f32 = k_weighted.iter().map(|&s| s * s).sum();
    let ms = sum_sq / (samples.len() as f32);
    if ms > 1e-12 {
        (-0.691 + 10.0 * ms.log10()).clamp(-70.0, 0.0)
    } else {
        -70.0
    }
}

/// Computes peak amplitude in dBFS [-60.0, 0.0].
pub fn compute_peak_db(samples: &[f32]) -> f32 {
    let peak = samples.iter().copied().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak > 1e-5 {
        (20.0 * peak.log10()).clamp(-60.0, 0.0)
    } else {
        -60.0
    }
}

/// Computes estimated SNR improvement in dB between raw and processed signals using ITU-R BS.1770 K-weighting.
pub fn compute_snr_improvement(raw: &[f32], processed: &[f32]) -> f32 {
    if raw.is_empty() || processed.is_empty() {
        return 0.0;
    }

    let k_raw = apply_k_weighting(raw, 48000);
    let k_proc = apply_k_weighting(processed, 48000);

    // Estimate noise floor by looking at the lowest 20% K-weighted energy blocks
    let block_size = 480;
    let num_blocks = k_raw.len().min(k_proc.len()) / block_size;
    if num_blocks == 0 {
        return 0.0;
    }

    let mut raw_energies = Vec::with_capacity(num_blocks);
    let mut proc_energies = Vec::with_capacity(num_blocks);

    for b in 0..num_blocks {
        let start = b * block_size;
        let end = start + block_size;

        let r_energy: f32 =
            k_raw[start..end].iter().map(|&x| x * x).sum::<f32>() / block_size as f32;
        let p_energy: f32 =
            k_proc[start..end].iter().map(|&x| x * x).sum::<f32>() / block_size as f32;

        raw_energies.push(r_energy);
        proc_energies.push(p_energy);
    }

    raw_energies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    proc_energies.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

    let lowest_count = (num_blocks / 5).max(1);
    let raw_noise_rms =
        (raw_energies[..lowest_count].iter().sum::<f32>() / lowest_count as f32).max(1e-12);
    let proc_noise_rms =
        (proc_energies[..lowest_count].iter().sum::<f32>() / lowest_count as f32).max(1e-12);

    let snr_diff = 10.0 * (raw_noise_rms / proc_noise_rms).log10();
    snr_diff.clamp(0.0, 35.0)
}

/// Real-time live recording buffer tap shared with the DSP worker thread.
/// Real-time live recording buffer tap shared with the DSP worker thread.
/// B2 FIX: Uses pre-allocated SPSC ring buffer (10s @ 48kHz = 480,000 samples)
/// dispatched to the audio worker thread via a lock-free mailbox with ZERO Mutex locks in audio path.
pub struct LiveRecorder {
    pub active: AtomicBool,
    pub target_samples: AtomicUsize,
    pub recorded_samples: AtomicUsize,
    pub recent_peak_bits: AtomicU32,
    pub is_finished: AtomicBool,
    /// v0.14: only ONE recording owner at a time (voice test, sound report, mic test).
    busy: AtomicBool,
    mailbox_tx: parking_lot::Mutex<Option<Producer<Option<Producer<f32>>>>>,
    mailbox_rx_drain: parking_lot::Mutex<Option<Consumer<Producer<f32>>>>,
    consumer: parking_lot::Mutex<Option<Consumer<f32>>>,
    fallback_raw: parking_lot::Mutex<Vec<f32>>,
}

impl std::fmt::Debug for LiveRecorder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveRecorder")
            .field("active", &self.active.load(Ordering::Relaxed))
            .field(
                "target_samples",
                &self.target_samples.load(Ordering::Relaxed),
            )
            .field(
                "recorded_samples",
                &self.recorded_samples.load(Ordering::Relaxed),
            )
            .field("is_finished", &self.is_finished.load(Ordering::Relaxed))
            .finish()
    }
}

impl LiveRecorder {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: AtomicBool::new(false),
            target_samples: AtomicUsize::new(0),
            recorded_samples: AtomicUsize::new(0),
            recent_peak_bits: AtomicU32::new((-60.0f32).to_bits()),
            is_finished: AtomicBool::new(false),
            busy: AtomicBool::new(false),
            mailbox_tx: parking_lot::Mutex::new(None),
            mailbox_rx_drain: parking_lot::Mutex::new(None),
            consumer: parking_lot::Mutex::new(None),
            fallback_raw: parking_lot::Mutex::new(Vec::new()),
        })
    }

    pub fn set_mailbox(
        &self,
        tx: Producer<Option<Producer<f32>>>,
        rx_drain: Consumer<Producer<f32>>,
    ) {
        *self.mailbox_tx.lock() = Some(tx);
        *self.mailbox_rx_drain.lock() = Some(rx_drain);
    }

    pub fn detach_mailbox(&self) {
        *self.mailbox_tx.lock() = None;
        *self.mailbox_rx_drain.lock() = None;
    }

    /// v0.14: claim the recorder. Returns `None` while another recording is running, so a
    /// Sound Report can no longer reset the ring of a running Voice Test (or vice versa).
    /// The lease releases the recorder when dropped (also on early return / panic).
    pub fn try_acquire(self: &Arc<Self>) -> Option<RecorderLease> {
        self.busy
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| RecorderLease(Arc::clone(self)))
    }

    pub fn is_busy(&self) -> bool {
        self.busy.load(Ordering::Acquire)
    }

    pub fn start_recording(&self, seconds: u32) {
        let target = (seconds as usize) * 48000;
        let ring_cap = target.max(480_000); // 10 seconds @ 48 kHz
        self.target_samples.store(target, Ordering::SeqCst);
        self.recorded_samples.store(0, Ordering::SeqCst);
        self.recent_peak_bits
            .store((-60.0f32).to_bits(), Ordering::SeqCst);
        self.fallback_raw.lock().clear();

        let (prod, cons) = RingBuffer::<f32>::new(ring_cap);
        *self.consumer.lock() = Some(cons);

        let mut sent_to_mailbox = false;
        if let Some(ref mut tx) = *self.mailbox_tx.lock() {
            if tx.push(Some(prod)).is_ok() {
                sent_to_mailbox = true;
            }
        }

        // Drain any retired producers from previous runs
        if let Some(ref mut rx) = *self.mailbox_rx_drain.lock() {
            while rx.pop().is_ok() {}
        }

        self.is_finished.store(false, Ordering::SeqCst);
        // v0.14: the locking/allocating fallback tap is ONLY for when no worker mailbox
        // exists (standalone tests). Before, it also ran in the 1-2 frames until the worker
        // picked up the new producer, so those samples were appended at the END of the
        // recording (out of order) and the audio thread took a Mutex + allocated.
        self.active.store(!sent_to_mailbox, Ordering::SeqCst);
    }

    /// Hard real-time frame tap fallback (called if mailbox is not used, e.g. standalone tests).
    #[inline(always)]
    pub fn tap_frame(&self, raw: &[f32; 480], _processed: &[f32; 480]) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }

        // Compute peak dB of the frame for live UI meter
        let peak = raw.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let peak_db = if peak > 1e-5 {
            (20.0 * peak.log10()).clamp(-60.0, 0.0)
        } else {
            -60.0
        };
        self.recent_peak_bits
            .store(peak_db.to_bits(), Ordering::Relaxed);

        let target = self.target_samples.load(Ordering::Relaxed);
        let mut r = self.fallback_raw.lock();
        r.extend_from_slice(raw);
        let len = r.len();
        self.recorded_samples.store(len, Ordering::Relaxed);

        if len >= target {
            self.active.store(false, Ordering::SeqCst);
            self.is_finished.store(true, Ordering::SeqCst);
        }
    }

    pub fn is_finished(&self) -> bool {
        self.is_finished.load(Ordering::Relaxed)
    }

    /// Cancels recording immediately, marks finished, and detaches mailbox producer.
    pub fn cancel(&self) {
        self.active.store(false, Ordering::SeqCst);
        self.is_finished.store(true, Ordering::SeqCst);
        if let Some(ref mut tx) = *self.mailbox_tx.lock() {
            let _ = tx.push(None);
        }
        // v0.14: free the (up to ~2 MB) ring right away instead of keeping it until the
        // next recording.
        *self.consumer.lock() = None;
        self.fallback_raw.lock().clear();
    }

    /// Returns the live peak level in dBFS computed from the most recent tapped frame.
    pub fn recent_peak_db(&self) -> f32 {
        f32::from_bits(self.recent_peak_bits.load(Ordering::Relaxed))
    }

    /// Returns the current progress ratio [0.0, 1.0] based on actual recorded samples.
    pub fn progress(&self) -> f32 {
        let target = self.target_samples.load(Ordering::Relaxed);
        if target == 0 {
            0.0
        } else {
            (self.recorded_samples.load(Ordering::Relaxed) as f32 / target as f32).clamp(0.0, 1.0)
        }
    }

    pub fn drain_recorded(&self) -> (Vec<f32>, Vec<f32>) {
        let mut raw = Vec::new();

        // 1. Drain from SPSC lock-free consumer if active
        if let Some(mut cons) = self.consumer.lock().take() {
            while let Ok(s) = cons.pop() {
                raw.push(s);
            }
        }

        // 2. Drain from fallback buffer if used
        let mut fallback = self.fallback_raw.lock();
        if !fallback.is_empty() {
            raw.append(&mut *fallback);
        }

        self.recorded_samples.store(0, Ordering::SeqCst);
        self.is_finished.store(false, Ordering::SeqCst);
        (raw, Vec::new())
    }
}

/// RAII claim on the shared [`LiveRecorder`] (see [`LiveRecorder::try_acquire`]).
pub struct RecorderLease(Arc<LiveRecorder>);

impl RecorderLease {
    pub fn recorder(&self) -> &Arc<LiveRecorder> {
        &self.0
    }
}

impl Drop for RecorderLease {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

/// Resolves the recordings folder: `%LOCALAPPDATA%\Sokara\recordings`.
pub fn get_recordings_dir() -> PathBuf {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(local).join("Sokara").join("recordings")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wav_write_and_metrics() {
        let dir = std::env::temp_dir().join("sokara_test_recordings");
        let wav_path = dir.join("test_sine.wav");

        let mut sine = vec![0.0f32; 48000]; // 1 second
        for (i, s) in sine.iter_mut().enumerate() {
            *s = (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48000.0).sin() * 0.5;
        }

        write_wav_pcm16(&wav_path, &sine, 48000).expect("Write WAV should succeed");
        assert!(wav_path.exists());

        let peak = compute_peak_db(&sine);
        assert!((peak - (-6.02)).abs() < 0.2);

        let lufs = compute_lufs(&sine, 48000);
        assert!(lufs > -30.0 && lufs < 0.0);

        let _ = fs::remove_file(wav_path);
    }

    #[test]
    fn test_live_recorder_mailbox() {
        let rec = LiveRecorder::new();
        let (tx, mut rx) = RingBuffer::<Option<Producer<f32>>>::new(4);
        let (mut tx_ret, rx_drain) = RingBuffer::<Producer<f32>>::new(4);
        rec.set_mailbox(tx, rx_drain);

        rec.start_recording(1);
        // v0.14: with a worker mailbox the locking fallback tap stays OFF
        assert!(!rec.active.load(Ordering::SeqCst));

        let mut local_prod = rx
            .pop()
            .expect("Should have received producer")
            .expect("Should be Some");
        assert_eq!(local_prod.slots(), 480_000);

        for _ in 0..100 {
            let frame = [0.1f32; 480];
            for &s in &frame {
                let _ = local_prod.push(s);
            }
            rec.recorded_samples.fetch_add(480, Ordering::Relaxed);
        }
        let _ = tx_ret.push(local_prod);

        let (raw, _) = rec.drain_recorded();
        assert_eq!(raw.len(), 48000);
        assert!((raw[0] - 0.1).abs() < 1e-6);
    }

    #[test]
    fn v014_recorder_is_exclusive_and_released_on_drop() {
        let rec = LiveRecorder::new();
        let lease = rec.try_acquire().expect("first owner gets it");
        assert!(rec.is_busy());
        assert!(rec.try_acquire().is_none(), "second owner must be refused");
        drop(lease);
        assert!(!rec.is_busy());
        assert!(rec.try_acquire().is_some());
    }

    #[test]
    fn v014_no_fallback_tap_when_mailbox_attached() {
        let rec = LiveRecorder::new();
        let (tx, _rx_worker) = RingBuffer::<Option<Producer<f32>>>::new(4);
        let (_ret_tx, rx_drain) = RingBuffer::<Producer<f32>>::new(4);
        rec.set_mailbox(tx, rx_drain);
        rec.start_recording(1);
        // the worker has not picked up the producer yet: the fallback must NOT collect
        rec.tap_frame(&[0.5; 480], &[0.0; 480]);
        let (raw, _) = rec.drain_recorded();
        assert!(
            raw.is_empty(),
            "fallback collected {} samples out of order",
            raw.len()
        );
    }

    #[test]
    fn v014_cancel_frees_ring() {
        let rec = LiveRecorder::new();
        rec.start_recording(5);
        rec.cancel();
        assert!(rec.consumer.lock().is_none());
    }
}
