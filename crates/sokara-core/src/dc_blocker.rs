//! Sub-Sonic DC Blocker Filter (IIR High-Pass ~25-30 Hz)
//!
//! Eliminates DC offset, mechanical table vibrations, and low-frequency microphone rumble.
//! Difference equation: y[n] = x[n] - x[n-1] + R * y[n-1]
//! With pole R = 0.996 at 48 kHz, cutoff frequency is approximately 25-30 Hz.

#[derive(Debug, Clone)]
pub struct SubSonicDCBlocker {
    r: f32,
    prev_x: f32,
    prev_y: f32,
}

impl SubSonicDCBlocker {
    /// Creates a new DC blocker configured for 48 kHz audio with R = 0.996.
    pub fn new() -> Self {
        Self {
            r: 0.996,
            prev_x: 0.0,
            prev_y: 0.0,
        }
    }

    /// Creates a DC blocker with custom pole radius R.
    pub fn with_r(r: f32) -> Self {
        Self {
            r,
            prev_x: 0.0,
            prev_y: 0.0,
        }
    }

    /// Resets the internal filter state.
    pub fn reset(&mut self) {
        self.prev_x = 0.0;
        self.prev_y = 0.0;
    }

    /// Processes a single sample in-place.
    #[inline(always)]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let mut y = x - self.prev_x + self.r * self.prev_y;

        // Anti-denormal flush to zero for subnormal numbers
        if y.abs() < 1e-15 {
            y = 0.0;
        }

        self.prev_x = x;
        self.prev_y = y;
        y
    }

    /// Processes a slice of samples in-place.
    pub fn process(&mut self, buffer: &mut [f32]) {
        for sample in buffer.iter_mut() {
            *sample = self.process_sample(*sample);
        }
    }
}

impl Default for SubSonicDCBlocker {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn test_dc_offset_rejection() {
        let mut blocker = SubSonicDCBlocker::new();
        let mut signal = vec![15000.0f32; 4800]; // 100 ms of pure 15000 DC offset @ 48kHz

        blocker.process(&mut signal);

        // End of signal must have attenuated DC close to 0.0
        let tail_mean: f32 = signal[4000..].iter().copied().sum::<f32>() / 800.0;
        assert!(
            tail_mean.abs() < 50.0,
            "DC offset was not properly blocked: {}",
            tail_mean
        );
    }

    #[test]
    fn test_ac_pass_through() {
        let mut blocker = SubSonicDCBlocker::new();
        // 1 kHz sine wave @ 48kHz
        let mut signal = Vec::with_capacity(4800);
        for n in 0..4800 {
            let sample = 10000.0 * (2.0 * PI * 1000.0 * n as f32 / 48000.0).sin();
            signal.push(sample);
        }

        let original_tail_peak = signal[4000..]
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));

        blocker.process(&mut signal);

        let filtered_tail_peak = signal[4000..]
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));

        // At 1 kHz, signal attenuation should be negligible (< 0.1 dB or > 99% retained)
        assert!(
            filtered_tail_peak > original_tail_peak * 0.98,
            "1 kHz signal was unexpectedly attenuated: orig={}, filtered={}",
            original_tail_peak,
            filtered_tail_peak
        );
    }

    #[test]
    fn test_reset() {
        let mut blocker = SubSonicDCBlocker::new();
        blocker.process_sample(100.0);
        assert_ne!(blocker.prev_x, 0.0);
        blocker.reset();
        assert_eq!(blocker.prev_x, 0.0);
        assert_eq!(blocker.prev_y, 0.0);
    }
}
