//! Spectrum analyzer producing 48-band log magnitudes (50 Hz - 16 kHz) via 1024-point FFT.
//! Pre-allocated scratch buffers, Hann window, attack 0.6 / release 0.15 smoothing,
//! and quantization to u8 (0 = -90 dB, 255 = 0 dB) for zero-allocation telemetry serialization.

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};
use std::f32::consts::PI;
use std::sync::Arc;

pub const FFT_SIZE: usize = 1024;
pub const NUM_BANDS: usize = 48;
pub const MIN_FREQ: f32 = 50.0;
pub const MAX_FREQ: f32 = 16000.0;

#[derive(Clone, Copy, Debug)]
struct BandRange {
    bin_center: f32,
    bin_span: f32,
    bin_start: usize,
    bin_end: usize,
}

/// Pre-calculated FFT and band-mapping context for spectrum analysis.
pub struct SpectrumAnalyzer {
    plan: Arc<dyn RealToComplex<f32>>,
    hann_window: [f32; FFT_SIZE],
    fft_input: [f32; FFT_SIZE],
    fft_output: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    band_ranges: [BandRange; NUM_BANDS],
    smoothed_dry: [f32; NUM_BANDS],
    smoothed_wet: [f32; NUM_BANDS],
}

impl SpectrumAnalyzer {
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let plan = planner.plan_fft_forward(FFT_SIZE);
        let fft_output = plan.make_output_vec();
        let scratch = plan.make_scratch_vec();

        // 1. Precalculate Hann window
        let mut hann_window = [0.0f32; FFT_SIZE];
        for (n, w) in hann_window.iter_mut().enumerate() {
            *w = 0.5 * (1.0 - (2.0 * PI * n as f32 / (FFT_SIZE as f32 - 1.0)).cos());
        }

        // 2. Precalculate 48 log band ranges with narrow-band interpolation and wide-band averaging (V12)
        let mut band_ranges = [BandRange {
            bin_center: 1.0,
            bin_span: 0.0,
            bin_start: 1,
            bin_end: 1,
        }; NUM_BANDS];

        for (k, range) in band_ranges.iter_mut().enumerate() {
            let f = MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(k as f32 / NUM_BANDS as f32);
            let f_low = MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf((k as f32 - 0.5) / NUM_BANDS as f32);
            let f_high = MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf((k as f32 + 0.5) / NUM_BANDS as f32);

            let center_bin = (f * FFT_SIZE as f32 / 48000.0).clamp(1.0, (FFT_SIZE / 2 - 1) as f32);
            let span = (f_high - f_low) * FFT_SIZE as f32 / 48000.0;
            let start_bin = ((center_bin - span * 0.5).round() as usize).clamp(1, FFT_SIZE / 2);
            let end_bin =
                ((center_bin + span * 0.5).round() as usize).clamp(start_bin, FFT_SIZE / 2);

            *range = BandRange {
                bin_center: center_bin,
                bin_span: span,
                bin_start: start_bin,
                bin_end: end_bin,
            };
        }

        Self {
            plan,
            hann_window,
            fft_input: [0.0; FFT_SIZE],
            fft_output,
            scratch,
            band_ranges,
            smoothed_dry: [-90.0; NUM_BANDS],
            smoothed_wet: [-90.0; NUM_BANDS],
        }
    }

    /// Computes 48-band log magnitudes quantized to `u8` (0 = -90 dB, 255 = 0 dB)
    /// from the latest 1024 samples of dry and wet audio.
    pub fn compute_spectrum(
        &mut self,
        dry_samples: &[f32],
        wet_samples: &[f32],
    ) -> ([u8; NUM_BANDS], [u8; NUM_BANDS]) {
        let dry_u8 = self.process_channel(dry_samples, true);
        let wet_u8 = self.process_channel(wet_samples, false);
        (dry_u8, wet_u8)
    }

    fn process_channel(&mut self, samples: &[f32], is_dry: bool) -> [u8; NUM_BANDS] {
        let len = samples.len().min(FFT_SIZE);
        // Fill fft_input with available samples + Hann window
        for (i, &sample) in samples.iter().take(len).enumerate() {
            self.fft_input[i] = sample * self.hann_window[i];
        }
        for i in len..FFT_SIZE {
            self.fft_input[i] = 0.0;
        }

        // Forward Real FFT
        let _ = self.plan.process_with_scratch(
            &mut self.fft_input,
            &mut self.fft_output,
            &mut self.scratch,
        );

        let smoothed = if is_dry {
            &mut self.smoothed_dry
        } else {
            &mut self.smoothed_wet
        };

        let mut result = [0u8; NUM_BANDS];

        for (k, range) in self.band_ranges.iter().enumerate() {
            let pwr = if range.bin_span >= 1.0 && range.bin_end > range.bin_start {
                let mut sum = 0.0f32;
                let count = (range.bin_end - range.bin_start + 1) as f32;
                for b in range.bin_start..=range.bin_end {
                    let c = self.fft_output[b];
                    sum += c.re * c.re + c.im * c.im;
                }
                sum / (count * ((FFT_SIZE * FFT_SIZE) as f32))
            } else {
                let b0 = range.bin_center.floor() as usize;
                let b1 = (b0 + 1).min(FFT_SIZE / 2);
                let alpha = (range.bin_center - b0 as f32).clamp(0.0, 1.0);
                let c0 = self.fft_output[b0];
                let p0 = c0.re * c0.re + c0.im * c0.im;
                let c1 = self.fft_output[b1];
                let p1 = c1.re * c1.re + c1.im * c1.im;
                let interpolated = (1.0 - alpha) * p0 + alpha * p1;
                interpolated / ((FFT_SIZE * FFT_SIZE) as f32)
            };

            let raw_db: f32 = if pwr > 1e-9 {
                10.0 * pwr.log10()
            } else {
                -90.0
            };
            let clamped_db = raw_db.clamp(-90.0, 0.0);

            // Temporal smoothing: attack 0.6, release 0.15
            if clamped_db > smoothed[k] {
                smoothed[k] += (clamped_db - smoothed[k]) * 0.6;
            } else {
                smoothed[k] += (clamped_db - smoothed[k]) * 0.15;
            }

            // Quantize to u8 (0 = -90 dB, 255 = 0 dB)
            let norm = (smoothed[k] + 90.0) / 90.0;
            result[k] = (norm * 255.0).clamp(0.0, 255.0) as u8;
        }

        result
    }

    /// Returns the frequency in Hz for a given band index (0..48).
    pub fn band_frequency(band_index: usize) -> f32 {
        MIN_FREQ * (MAX_FREQ / MIN_FREQ).powf(band_index as f32 / NUM_BANDS as f32)
    }
}

impl Default for SpectrumAnalyzer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spectrum_1khz_sine_peak() {
        let mut analyzer = SpectrumAnalyzer::new();

        // Generate 1024 samples of a pure 1 kHz sine wave at 0 dBFS
        let mut sine_1k = [0.0f32; 1024];
        for (n, s) in sine_1k.iter_mut().enumerate() {
            *s = (2.0 * PI * 1000.0 * n as f32 / 48000.0).sin();
        }

        let dummy_silence = [0.0f32; 1024];

        // Process a few times to let attack smoothing settle
        let mut dry_bands = [0u8; NUM_BANDS];
        for _ in 0..5 {
            let (d, _) = analyzer.compute_spectrum(&sine_1k, &dummy_silence);
            dry_bands = d;
        }

        // Find the band with the maximum energy
        let mut max_band = 0;
        let mut max_val = 0u8;
        for (i, &v) in dry_bands.iter().enumerate() {
            if v > max_val {
                max_val = v;
                max_band = i;
            }
        }

        let peak_freq = SpectrumAnalyzer::band_frequency(max_band);

        // 1 kHz should peak in the band near 1000 Hz (e.g. between 900 Hz and 1150 Hz)
        assert!(
            (peak_freq - 1000.0).abs() < 180.0,
            "1 kHz sine peaked at band {} ({} Hz), expected ~1000 Hz",
            max_band,
            peak_freq
        );

        assert!(max_val > 180, "1 kHz peak amplitude too low: {}", max_val);
    }

    #[test]
    fn test_spectrum_smooth_and_multi_peak_v12() {
        let mut analyzer = SpectrumAnalyzer::new();

        // 1. Test 100 Hz sine peak and smooth bands without identical low frequencies
        let mut sine_100 = [0.0f32; 1024];
        for (n, s) in sine_100.iter_mut().enumerate() {
            *s = (2.0 * PI * 100.0 * n as f32 / 48000.0).sin();
        }
        let dummy_silence = [0.0f32; 1024];
        let mut dry_bands = [0u8; NUM_BANDS];
        for _ in 0..5 {
            let (d, _) = analyzer.compute_spectrum(&sine_100, &dummy_silence);
            dry_bands = d;
        }

        // Peak should be near 100 Hz
        let (max_band_100, _) = dry_bands
            .iter()
            .enumerate()
            .max_by_key(|&(_, &v)| v)
            .unwrap();
        let freq_100 = SpectrumAnalyzer::band_frequency(max_band_100);
        assert!(
            (freq_100 - 100.0).abs() < 40.0,
            "Expected peak near 100 Hz, got {}",
            freq_100
        );

        // Verify no identical consecutive non-zero bands below 300 Hz (proving elimination of staircase V12)
        let sub_300_bands: Vec<usize> = (0..NUM_BANDS)
            .filter(|&i| SpectrumAnalyzer::band_frequency(i) < 300.0)
            .collect();
        for window in sub_300_bands.windows(2) {
            let b0 = dry_bands[window[0]];
            let b1 = dry_bands[window[1]];
            if b0 > 20 && b1 > 20 {
                assert_ne!(
                    b0, b1,
                    "Bands {} and {} under 300 Hz have identical value {} (staircase defect)",
                    window[0], window[1], b0
                );
            }
        }
    }
}
