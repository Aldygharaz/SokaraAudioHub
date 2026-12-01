//! Auto De-Hum: removes mains hum / buzz (50 or 60 Hz + harmonics) BEFORE RNNoise.
//!
//! Why: RNNoise is trained on broadband noise. A stationary tonal buzz from a charger,
//! ground loop or unshielded cable sits inside the speech band, passes through while
//! the voice gate is open, and the leveler then raises it by up to +20 dB.
//!
//! How:
//! - Detection runs only on noise-only frames (previous-frame VAD < 0.3).
//!   Every 100 ms of noise it measures Goertzel power at k*f0 versus k*f0 +/- 20 Hz
//!   for f0 = 50 and 60 Hz (k = 1..8). Prominence > 9 dB in 5 windows engages; < 3 dB for
//!   3 s of noise disengages (hysteresis, no flapping).
//! - Removal: cascade of RBJ notch biquads at k*f0 up to 1 kHz. Bandwidth grows with k
//!   (2 Hz + 0.5 Hz*k) so mains drift of +/-0.2 Hz is still caught at high harmonics.
//! - Engage / disengage crossfades over 50 ms (no click). Zero allocation.

const MAX_H: usize = 20;
const DECIM: usize = 4; // detector runs at 12 kHz (harmonics checked are <= 480 Hz)
const DET_LEN: usize = 1200; // 100 ms @ 12 kHz
const DET_SKIP: u32 = 2; // when the decision is stable: measure 1 window, skip 2

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HumMode {
    Off,
    #[default]
    Auto,
    Hz50,
    Hz60,
}

impl HumMode {
    pub fn from_str_loose(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "off" => HumMode::Off,
            "50" | "50hz" | "hz50" => HumMode::Hz50,
            "60" | "60hz" | "hz60" => HumMode::Hz60,
            _ => HumMode::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Notch {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Notch {
    const fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }
    fn set(&mut self, sr: f32, f: f32, bw_hz: f32) {
        let w0 = 2.0 * std::f32::consts::PI * f / sr;
        let q = (f / bw_hz).max(0.5);
        let alpha = w0.sin() / (2.0 * q);
        let a0 = 1.0 + alpha;
        let c = -2.0 * w0.cos();
        self.b0 = 1.0 / a0;
        self.b1 = c / a0;
        self.b2 = 1.0 / a0;
        self.a1 = c / a0;
        self.a2 = (1.0 - alpha) / a0;
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
    #[inline(always)]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

pub struct DeHum {
    mode: HumMode,
    sr: f32,
    f0: f32,
    n_h: usize,
    notch: [Notch; MAX_H],
    wet: f32,
    wet_target: f32,
    ramp_step: f32,
    det_buf: [f32; DET_LEN],
    det_len: usize,
    dec_acc: f32,
    dec_n: usize,
    skip_left: u32,
    on_count: u32,
    off_count: u32,
    last_prominence_db: f32,
}

impl DeHum {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            mode: HumMode::Auto,
            sr: sample_rate,
            f0: 0.0,
            n_h: 0,
            notch: [Notch::identity(); MAX_H],
            wet: 0.0,
            wet_target: 0.0,
            ramp_step: 1.0 / (0.050 * sample_rate),
            det_buf: [0.0; DET_LEN],
            det_len: 0,
            dec_acc: 0.0,
            dec_n: 0,
            skip_left: 0,
            on_count: 0,
            off_count: 0,
            last_prominence_db: 0.0,
        }
    }

    pub fn set_mode(&mut self, mode: HumMode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        match mode {
            HumMode::Off => self.wet_target = 0.0,
            HumMode::Hz50 => self.engage(50.0),
            HumMode::Hz60 => self.engage(60.0),
            HumMode::Auto => {
                self.wet_target = 0.0;
                self.on_count = 0;
                self.off_count = 0;
            }
        }
    }

    /// 0.0 when idle, 50.0 / 60.0 when removing hum (for UI: "Hum removed (50 Hz)").
    pub fn active_hz(&self) -> f32 {
        if self.wet_target > 0.0 {
            self.f0
        } else {
            0.0
        }
    }

    pub fn prominence_db(&self) -> f32 {
        self.last_prominence_db
    }

    pub fn reset(&mut self) {
        for n in self.notch.iter_mut() {
            n.z1 = 0.0;
            n.z2 = 0.0;
        }
        self.det_len = 0;
        self.dec_acc = 0.0;
        self.dec_n = 0;
        self.skip_left = 0;
    }

    fn engage(&mut self, f0: f32) {
        if (self.f0 - f0).abs() > 0.1 || self.n_h == 0 {
            self.f0 = f0;
            self.n_h = ((1000.0 / f0) as usize).min(MAX_H);
            for k in 0..self.n_h {
                let fk = f0 * (k + 1) as f32;
                self.notch[k].set(self.sr, fk, 2.0 + 0.5 * (k + 1) as f32);
            }
            self.wet = 0.0; // new filter set: fade in from dry
        }
        self.wet_target = 1.0;
    }

    fn goertzel(buf: &[f32], sr: f32, f: f32) -> f32 {
        let w = 2.0 * std::f32::consts::PI * f / sr;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f32, 0.0f32);
        for &x in buf {
            let s0 = x + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0)
    }

    fn prominence(&self, f0: f32) -> f32 {
        let buf = &self.det_buf[..];
        let det_sr = self.sr / DECIM as f32;
        let mut acc = 0.0;
        for k in 1..=8 {
            let f = f0 * k as f32;
            let p = Self::goertzel(buf, det_sr, f);
            let ref_p = 0.5
                * (Self::goertzel(buf, det_sr, f - 20.0) + Self::goertzel(buf, det_sr, f + 20.0));
            let floor = 1e-3 * DET_LEN as f32; // ignore digital silence
            let db = 10.0 * ((p + floor) / (ref_p + floor)).log10();
            acc += db.clamp(-10.0, 30.0);
        }
        acc / 8.0
    }

    fn detect(&mut self) {
        let p50 = self.prominence(50.0);
        let p60 = self.prominence(60.0);
        let (best_f, best_p) = if p50 >= p60 { (50.0, p50) } else { (60.0, p60) };
        self.last_prominence_db = best_p;
        // Leaky evidence score: 5 clean "hum" windows (0.5 s of pauses) engage,
        // 30 consecutive "no hum" windows (3 s of pauses) disengage.
        if best_p > 9.0 {
            self.off_count = 0;
            self.on_count = (self.on_count + 1).min(10);
            if self.on_count >= 5 {
                self.engage(best_f);
            }
        } else if best_p < 3.0 {
            self.on_count = self.on_count.saturating_sub(1);
            self.off_count += 1;
            if self.off_count >= 30 {
                self.wet_target = 0.0;
            }
        }
    }

    /// In-place, any scale. `prev_vad` = RNNoise VAD of the previous frame.
    pub fn process(&mut self, buf: &mut [f32], prev_vad: f32) {
        if self.mode == HumMode::Auto && prev_vad >= 0.3 {
            self.det_len = 0; // only CONTIGUOUS noise-only audio is measured
            self.dec_acc = 0.0;
            self.dec_n = 0;
        }
        if self.mode == HumMode::Auto && prev_vad < 0.3 {
            for &x in buf.iter() {
                self.dec_acc += x;
                self.dec_n += 1;
                if self.dec_n == DECIM {
                    self.det_buf[self.det_len] = self.dec_acc * (1.0 / DECIM as f32);
                    self.dec_acc = 0.0;
                    self.dec_n = 0;
                    self.det_len += 1;
                    if self.det_len == DET_LEN {
                        self.det_len = 0;
                        if self.skip_left == 0 {
                            self.detect();
                            // Only thin out measurements once the decision is stable
                            // (engaged & confirmed, or long-term no hum). While deciding,
                            // every 100 ms window counts.
                            let stable = (self.wet_target > 0.0 && self.on_count >= 10)
                                || (self.wet_target <= 0.0 && self.off_count >= 30);
                            self.skip_left = if stable { DET_SKIP } else { 0 };
                        } else {
                            self.skip_left -= 1;
                        }
                    }
                }
            }
        }

        if self.n_h == 0 || (self.wet <= 0.0 && self.wet_target <= 0.0) {
            return;
        }
        for s in buf.iter_mut() {
            let x = *s;
            let mut y = x;
            for n in self.notch[..self.n_h].iter_mut() {
                y = n.run(y);
            }
            if self.wet < self.wet_target {
                self.wet = (self.wet + self.ramp_step).min(self.wet_target);
            } else if self.wet > self.wet_target {
                self.wet = (self.wet - self.ramp_step).max(self.wet_target);
            }
            *s = x + self.wet * (y - x);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hum(n: usize, f0: f32, amp: f32) -> Vec<f32> {
        (0..n)
            .map(|i| {
                let t = i as f32 / 48000.0;
                (1..=12)
                    .map(|k| {
                        amp / k as f32 * (2.0 * std::f32::consts::PI * f0 * k as f32 * t).sin()
                    })
                    .sum::<f32>()
                    .clamp(-32768.0, 32767.0)
            })
            .collect()
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn engages_on_50hz_and_removes_it() {
        let mut d = DeHum::new(48000.0);
        let mut x = hum(48000 * 3, 50.0, 300.0);
        let before = rms(&x[48000 * 2..]);
        for f in x.chunks_mut(480) {
            d.process(f, 0.0);
        }
        assert_eq!(d.active_hz(), 50.0);
        let after = rms(&x[48000 * 2..]);
        assert!(
            20.0 * (after / before).log10() < -20.0,
            "hum only reduced by {} dB",
            20.0 * (after / before).log10()
        );
    }

    #[test]
    fn picks_60hz() {
        let mut d = DeHum::new(48000.0);
        let mut x = hum(48000 * 2, 60.0, 300.0);
        for f in x.chunks_mut(480) {
            d.process(f, 0.0);
        }
        assert_eq!(d.active_hz(), 60.0);
    }

    #[test]
    fn stays_off_on_white_noise() {
        let mut d = DeHum::new(48000.0);
        let mut seed = 1u32;
        let mut x: Vec<f32> = (0..48000 * 3)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 8) as f32 / 16777216.0 * 200.0 - 100.0
            })
            .collect();
        for f in x.chunks_mut(480) {
            d.process(f, 0.0);
        }
        assert_eq!(d.active_hz(), 0.0);
    }

    #[test]
    fn no_detection_while_talking() {
        let mut d = DeHum::new(48000.0);
        let mut x = hum(48000 * 3, 50.0, 300.0);
        for f in x.chunks_mut(480) {
            d.process(f, 0.9); // VAD high the whole time -> never measures
        }
        assert_eq!(d.active_hz(), 0.0);
    }

    #[test]
    #[ignore]
    fn dehum_detector_cost() {
        let mut d = DeHum::new(48000.0);
        let mut g = [0f32; 480];
        let mut s = 1u32;
        let n = 6000;
        let t = std::time::Instant::now();
        for _ in 0..n {
            for v in g.iter_mut() {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                *v = ((s >> 8) as f32 / 16777216.0 - 0.5) * 50.0;
            }
            d.process(&mut g, 0.0);
        }
        let us_per_frame = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        println!("dehum detect-only: {:.2} us/frame", us_per_frame);
    }
}
