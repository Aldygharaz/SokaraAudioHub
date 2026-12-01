//! De-esser: tames harsh "s", "sh", "t" bursts (5-9 kHz) without dulling the voice.
//!
//! Why: Voice Match restores presence (up to +5..+6 dB around 5-7 kHz) on dark mics. That
//! makes the voice clear, but the loudest sibilants also rise ~5 dB and start to "pierce".
//!
//! How: exact split-band. An RBJ band-pass (0 dB peak) and the matching notch with the
//! same f0/Q sum to exactly 1, so  x = bp(x) + notch(x).  We only turn DOWN the band part:
//!     y = x - (1 - g) * bp(x)
//! g follows a detector: band envelope vs. broadband envelope (relative) AND an absolute
//! threshold, attack 1 ms, release 60 ms, max reduction `max_red_db`.
//! Zero latency, zero allocation, 2 biquads + 2 envelopes per sample.

#[derive(Clone, Copy)]
struct Bp {
    b0: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}
impl Bp {
    fn new(f0: f32, q: f32, sr: f32) -> Self {
        let w = 2.0 * std::f32::consts::PI * f0 / sr;
        let al = w.sin() / (2.0 * q);
        let a0 = 1.0 + al;
        Self {
            b0: al / a0,
            b2: -al / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - al) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }
    #[inline(always)]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = -self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

pub struct DeEsser {
    bp: Bp,
    det: Bp,
    env_band: f32,
    env_full: f32,
    env_ref: f32,
    ref_att: f32,
    ref_rel: f32,
    g: f32,
    att: f32,
    rel: f32,
    env_c: f32,
    max_red_db: f32,
    rel_thresh_db: f32,
    amount: f32,
    abs_thresh_db: f32,
    last_gr_db: f32,
}

impl DeEsser {
    pub fn new(sr: f32) -> Self {
        let t = |ms: f32| (-1.0 / (ms * 0.001 * sr)).exp();
        Self {
            bp: Bp::new(6500.0, 0.9, sr),  // processed band ~4.5-9 kHz
            det: Bp::new(6500.0, 1.2, sr), // detector slightly narrower
            env_band: 0.0,
            env_full: 0.0,
            env_ref: 0.0,
            ref_att: t(300.0),
            ref_rel: t(400.0),
            g: 1.0,
            att: t(1.0),
            rel: t(60.0),
            env_c: t(5.0),
            max_red_db: 6.0,
            rel_thresh_db: 6.0,
            amount: 0.5,
            abs_thresh_db: -40.0,
            last_gr_db: 0.0,
        }
    }

    /// Tell the de-esser what 0 dBFS is in the buffer's scale (1.0 public, 32768 internal).
    pub fn set_full_scale(&mut self, full_scale: f32) {
        self.abs_thresh_db = -40.0 + 20.0 * full_scale.max(1e-6).log10();
    }

    /// 0 = off, 1 = full (max 8 dB reduction).
    pub fn set_amount(&mut self, a: f32) {
        self.amount = a.clamp(0.0, 1.0);
    }

    /// Deepest reduction in the last block (dB, <= 0) for meters/telemetry.
    pub fn last_reduction_db(&self) -> f32 {
        self.last_gr_db
    }

    pub fn reset(&mut self) {
        self.bp.z1 = 0.0;
        self.bp.z2 = 0.0;
        self.det.z1 = 0.0;
        self.det.z2 = 0.0;
        self.env_band = 0.0;
        self.env_full = 0.0;
        self.env_ref = 0.0;
        self.g = 1.0;
    }

    /// In-place, any block size. Default scale [-1, 1]; see `set_full_scale`.
    pub fn process(&mut self, buf: &mut [f32]) {
        let mut deepest = 0.0f32;
        if self.amount <= 0.0 {
            self.last_gr_db = 0.0;
            return;
        }
        let max_red = self.max_red_db * self.amount;
        for s in buf.iter_mut() {
            let x = *s;
            let band = self.bp.run(x);
            let d = self.det.run(x);
            // RMS-ish envelopes (power)
            self.env_band = self.env_c * self.env_band + (1.0 - self.env_c) * d * d;
            self.env_full = self.env_c * self.env_full + (1.0 - self.env_c) * x * x;
            // slow "voice level" reference: rises in 20 ms, falls in 400 ms
            // reference = slow average of the SAME band (attack 300 ms, release 400 ms) mixed
            // with the voice level: sibilant bursts stick out above it, steady brightness doesn't.
            let rc = if self.env_band > self.env_ref {
                self.ref_att
            } else {
                self.ref_rel
            };
            self.env_ref = rc * self.env_ref + (1.0 - rc) * self.env_band;
            let band_db = 10.0 * (self.env_band + 1e-12).log10();
            let full_db = 10.0 * (self.env_ref.max(self.env_full * 0.1) + 1e-12).log10();
            // only act on loud sibilants: band exceeds the recent voice level by more than the
            // threshold AND is above -40 dBFS
            let over = (band_db - full_db - self.rel_thresh_db).max(0.0);
            let target_red = if band_db > self.abs_thresh_db {
                (over * 1.5).min(max_red)
            } else {
                0.0
            };
            let target_g = 10f32.powf(-target_red / 20.0);
            let c = if target_g < self.g {
                self.att
            } else {
                self.rel
            };
            self.g = c * self.g + (1.0 - c) * target_g;
            *s = x - (1.0 - self.g) * band;
            deepest = deepest.min(20.0 * self.g.max(1e-6).log10());
        }
        self.last_gr_db = deepest;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(f: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * std::f32::consts::PI * f * i as f32 / 48_000.0).sin())
            .collect()
    }
    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn transparent_on_voice_band() {
        let mut d = DeEsser::new(48_000.0);
        let x = tone(300.0, 0.3, 48_000);
        let mut y = x.clone();
        d.process(&mut y);
        let err: f32 = x
            .iter()
            .zip(&y)
            .skip(4800)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(err < 0.01, "voice band changed by {err}");
    }

    #[test]
    fn reduces_sibilant_bursts_not_steady_brightness() {
        // voice-like 300 Hz bed + 6.5 kHz bursts (80 ms "s" every 400 ms)
        let n = 48_000 * 2;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let s_on = (t % 0.4) < 0.08;
                0.1 * (2.0 * std::f32::consts::PI * 300.0 * t).sin()
                    + if s_on {
                        0.5 * (2.0 * std::f32::consts::PI * 6500.0 * t).sin()
                    } else {
                        0.0
                    }
            })
            .collect();
        let mut d = DeEsser::new(48_000.0);
        d.set_amount(1.0);
        let mut y = x.clone();
        d.process(&mut y);
        // compare a burst well after start (t = 1.2..1.28 s)
        let (a, b) = (57_600 + 960, 57_600 + 3_840);
        let red = 20.0 * (rms(&y[a..b]) / rms(&x[a..b])).log10();
        assert!(red < -1.0, "burst reduction only {red:.1} dB");
        // steady bright tone (no bursts) is left alone
        let steady = tone(6500.0, 0.2, 48_000);
        let mut d2 = DeEsser::new(48_000.0);
        let mut y2 = steady.clone();
        d2.process(&mut y2);
        let red2 = 20.0 * (rms(&y2[24_000..]) / rms(&steady[24_000..])).log10();
        assert!(red2 > -1.0, "steady brightness reduced {red2:.1} dB");
    }

    #[test]
    fn quiet_sibilant_untouched() {
        let mut d = DeEsser::new(48_000.0);
        let x = tone(6500.0, 0.003, 48_000); // -50 dBFS
        let mut y = x.clone();
        d.process(&mut y);
        let red = 20.0 * (rms(&y[9600..]) / rms(&x[9600..])).log10();
        assert!(red > -0.5, "quiet band reduced {red:.1} dB");
    }

    #[test]
    fn split_band_is_exact_when_off() {
        let mut d = DeEsser::new(48_000.0);
        d.set_amount(0.0);
        let x = tone(6500.0, 0.3, 4800);
        let mut y = x.clone();
        d.process(&mut y);
        assert_eq!(x, y);
    }
}
