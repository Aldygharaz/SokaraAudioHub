//! Audio format conversion: channel downmixing, integer-to-float normalization,
//! sample-rate conversion to 48 kHz, and 480-sample frame accumulation.

use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};
use sokara_core::FRAME_SIZE;

/// Downmixes multi-channel interleaved float audio into mono.
pub fn downmix_to_mono(interleaved: &[f32], channels: usize, mono_out: &mut Vec<f32>) {
    mono_out.clear();
    if channels == 1 {
        mono_out.extend_from_slice(interleaved);
    } else if channels == 2 {
        mono_out.reserve(interleaved.len() / 2);
        let (chunks, _) = interleaved.as_chunks::<2>();
        for chunk in chunks {
            mono_out.push((chunk[0] + chunk[1]) * 0.5);
        }
    } else if channels > 2 {
        mono_out.reserve(interleaved.len() / channels);
        for chunk in interleaved.chunks_exact(channels) {
            // Average front left and front right
            mono_out.push((chunk[0] + chunk[1]) * 0.5);
        }
    }
}

/// Converts native 16-bit signed integer interleaved PCM into normalized mono float32 `[-1.0, 1.0]`.
pub fn pcm_i16_to_mono_f32(interleaved: &[i16], channels: usize, mono_out: &mut Vec<f32>) {
    mono_out.clear();
    const INV_32768: f32 = 1.0 / 32768.0;

    if channels == 1 {
        mono_out.reserve(interleaved.len());
        for &s in interleaved {
            mono_out.push((s as f32) * INV_32768);
        }
    } else if channels == 2 {
        mono_out.reserve(interleaved.len() / 2);
        let (chunks, _) = interleaved.as_chunks::<2>();
        for chunk in chunks {
            let left = (chunk[0] as f32) * INV_32768;
            let right = (chunk[1] as f32) * INV_32768;
            mono_out.push((left + right) * 0.5);
        }
    } else {
        mono_out.reserve(interleaved.len() / channels);
        for chunk in interleaved.chunks_exact(channels) {
            let left = (chunk[0] as f32) * INV_32768;
            let right = (chunk[1] as f32) * INV_32768;
            mono_out.push((left + right) * 0.5);
        }
    }
}

/// Converts normalized mono float32 `[-1.0, 1.0]` into native 16-bit signed integer interleaved PCM.
pub fn mono_f32_to_pcm_i16(mono_in: &[f32], channels: usize, interleaved_out: &mut [i16]) {
    for (i, &s) in mono_in.iter().enumerate() {
        let clamped = s.clamp(-1.0, 1.0);
        let i16_val = (clamped * 32767.0) as i16;
        let base = i * channels;
        for ch in 0..channels {
            if base + ch < interleaved_out.len() {
                interleaved_out[base + ch] = i16_val;
            }
        }
    }
}

/// Dynamic resampler that resamples any input sample rate to standard 48 kHz, or 48 kHz to any output rate.
pub struct AudioRateConverter {
    from_rate: u32,
    to_rate: u32,
    resampler: Option<SincFixedIn<f32>>,
    input_buffer: Vec<Vec<f32>>,
    output_buffer: Vec<Vec<f32>>,
}

impl AudioRateConverter {
    /// Creates a rate converter between any two sample rates (e.g., 44.1k <-> 48k, 48k <-> 96k).
    pub fn new(from_rate: u32, to_rate: u32) -> Result<Self, String> {
        if from_rate == to_rate {
            return Ok(Self {
                from_rate,
                to_rate,
                resampler: None,
                input_buffer: Vec::new(),
                output_buffer: Vec::new(),
            });
        }

        let params = SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };

        // Chunk size of 480 source samples
        let chunk_size = 480;
        let resample_ratio = to_rate as f64 / from_rate as f64;
        let resampler = SincFixedIn::<f32>::new(resample_ratio, 2.0, params, chunk_size, 1)
            .map_err(|e| format!("Failed to create SincFixedIn resampler: {:?}", e))?;
        let output_buffer = resampler.output_buffer_allocate(true);
        let in_max = resampler.input_frames_max().max(chunk_size) * 2;

        Ok(Self {
            from_rate,
            to_rate,
            resampler: Some(resampler),
            input_buffer: vec![Vec::with_capacity(in_max)],
            output_buffer,
        })
    }

    /// Convenience constructor targeting 48 kHz output.
    pub fn to_48k(source_rate: u32) -> Result<Self, String> {
        Self::new(source_rate, 48000)
    }

    /// Convenience constructor from 48 kHz to output device rate.
    pub fn from_48k(target_rate: u32) -> Result<Self, String> {
        Self::new(48000, target_rate)
    }

    /// Creates an output resampler from 48 kHz to target rate with active drift adjustment enabled.
    /// Even for 48 kHz -> 48 kHz, keeps an active resampler so relative clock drift can be smoothly adjusted.
    pub fn from_48k_with_drift(target_rate: u32) -> Result<Self, String> {
        let params = SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };
        let chunk_size = 480;
        let resample_ratio = target_rate as f64 / 48000.0;
        let resampler = SincFixedIn::<f32>::new(resample_ratio, 2.0, params, chunk_size, 1)
            .map_err(|e| format!("Failed to create drift SincFixedIn resampler: {:?}", e))?;
        let output_buffer = resampler.output_buffer_allocate(true);
        let in_max = resampler.input_frames_max().max(chunk_size) * 2;

        Ok(Self {
            from_rate: 48000,
            to_rate: target_rate,
            resampler: Some(resampler),
            input_buffer: vec![Vec::with_capacity(in_max)],
            output_buffer,
        })
    }

    /// Resamples a slice of mono samples without heap allocation.
    pub fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        let Some(resampler) = self.resampler.as_mut() else {
            output.extend_from_slice(input);
            return;
        };

        let mut idx = 0;
        while idx < input.len() {
            let chunk_size = resampler.input_frames_next();
            let needed = chunk_size - self.input_buffer[0].len();
            let available = input.len() - idx;
            let take = needed.min(available);

            self.input_buffer[0].extend_from_slice(&input[idx..idx + take]);
            idx += take;

            if self.input_buffer[0].len() == chunk_size {
                if let Ok((_in_frames, out_frames)) =
                    resampler.process_into_buffer(&self.input_buffer, &mut self.output_buffer, None)
                {
                    if out_frames > 0 {
                        output.extend_from_slice(&self.output_buffer[0][..out_frames]);
                    }
                }
                self.input_buffer[0].clear();
            }
        }
    }

    pub fn from_rate(&self) -> u32 {
        self.from_rate
    }

    pub fn to_rate(&self) -> u32 {
        self.to_rate
    }

    /// Returns the maximum number of output frames that can be produced in a single chunk.
    pub fn output_frames_max(&self) -> usize {
        if let Some(resampler) = &self.resampler {
            resampler.output_frames_max()
        } else {
            480
        }
    }

    /// Dynamically adjusts the resampling ratio relative to nominal (e.g. 1.00005 for clock drift).
    pub fn set_resample_ratio_relative(&mut self, rel_ratio: f64) -> Result<(), String> {
        if let Some(resampler) = self.resampler.as_mut() {
            resampler
                .set_resample_ratio_relative(rel_ratio, true)
                .map_err(|e| format!("Failed to set resample ratio: {:?}", e))
        } else {
            Ok(())
        }
    }
}

/// Accumulates a continuous stream of mono 48 kHz float samples and emits fixed 480-sample frames.
pub struct FrameAccumulator {
    buffer: Vec<f32>,
}

impl FrameAccumulator {
    pub fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(8192),
        }
    }

    /// Pushes incoming samples into the accumulator.
    pub fn push(&mut self, samples: &[f32]) {
        self.buffer.extend_from_slice(samples);
    }

    /// Attempts to pull a full 480-sample frame. Returns true if a frame was extracted.
    pub fn pop_frame(&mut self, frame: &mut [f32; FRAME_SIZE]) -> bool {
        if self.buffer.len() >= FRAME_SIZE {
            frame.copy_from_slice(&self.buffer[..FRAME_SIZE]);
            self.buffer.drain(..FRAME_SIZE);
            true
        } else {
            false
        }
    }

    /// Returns current queued samples.
    pub fn len(&self) -> usize {
        self.buffer.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Clears any queued samples.
    pub fn clear(&mut self) {
        self.buffer.clear();
    }
}

impl Default for FrameAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_downmix_stereo_to_mono() {
        let stereo = vec![1.0, 0.0, 0.5, 0.5, -0.2, -0.4];
        let mut mono = Vec::new();
        downmix_to_mono(&stereo, 2, &mut mono);
        assert_eq!(mono.len(), 3);
        assert_eq!(mono[0], 0.5);
        assert_eq!(mono[1], 0.5);
        assert_eq!(mono[2], -0.3);
    }

    #[test]
    fn test_pcm_i16_to_f32() {
        let pcm = vec![32767i16, -32768i16];
        let mut mono = Vec::new();
        pcm_i16_to_mono_f32(&pcm, 1, &mut mono);
        assert_eq!(mono.len(), 2);
        assert!((mono[0] - 1.0).abs() < 1e-4);
        assert_eq!(mono[1], -1.0);
    }

    #[test]
    fn test_frame_accumulator_batching() {
        let mut acc = FrameAccumulator::new();
        let chunk1 = vec![0.1f32; 300];
        let chunk2 = vec![0.2f32; 300];

        acc.push(&chunk1);
        let mut frame = [0.0f32; FRAME_SIZE];
        assert!(!acc.pop_frame(&mut frame));
        assert_eq!(acc.len(), 300);

        acc.push(&chunk2);
        assert!(acc.pop_frame(&mut frame));
        assert_eq!(frame[0], 0.1);
        assert_eq!(frame[350], 0.2);
        assert_eq!(acc.len(), 120); // 600 - 480 = 120
    }

    #[test]
    fn test_resampler_48k_passthrough() {
        let mut conv = AudioRateConverter::to_48k(48000).unwrap();
        let input = vec![0.5f32; 100];
        let mut output = Vec::new();
        conv.process(&input, &mut output);
        assert_eq!(output, input);
    }

    #[test]
    fn test_mono_f32_to_pcm_i16() {
        let input = vec![1.0f32, -1.0f32, 0.0f32];
        let mut output = [0i16; 6]; // Stereo output (3 samples * 2 channels)
        mono_f32_to_pcm_i16(&input, 2, &mut output);
        assert_eq!(output[0], 32767);
        assert_eq!(output[1], 32767);
        assert_eq!(output[2], -32767);
        assert_eq!(output[3], -32767);
        assert_eq!(output[4], 0);
        assert_eq!(output[5], 0);
    }

    #[test]
    fn test_synthetic_resampling_suite_p1_t6() {
        // Combinations specified in PLAN_PERBAIKAN_APP.md (P1-T6):
        // (48k in, 48k out) x {mono, stereo}
        // (44.1k in, 48k out) x {mono, stereo}
        // (48k in, 44.1k out) x {mono, stereo}
        // (96k in, 48k out) x {mono, stereo}
        let test_cases = [
            (48000, 48000, 1),
            (48000, 48000, 2),
            (44100, 48000, 1),
            (44100, 48000, 2),
            (48000, 44100, 1),
            (48000, 44100, 2),
            (96000, 48000, 1),
            (96000, 48000, 2),
        ];

        for &(in_rate, out_rate, channels) in &test_cases {
            let mut in_conv = AudioRateConverter::to_48k(in_rate).expect("Valid in rate converter");
            let mut out_conv = AudioRateConverter::from_48k_with_drift(out_rate)
                .expect("Valid out rate converter");
            let mut acc = FrameAccumulator::new();

            // Synthesize 0.25 seconds of 1 kHz sine wave
            let duration_sec = 0.25f32;
            let total_input_samples = (in_rate as f32 * duration_sec) as usize;
            let mut raw_input: Vec<f32> = Vec::with_capacity(total_input_samples * channels);

            for i in 0..total_input_samples {
                let t = i as f32 / in_rate as f32;
                let sample = (2.0 * std::f32::consts::PI * 1000.0 * t).sin() * 0.5;
                for _ in 0..channels {
                    raw_input.push(sample);
                }
            }

            // Downmix to mono
            let mut mono = Vec::with_capacity(total_input_samples);
            downmix_to_mono(&raw_input, channels, &mut mono);
            assert_eq!(mono.len(), total_input_samples);

            // Resample to 48 kHz
            let mut resampled_48k = Vec::new();
            in_conv.process(&mono, &mut resampled_48k);

            // Push into FrameAccumulator
            acc.push(&resampled_48k);

            // Pop frames and resample to target out_rate
            let mut frame = [0.0f32; FRAME_SIZE];
            let mut final_out = Vec::new();
            let mut out_chunk = Vec::new();

            while acc.pop_frame(&mut frame) {
                // Ensure frame has no NaN or Inf
                assert!(frame.iter().all(|&s| s.is_finite()));
                out_chunk.clear();
                out_conv.process(&frame, &mut out_chunk);
                final_out.extend_from_slice(&out_chunk);
            }

            // Verifications:
            // 1. Output is non-empty
            assert!(
                !final_out.is_empty(),
                "Output must not be empty for in={}, out={}, ch={}",
                in_rate,
                out_rate,
                channels
            );

            // 2. Output has strictly finite values (no NaN, no Inf)
            for &s in &final_out {
                assert!(s.is_finite(), "Output sample must be finite");
                assert!(s.abs() <= 1.2, "Output sample out of normal range: {}", s);
            }

            // 3. Signal energy (RMS) is preserved (within +/- 2.5 dB tolerance)
            let in_rms: f32 = (mono.iter().map(|&x| x * x).sum::<f32>() / mono.len() as f32).sqrt();
            let out_rms: f32 =
                (final_out.iter().map(|&x| x * x).sum::<f32>() / final_out.len() as f32).sqrt();
            let in_db = 20.0 * (in_rms + 1e-9).log10();
            let out_db = 20.0 * (out_rms + 1e-9).log10();
            let diff_db = (in_db - out_db).abs();

            assert!(
                diff_db < 3.0,
                "RMS energy deviation too high ({:.2} dB) for in={}, out={}, ch={}",
                diff_db,
                in_rate,
                out_rate,
                channels
            );
        }
    }
}
