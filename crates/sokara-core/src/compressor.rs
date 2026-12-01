//! Feed-Forward Soft-Knee Studio Compressor.
//!
//! Log-domain gain smoothing with soft-knee transition curve.
//! Operates natively on internal scale `[-32768.0, 32768.0]`.

#[derive(Debug, Clone)]
pub struct Compressor {
    thr_db: f32,
    ratio: f32,
    knee_db: f32,
    makeup_db: f32,
    att: f32,
    rel: f32,
    gr_db: f32,
    sample_rate: f32,
}

impl Compressor {
    /// Creates a compressor configured for 48 kHz audio.
    pub fn new(thr_db: f32, ratio: f32, attack_ms: f32, release_ms: f32, makeup_db: f32) -> Self {
        Self::with_sample_rate(thr_db, ratio, attack_ms, release_ms, makeup_db, 48000.0)
    }

    /// Creates a compressor with specified sample rate.
    pub fn with_sample_rate(
        thr_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
        sample_rate: f32,
    ) -> Self {
        let coeff = |ms: f32| (-1.0 / (ms * 0.001 * sample_rate)).exp();
        Self {
            thr_db,
            ratio: ratio.max(1.0),
            knee_db: 6.0,
            makeup_db,
            att: coeff(attack_ms.max(0.1)),
            rel: coeff(release_ms.max(1.0)),
            gr_db: 0.0,
            sample_rate,
        }
    }

    /// Dynamically updates compressor parameters without resetting the internal gain reduction envelope.
    pub fn set_params(
        &mut self,
        thr_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) {
        let coeff = |ms: f32| (-1.0 / (ms * 0.001 * self.sample_rate)).exp();
        self.thr_db = thr_db;
        self.ratio = ratio.max(1.0);
        self.makeup_db = makeup_db;
        self.att = coeff(attack_ms.max(0.1));
        self.rel = coeff(release_ms.max(1.0));
    }

    /// Returns the current gain reduction in decibels (always <= 0.0).
    #[inline(always)]
    pub fn gain_reduction_db(&self) -> f32 {
        self.gr_db
    }

    /// Returns the makeup gain in dB.
    pub fn makeup_db(&self) -> f32 {
        self.makeup_db
    }

    /// Returns the configured sample rate.
    #[inline(always)]
    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }

    /// Resets the internal gain reduction envelope to 0 dB.
    pub fn reset(&mut self) {
        self.gr_db = 0.0;
    }

    /// Processes an audio buffer in-place on internal scale `[-32768.0, 32768.0]`.
    pub fn process(&mut self, b: &mut [f32]) {
        for s in b.iter_mut() {
            // Convert to normalized amplitude [0.0, 1.0] for dBFS calculation
            let lvl = (s.abs() / 32768.0).max(1e-9);
            let l_db = 20.0 * lvl.log10();
            let over = l_db - self.thr_db;

            let out_db = if 2.0 * over < -self.knee_db {
                // Below knee: linear 1:1 pass-through
                l_db
            } else if 2.0 * over.abs() <= self.knee_db {
                // Within soft knee transition
                l_db + (1.0 / self.ratio - 1.0) * (over + self.knee_db / 2.0).powi(2)
                    / (2.0 * self.knee_db)
            } else {
                // Above knee: full compression ratio
                self.thr_db + over / self.ratio
            };

            let target = out_db - l_db; // Target gain reduction in dB (<= 0)
            let c = if target < self.gr_db {
                self.att
            } else {
                self.rel
            };

            // One-pole smoothing filter
            self.gr_db = c * self.gr_db + (1.0 - c) * target;

            // Apply compressed gain + makeup
            *s *= 10.0f32.powf((self.gr_db + self.makeup_db) / 20.0);
        }
    }
}

impl Default for Compressor {
    fn default() -> Self {
        Self::new(-24.0, 3.0, 10.0, 120.0, 6.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quiet_signal_no_compression() {
        // Threshold -20 dBFS, 0 dB makeup
        let mut comp = Compressor::new(-20.0, 4.0, 10.0, 120.0, 0.0);

        // Quiet signal: amplitude 1000 (~ -30 dBFS)
        let mut buf = vec![1000.0f32; 480];
        comp.process(&mut buf);

        // Gain reduction should remain essentially 0 dB
        assert!(comp.gain_reduction_db().abs() < 0.05);
        assert!((buf[479] - 1000.0).abs() < 10.0);
    }

    #[test]
    fn test_loud_signal_gain_reduction() {
        // Threshold -24 dBFS, ratio 4:1, 0 dB makeup
        let mut comp = Compressor::new(-24.0, 4.0, 5.0, 100.0, 0.0);

        // Loud signal: amplitude 30000 (~ -0.77 dBFS)
        let mut buf = vec![30000.0f32; 4800]; // 100 ms to allow attack
        comp.process(&mut buf);

        // Substantial gain reduction must have occurred (negative dB)
        assert!(
            comp.gain_reduction_db() < -10.0,
            "Expected strong gain reduction, got: {}",
            comp.gain_reduction_db()
        );
        // Output should be attenuated compared to input
        assert!(buf[4799] < 15000.0);
    }

    #[test]
    fn test_makeup_gain() {
        // Threshold 0 dB (no compression), makeup +6.02 dB (~2x gain)
        let mut comp = Compressor::new(0.0, 2.0, 10.0, 120.0, 6.0206);
        let mut buf = vec![1000.0f32; 480];
        comp.process(&mut buf);

        assert!((buf[479] - 2000.0).abs() < 20.0);
    }
}
