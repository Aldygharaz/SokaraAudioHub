//! 4-Band Studio Equalizer + 2nd-Order Butterworth High Pass Filter (Biquad DF2T).
//!
//! EQ v2 Architecture:
//! - High Pass Filter (HPF): 2nd-Order Butterworth (Q = 0.707) tuned per preset (60..100 Hz),
//!   preventing rumble and boomy low-end.
//! - Band 1: Peaking EQ @ 150 Hz, Q = 0.9 (Warmth)
//! - Band 2: Peaking EQ @ 300 Hz, Q = 1.0 (Body - cuts "mendem" / mud)
//! - Band 3: Peaking EQ @ 3.2 kHz, Q = 1.0 (Clarity / vocal intelligibility)
//! - Band 4: High Shelf @ 10.0 kHz (Air & top-end brilliance)
//!
//! Includes alternating anti-denormal dither to prevent microcode stalls.
//! Preserves gain smoothing (<= 0.25 dB per 480-sample frame).

use std::f32::consts::PI;

/// Single Biquad filter implementing Direct Form II Transposed (DF2T).
#[derive(Debug, Clone)]
pub struct BiquadFilter {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    d1: f32,
    d2: f32,
}

impl BiquadFilter {
    /// Creates an identity passthrough biquad filter.
    pub fn new() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            d1: 0.0,
            d2: 0.0,
        }
    }

    /// Resets delay line state to 0.
    pub fn reset(&mut self) {
        self.d1 = 0.0;
        self.d2 = 0.0;
    }

    /// Sets normalized filter coefficients.
    pub fn set_coefficients(&mut self, b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) {
        self.b0 = b0;
        self.b1 = b1;
        self.b2 = b2;
        self.a1 = a1;
        self.a2 = a2;
    }

    /// Evaluates the theoretical magnitude response of this biquad filter in dB at `f_hz`.
    pub fn magnitude_db(&self, sample_rate: f32, f_hz: f32) -> f32 {
        let w = 2.0 * PI * f_hz / sample_rate;
        let cos_w = w.cos();
        let sin_w = w.sin();
        let cos_2w = (2.0 * w).cos();
        let sin_2w = (2.0 * w).sin();

        let num_r = self.b0 + self.b1 * cos_w + self.b2 * cos_2w;
        let num_i = -(self.b1 * sin_w + self.b2 * sin_2w);
        let den_r = 1.0 + self.a1 * cos_w + self.a2 * cos_2w;
        let den_i = -(self.a1 * sin_w + self.a2 * sin_2w);

        let num_sq = num_r * num_r + num_i * num_i;
        let den_sq = den_r * den_r + den_i * den_i;
        if den_sq > 1e-12 {
            10.0 * (num_sq / den_sq).log10()
        } else {
            0.0
        }
    }

    /// Configures as a 2nd-order Butterworth High Pass Filter using RBJ Cookbook formula.
    pub fn set_high_pass(&mut self, sample_rate: f32, cutoff_hz: f32, q: f32) {
        if cutoff_hz <= 10.0 {
            self.set_coefficients(1.0, 0.0, 0.0, 0.0, 0.0);
            return;
        }
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let a0 = 1.0 + alpha;
        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = (1.0 + cos_w0) * 0.5;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_coefficients(b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
    }

    /// Configures as a Low Shelf filter using RBJ Cookbook formula.
    pub fn set_low_shelf(&mut self, sample_rate: f32, cutoff_hz: f32, gain_db: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0).sqrt();

        let a0 = (a + 1.0) + (a - 1.0) * cos_w0 + 2.0 * alpha * a.sqrt();
        self.b0 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 + 2.0 * alpha * a.sqrt())) / a0;
        self.b1 = (2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) - (a - 1.0) * cos_w0 - 2.0 * alpha * a.sqrt())) / a0;
        self.a1 = (-2.0 * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) + (a - 1.0) * cos_w0 - 2.0 * alpha * a.sqrt()) / a0;
    }

    /// Configures as a Peaking EQ filter using RBJ Cookbook formula.
    pub fn set_peaking(&mut self, sample_rate: f32, center_hz: f32, gain_db: f32, q: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * center_hz / sample_rate;
        let alpha = w0.sin() / (2.0 * q);
        let cos_w0 = w0.cos();

        let a0 = 1.0 + alpha / a;
        self.b0 = (1.0 + alpha * a) / a0;
        self.b1 = (-2.0 * cos_w0) / a0;
        self.b2 = (1.0 - alpha * a) / a0;
        self.a1 = (-2.0 * cos_w0) / a0;
        self.a2 = (1.0 - alpha / a) / a0;
    }

    /// Configures as a High Shelf filter using RBJ Cookbook formula.
    pub fn set_high_shelf(&mut self, sample_rate: f32, cutoff_hz: f32, gain_db: f32) {
        let a = 10.0f32.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * cutoff_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / 2.0 * ((a + 1.0 / a) * (1.0 / 0.707 - 1.0) + 2.0).sqrt();

        let a0 = (a + 1.0) - (a - 1.0) * cos_w0 + 2.0 * alpha * a.sqrt();
        self.b0 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 + 2.0 * alpha * a.sqrt())) / a0;
        self.b1 = (-2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0)) / a0;
        self.b2 = (a * ((a + 1.0) + (a - 1.0) * cos_w0 - 2.0 * alpha * a.sqrt())) / a0;
        self.a1 = (2.0 * ((a - 1.0) - (a + 1.0) * cos_w0)) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * cos_w0 - 2.0 * alpha * a.sqrt()) / a0;
    }

    /// Processes a single sample using Direct Form II Transposed.
    #[inline(always)]
    pub fn process_sample(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.d1;
        self.d1 = self.b1 * x - self.a1 * y + self.d2;
        self.d2 = self.b2 * x - self.a2 * y;

        // Anti-denormal state clamping
        if self.d1.abs() < 1e-15 {
            self.d1 = 0.0;
        }
        if self.d2.abs() < 1e-15 {
            self.d2 = 0.0;
        }

        y
    }
}

impl Default for BiquadFilter {
    fn default() -> Self {
        Self::new()
    }
}

/// 4-Band Studio Equalizer with HPF (HPF 60..100 Hz, Warmth 150 Hz, Body 300 Hz, Clarity 3.2 kHz, Air 10 kHz).
#[derive(Debug, Clone)]
pub struct FourBandEq {
    hpf: BiquadFilter,
    warm: BiquadFilter,
    body: BiquadFilter,
    pres: BiquadFilter,
    high: BiquadFilter,
    hpf_cutoff_hz: f32,
    sample_rate: f32,
    sign: f32,
    current_gains_db: [f32; 4],
    target_gains_db: [f32; 4],
}

impl FourBandEq {
    /// Creates a 4-Band EQ with specified sample rate, 80 Hz HPF, and unity gains.
    pub fn new(sample_rate: f32) -> Self {
        let mut eq = Self {
            hpf: BiquadFilter::new(),
            warm: BiquadFilter::new(),
            body: BiquadFilter::new(),
            pres: BiquadFilter::new(),
            high: BiquadFilter::new(),
            hpf_cutoff_hz: 80.0,
            sample_rate,
            sign: 1.0,
            current_gains_db: [0.0, 0.0, 0.0, 0.0],
            target_gains_db: [0.0, 0.0, 0.0, 0.0],
        };
        eq.set_gains_immediate(0.0, 0.0, 0.0, 0.0);
        eq
    }

    /// Sets the HPF cutoff frequency in Hz (typically 60..100 Hz).
    pub fn set_hpf_cutoff(&mut self, cutoff_hz: f32) {
        self.hpf_cutoff_hz = cutoff_hz;
        self.hpf.set_high_pass(self.sample_rate, cutoff_hz, 0.707);
    }

    pub fn hpf_cutoff(&self) -> f32 {
        self.hpf_cutoff_hz
    }

    /// Sets the target gains in decibels for all 4 bands: [warmth_150, body_300, clarity_3200, air_10000].
    /// In real-time processing, current gains move towards target at at most 0.25 dB per 480-sample frame.
    pub fn set_gains(&mut self, warm_db: f32, body_db: f32, pres_db: f32, high_db: f32) {
        self.target_gains_db = [warm_db, body_db, pres_db, high_db];
    }

    /// Immediately sets both target and current gains without smoothing (used for initialization/presets).
    pub fn set_gains_immediate(&mut self, warm_db: f32, body_db: f32, pres_db: f32, high_db: f32) {
        self.target_gains_db = [warm_db, body_db, pres_db, high_db];
        self.current_gains_db = [warm_db, body_db, pres_db, high_db];
        self.update_coefficients();
    }

    fn update_coefficients(&mut self) {
        self.hpf
            .set_high_pass(self.sample_rate, self.hpf_cutoff_hz, 0.707);
        // Band 1: 150 Hz Warmth peaking (Q = 0.9)
        self.warm
            .set_peaking(self.sample_rate, 150.0, self.current_gains_db[0], 0.9);
        // Band 2: 300 Hz Body peaking (Q = 1.0)
        self.body
            .set_peaking(self.sample_rate, 300.0, self.current_gains_db[1], 1.0);
        // Band 3: 3.2 kHz Clarity peaking (Q = 1.0)
        self.pres
            .set_peaking(self.sample_rate, 3200.0, self.current_gains_db[2], 1.0);
        // Band 4: 10 kHz Air high-shelf
        self.high
            .set_high_shelf(self.sample_rate, 10000.0, self.current_gains_db[3]);
    }

    /// Returns the target gain values [warmth, body, clarity, air] in dB.
    pub fn gains(&self) -> [f32; 4] {
        self.target_gains_db
    }

    /// Returns the current actively rendered gain values [warmth, body, clarity, air] in dB.
    pub fn current_gains(&self) -> [f32; 4] {
        self.current_gains_db
    }

    /// Evaluates the total combined magnitude response in dB at `f_hz` (including HPF).
    pub fn magnitude_db_at(&self, f_hz: f32) -> f32 {
        self.hpf.magnitude_db(self.sample_rate, f_hz)
            + self.warm.magnitude_db(self.sample_rate, f_hz)
            + self.body.magnitude_db(self.sample_rate, f_hz)
            + self.pres.magnitude_db(self.sample_rate, f_hz)
            + self.high.magnitude_db(self.sample_rate, f_hz)
    }

    /// Evaluates the 4-band EQ magnitude response in dB at `f_hz` excluding HPF (for EQ stage curve display).
    pub fn eq_magnitude_db_at(&self, f_hz: f32) -> f32 {
        self.warm.magnitude_db(self.sample_rate, f_hz)
            + self.body.magnitude_db(self.sample_rate, f_hz)
            + self.pres.magnitude_db(self.sample_rate, f_hz)
            + self.high.magnitude_db(self.sample_rate, f_hz)
    }

    /// Resets all filter delay states.
    pub fn reset(&mut self) {
        self.hpf.reset();
        self.warm.reset();
        self.body.reset();
        self.pres.reset();
        self.high.reset();
    }

    /// Processes HPF (Butterworth 2nd-order) in-place on internal scale `[-32768.0, 32768.0]`.
    #[inline(always)]
    pub fn process_hpf(&mut self, buffer: &mut [f32]) {
        for s in buffer.iter_mut() {
            *s = self.hpf.process_sample(*s);
        }
    }

    /// Processes 4-band peaking and shelving filters with gain smoothing and anti-denormal dither.
    pub fn process_eq(&mut self, buffer: &mut [f32]) {
        let mut changed = false;
        for i in 0..4 {
            let diff = self.target_gains_db[i] - self.current_gains_db[i];
            if diff.abs() > 1e-4 {
                if diff.abs() <= 0.25 {
                    self.current_gains_db[i] = self.target_gains_db[i];
                } else {
                    self.current_gains_db[i] += 0.25 * diff.signum();
                }
                changed = true;
            }
        }
        if changed {
            self.update_coefficients();
        }

        for s in buffer.iter_mut() {
            self.sign = -self.sign;
            let dither = self.sign * 1e-3;

            let mut x = *s + dither;
            x = self.warm.process_sample(x);
            x = self.body.process_sample(x);
            x = self.pres.process_sample(x);
            x = self.high.process_sample(x);

            *s = x - dither;
        }
    }

    /// Processes an audio buffer in-place on internal scale `[-32768.0, 32768.0]`.
    /// Applies HPF followed by 4-band EQ.
    pub fn process(&mut self, buffer: &mut [f32]) {
        self.process_hpf(buffer);
        self.process_eq(buffer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_flat_eq_unity_gain() {
        let mut eq = FourBandEq::new(48000.0);
        eq.set_hpf_cutoff(20.0); // low cutoff for flat 1 kHz test
        eq.set_gains_immediate(0.0, 0.0, 0.0, 0.0);

        // Theoretical magnitude response at 1 kHz should be 0 dB (+- 0.05 dB)
        let resp_1khz = eq.magnitude_db_at(1000.0);
        assert!(
            resp_1khz.abs() < 0.05,
            "1 kHz magnitude should be 0 dB, got {}",
            resp_1khz
        );

        // 1 kHz sine wave with peak amplitude 1000.0
        let mut buf = vec![0.0f32; 1920]; // 4 frames to settle
        for (i, s) in buf.iter_mut().enumerate() {
            *s = (2.0 * PI * 1000.0 * (i as f32) / 48000.0).sin() * 1000.0;
        }
        eq.process(&mut buf);

        // Peak amplitude in last frame should be 1000.0 (+- 5.0)
        let peak = buf[960..].iter().fold(0.0f32, |m, &x| m.max(x.abs()));
        assert!(
            (peak - 1000.0).abs() < 5.0,
            "Output peak should be 1000, got {}",
            peak
        );
    }

    #[test]
    fn test_hpf_attenuates_low_frequencies() {
        let mut eq = FourBandEq::new(48000.0);
        eq.set_hpf_cutoff(80.0);
        eq.set_gains_immediate(0.0, 0.0, 0.0, 0.0);

        // At 30 Hz (< 80 Hz cutoff), attenuation must be >= 12 dB
        let resp_30hz = eq.magnitude_db_at(30.0);
        assert!(
            resp_30hz <= -12.0,
            "30 Hz should be attenuated by >= 12 dB, got {}",
            resp_30hz
        );

        // At 1000 Hz, response should be very close to 0 dB
        let resp_1khz = eq.magnitude_db_at(1000.0);
        assert!(
            resp_1khz.abs() < 0.2,
            "1 kHz should be unattenuated, got {}",
            resp_1khz
        );
    }

    #[test]
    fn test_warmth_peaking_boost() {
        let mut eq = FourBandEq::new(48000.0);
        eq.set_hpf_cutoff(20.0);
        eq.set_gains_immediate(3.0, 0.0, 0.0, 0.0);

        let resp_150hz = eq.eq_magnitude_db_at(150.0);
        assert!(
            (resp_150hz - 3.0).abs() < 0.3,
            "150 Hz should have +3 dB boost, got {}",
            resp_150hz
        );
    }

    #[test]
    fn test_air_shelf_boost() {
        let mut eq = FourBandEq::new(48000.0);
        eq.set_hpf_cutoff(20.0);
        eq.set_gains_immediate(0.0, 0.0, 0.0, 2.0);

        let resp_12khz = eq.eq_magnitude_db_at(12000.0);
        let resp_18khz = eq.eq_magnitude_db_at(18000.0);
        println!("resp 12khz: {}, 18khz: {}", resp_12khz, resp_18khz);
        assert!(
            resp_18khz > 1.5 && resp_18khz <= 2.1,
            "18 kHz should be boosted by ~2 dB, got {}",
            resp_18khz
        );
    }

    #[test]
    fn test_eq_gain_smoothing_no_zipper() {
        let mut eq = FourBandEq::new(48000.0);
        eq.set_gains_immediate(0.0, 0.0, 0.0, 0.0);
        // Jump target to +6.0 dB
        eq.set_gains(6.0, 0.0, 0.0, 0.0);

        let mut buf = vec![100.0f32; 480];
        eq.process(&mut buf);

        // Current gain should have progressed by exactly 0.25 dB
        assert!((eq.current_gains()[0] - 0.25).abs() < 1e-4);
    }
}
