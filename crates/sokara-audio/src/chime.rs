//! Audio Chime Generator and Playback Module.
//!
//! Provides short confirmation tones for actions like mute/unmute.
//! Designed to never route chime audio to virtual cable devices (CABLE, VB-Audio, Voicemeeter)
//! so listeners/streams are not polluted with notification beeps.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Checks if a device name indicates a virtual audio cable or routing device.
pub fn is_virtual_device_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("cable") || lower.contains("vb-audio") || lower.contains("voicemeeter")
}

/// Finds an output device matching the specified ID or base name.
pub fn find_output_by_id(host: &cpal::Host, id: &str) -> Option<cpal::Device> {
    let clean_name = id.split(" #").next().unwrap_or(id);
    host.output_devices()
        .ok()?
        .find(|d| d.name().ok().as_deref() == Some(clean_name))
}

/// Generates a two-tone sine waveform of duration 2 x 60 ms (120 ms total).
///
/// - Muted: (880.0, 660.0)
/// - Unmuted: (660.0, 880.0)
/// - Peak amplitude: -24 dBFS (0.0630957)
/// - 5 ms linear fade-in and 5 ms linear fade-out
pub fn make_two_tone(sr: f32, (f1, f2): (f32, f32)) -> Vec<f32> {
    let n1 = (sr * 0.060).round() as usize;
    let n2 = (sr * 0.060).round() as usize;
    let n_total = n1 + n2;
    let fade_len = (sr * 0.005).round() as usize;
    let peak = 0.063_095_73_f32; // -24 dBFS
    let mut samples = Vec::with_capacity(n_total);

    let mut phase = 0.0f32;
    let two_pi = 2.0 * std::f32::consts::PI;

    // First tone (f1 for 60 ms)
    for i in 0..n1 {
        let mut amp = peak * phase.sin();
        phase += two_pi * f1 / sr;
        if phase > two_pi {
            phase -= two_pi;
        }
        if fade_len > 0 && i < fade_len {
            amp *= i as f32 / fade_len as f32;
        }
        samples.push(amp);
    }

    // Second tone (f2 for 60 ms)
    for i in 0..n2 {
        let mut amp = peak * phase.sin();
        phase += two_pi * f2 / sr;
        if phase > two_pi {
            phase -= two_pi;
        }
        let total_i = n1 + i;
        if fade_len > 0 && total_i >= n_total - fade_len {
            let out_i = total_i - (n_total - fade_len);
            amp *= (fade_len - 1 - out_i) as f32 / fade_len as f32;
        }
        samples.push(amp);
    }

    samples
}

static CHIME_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct ChimeGuard;
impl Drop for ChimeGuard {
    fn drop(&mut self) {
        CHIME_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
    }
}

/// Plays short confirmation tone. Never sends audio to CABLE or virtual devices.
/// Protected by an atomic single-instance guard to prevent stream contention during rapid hotkey spam.
pub fn play_mute_chime(muted: bool, preferred_device_id: Option<&str>) -> Result<(), String> {
    if CHIME_ACTIVE
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return Ok(());
    }

    let host = cpal::default_host();
    let dev = match preferred_device_id
        .and_then(|id| find_output_by_id(&host, id))
        .or_else(|| host.default_output_device())
        .ok_or_else(|| "no output".to_string())
    {
        Ok(d) => d,
        Err(e) => {
            CHIME_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
            return Err(e);
        }
    };

    let name = dev.name().unwrap_or_default();
    if is_virtual_device_name(&name) {
        CHIME_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
        return Err("skip: virtual device".into());
    }

    let config = match dev.default_output_config().map_err(|e| e.to_string()) {
        Ok(c) => c,
        Err(e) => {
            CHIME_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
            return Err(e);
        }
    };
    let sample_rate = config.sample_rate().0 as f32;
    let channels = config.channels() as usize;
    let sample_format = config.sample_format();

    let tones = if muted {
        (880.0, 660.0)
    } else {
        (660.0, 880.0)
    };
    let tone_data = make_two_tone(sample_rate, tones);

    let spawn_res = std::thread::Builder::new()
        .name("sokara-chime".to_string())
        .spawn(move || {
            let _guard = ChimeGuard;
            crate::win_rt::set_background_thread();
            let tone = tone_data;
            let read_idx = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let idx_clone = std::sync::Arc::clone(&read_idx);
            let tone_len = tone.len();

            let stream_result = match sample_format {
                cpal::SampleFormat::F32 => dev.build_output_stream(
                    &config.into(),
                    move |data: &mut [f32], _: &cpal::OutputCallbackInfo| {
                        for frame in data.chunks_mut(channels) {
                            let current_idx = idx_clone.load(std::sync::atomic::Ordering::Relaxed);
                            let sample = if current_idx < tone_len {
                                let s = tone[current_idx];
                                idx_clone
                                    .store(current_idx + 1, std::sync::atomic::Ordering::Relaxed);
                                s
                            } else {
                                0.0
                            };
                            for out in frame.iter_mut() {
                                *out = sample;
                            }
                        }
                    },
                    |_err| {},
                    None,
                ),
                cpal::SampleFormat::I16 => dev.build_output_stream(
                    &config.into(),
                    move |data: &mut [i16], _: &cpal::OutputCallbackInfo| {
                        for frame in data.chunks_mut(channels) {
                            let current_idx = idx_clone.load(std::sync::atomic::Ordering::Relaxed);
                            let sample = if current_idx < tone_len {
                                let s = tone[current_idx];
                                idx_clone
                                    .store(current_idx + 1, std::sync::atomic::Ordering::Relaxed);
                                (s * 32767.0).clamp(-32768.0, 32767.0) as i16
                            } else {
                                0
                            };
                            for out in frame.iter_mut() {
                                *out = sample;
                            }
                        }
                    },
                    |_err| {},
                    None,
                ),
                _ => return,
            };

            if let Ok(stream) = stream_result {
                if stream.play().is_ok() {
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
                drop(stream);
            }
        });

    if let Err(e) = spawn_res {
        CHIME_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
        return Err(e.to_string());
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_make_two_tone() {
        let sr = 48000.0;
        let tone = make_two_tone(sr, (880.0, 660.0));
        let dur_ms = (tone.len() as f32 / sr) * 1000.0;
        assert!(
            (dur_ms - 120.0).abs() <= 1.0,
            "Duration must be 120 ms +/- 1ms, got {} ms",
            dur_ms
        );

        let peak = tone.iter().map(|s| s.abs()).fold(0.0f32, f32::max);
        let peak_db = 20.0 * peak.log10();
        assert!(
            (peak_db - (-24.0)).abs() <= 0.5,
            "Peak must be -24 dBFS +/- 0.5 dB, got {} dBFS",
            peak_db
        );

        assert!(
            tone.first().unwrap().abs() < 1e-4,
            "First sample must be near zero"
        );
        assert!(
            tone.last().unwrap().abs() < 1e-4,
            "Last sample must be near zero"
        );
    }

    #[test]
    fn test_chime_skips_virtual_devices() {
        assert!(is_virtual_device_name(
            "CABLE Output (VB-Audio Virtual Cable)"
        ));
        assert!(is_virtual_device_name("VB-Audio Point"));
        assert!(is_virtual_device_name("Voicemeeter Input"));
        assert!(is_virtual_device_name("VoiceMeeter Aux Output"));
        assert!(!is_virtual_device_name(
            "Headphones (Realtek High Definition Audio)"
        ));
        assert!(!is_virtual_device_name("Speakers (USB Audio Device)"));
    }
}
