//! v0.7 regression tests: the Listen (monitor) path and the capture path must not add
//! crackle. Metric: THD+N of a 997 Hz sine after the path, FFT based (8192-pt Blackman,
//! signal = peak +/- 8 bins). Clean resampling measures about -75 dB; the old monitor
//! logic measured -3 to -28 dB; the old capture read measured about -31 to -34 dB.

use realfft::RealFftPlanner;
use sokara_audio::pull::{pop_aligned, push_all_or_nothing, PullResampler};
use sokara_core::SmartChannelSelector;

fn worst_thdn_db(x: &[f32]) -> f32 {
    const N: usize = 8192;
    let mut planner = RealFftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(N);
    let mut input = fft.make_input_vec();
    let mut spec = fft.make_output_vec();
    let mut worst = -200.0f32;
    let mut k = 0;
    while k + N <= x.len() {
        for i in 0..N {
            let w = 0.42 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos()
                + 0.08 * (4.0 * std::f32::consts::PI * i as f32 / N as f32).cos();
            input[i] = x[k + i] * w;
        }
        fft.process(&mut input, &mut spec).unwrap();
        let p: Vec<f32> = spec.iter().map(|c| c.norm_sqr()).collect();
        let (imax, _) = p
            .iter()
            .enumerate()
            .fold((0, 0.0f32), |a, (i, &v)| if v > a.1 { (i, v) } else { a });
        let sig: f32 = p[imax.saturating_sub(8)..(imax + 9).min(p.len())]
            .iter()
            .sum();
        let tot: f32 = p.iter().sum();
        worst = worst.max(10.0 * ((tot - sig).max(1e-20) / sig).log10());
        k += N;
    }
    worst
}

fn sine(i: u64, sr: f64) -> f32 {
    (0.3 * (2.0 * std::f64::consts::PI * 997.0 * i as f64 / sr).sin()) as f32
}

fn run_monitor(dev_rate: u32, period: usize, ppm: f64) -> (f32, u64) {
    let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(16384);
    let mut pr = PullResampler::new(dev_rate).unwrap();
    let prime = (period as u64 * 48_000).div_ceil(dev_rate as u64) as usize + 960;
    for _ in 0..prime {
        let _ = prod.push(0.0);
    }
    let mut out = Vec::new();
    let mut buf = vec![0.0f32; period];
    let (mut gi, mut tp, mut tc) = (0u64, 0.0f64, 0.0f64);
    while tc < 12.0 {
        while tp <= tc {
            for _ in 0..480 {
                let _ = prod.push(sine(gi, 48_000.0));
                gi += 1;
            }
            tp += 0.01;
        }
        pr.fill(&mut cons, &mut buf);
        out.extend_from_slice(&buf);
        tc += period as f64 / (dev_rate as f64 * (1.0 + ppm * 1e-6));
    }
    let s = dev_rate as usize;
    (worst_thdn_db(&out[s * 4..s * 11]), pr.underrun_samples)
}

#[test]
fn listen_path_is_clean_for_common_devices() {
    for (rate, period, ppm) in [
        (48_000, 480, 0.0),
        (48_000, 448, 0.0),
        (48_000, 1056, -40.0),
        (44_100, 441, 0.0),
        (44_100, 448, 20.0),
        (96_000, 960, 10.0),
    ] {
        let (thdn, under) = run_monitor(rate, period, ppm);
        assert!(
            thdn < -55.0,
            "monitor {rate} Hz / {period}: THD+N {thdn:.1} dB"
        );
        assert_eq!(under, 0, "monitor {rate} Hz / {period}: underruns");
    }
}

#[test]
fn capture_read_never_splits_a_frame() {
    let ch = 2;
    let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(16384);
    let mut sel = SmartChannelSelector::new();
    let (mut raw, mut mono, mut out) = (
        Vec::with_capacity(4096),
        Vec::with_capacity(4096),
        Vec::new(),
    );
    let mut gi = 0u64;
    for _ in 0..1500 {
        let mut cb = Vec::with_capacity(960);
        for _ in 0..480 {
            let s = sine(gi, 48_000.0);
            gi += 1;
            cb.push(s);
            cb.push(0.0); // dead right channel (common on USB / laptop mics)
        }
        assert!(push_all_or_nothing(&mut prod, &cb));
        pop_aligned(&mut cons, ch, 2048, &mut raw);
        sel.downmix(&raw, ch, &mut mono);
        out.extend_from_slice(&mono);
    }
    assert_eq!(out.len(), 1500 * 480, "no sample may be lost");
    assert!(worst_thdn_db(&out[48_000 * 3..48_000 * 14]) < -55.0);
}

#[test]
fn capture_read_never_splits_4ch_and_6ch() {
    for ch in [4, 6] {
        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(32768);
        let mut sel = SmartChannelSelector::new();
        let (mut raw, mut mono, mut out) = (
            Vec::with_capacity(4096),
            Vec::with_capacity(4096),
            Vec::new(),
        );
        let mut gi = 0u64;
        for _ in 0..1500 {
            let mut cb = Vec::with_capacity(480 * ch);
            for _ in 0..480 {
                let s = sine(gi, 48_000.0);
                gi += 1;
                cb.push(s);
                cb.resize(cb.len() + (ch - 1), 0.0);
            }
            assert!(push_all_or_nothing(&mut prod, &cb));
            let max = 4096 - 4096 % ch;
            pop_aligned(&mut cons, ch, max, &mut raw);
            sel.downmix(&raw, ch, &mut mono);
            out.extend_from_slice(&mono);
        }
        assert_eq!(out.len(), 1500 * 480, "no sample may be lost for {ch}ch");
        assert!(
            worst_thdn_db(&out[48_000 * 3..48_000 * 14]) < -55.0,
            "THD+N failed for {ch}ch"
        );
    }
}
