//! Voice Match: adaptive tonal correction toward a broadcast-voice target.
//!
//! Why: cheap/laptop mics and untreated rooms give a boomy low end, a boxy 250-500 Hz
//! region and missing presence/air above 4 kHz ("sounds like a bad mic in a bad room").
//! Fixed presets cannot fix every mic. Voice Match measures the long-term spectrum of the
//! user's VOICE (only frames with VAD > 0.6) and applies a gentle 8-band correction toward
//! a target curve (LTASS-based + light presence), capped and slowly adapting.
//!
//! - Measurement uses the stage INPUT (pre-correction) -> no feedback loop.
//! - Corrections: +/-6 dB max, highs (>= 6 kHz) max +4 dB (avoid hiss), moves at most
//!   0.5 dB per update (one update per 0.5 s of voiced audio).
//! - Learned gains can be saved per microphone and restored (`learned_gains`/`set_learned_gains`).
//! - Zero allocation after `new()`. ~16 biquads/sample + one 960-pt FFT per voiced frame pair.

#![allow(clippy::needless_range_loop)] // index loops mirror the DSP math (two buffers per index)

use realfft::num_complex::Complex32;
use realfft::{RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const VM_BANDS: usize = 8;
const N: usize = 960;
const NB: usize = N / 2 + 1;
/// Band edges (Hz) used for measurement; band 8 is the 1-2 kHz reference.
pub const EDGES: [(f32, f32); VM_BANDS] = [
    (80.0, 150.0),
    (150.0, 250.0),
    (250.0, 500.0),
    (500.0, 1000.0),
    (2000.0, 4000.0),
    (4000.0, 6000.0),
    (6000.0, 9000.0),
    (9000.0, 14000.0),
];
pub const REF: (f32, f32) = (1000.0, 2000.0);
/// Target: per-Hz power density relative to 1-2 kHz (dB). LTASS (normal effort) with
/// -2 dB less boom and +1..+3 dB presence/air ("close-mic broadcast" voice).
pub const TARGET_DB: [f32; VM_BANDS] = [9.7, 14.7, 12.1, 6.9, -5.8, -8.8, -12.8, -17.8];
/// Filter centre frequencies for the correction EQ (peaking, last = high shelf).
const CENTERS: [f32; VM_BANDS] = [110.0, 195.0, 355.0, 710.0, 2800.0, 4900.0, 7300.0, 11000.0];
const QS: [f32; VM_BANDS] = [1.0, 1.2, 1.2, 1.0, 1.0, 1.2, 1.2, 0.7];

#[derive(Clone, Copy)]
struct Bq {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}
impl Bq {
    const ID: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
        z1: 0.0,
        z2: 0.0,
    };
    fn peaking(&mut self, f: f32, g_db: f32, q: f32) {
        let a = 10f32.powf(g_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * f / 48_000.0;
        let al = w.sin() / (2.0 * q);
        let c = w.cos();
        let a0 = 1.0 + al / a;
        self.b0 = (1.0 + al * a) / a0;
        self.b1 = -2.0 * c / a0;
        self.b2 = (1.0 - al * a) / a0;
        self.a1 = -2.0 * c / a0;
        self.a2 = (1.0 - al / a) / a0;
    }
    fn high_shelf(&mut self, f: f32, g_db: f32) {
        let a = 10f32.powf(g_db / 40.0);
        let w = 2.0 * std::f32::consts::PI * f / 48_000.0;
        let c = w.cos();
        let s = w.sin();
        let al = s / 2.0 * (2.0f32).sqrt(); // S = 1
        let sa = 2.0 * a.sqrt() * al;
        let a0 = (a + 1.0) - (a - 1.0) * c + sa;
        self.b0 = a * ((a + 1.0) + (a - 1.0) * c + sa) / a0;
        self.b1 = -2.0 * a * ((a - 1.0) + (a + 1.0) * c) / a0;
        self.b2 = a * ((a + 1.0) + (a - 1.0) * c - sa) / a0;
        self.a1 = 2.0 * ((a - 1.0) - (a + 1.0) * c) / a0;
        self.a2 = ((a + 1.0) - (a - 1.0) * c - sa) / a0;
    }
    #[inline(always)]
    fn run(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

pub struct VoiceMatch {
    fft: Arc<dyn RealToComplex<f32>>,
    scratch: Vec<Complex32>,
    win: [f32; N],
    time: [f32; N],
    spec: [Complex32; NB],
    hist: [f32; 480],
    band_pow: [f64; VM_BANDS],
    ref_pow: f64,
    voiced_frames: u32,
    frames_since_update: u32,
    gains: [f32; VM_BANDS],
    filt: [Bq; VM_BANDS],
    amount: f32,
    tilt_db: f32,
}

impl VoiceMatch {
    pub fn new() -> Self {
        let mut p = RealFftPlanner::<f32>::new();
        let fft = p.plan_fft_forward(N);
        let scratch = fft.make_scratch_vec();
        let mut win = [0.0; N];
        for (i, w) in win.iter_mut().enumerate() {
            *w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos();
        }
        Self {
            fft,
            scratch,
            win,
            time: [0.0; N],
            spec: [Complex32::new(0.0, 0.0); NB],
            hist: [0.0; 480],
            band_pow: [0.0; VM_BANDS],
            ref_pow: 0.0,
            voiced_frames: 0,
            frames_since_update: 0,
            gains: [0.0; VM_BANDS],
            filt: [Bq::ID; VM_BANDS],
            amount: 1.0,
            tilt_db: 0.0,
        }
    }

    /// 0.0 = off, 1.0 = full correction toward target.
    pub fn set_amount(&mut self, a: f32) {
        self.amount = a.clamp(0.0, 1.0);
        self.apply_filters();
    }

    /// Personal taste on top of the target: -1 = warmer (more body, softer top),
    /// +1 = brighter (more presence/air). Shifts the target up to +/-3 dB, tilted around 1 kHz.
    pub fn set_tilt(&mut self, t: f32) {
        self.tilt_db = 3.0 * t.clamp(-1.0, 1.0);
    }
    const TILT_SHAPE: [f32; VM_BANDS] = [-1.0, -0.8, -0.5, -0.2, 0.3, 0.6, 0.8, 1.0];

    pub fn learned_gains(&self) -> [f32; VM_BANDS] {
        self.gains
    }

    /// Restore gains saved for this microphone (clamped to the same limits).
    pub fn set_learned_gains(&mut self, g: [f32; VM_BANDS]) {
        for (k, v) in g.iter().enumerate() {
            self.gains[k] = Self::clamp_band(k, if v.is_finite() { *v } else { 0.0 });
        }
        self.apply_filters();
    }

    /// True after ~10 s of voiced audio (UI can show "Voice Match: learned").
    pub fn is_converged(&self) -> bool {
        self.voiced_frames >= 1000
    }

    pub fn reset_learning(&mut self) {
        self.band_pow = [0.0; VM_BANDS];
        self.ref_pow = 0.0;
        self.voiced_frames = 0;
        self.gains = [0.0; VM_BANDS];
        self.apply_filters();
    }

    /// Asymmetric limits: cutting is safe (up to -6 dB everywhere); boosting is limited
    /// so we never pump rumble under a light voice, never make the voice nasal, and never
    /// push hiss/sibilance: low +2, low-mid +3, presence +4, top +3.
    pub const BOOST_MAX: [f32; VM_BANDS] = [2.0, 3.0, 3.0, 2.0, 2.0, 2.5, 2.0, 2.0];
    /// v0.13: the body of the voice (80-800 Hz) may only be trimmed a little. Deep cuts
    /// there made voices thin and hollow ("in a bucket"); real podcast voices are full.
    pub const CUT_MAX: [f32; VM_BANDS] = [-3.0, -2.0, -3.0, -3.0, -4.0, -6.0, -6.0, -6.0];
    /// v0.13: aim a bit fuller/rounder than flat LTASS (broadcast "body"), in dB.
    pub const BODY_DB: [f32; VM_BANDS] = [1.0, 1.5, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0];
    fn clamp_band(k: usize, v: f32) -> f32 {
        v.clamp(Self::CUT_MAX[k], Self::BOOST_MAX[k])
    }

    fn apply_filters(&mut self) {
        for k in 0..VM_BANDS {
            let g = self.gains[k] * self.amount;
            if k == VM_BANDS - 1 {
                self.filt[k].high_shelf(CENTERS[k], g);
            } else {
                self.filt[k].peaking(CENTERS[k], g, QS[k]);
            }
        }
    }

    fn measure(&mut self, cur: &[f32]) {
        for i in 0..480 {
            self.time[i] = self.hist[i] * self.win[i];
            self.time[480 + i] = cur[i] * self.win[480 + i];
        }
        if self
            .fft
            .process_with_scratch(&mut self.time, &mut self.spec, &mut self.scratch)
            .is_err()
        {
            return;
        }
        let hz_per_bin = 48_000.0 / N as f32;
        // EMA over voiced frames, time constant ~ 8 s (800 frames)
        let a = 1.0 / 800.0f64;
        for k in 0..VM_BANDS {
            let (lo, hi) = EDGES[k];
            let (b0, b1) = (
                (lo / hz_per_bin) as usize,
                ((hi / hz_per_bin) as usize).min(NB - 1),
            );
            let mut s = 0.0f64;
            for b in b0..b1 {
                s += self.spec[b].norm_sqr() as f64;
            }
            let mean = s / (b1 - b0).max(1) as f64;
            self.band_pow[k] = if self.voiced_frames == 0 {
                mean
            } else {
                (1.0 - a) * self.band_pow[k] + a * mean
            };
        }
        let (b0, b1) = ((REF.0 / hz_per_bin) as usize, (REF.1 / hz_per_bin) as usize);
        let mut s = 0.0f64;
        for b in b0..b1 {
            s += self.spec[b].norm_sqr() as f64;
        }
        let mean = s / (b1 - b0) as f64;
        self.ref_pow = if self.voiced_frames == 0 {
            mean
        } else {
            (1.0 - a) * self.ref_pow + a * mean
        };
    }

    fn update_gains(&mut self) {
        if self.ref_pow <= 1e-9 {
            return;
        }
        for k in 0..VM_BANDS {
            let measured = 10.0 * (self.band_pow[k] / self.ref_pow).max(1e-12).log10() as f32;
            let want = Self::clamp_band(
                k,
                TARGET_DB[k] + Self::BODY_DB[k] + Self::TILT_SHAPE[k] * self.tilt_db - measured,
            );
            // smooth across neighbours is implicit via wide Q; limit slew to 0.5 dB/update
            let d = (want - self.gains[k]).clamp(-0.5, 0.5);
            self.gains[k] = Self::clamp_band(k, self.gains[k] + d);
        }
        self.apply_filters();
    }

    /// In-place, 480 samples, any scale. `vad` = RNNoise VAD for this frame.
    pub fn process(&mut self, buf: &mut [f32], vad: f32) {
        if vad > 0.6 {
            self.measure(buf);
            self.voiced_frames = self.voiced_frames.saturating_add(1);
            self.frames_since_update += 1;
            // first update after 1 s of voice, then every 0.5 s of voice
            if (self.voiced_frames >= 100) && self.frames_since_update >= 50 {
                self.frames_since_update = 0;
                self.update_gains();
            }
        }
        self.hist.copy_from_slice(buf);
        if self.amount <= 0.0 {
            return;
        }
        for s in buf.iter_mut() {
            let mut y = *s;
            for f in self.filt.iter_mut() {
                y = f.run(y);
            }
            *s = y;
        }
    }
}

impl Default for VoiceMatch {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Noise whose long-term spectrum equals TARGET_DB + `dev_db` (per band), built in the
    /// frequency domain, so the expected correction is exactly -dev_db (within limits).
    fn shaped_voice(secs: usize, dev_db: [f32; VM_BANDS]) -> Vec<f32> {
        let n = 48_000 * secs;
        let mut p = RealFftPlanner::<f32>::new();
        let f = p.plan_fft_forward(n);
        let i = p.plan_fft_inverse(n);
        let mut s = 12345u32;
        let mut x: Vec<f32> = (0..n)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                (s >> 8) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        let mut sp = f.make_output_vec();
        f.process(&mut x, &mut sp).unwrap();
        let hz = 48_000.0 / n as f32;
        for (b, c) in sp.iter_mut().enumerate() {
            let fr = b as f32 * hz;
            let mut db = -60.0;
            if (REF.0..REF.1).contains(&fr) {
                db = 0.0;
            }
            for k in 0..VM_BANDS {
                if (EDGES[k].0..EDGES[k].1).contains(&fr) {
                    db = TARGET_DB[k] + dev_db[k];
                }
            }
            if !(1000.0..2000.0).contains(&fr) && db == -60.0 && !(14000.0..20000.0).contains(&fr) {
                db = -10.0; // gaps between bands (e.g. 1-2k is REF, 14k+ silent)
            }
            *c *= 10f32.powf(db / 20.0);
        }
        sp[0].im = 0.0;
        let last = sp.len() - 1;
        sp[last].im = 0.0;
        i.process(&mut sp, &mut x).unwrap();
        let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        x.iter().map(|v| v / peak * 8000.0).collect()
    }

    #[test]
    fn dark_voice_gets_brighter_and_limits_hold() {
        let mut vm = VoiceMatch::new();
        // "bad mic": +8 dB boom at 80-150 Hz, +4 dB box at 250-500 Hz, -8 dB above 4 kHz
        let dev = [8.0, 0.0, 4.0, 0.0, 0.0, -8.0, -8.0, -8.0];
        let mut x = shaped_voice(30, dev);
        for c in x.chunks_mut(480) {
            vm.process(c, 0.9);
        }
        let g = vm.learned_gains();
        assert!(g[0] <= -2.5, "boom should be cut (cap -3), got {:?}", g);
        assert!(
            g[2] <= -2.0,
            "box should be cut (cap -3, target +1 body), got {:?}",
            g
        );
        assert!(
            g[5] >= 2.4,
            "presence should be boosted (cap 2.5), got {:?}",
            g
        );
        assert!(g[3].abs() < 2.0, "mids untouched, got {:?}", g);
        for (k, v) in g.iter().enumerate() {
            assert!(*v <= VoiceMatch::BOOST_MAX[k] && *v >= VoiceMatch::CUT_MAX[k]);
        }
    }

    #[test]
    fn body_is_never_thinned_much() {
        // a voice with far too much low end must still keep its body: cuts in 80-800 Hz
        // are limited (v0.13 "bucket/thin" fix)
        let mut vm = VoiceMatch::new();
        let mut x = shaped_voice(30, [12.0, 12.0, 12.0, 12.0, 0.0, 0.0, 0.0, 0.0]);
        for c in x.chunks_mut(480) {
            vm.process(c, 0.9);
        }
        let g = vm.learned_gains();
        for k in 0..4 {
            assert!(
                g[k] >= VoiceMatch::CUT_MAX[k] - 1e-6 && g[k] >= -3.0,
                "band {k}: {:?}",
                g
            );
        }
    }

    #[test]
    fn no_learning_without_voice() {
        let mut vm = VoiceMatch::new();
        let mut x = shaped_voice(5, [8.0, 0.0, 4.0, 0.0, 0.0, -8.0, -8.0, -8.0]);
        for c in x.chunks_mut(480) {
            vm.process(c, 0.1);
        }
        assert_eq!(vm.learned_gains(), [0.0; VM_BANDS]);
    }

    #[test]
    fn restore_learned_gains_is_clamped() {
        let mut vm = VoiceMatch::new();
        vm.set_learned_gains([20.0, -20.0, 0.0, 0.0, 0.0, 0.0, 9.0, f32::NAN]);
        let g = vm.learned_gains();
        assert_eq!(g[0], 2.0);
        assert_eq!(g[1], -2.0); // body band: shallow cut only (v0.13)
        assert_eq!(g[6], 2.0);
        assert_eq!(g[7], 0.0);
    }

    #[test]
    fn tilt_moves_target() {
        let dev = [0.0; VM_BANDS];
        let mut warm = VoiceMatch::new();
        warm.set_tilt(-1.0);
        let mut bright = VoiceMatch::new();
        bright.set_tilt(1.0);
        let x = shaped_voice(20, dev);
        let (mut a, mut b) = (x.clone(), x);
        for c in a.chunks_mut(480) {
            warm.process(c, 0.9);
        }
        for c in b.chunks_mut(480) {
            bright.process(c, 0.9);
        }
        let (gw, gb) = (warm.learned_gains(), bright.learned_gains());
        assert!(
            gb[5] > gw[5] + 2.0,
            "bright should add presence: {gw:?} vs {gb:?}"
        );
        assert!(
            gw[1] > gb[1] + 1.0,
            "warm should add body: {gw:?} vs {gb:?}"
        );
    }
}
