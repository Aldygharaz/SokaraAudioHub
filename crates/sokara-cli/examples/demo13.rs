#![allow(clippy::chunks_exact_to_as_chunks)]

use sokara_core::{DspPipeline, PresetConfig, PresetId};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 3 {
        eprintln!("Usage: demo13 <input_wav> <output_dir_or_prefix>");
        return;
    }
    let mut r = hound::WavReader::open(&a[1]).expect("Failed to open input WAV");
    let x: Vec<f32> = r
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let presets = [
        ("Natural", "3_v013_Natural_BARU", PresetId::Natural),
        ("Podcast", "4_v013_Podcast_BARU", PresetId::Podcast),
        ("Warm", "5_v013_Warm_BARU", PresetId::Hangat),
        ("Clear", "6_v013_Clear_BARU", PresetId::Clear),
    ];
    let out_arg = &a[2];
    let out_dir = std::path::Path::new(out_arg);
    for (n, full_name, id) in presets {
        let mut pl = DspPipeline::new(PresetConfig::get(id).to_snapshot());
        let mut pre = x.clone();
        for c in pre.chunks_exact_mut(480) {
            pl.process_frame(c);
        }
        let mut y = x.clone();
        for c in y.chunks_exact_mut(480) {
            pl.process_frame(c);
        }
        let lat = pl.total_latency_samples();
        y.drain(..lat);
        y.resize(x.len(), 0.0);

        let out_paths = if out_dir.is_dir() {
            vec![
                out_dir.join(format!("{}.wav", full_name)),
                out_dir.join(format!("{}.wav", n)),
            ]
        } else {
            vec![std::path::PathBuf::from(format!("{}_{}.wav", out_arg, n))]
        };
        for path in out_paths {
            let mut w = hound::WavWriter::create(path, spec).expect("Failed to create output WAV");
            for s in &y {
                w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)
                    .unwrap();
            }
            w.finalize().unwrap();
        }
    }
}
