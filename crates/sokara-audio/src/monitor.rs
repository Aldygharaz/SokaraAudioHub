//! Real-time headphone monitor (Listen feature) stream with independent drift control,
//! volume ramp, and howling/feedback auto-kill protection.

use crate::devices::DeviceManager;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use parking_lot::Mutex;
use rtrb::{Producer, RingBuffer};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorSource {
    Processed,
    Original,
}

impl MonitorSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            MonitorSource::Processed => "processed",
            MonitorSource::Original => "original",
        }
    }
}

impl std::str::FromStr for MonitorSource {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "original" | "raw" => Ok(MonitorSource::Original),
            _ => Ok(MonitorSource::Processed),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorConfig {
    pub enabled: bool,
    pub device_id: Option<String>,
    pub source: MonitorSource,
    pub gain_db: f32,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            device_id: None,
            source: MonitorSource::Processed,
            gain_db: -6.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct MonitorStatus {
    pub enabled: bool,
    pub device_id: Option<String>,
    pub device_name: Option<String>,
    pub source: String,
    pub gain_db: f32,
    pub state: String, // "Off" | "Starting" | "On" | "Error"
    pub latency_ms: f32,
    pub last_error: Option<String>,
}

#[inline(always)]
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.6 {
        x
    } else {
        x.signum() * (0.6 + 0.3 * ((a - 0.6) / 0.3).tanh())
    }
}

/// Headphone Monitor Stream Controller.
#[allow(clippy::type_complexity)]
pub struct MonitorController {
    config: MonitorConfig,
    state: String,
    last_error: Option<String>,
    cached_device_name: Option<String>,
    stream: Option<Stream>,
    mailbox_tx: Arc<Mutex<Option<Producer<Option<Producer<f32>>>>>>,
    mailbox_rx_drain: Arc<Mutex<Option<rtrb::Consumer<Producer<f32>>>>>,
    monitor_active: Arc<AtomicBool>,
    source_is_original: Arc<AtomicBool>,
    current_gain: Arc<AtomicU32>, // f32 as u32 bits
    feedback_triggered: Arc<AtomicBool>,
    underruns: Arc<AtomicU64>,
    last_fill: Arc<AtomicU32>,
    device_period_samples: Arc<AtomicU32>,
}

impl Default for MonitorController {
    fn default() -> Self {
        Self::new()
    }
}

impl MonitorController {
    pub fn new() -> Self {
        Self {
            config: MonitorConfig::default(),
            state: "Off".to_string(),
            last_error: None,
            cached_device_name: None,
            stream: None,
            mailbox_tx: Arc::new(Mutex::new(None)),
            mailbox_rx_drain: Arc::new(Mutex::new(None)),
            monitor_active: Arc::new(AtomicBool::new(false)),
            source_is_original: Arc::new(AtomicBool::new(false)),
            current_gain: Arc::new(AtomicU32::new((-6.0f32).to_bits())),
            feedback_triggered: Arc::new(AtomicBool::new(false)),
            underruns: Arc::new(AtomicU64::new(0)),
            last_fill: Arc::new(AtomicU32::new(0)),
            device_period_samples: Arc::new(AtomicU32::new(480)),
        }
    }

    pub fn set_mailbox(
        &self,
        tx: Producer<Option<Producer<f32>>>,
        rx_drain: rtrb::Consumer<Producer<f32>>,
    ) {
        *self.mailbox_tx.lock() = Some(tx);
        *self.mailbox_rx_drain.lock() = Some(rx_drain);
    }

    pub fn detach_mailbox(&self) {
        *self.mailbox_tx.lock() = None;
        *self.mailbox_rx_drain.lock() = None;
    }

    pub fn monitor_active_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.monitor_active)
    }

    pub fn source_is_original_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.source_is_original)
    }

    pub fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn was_feedback_triggered(&self) -> bool {
        self.feedback_triggered.load(Ordering::Relaxed)
    }

    pub fn status(&self, _device_manager: &DeviceManager) -> MonitorStatus {
        let dev_name = self
            .cached_device_name
            .clone()
            .or_else(|| self.config.device_id.clone());

        let latency_ms = if self.state == "On" {
            let fill = self.last_fill.load(Ordering::Relaxed) as f32;
            let dev_period_ms = (self.device_period_samples.load(Ordering::Relaxed) as f32) / 48.0;
            (fill / 48.0) + dev_period_ms + 10.0
        } else {
            0.0
        };

        MonitorStatus {
            enabled: self.config.enabled,
            device_id: self.config.device_id.clone(),
            device_name: dev_name,
            source: self.config.source.as_str().to_string(),
            gain_db: self.config.gain_db,
            state: self.state.clone(),
            latency_ms,
            last_error: self.last_error.clone(),
        }
    }

    /// Stops the monitor stream cleanly.
    pub fn stop(&mut self) {
        self.monitor_active.store(false, Ordering::SeqCst);
        self.stream = None;
        if let Some(ref mut tx) = *self.mailbox_tx.lock() {
            let _ = tx.push(None);
        }
        if let Some(ref mut rx) = *self.mailbox_rx_drain.lock() {
            while rx.pop().is_ok() {}
        }
        self.config.enabled = false;
        self.state = "Off".to_string();
        self.last_error = None;
        self.cached_device_name = None;
        self.feedback_triggered.store(false, Ordering::SeqCst);
    }

    /// Configures or updates the monitor stream.
    pub fn configure(
        &mut self,
        new_config: MonitorConfig,
        main_out_id: Option<&str>,
        device_manager: &DeviceManager,
    ) -> Result<(), String> {
        if !new_config.enabled {
            self.stop();
            return Ok(());
        }

        // L3 check: monitor output device cannot be the virtual cable output
        if let Some(target_id) = &new_config.device_id {
            if let Some(cable_id) = main_out_id {
                if target_id == cable_id {
                    self.state = "Error".to_string();
                    let err = "MONITOR_SAME_AS_OUTPUT".to_string();
                    self.last_error = Some(err.clone());
                    return Err(err);
                }
            }
        }

        self.config = new_config;
        self.feedback_triggered.store(false, Ordering::SeqCst);
        self.source_is_original.store(
            self.config.source == MonitorSource::Original,
            Ordering::SeqCst,
        );
        self.current_gain
            .store(self.config.gain_db.to_bits(), Ordering::SeqCst);

        // Find output device for monitor
        let target_device = if let Some(id) = &self.config.device_id {
            device_manager.find_output_device(id)
        } else {
            device_manager.default_output_device()
        }
        .ok_or_else(|| {
            self.state = "Error".to_string();
            let err = "MONITOR_DEVICE_NOT_FOUND".to_string();
            self.last_error = Some(err.clone());
            self.cached_device_name = None;
            err
        })?;

        self.cached_device_name = target_device.name().ok();

        let out_config = target_device
            .default_output_config()
            .map_err(|e| format!("Failed to read monitor output config: {}", e))?;

        let channels = out_config.channels() as usize;
        let sample_rate = out_config.sample_rate().0;

        // Allocate Ring C (16384 samples mono) primed with 1440 zeros (30 ms nominal delay at 48k)
        let (mut prod_c, mut cons_c) = RingBuffer::<f32>::new(16384);
        for _ in 0..1440 {
            let _ = prod_c.push(0.0);
        }

        // Send producer to worker thread via lock-free SPSC mailbox
        if let Some(ref mut tx) = *self.mailbox_tx.lock() {
            let _ = tx.push(Some(prod_c));
        }
        if let Some(ref mut rx) = *self.mailbox_rx_drain.lock() {
            while rx.pop().is_ok() {}
        }

        let stream_config: StreamConfig = out_config.clone().into();
        let active_flag_stream = Arc::clone(&self.monitor_active);
        let active_flag_err = Arc::clone(&self.monitor_active);
        let feedback_flag = Arc::clone(&self.feedback_triggered);
        let gain_atomic = Arc::clone(&self.current_gain);
        let underruns = Arc::clone(&self.underruns);
        let last_fill = Arc::clone(&self.last_fill);
        let last_period = Arc::clone(&self.device_period_samples);

        // Howling / feedback detection state (500 ms at 48k = 24000 samples)
        let max_high_level_samples = (sample_rate as usize) / 2;

        let mut pull = crate::pull::PullResampler::new(sample_rate)?;
        let mut mono_out = vec![0.0f32; 16384];

        let stream = match out_config.sample_format() {
            SampleFormat::F32 => target_device
                .build_output_stream(
                    &stream_config,
                    move |data: &mut [f32], _| {
                        let frames = (data.len() / channels).min(mono_out.len());
                        last_period.store(frames as u32, Ordering::Relaxed);
                        last_fill.store(cons_c.slots() as u32, Ordering::Relaxed);
                        pull.fill(&mut cons_c, &mut mono_out[..frames]);
                        let g = 10.0f32
                            .powf(f32::from_bits(gain_atomic.load(Ordering::Relaxed)) / 20.0);
                        let mut high_level_samples = 0usize;
                        for i in 0..frames {
                            let y = soft_clip(mono_out[i] * g);
                            if y.abs() > 0.85 {
                                high_level_samples += 1;
                            }
                            for ch in 0..channels {
                                data[i * channels + ch] = y;
                            }
                        }
                        if high_level_samples >= max_high_level_samples {
                            feedback_flag.store(true, Ordering::SeqCst);
                            active_flag_stream.store(false, Ordering::SeqCst);
                            for s in data.iter_mut() {
                                *s = 0.0;
                            }
                            return;
                        }
                        for s in data[frames * channels..].iter_mut() {
                            *s = 0.0;
                        }
                        underruns.store(pull.underrun_samples, Ordering::Relaxed);
                    },
                    move |_err| {
                        active_flag_err.store(false, Ordering::SeqCst);
                    },
                    None,
                )
                .map_err(|e| format!("Failed to build monitor stream: {}", e))?,
            SampleFormat::I16 => {
                let mut pull_i16 = crate::pull::PullResampler::new(sample_rate)?;
                let mut mono_out_i16 = vec![0.0f32; 16384];
                target_device
                    .build_output_stream(
                        &stream_config,
                        move |data: &mut [i16], _| {
                            let frames = (data.len() / channels).min(mono_out_i16.len());
                            last_period.store(frames as u32, Ordering::Relaxed);
                            last_fill.store(cons_c.slots() as u32, Ordering::Relaxed);
                            pull_i16.fill(&mut cons_c, &mut mono_out_i16[..frames]);
                            let g = 10.0f32
                                .powf(f32::from_bits(gain_atomic.load(Ordering::Relaxed)) / 20.0);
                            let mut high_level_samples = 0usize;
                            for i in 0..frames {
                                let y = soft_clip(mono_out_i16[i] * g);
                                if y.abs() > 0.85 {
                                    high_level_samples += 1;
                                }
                                let sample_i16 = (y.clamp(-1.0, 1.0) * 32767.0) as i16;
                                for ch in 0..channels {
                                    data[i * channels + ch] = sample_i16;
                                }
                            }
                            if high_level_samples >= max_high_level_samples {
                                feedback_flag.store(true, Ordering::SeqCst);
                                active_flag_stream.store(false, Ordering::SeqCst);
                                for s in data.iter_mut() {
                                    *s = 0;
                                }
                                return;
                            }
                            for s in data[frames * channels..].iter_mut() {
                                *s = 0;
                            }
                            underruns.store(pull_i16.underrun_samples, Ordering::Relaxed);
                        },
                        move |_err| {
                            active_flag_err.store(false, Ordering::SeqCst);
                        },
                        None,
                    )
                    .map_err(|e| format!("Failed to build monitor stream: {}", e))?
            }
            other => return Err(format!("Unsupported monitor sample format: {:?}", other)),
        };

        stream
            .play()
            .map_err(|e| format!("Failed to start monitor stream: {}", e))?;

        self.stream = Some(stream);
        self.monitor_active.store(true, Ordering::SeqCst);
        self.state = "On".to_string();
        self.last_error = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_monitor_status_uses_cached_name() {
        let mut mon = MonitorController::new();
        assert!(!mon.is_enabled());
        mon.config.device_id = Some("nonexistent-device-id".into());
        mon.cached_device_name = Some("Headphones (Cached)".into());

        let dm = DeviceManager::new();
        let st = mon.status(&dm);
        assert_eq!(st.device_name.as_deref(), Some("Headphones (Cached)"));
    }

    #[test]
    fn test_monitor_is_enabled_does_not_restart_on_feedback_kill() {
        let mut mon = MonitorController::new();
        mon.config.enabled = true;
        mon.monitor_active.store(false, Ordering::SeqCst);
        mon.feedback_triggered.store(true, Ordering::SeqCst);

        // Matches v20 semantics: is_enabled tracks configured desire, while feedback flag
        // lets control loop cancel monitor_desired cleanly instead of restarting 4x/sec.
        assert!(mon.is_enabled());
        assert!(mon.was_feedback_triggered());

        mon.stop();
        assert!(!mon.is_enabled());
        assert!(!mon.was_feedback_triggered());
    }
}
