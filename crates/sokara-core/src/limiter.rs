//! Lookahead Brickwall Limiter (Zero-Clamp Guarantee).
//!
//! Architecture:
//! - Lookahead delay line of D = 48 samples (1 ms @ 48 kHz).
//! - Sliding-minimum of required attenuation over window W = D + 1 (49 samples).
//! - Box-smoothed envelope over the same window so gain attenuation begins
//!   BEFORE the peak leaves the delay line.
//! - Exponential release curve (50 ms).
//! - Eliminates harsh clipping and guarantees zero overshoot without distortion.

/// Lookahead delay in samples (1 ms @ 48 kHz).
pub const LOOKAHEAD_SAMPLES: usize = 48;
const D: usize = LOOKAHEAD_SAMPLES;
const W: usize = D + 1; // 49 samples

#[derive(Debug, Clone)]
pub struct Limiter {
    ceil: f32,
    delay: [f32; D],
    need: [f32; W],
    mh: [f32; W],
    id: usize,
    iw: usize,
    g_prev: f32,
    rel_c: f32,
    pub clamp_hits: u64,
}

impl Limiter {
    /// Creates a lookahead limiter with ceiling in dBFS (e.g., -1.0 dBFS).
    pub fn new(ceil_dbfs: f32) -> Self {
        Self::with_sample_rate(ceil_dbfs, 48000.0)
    }

    /// Creates a lookahead limiter with custom ceiling and sample rate.
    pub fn with_sample_rate(ceil_dbfs: f32, sample_rate: f32) -> Self {
        let ceil = 32768.0 * 10.0f32.powf(ceil_dbfs / 20.0);
        let rel_c = 1.0 - (-1.0 / (0.050 * sample_rate)).exp(); // 50 ms release

        Self {
            ceil,
            delay: [0.0; D],
            need: [1.0; W],
            mh: [1.0; W],
            id: 0,
            iw: 0,
            g_prev: 1.0,
            rel_c,
            clamp_hits: 0,
        }
    }

    /// Returns the fixed lookahead latency in samples (48 samples).
    #[inline(always)]
    pub fn latency_samples() -> usize {
        D
    }

    /// Returns the current ceiling value on internal scale [-32768.0, 32768.0].
    #[inline(always)]
    pub fn ceil(&self) -> f32 {
        self.ceil
    }

    /// Dynamically updates the limiter ceiling in dBFS without resetting the delay line.
    pub fn set_ceiling(&mut self, ceil_dbfs: f32) {
        self.ceil = 32768.0 * 10.0f32.powf(ceil_dbfs / 20.0);
    }

    /// Resets delay line and smoothing registers.
    pub fn reset(&mut self) {
        self.delay.fill(0.0);
        self.need.fill(1.0);
        self.mh.fill(1.0);
        self.id = 0;
        self.iw = 0;
        self.g_prev = 1.0;
        self.clamp_hits = 0;
    }

    /// Processes an audio buffer in-place on internal scale `[-32768.0, 32768.0]`.
    pub fn process(&mut self, b: &mut [f32]) {
        for s in b.iter_mut() {
            let x = *s;
            let a = x.abs();

            // Calculate required attenuation for current incoming sample
            self.need[self.iw] = if a > self.ceil { self.ceil / a } else { 1.0 };

            // Sliding minimum over window
            let m = self.need.iter().copied().fold(1.0f32, f32::min);
            self.mh[self.iw] = m;
            self.iw = (self.iw + 1) % W;

            // Box average smoothing
            let sm = self.mh.iter().sum::<f32>() / (W as f32);

            // Fast attack / exponential release
            let g = if sm < self.g_prev {
                sm
            } else {
                self.g_prev + (sm - self.g_prev) * self.rel_c
            };
            self.g_prev = g;

            // Apply smoothed lookahead gain to delayed sample
            let out = self.delay[self.id] * g;
            self.delay[self.id] = x;
            self.id = (self.id + 1) % D;

            // Detect if lookahead failed to prevent overshoot before safety clamp
            if out.abs() > self.ceil * 1.0001 {
                self.clamp_hits += 1;
            }

            // Safety net clamp
            *s = out.clamp(-self.ceil, self.ceil);
        }
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new(-1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn sine_burst_never_hits_ceiling_clamp() {
        let mut limiter = Limiter::new(-1.0);
        let ceil = limiter.ceil();

        // 100 ms silence, followed by 200 ms of extreme 1 kHz sine burst (amplitude 40000.0)
        let mut signal: Vec<f32> = vec![0.0; 4800];
        for n in 0..9600 {
            signal.push(40000.0 * (2.0 * PI * 1000.0 * n as f32 / 48000.0).sin());
        }

        // Process through limiter in standard 480-sample chunks
        for chunk in signal.chunks_mut(480) {
            limiter.process(chunk);
        }

        let hard_over = signal.iter().filter(|v| v.abs() > ceil * 1.0001).count();
        assert_eq!(hard_over, 0, "Samples exceeded ceiling!");
        assert_eq!(
            limiter.clamp_hits, 0,
            "Lookahead failed: clamp_hits must be 0!"
        );
    }

    #[test]
    fn test_normal_signal_transparency() {
        let mut limiter = Limiter::new(-1.0);
        // Moderate signal: amplitude 10000.0 (well below -1 dBFS ceiling ~ 29205)
        let mut signal = vec![10000.0f32; 480];
        limiter.process(&mut signal);

        // After lookahead delay (48 samples), output matches input without attenuation
        for &s in &signal[48..] {
            assert!(
                (s - 10000.0).abs() < 1.0,
                "Limiter modified signal below ceiling: {}",
                s
            );
        }
    }
}
