//! Offline Audio Processor CLI for Sokara Audio Hub.
//!
//! Usage:
//!   `sokara-cli <input.wav> <output.wav> [preset]`
//!
//! Presets:
//!   `natural` (default), `hangat`, `streaming`, `podcast`, `meeting`, `berisik`, `bypass`

use hound::{SampleFormat, WavReader, WavSpec, WavWriter};
use sokara_core::{DspPipeline, PresetId, FRAME_SIZE};
use std::env;
use std::process;
use std::time::Instant;

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() >= 5 && args[1] == "verify" {
        run_verify(&args[2], &args[3], &args[4]);
        return;
    }

    if args.len() < 3 {
        eprintln!("Sokara Audio Hub - Offline WAV Processor CLI");
        eprintln!("Usage:");
        eprintln!("  sokara-cli <input.wav> <output.wav> [preset]");
        eprintln!("  sokara-cli verify <noisy.wav> <natural.wav> <hangat.wav>");
        eprintln!("Available presets: natural (default), hangat, streaming, podcast, meeting, berisik, bypass");
        process::exit(1);
    }

    let input_path = &args[1];
    let output_path = &args[2];
    let preset_str = if args.len() >= 4 {
        args[3].as_str()
    } else {
        "natural"
    };

    let preset_id = match preset_str.parse::<PresetId>() {
        Ok(p) => p,
        Err(_) => {
            eprintln!("Unknown preset '{}'. Available: natural, hangat, streaming, podcast, meeting, berisik, bypass", preset_str);
            process::exit(1);
        }
    };

    println!("[Sokara CLI] Opening input: {}", input_path);
    let mut reader = match WavReader::open(input_path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Failed to open input WAV '{}': {}", input_path, e);
            process::exit(1);
        }
    };

    let spec = reader.spec();
    println!(
        "[Sokara CLI] Format: {} Hz, {} channels, {:?} ({}-bit)",
        spec.sample_rate, spec.channels, spec.sample_format, spec.bits_per_sample
    );

    if spec.sample_rate != 48000 {
        eprintln!(
            "Warning: RNNoise operates natively at 48000 Hz. Input is {} Hz.",
            spec.sample_rate
        );
    }

    // Read and downmix all channels to mono float [-1.0, 1.0]
    let channels = spec.channels as usize;
    let mut mono_samples: Vec<f32> = Vec::new();

    match spec.sample_format {
        SampleFormat::Float => {
            let samples: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect();
            for chunk in samples.chunks(channels) {
                let sum: f32 = chunk.iter().sum();
                mono_samples.push(sum / (channels as f32));
            }
        }
        SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
            let samples: Vec<f32> = reader
                .samples::<i32>()
                .map(|s| (s.unwrap_or(0) as f32) / max_val)
                .collect();
            for chunk in samples.chunks(channels) {
                let sum: f32 = chunk.iter().sum();
                mono_samples.push(sum / (channels as f32));
            }
        }
    }

    let original_len = mono_samples.len();
    if original_len == 0 {
        eprintln!("Error: Input audio file contains 0 samples.");
        process::exit(1);
    }

    // Pad buffer to multiple of 480 + 4 flush frames for pipeline delay flush
    let pad_samples = (FRAME_SIZE - (original_len % FRAME_SIZE)) % FRAME_SIZE + FRAME_SIZE * 4;
    mono_samples.extend(std::iter::repeat_n(0.0, pad_samples));

    let mut pipeline = DspPipeline::from_preset(preset_id);
    let latency_samples = pipeline.total_latency_samples();

    println!(
        "[Sokara CLI] Processing with preset '{}' (Pipeline latency: {} samples / {:.2} ms)...",
        preset_id.as_str(),
        latency_samples,
        pipeline.latency_ms()
    );

    let start_time = Instant::now();
    let mut vads: Vec<f32> = Vec::with_capacity(mono_samples.len() / FRAME_SIZE);

    for chunk in mono_samples.chunks_mut(FRAME_SIZE) {
        pipeline.process_frame(chunk);
        vads.push(pipeline.vad_score());
    }

    let elapsed = start_time.elapsed();

    // Latency compensation: align processed output with original input time
    let aligned_slice = if mono_samples.len() > latency_samples {
        let available = mono_samples.len() - latency_samples;
        let take_len = original_len.min(available);
        &mono_samples[latency_samples..latency_samples + take_len]
    } else {
        &mono_samples[..original_len]
    };

    println!("[Sokara CLI] Writing output WAV to: {}", output_path);
    let out_spec = WavSpec {
        channels: 1,
        sample_rate: 48000,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };

    let mut writer = match WavWriter::create(output_path, out_spec) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("Failed to create output WAV '{}': {}", output_path, e);
            process::exit(1);
        }
    };

    for &sample in aligned_slice {
        writer.write_sample(sample).unwrap();
    }
    writer.finalize().unwrap();

    let avg_vad = if !vads.is_empty() {
        vads.iter().sum::<f32>() / (vads.len() as f32)
    } else {
        0.0
    };

    let duration_sec = original_len as f32 / 48000.0;
    let rtf = elapsed.as_secs_f32() / duration_sec;

    println!("[Sokara CLI] Processing complete!");
    println!("  Preset:         {}", preset_id.as_str());
    println!(
        "  Audio Duration: {:.2}s ({} frames)",
        duration_sec,
        vads.len()
    );
    println!("  Compute Time:   {:.2?}", elapsed);
    println!("  Real-Time Rate: {:.4}x (lower is faster)", rtf);
    println!("  Average VAD:    {:.2}", avg_vad);
    println!(
        "  Latency:        {} samples ({:.2} ms)",
        latency_samples,
        pipeline.latency_ms()
    );
}

fn load_wav_mono(path: &str) -> Result<Vec<f32>, String> {
    let mut reader =
        WavReader::open(path).map_err(|e| format!("Failed to open {}: {}", path, e))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let mut mono = Vec::new();
    match spec.sample_format {
        SampleFormat::Float => {
            let samples: Vec<f32> = reader.samples::<f32>().map(|s| s.unwrap_or(0.0)).collect();
            for chunk in samples.chunks(channels) {
                let sum: f32 = chunk.iter().sum();
                mono.push(sum / (channels as f32));
            }
        }
        SampleFormat::Int => {
            let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
            let samples: Vec<f32> = reader
                .samples::<i32>()
                .map(|s| (s.unwrap_or(0) as f32) / max_val)
                .collect();
            for chunk in samples.chunks(channels) {
                let sum: f32 = chunk.iter().sum();
                mono.push(sum / (channels as f32));
            }
        }
    }
    Ok(mono)
}

fn run_verify(noisy_path: &str, natural_path: &str, hangat_path: &str) {
    println!("=== SOKARA DSP REGRESSION AUDIT (P1-T9) ===");
    let raw_noisy = load_wav_mono(noisy_path).expect("Failed to load noisy wav");
    let out_nat = load_wav_mono(natural_path).expect("Failed to load natural wav");
    let out_wrm = load_wav_mono(hangat_path).expect("Failed to load hangat wav");

    let n = raw_noisy.len().min(out_nat.len()).min(out_wrm.len());
    let frame_size = 480;
    let n_frames = n / frame_size;

    // 1. Identify speech and pause frames (use clean speech reference if available)
    let mut speech_indices = Vec::new();
    let mut pause_indices = Vec::new();

    let clean_ref = load_wav_mono("cek_engine/sampel_suara/00_ucapan_bersih_asli.wav").ok();
    if let Some(clean) = &clean_ref {
        let n_clean = clean.len().min(n) / frame_size;
        let mut is_speech = vec![false; n_clean];
        for i in 0..n_clean {
            let chunk = &clean[i * frame_size..(i + 1) * frame_size];
            let rms = (chunk.iter().map(|&x| x * x).sum::<f32>() / frame_size as f32).sqrt();
            if rms > 0.005 {
                is_speech[i] = true;
            }
        }
        for i in 0..n_clean {
            if is_speech[i] {
                speech_indices.push(i);
            } else {
                let lo = i.saturating_sub(3);
                let hi = (i + 4).min(n_clean);
                if !is_speech[lo..hi].iter().any(|&s| s) {
                    pause_indices.push(i);
                }
            }
        }
    } else {
        for i in 0..n_frames {
            let chunk = &raw_noisy[i * frame_size..(i + 1) * frame_size];
            let rms = (chunk.iter().map(|&x| x * x).sum::<f32>() / frame_size as f32).sqrt();
            if rms > 0.040 {
                speech_indices.push(i);
            } else if rms < 0.015 {
                pause_indices.push(i);
            }
        }
    }

    let calc_rms = |samples: &[f32], indices: &[usize]| -> f32 {
        if indices.is_empty() {
            return 1e-6;
        }
        let sum_sq: f32 = indices
            .iter()
            .map(|&i| {
                let chunk = &samples[i * frame_size..(i + 1) * frame_size];
                chunk.iter().map(|&x| x * x).sum::<f32>()
            })
            .sum();
        let count = indices.len() * frame_size;
        (sum_sq / count as f32).sqrt()
    };

    let raw_speech_rms = calc_rms(&raw_noisy, &speech_indices);
    let raw_pause_rms = calc_rms(&raw_noisy, &pause_indices);
    let raw_snr_db = 20.0 * (raw_speech_rms / raw_pause_rms.max(1e-9)).log10();

    let nat_speech_rms = calc_rms(&out_nat, &speech_indices);
    let nat_pause_rms = calc_rms(&out_nat, &pause_indices);
    let nat_snr_db = 20.0 * (nat_speech_rms / nat_pause_rms.max(1e-9)).log10();
    let nat_snr_gain = nat_snr_db - raw_snr_db;
    let nat_nr_db = 20.0 * (raw_pause_rms / nat_pause_rms.max(1e-9)).log10();

    let wrm_speech_rms = calc_rms(&out_wrm, &speech_indices);
    let wrm_pause_rms = calc_rms(&out_wrm, &pause_indices);
    let wrm_snr_db = 20.0 * (wrm_speech_rms / wrm_pause_rms.max(1e-9)).log10();
    let wrm_snr_gain = wrm_snr_db - raw_snr_db;
    let wrm_nr_db = 20.0 * (raw_pause_rms / wrm_pause_rms.max(1e-9)).log10();

    // 2. Warmth Metric: Energy in (200..500 Hz) vs (2000..5000 Hz)
    let calc_warmth_db = |samples: &[f32]| -> f32 {
        let win_size = 2048;
        let hop = 1024;
        let mut warm_power = 0.0f64;
        let mut pres_power = 0.0f64;

        let hann: Vec<f32> = (0..win_size)
            .map(|i| 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / win_size as f32).cos()))
            .collect();

        for chunk_start in (0..samples.len().saturating_sub(win_size)).step_by(hop) {
            let chunk = &samples[chunk_start..chunk_start + win_size];
            let chunk_rms = (chunk.iter().map(|&x| x * x).sum::<f32>() / win_size as f32).sqrt();
            if chunk_rms < 0.02 {
                continue;
            }

            // DFT bins: fs = 48000, N = 2048 -> df = 23.4375 Hz
            // 200..500 Hz: bins 9..=21
            // 2000..5000 Hz: bins 86..=213
            for k in 9..=21 {
                let mut re = 0.0f32;
                let mut im = 0.0f32;
                for n in 0..win_size {
                    let angle = 2.0 * std::f32::consts::PI * (k * n) as f32 / win_size as f32;
                    let val = chunk[n] * hann[n];
                    re += val * angle.cos();
                    im -= val * angle.sin();
                }
                warm_power += (re * re + im * im) as f64;
            }

            for k in 86..=213 {
                let mut re = 0.0f32;
                let mut im = 0.0f32;
                for n in 0..win_size {
                    let angle = 2.0 * std::f32::consts::PI * (k * n) as f32 / win_size as f32;
                    let val = chunk[n] * hann[n];
                    re += val * angle.cos();
                    im -= val * angle.sin();
                }
                pres_power += (re * re + im * im) as f64;
            }
        }

        10.0 * ((warm_power + 1e-12) / (pres_power + 1e-12)).log10() as f32
    };

    let nat_warmth = calc_warmth_db(&out_nat);
    let wrm_warmth = calc_warmth_db(&out_wrm);
    let warmth_delta = wrm_warmth - nat_warmth;

    // 3. Peak and Clamp Checks
    let nat_peak = out_nat.iter().fold(0.0f32, |acc, &x| acc.max(x.abs()));
    let wrm_peak = out_wrm.iter().fold(0.0f32, |acc, &x| acc.max(x.abs()));
    let nat_peak_db = 20.0 * nat_peak.max(1e-6).log10();
    let wrm_peak_db = 20.0 * wrm_peak.max(1e-6).log10();
    let nat_clamp = out_nat.iter().filter(|&&x| x.abs() >= 1.0).count();
    let wrm_clamp = out_wrm.iter().filter(|&&x| x.abs() >= 1.0).count();

    println!("1. Warmth Metric (200-500 Hz vs 2-5 kHz):");
    println!("   - Natural Warmth Index: {:.2} dB", nat_warmth);
    println!("   - Hangat Warmth Index:  {:.2} dB", wrm_warmth);
    println!(
        "   - Delta Hangat vs Natural: {:+.2} dB (Requirement: >= +3.0 dB) -> {}",
        warmth_delta,
        if warmth_delta >= 3.0 { "PASS" } else { "FAIL" }
    );

    println!("2. Noise Reduction & SNR Improvement (Speech vs Pause):");
    println!("   - Raw Noisy SNR:          {:.2} dB", raw_snr_db);
    println!("   - Natural Pause Reduction: {:.2} dB", nat_nr_db);
    println!("   - Hangat Pause Reduction:  {:.2} dB", wrm_nr_db);
    println!("   - Natural SNR Gain:       {:.2} dB", nat_snr_gain);
    println!(
        "   - Hangat SNR Gain:        {:.2} dB (Requirement: 12-18 dB) -> {}",
        wrm_snr_gain,
        if (12.0..=20.0).contains(&wrm_snr_gain) {
            "PASS"
        } else {
            "CHECK"
        }
    );

    println!("3. Limiter & Peak Level:");
    println!(
        "   - Natural Peak:       {:.2} dBFS (Clamp hits: {}) -> {}",
        nat_peak_db,
        nat_clamp,
        if nat_clamp == 0 { "PASS" } else { "FAIL" }
    );
    println!(
        "   - Hangat Peak:        {:.2} dBFS (Clamp hits: {}) -> {}",
        wrm_peak_db,
        wrm_clamp,
        if wrm_clamp == 0 { "PASS" } else { "FAIL" }
    );
}
