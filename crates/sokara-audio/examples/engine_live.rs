//! Real-time end-to-end run of the REAL AudioEngine (Linux/PulseAudio null devices).
use sokara_audio::{AudioEngine, DeviceManager};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let secs: u64 = a.get(1).map(|s| s.parse().unwrap()).unwrap_or(20);
    let dm = DeviceManager::new();
    let ins = dm.list_input_devices();
    let outs = dm.list_output_devices();
    if a.get(2).map(|s| s == "list").unwrap_or(false) {
        for d in &ins {
            println!("IN  {:?}", d.id);
        }
        for d in &outs {
            println!("OUT {:?}", d.id);
        }
        return;
    }
    let in_id = a.get(2).cloned().unwrap_or("pulse".into());
    let out_id = a.get(3).cloned().unwrap_or("default".into());
    let mut eng = AudioEngine::new();
    if std::env::var("BYPASS").is_ok() {
        eng.shared_params().bypass.store(true, Ordering::Relaxed);
    }
    eng.start(&in_id, &out_id).expect("start");
    let t = eng.telemetry();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(2));
        println!(
            "t={:>4}s under={} over_in={} over_out={} reprime={} stalls={} drift={}ppm sat={} margin={}ms trims={} lat={:.1}ms cpu={:.1}% state={:?}",
            t0.elapsed().as_secs(),
            t.underruns.load(Ordering::Relaxed),
            t.overruns_in.load(Ordering::Relaxed),
            t.overruns_out.load(Ordering::Relaxed),
            t.reprimes.load(Ordering::Relaxed),
            t.input_stalls.load(Ordering::Relaxed),
            t.drift_ppm.load(Ordering::Relaxed),
            t.drift_saturated.load(Ordering::Relaxed),
            t.jitter_margin_ms.load(Ordering::Relaxed),
            t.latency_trims.load(Ordering::Relaxed),
            t.total_latency_ms.load(Ordering::Relaxed),
            t.cpu_usage_percent.load(Ordering::Relaxed),
            eng.check_stream_health(),
        );
    }
    eng.stop();
}
