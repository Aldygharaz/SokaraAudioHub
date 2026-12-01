//! In-process Voice Test player (Jalur 2, no WebView).
//!
//! v0.16 fixes vs v0.15:
//! - The output stream is opened ONLY while playing and dropped on stop/finish. v0.15 kept a
//!   CPAL stream open on the default output for the whole app lifetime (wakeups every ~10 ms,
//!   device held open, broken after a default-device change).
//! - Fractional resampling with linear interpolation. v0.15 did
//!   `cur_pos = (cur_pos as f64 + step) as usize`, which truncates: at 44.1 kHz it played too
//!   slow/low, at 96 kHz (`step = 0.5`) the position never advanced -> stuck forever.
//! - No lock in the audio callback: the stream owns an `Arc<Vec<f32>>` of the clip.
//! - F32 / I16 / U16 output formats.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

const SRC_RATE: f64 = 48_000.0;

struct Shared {
    /// Source position in samples, stored as f64 bits.
    pos: AtomicU64,
    playing: AtomicBool,
}

pub struct NativeVoicePlayer {
    shared: Arc<Shared>,
    clip_len: usize,
    stream: Option<cpal::Stream>,
}

impl Default for NativeVoicePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeVoicePlayer {
    pub fn new() -> Self {
        Self {
            shared: Arc::new(Shared {
                pos: AtomicU64::new(0f64.to_bits()),
                playing: AtomicBool::new(false),
            }),
            clip_len: 0,
            stream: None,
        }
    }

    /// Start playing `clip` (mono 48 kHz) from `start_sec`. Returns a user-facing error.
    pub fn play(&mut self, clip: Arc<Vec<f32>>, start_sec: f32) -> Result<(), String> {
        self.stop();
        if clip.is_empty() {
            return Err("Nothing to play. Please record again.".into());
        }
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or("No playback device found. Plug in your headphones.")?;
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Playback device error: {e}"))?;
        let fmt = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let channels = config.channels as usize;
        let step = SRC_RATE / config.sample_rate.0.max(1) as f64;
        self.shared.pos.store(
            ((start_sec.max(0.0) as f64) * SRC_RATE).to_bits(),
            Ordering::Release,
        );
        self.shared.playing.store(true, Ordering::Release);
        self.clip_len = clip.len();
        let err_fn = |e| tracing::warn!("voice player stream error: {e}");

        macro_rules! build {
            ($t:ty, $conv:expr) => {{
                let shared = Arc::clone(&self.shared);
                let clip = Arc::clone(&clip);
                device.build_output_stream(
                    &config,
                    move |out: &mut [$t], _: &cpal::OutputCallbackInfo| {
                        render(out, channels, step, &clip, &shared, $conv);
                    },
                    err_fn,
                    None,
                )
            }};
        }
        let stream = match fmt {
            cpal::SampleFormat::F32 => build!(f32, |s: f32| s),
            cpal::SampleFormat::I16 => build!(i16, |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16),
            cpal::SampleFormat::U16 => build!(u16, |s: f32| ((s.clamp(-1.0, 1.0) * 0.5 + 0.5)
                * 65535.0) as u16),
            other => return Err(format!("Playback format {other:?} is not supported")),
        }
        .map_err(|e| format!("Could not open playback device: {e}"))?;
        stream
            .play()
            .map_err(|e| format!("Could not start playback: {e}"))?;
        self.stream = Some(stream);
        Ok(())
    }

    pub fn stop(&mut self) {
        self.shared.playing.store(false, Ordering::Release);
        self.stream = None; // closes the device
    }

    pub fn seek(&self, seconds: f32) {
        let p = (seconds.max(0.0) as f64 * SRC_RATE).min(self.clip_len as f64);
        self.shared.pos.store(p.to_bits(), Ordering::Release);
    }

    pub fn is_playing(&self) -> bool {
        self.shared.playing.load(Ordering::Acquire)
    }

    pub fn position_sec(&self) -> f32 {
        (f64::from_bits(self.shared.pos.load(Ordering::Acquire)) / SRC_RATE) as f32
    }

    /// Call once per UI frame: releases the device when the clip reached its end.
    pub fn poll(&mut self) -> bool {
        if self.stream.is_some() && !self.is_playing() {
            self.stream = None;
            return true; // finished
        }
        false
    }
}

fn render<T: Copy>(
    out: &mut [T],
    channels: usize,
    step: f64,
    clip: &[f32],
    shared: &Shared,
    conv: impl Fn(f32) -> T,
) {
    let silence = conv(0.0);
    if !shared.playing.load(Ordering::Acquire) {
        out.fill(silence);
        return;
    }
    let mut pos = f64::from_bits(shared.pos.load(Ordering::Acquire));
    let last = clip.len().saturating_sub(1) as f64;
    let mut ended = false;
    for frame in out.chunks_mut(channels.max(1)) {
        let s = if pos < last {
            let i = pos as usize;
            let f = (pos - i as f64) as f32;
            clip[i] + (clip[i + 1] - clip[i]) * f
        } else {
            ended = true;
            0.0
        };
        frame.fill(conv(s));
        pos += step;
    }
    shared
        .pos
        .store(pos.min(last + 1.0).to_bits(), Ordering::Release);
    if ended {
        shared.playing.store(false, Ordering::Release);
    }
}

/// Decode a PCM16 mono WAV produced by `encode_wav_pcm16` (finds the `data` chunk instead of
/// assuming a 44-byte header).
#[allow(unknown_lints)]
#[allow(clippy::chunks_exact_to_as_chunks)]
pub fn decode_wav_pcm16_to_f32(wav: &[u8]) -> Vec<f32> {
    let mut i = 12;
    while i + 8 <= wav.len() {
        let id = &wav[i..i + 4];
        let len = u32::from_le_bytes([wav[i + 4], wav[i + 5], wav[i + 6], wav[i + 7]]) as usize;
        if id == b"data" {
            let end = (i + 8 + len).min(wav.len());
            return wav[i + 8..end]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect();
        }
        i += 8 + len + (len & 1);
    }
    Vec::new()
}

/// Peak envelope for the waveform view (`bins` values in 0..1).
pub fn peaks(clip: &[f32], bins: usize) -> Vec<f32> {
    if clip.is_empty() || bins == 0 {
        return Vec::new();
    }
    let per = clip.len().div_ceil(bins);
    let raw: Vec<f32> = clip
        .chunks(per)
        .map(|c| c.iter().fold(0.0f32, |m, s| m.max(s.abs())))
        .collect();
    let max = raw.iter().cloned().fold(1e-4, f32::max);
    raw.into_iter().map(|v| (v / max).sqrt()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> Shared {
        Shared {
            pos: AtomicU64::new(0f64.to_bits()),
            playing: AtomicBool::new(true),
        }
    }

    #[test]
    fn resampler_advances_at_96k_and_44k() {
        let clip: Vec<f32> = (0..4800).map(|i| i as f32 / 4800.0).collect();
        for out_rate in [96_000.0, 44_100.0, 48_000.0] {
            let sh = shared();
            let mut out = vec![0.0f32; 2 * 1024];
            render(&mut out, 2, SRC_RATE / out_rate, &clip, &sh, |s| s);
            let pos = f64::from_bits(sh.pos.load(Ordering::Acquire));
            let expect = 1024.0 * SRC_RATE / out_rate;
            assert!(
                (pos - expect).abs() < 1.0,
                "rate {out_rate}: pos {pos} expected {expect}"
            );
        }
    }

    #[test]
    fn playback_stops_at_end() {
        let clip = vec![0.5f32; 100];
        let sh = shared();
        let mut out = vec![0.0f32; 400];
        render(&mut out, 1, 1.0, &clip, &sh, |s| s);
        assert!(!sh.playing.load(Ordering::Acquire));
        assert_eq!(out[399], 0.0);
    }

    #[test]
    fn decode_finds_data_chunk() {
        let wav = sokara_audio::recorder::encode_wav_pcm16(&[0.5, -0.5, 0.25], 48_000);
        let d = decode_wav_pcm16_to_f32(&wav);
        assert_eq!(d.len(), 3);
        assert!((d[0] - 0.5).abs() < 1e-3 && (d[1] + 0.5).abs() < 1e-3);
    }
}
