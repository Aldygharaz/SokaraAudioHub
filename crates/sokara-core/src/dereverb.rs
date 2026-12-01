//! Room Reduction (late-reverb suppression), single channel, real-time.
//!
//! Why: RNNoise removes noise, not room echo. In a small untreated room the voice tail
//! keeps ringing between words; the compressor + leveler then LIFT that tail, so the
//! voice sounds "far away / in a bad room".
//!
//! Method (Lebart / Habets statistical model): the late-reverb power in each STFT bin is
//! predicted from the signal power `Nd` frames ago, decayed by the room's RT60:
//!     P_late(t,k) = exp(-2*delta*Td) * P(t - Nd, k),   delta = 3 ln10 / RT60
//! Spectral gain:  G = max(1 - beta * P_late / P, Gmin)   (power domain, then sqrt)
//! Gains are smoothed over time to avoid "musical noise".
//!
//! STFT: 960-pt sqrt-Hann, hop 480 (= one pipeline frame), perfect reconstruction.
//! Latency: +480 samples (10 ms). `amount = 0` gives a pure 480-sample delay (bit-transparent
//! apart from float rounding), so A/B and bypass stay time-aligned.
//! Zero allocation after `new()`.

#![allow(clippy::needless_range_loop)] // index loops mirror the DSP math (two buffers per index)

use realfft::num_complex::Complex32;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

pub const DR_N: usize = 960;
pub const DR_HOP: usize = 480;
const NB: usize = DR_N / 2 + 1;
const HIST: usize = 8; // frames of PSD history (>= Nd)

pub struct DeReverb {
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    win: [f32; DR_N],
    in_prev: [f32; DR_HOP],
    ola: [f32; DR_HOP],
    time: [f32; DR_N],
    spec: [Complex32; NB],
    scratch_f: Vec<Complex32>,
    scratch_i: Vec<Complex32>,
    psd_hist: [[f32; NB]; HIST],
    hist_idx: usize,
    frames_seen: usize,
    gain_prev: [f32; NB],
    gain_raw: [f32; NB],
    speech: f32,
    // settings
    amount: f32,
    rt60_s: f32,
    nd: usize,
    decay: f32,
    gmin_pow: f32,
}

impl DeReverb {
    pub fn new() -> Self {
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(DR_N);
        let inv = planner.plan_fft_inverse(DR_N);
        let scratch_f = fwd.make_scratch_vec();
        let scratch_i = inv.make_scratch_vec();
        let mut win = [0.0f32; DR_N];
        for (i, w) in win.iter_mut().enumerate() {
            // periodic Hann, sqrt -> analysis*synthesis = Hann, 50% overlap sums to 1
            let h = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / DR_N as f32).cos();
            *w = h.sqrt();
        }
        let mut s = Self {
            fwd,
            inv,
            win,
            in_prev: [0.0; DR_HOP],
            ola: [0.0; DR_HOP],
            time: [0.0; DR_N],
            spec: [Complex32::new(0.0, 0.0); NB],
            scratch_f,
            scratch_i,
            psd_hist: [[0.0; NB]; HIST],
            hist_idx: 0,
            frames_seen: 0,
            gain_prev: [1.0; NB],
            gain_raw: [1.0; NB],
            speech: 0.0,
            amount: 0.0,
            rt60_s: 0.45,
            nd: 5,
            decay: 0.0,
            gmin_pow: 0.0,
        };
        s.set_amount(0.0);
        s
    }

    /// 0.0 = off (pure delay), 1.0 = strong. Typical 0.5..0.7.
    pub fn set_amount(&mut self, amount: f32) {
        self.amount = amount.clamp(0.0, 1.0);
        // floor: -6 dB at amount 0.3 .. -14 dB at amount 1.0
        let gmin_db = -4.0 - 10.0 * self.amount;
        self.gmin_pow = 10f32.powf(gmin_db / 10.0);
        self.recompute();
    }

    /// Speech probability for the current frame (RNNoise VAD, 0..1). While someone is
    /// talking the room tail is masked by the voice, so suppression is limited to about
    /// -3 dB; the full floor is only used in the gaps between words, where the echo is
    /// actually audible. This keeps natural syllable decays intact (no "bucket" sound).
    pub fn set_speech_prob(&mut self, vad: f32) {
        let v = vad.clamp(0.0, 1.0);
        // fast rise (speech starts), slower fall (keep protecting the end of words ~60 ms)
        self.speech = if v > self.speech {
            0.5 * self.speech + 0.5 * v
        } else {
            0.85 * self.speech + 0.15 * v
        };
    }

    /// Assumed room decay time in seconds (0.2 .. 1.0). Default 0.45 s (typical bedroom/office).
    pub fn set_rt60(&mut self, rt60_s: f32) {
        self.rt60_s = rt60_s.clamp(0.2, 1.0);
        self.recompute();
    }

    fn recompute(&mut self) {
        // Td = 50 ms -> 5 hops of 10 ms
        self.nd = 5;
        let delta = 3.0 * std::f32::consts::LN_10 / self.rt60_s;
        let td = (self.nd * DR_HOP) as f32 / 48_000.0;
        self.decay = (-2.0 * delta * td).exp();
    }

    pub const fn latency_samples() -> usize {
        DR_HOP
    }

    pub fn reset(&mut self) {
        self.in_prev.fill(0.0);
        self.ola.fill(0.0);
        for h in self.psd_hist.iter_mut() {
            h.fill(0.0);
        }
        self.gain_prev.fill(1.0);
        self.gain_raw.fill(1.0);
        self.speech = 0.0;
        self.frames_seen = 0;
        self.hist_idx = 0;
    }

    /// In-place, exactly 480 samples, any scale. Output is delayed by 480 samples.
    pub fn process(&mut self, buf: &mut [f32]) {
        debug_assert_eq!(buf.len(), DR_HOP);
        // assemble windowed frame [prev | cur]
        for i in 0..DR_HOP {
            self.time[i] = self.in_prev[i] * self.win[i];
            self.time[DR_HOP + i] = buf[i] * self.win[DR_HOP + i];
        }
        self.in_prev.copy_from_slice(buf);

        if self
            .fwd
            .process_with_scratch(&mut self.time, &mut self.spec, &mut self.scratch_f)
            .is_err()
        {
            return;
        }

        if self.amount > 0.0 {
            let beta = 0.4 + 0.8 * self.amount; // 0.4 .. 1.2 (gentler than v0.11)
                                                // floor: full depth in gaps, about -3 dB while talking
            let floor_speech = 10f32.powf(-3.0 / 10.0);
            let floor = self.gmin_pow + (floor_speech - self.gmin_pow) * self.speech;
            let cur = self.hist_idx;
            let past = (cur + HIST - self.nd) % HIST;
            let have_past = self.frames_seen >= self.nd;
            let prev_idx = (cur + HIST - 1) % HIST;
            for k in 0..NB {
                let p = self.spec[k].norm_sqr();
                let ps = 0.6 * self.psd_hist[prev_idx][k] + 0.4 * p;
                self.psd_hist[cur][k] = ps;
                let mut g = 1.0;
                if have_past {
                    let late = self.decay * self.psd_hist[past][k];
                    g = (1.0 - beta * late / (ps + 1e-9)).max(floor).sqrt();
                }
                self.gain_raw[k] = g;
            }
            // smooth gains across frequency (1/4, 1/2, 1/4) -> no isolated "musical" bins
            for k in 0..NB {
                let l = self.gain_raw[k.saturating_sub(1)];
                let r = self.gain_raw[(k + 1).min(NB - 1)];
                let g = 0.25 * l + 0.5 * self.gain_raw[k] + 0.25 * r;
                // temporal smoothing: suppression engages over ~3 frames, releases over ~2
                let g_s = if g < self.gain_prev[k] {
                    0.7 * self.gain_prev[k] + 0.3 * g
                } else {
                    0.4 * self.gain_prev[k] + 0.6 * g
                };
                self.gain_prev[k] = g_s;
                self.spec[k] *= g_s;
            }
            self.hist_idx = (cur + 1) % HIST;
            self.frames_seen = self.frames_seen.saturating_add(1);
        }
        // DC and Nyquist bins must be real for the inverse FFT
        self.spec[0].im = 0.0;
        self.spec[NB - 1].im = 0.0;

        if self
            .inv
            .process_with_scratch(&mut self.spec, &mut self.time, &mut self.scratch_i)
            .is_err()
        {
            return;
        }
        let norm = 1.0 / DR_N as f32;
        for i in 0..DR_HOP {
            let first = self.time[i] * self.win[i] * norm;
            buf[i] = self.ola[i] + first;
            self.ola[i] = self.time[DR_HOP + i] * self.win[DR_HOP + i] * norm;
        }
    }
}

impl Default for DeReverb {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amount_zero_is_pure_delay() {
        let mut d = DeReverb::new();
        let x: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 * 0.37).sin() * 1000.0)
            .collect();
        let mut y = x.clone();
        for c in y.chunks_mut(DR_HOP) {
            d.process(c);
        }
        let lat = DeReverb::latency_samples();
        let mut err = 0.0f32;
        for i in 2000..x.len() - lat {
            err = err.max((y[i + lat] - x[i]).abs());
        }
        assert!(err < 0.05, "max error {err}");
    }

    #[test]
    fn reduces_reverb_tail_after_word() {
        // burst of noise (a "word") followed by an exponentially decaying tail (room)
        let mut seed = 7u32;
        let mut rnd = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) as f32 / 16_777_216.0 - 0.5
        };
        let sr = 48_000.0;
        let n = 48_000;
        let mut x = vec![0.0f32; n];
        for (i, v) in x.iter_mut().enumerate() {
            let t = i as f32 / sr;
            let env = if t < 0.3 {
                1.0
            } else {
                (-3.0 * std::f32::consts::LN_10 * (t - 0.3) / 0.45).exp()
            };
            *v = rnd() * 2000.0 * env;
        }
        let tail_energy = |y: &[f32], off: usize| -> f32 {
            y[off + 19_200..off + 28_800].iter().map(|v| v * v).sum()
        }; // 0.4-0.6 s
        let mut dry = x.clone();
        let mut d0 = DeReverb::new();
        for c in dry.chunks_mut(DR_HOP) {
            d0.process(c);
        }
        let mut wet = x.clone();
        let mut d1 = DeReverb::new();
        d1.set_amount(0.7);
        for c in wet.chunks_mut(DR_HOP) {
            d1.process(c);
        }
        let red_db = 10.0 * (tail_energy(&wet, 0) / tail_energy(&dry, 0)).log10();
        assert!(red_db < -4.0, "tail only reduced by {red_db:.1} dB");
    }

    /// v0.13: while someone is talking, suppression must stay shallow (no "bucket" sound).
    #[test]
    fn speech_frames_are_barely_touched() {
        let mut d = DeReverb::new();
        d.set_amount(1.0);
        // steady voiced-like signal: harmonic stack with slow AM (looks like a long vowel)
        let x: Vec<f32> = (0..48_000 * 2)
            .map(|i| {
                let t = i as f32 / 48_000.0;
                let am = 0.6 + 0.4 * (2.0 * std::f32::consts::PI * 3.0 * t).sin();
                (1..12)
                    .map(|h| (2.0 * std::f32::consts::PI * 150.0 * h as f32 * t).sin() / h as f32)
                    .sum::<f32>()
                    * 3000.0
                    * am
            })
            .collect();
        let mut y = x.clone();
        for c in y.chunks_mut(480) {
            d.set_speech_prob(1.0);
            d.process(c);
        }
        let lat = DeReverb::latency_samples();
        let e_in: f64 = x[48_000..x.len() - lat]
            .iter()
            .map(|v| (*v as f64).powi(2))
            .sum();
        let e_out: f64 = y[48_000 + lat..].iter().map(|v| (*v as f64).powi(2)).sum();
        let db = 10.0 * (e_out / e_in).log10();
        assert!(db > -2.0, "speech lost {db:.2} dB (should be ~0)");
    }
}
