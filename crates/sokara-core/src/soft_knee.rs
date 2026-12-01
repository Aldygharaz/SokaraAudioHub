//! Preamp Gain and Tanh Soft-Knee Saturation Guard.
//!
//! Applies linear gain `10^(preamp_db / 20)` and saturates smoothly above `knee` (30000.0)
//! up towards `ceil` (31800.0) using a hyperbolic tangent (`tanh`) curve.
//! Operates on the internal scale `[-32768.0, 32768.0]`.

#[derive(Debug, Clone)]
pub struct PreampSoftKnee {
    gain: f32,
    knee: f32,
    ceil: f32,
}

impl PreampSoftKnee {
    /// Creates a default PreampSoftKnee with unity gain (0 dB), knee = 30000.0, ceil = 31800.0.
    pub fn new() -> Self {
        Self {
            gain: 1.0,
            knee: 30000.0,
            ceil: 31800.0,
        }
    }

    /// Creates PreampSoftKnee with custom knee and ceiling thresholds.
    pub fn with_params(knee: f32, ceil: f32) -> Self {
        Self {
            gain: 1.0,
            knee,
            ceil,
        }
    }

    /// Sets the preamp gain in decibels (e.g., -12.0 to +24.0 dB).
    pub fn set_preamp_db(&mut self, db: f32) {
        self.gain = 10.0f32.powf(db / 20.0);
    }

    /// Returns the current linear gain factor.
    #[inline(always)]
    pub fn gain(&self) -> f32 {
        self.gain
    }

    /// Returns the current preamp gain in decibels.
    pub fn preamp_db(&self) -> f32 {
        20.0 * self.gain.log10()
    }

    /// Processes a single sample through the preamp and soft-knee saturation.
    #[inline(always)]
    pub fn sample(&self, x: f32) -> f32 {
        let x = x * self.gain;
        let a = x.abs();
        if a <= self.knee {
            x
        } else {
            let sc = self.ceil - self.knee;
            x.signum() * (self.knee + sc * ((a - self.knee) / sc).tanh())
        }
    }

    /// Processes a buffer in-place.
    pub fn process(&self, b: &mut [f32]) {
        for s in b.iter_mut() {
            *s = self.sample(*s);
        }
    }
}

impl Default for PreampSoftKnee {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_preamp_gain_multiplier() {
        let mut pre = PreampSoftKnee::new();
        // +6.0206 dB corresponds to approximately 2.0x linear multiplier
        pre.set_preamp_db(6.0206);
        assert!((pre.gain() - 2.0).abs() < 1e-3);

        let out = pre.sample(1000.0);
        assert!((out - 2000.0).abs() < 1.0);
    }

    #[test]
    fn test_linear_region_undistorted() {
        let pre = PreampSoftKnee::new(); // 0 dB
        assert_eq!(pre.sample(0.0), 0.0);
        assert_eq!(pre.sample(15000.0), 15000.0);
        assert_eq!(pre.sample(-29999.0), -29999.0);
        assert_eq!(pre.sample(30000.0), 30000.0);
    }

    #[test]
    fn test_tanh_saturation_limit() {
        let pre = PreampSoftKnee::new(); // 0 dB, knee=30000, ceil=31800

        // Slightly above knee
        let s1 = pre.sample(31000.0);
        assert!(s1 > 30000.0 && s1 < 31800.0);

        // Huge positive peak
        let s_loud = pre.sample(100_000.0);
        assert!(s_loud > 30000.0);
        assert!(s_loud <= 31800.0, "Output exceeded ceil: {}", s_loud);

        // Huge negative peak (symmetric)
        let s_neg_loud = pre.sample(-100_000.0);
        assert!(s_neg_loud < -30000.0);
        assert!(
            s_neg_loud >= -31800.0,
            "Negative output exceeded ceil: {}",
            s_neg_loud
        );
    }

    #[test]
    fn test_buffer_process() {
        let pre = PreampSoftKnee::new();
        let mut buf = vec![0.0, 10000.0, 30000.0, 50000.0];
        pre.process(&mut buf);
        assert_eq!(buf[0], 0.0);
        assert_eq!(buf[1], 10000.0);
        assert_eq!(buf[2], 30000.0);
        assert!(buf[3] > 30000.0 && buf[3] <= 31800.0);
    }
}
