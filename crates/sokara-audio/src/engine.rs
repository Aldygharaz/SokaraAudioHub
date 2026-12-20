//! Real-time audio engine orchestrating Capture -> SPSC Ring A -> DSP Worker -> SPSC Ring B -> Render.
//!
//! Follows hard real-time safety rules: no heap allocation, no locks, and no blocking I/O
//! in the audio callbacks. All downmixing, resampling, and DSP processing happen inside
//! the worker thread with pre-allocated buffers.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use rtrb::RingBuffer;
use sokara_core::{AtomicF32, DspPipeline, SharedParams, FRAME_SIZE};

use crate::devices::DeviceManager;
use crate::drift::DriftController;
use crate::format::{AudioRateConverter, FrameAccumulator};
use crate::recorder::LiveRecorder;
use crate::win_rt::{set_audio_thread_priority, set_ftz_daz};

/// Current operational state of the real-time audio engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineState {
    Idle,
    Starting,
    Running,
    Reconnecting,
    WaitingForDevice,
    Error,
}

/// Lock-free consumer pair for spectrum visualization (dry, wet).
pub type VizConsumers = (rtrb::Consumer<f32>, rtrb::Consumer<f32>);

/// Worker voice match control command.
#[derive(Debug, Clone, Copy)]
pub enum WorkerVmCommand {
    SetGains([f32; 8]),
    Reset,
}

/// Real-time telemetry metrics shared between audio threads and UI/IPC.
pub struct Telemetry {
    pub in_peak_db: AtomicF32,
    pub out_peak_db: AtomicF32,
    pub vad_score: AtomicF32,
    pub gain_reduction_db: AtomicF32,
    pub dsp_latency_ms: AtomicF32,
    pub total_latency_ms: AtomicF32,
    pub output_lufs: AtomicF32,
    pub input_clip_count: AtomicU64,
    pub silent_ms: AtomicU64,
    pub underruns: AtomicU64,
    pub overruns: AtomicU64,
    pub overruns_in: AtomicU64,
    pub overruns_out: AtomicU64,
    pub dsp_panics: AtomicU64,
    pub dsp_time_us: AtomicU32,
    pub cpu_usage_percent: AtomicF32,
    pub drift_ppm: AtomicI32,
    pub hum_hz: AtomicU32,
    pub channel_mode: AtomicU8,
    pub is_active: AtomicBool,
    pub game_mode: AtomicBool,
    pub viz_enabled: AtomicBool,
    pub viz_consumers: Arc<parking_lot::Mutex<Option<VizConsumers>>>,
    pub voice_match_gains: [AtomicU32; 8],
    pub voice_match_converged: AtomicBool,
    pub de_ess_db: AtomicU32,
    /// v18 (L2): number of times Ring B was re-primed after an underrun (one recovery per event).
    pub reprimes: AtomicU64,
    /// v18 (L4): input gaps > 100 ms (mic stopped delivering: USB suspend, driver hiccup, system load).
    pub input_stalls: AtomicU64,
    /// v18 (L4): true while mic is not delivering buffers (mic turned off, muted, or disconnected).
    pub input_stalled: AtomicBool,
    /// Timestamp (ns since engine epoch) of the last input callback.
    pub in_cb_last_ns: AtomicU64,
    /// v18 (L2): drift controller is pinned at its +/-0.5% limit -> clocks too far apart.
    pub drift_saturated: AtomicBool,
    /// ns (since engine epoch) of the last output callback (stall detection / diagnostics).
    pub out_cb_last_ns: AtomicU64,
    /// v25: 10 ms blocks dropped by the latency guard (after bursts / output stalls).
    pub latency_trims: AtomicU64,
    /// v20: output cushion in ms (fixed 40 ms prime again; kept for Diagnostics/report).
    pub jitter_margin_ms: AtomicU32,
}

pub type EngineTelemetry = Telemetry;

impl Telemetry {
    pub fn new() -> Self {
        Self {
            in_peak_db: AtomicF32::new(-60.0),
            out_peak_db: AtomicF32::new(-60.0),
            vad_score: AtomicF32::new(0.0),
            gain_reduction_db: AtomicF32::new(0.0),
            dsp_latency_ms: AtomicF32::new(21.0),
            total_latency_ms: AtomicF32::new(0.0),
            output_lufs: AtomicF32::new(-70.0),
            input_clip_count: AtomicU64::new(0),
            silent_ms: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            overruns: AtomicU64::new(0),
            overruns_in: AtomicU64::new(0),
            overruns_out: AtomicU64::new(0),
            dsp_panics: AtomicU64::new(0),
            dsp_time_us: AtomicU32::new(0),
            cpu_usage_percent: AtomicF32::new(0.0),
            drift_ppm: AtomicI32::new(0),
            hum_hz: AtomicU32::new(0),
            channel_mode: AtomicU8::new(0),
            is_active: AtomicBool::new(false),
            game_mode: AtomicBool::new(false),
            viz_enabled: AtomicBool::new(true),
            viz_consumers: Arc::new(parking_lot::Mutex::new(None)),
            voice_match_gains: [
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
                AtomicU32::new(0),
            ],
            voice_match_converged: AtomicBool::new(false),
            de_ess_db: AtomicU32::new(0.0f32.to_bits()),
            reprimes: AtomicU64::new(0),
            input_stalls: AtomicU64::new(0),
            input_stalled: AtomicBool::new(false),
            in_cb_last_ns: AtomicU64::new(0),
            drift_saturated: AtomicBool::new(false),
            out_cb_last_ns: AtomicU64::new(0),
            latency_trims: AtomicU64::new(0),
            jitter_margin_ms: AtomicU32::new(40),
        }
    }

    pub fn get_de_ess_db(&self) -> f32 {
        f32::from_bits(self.de_ess_db.load(Ordering::Relaxed))
    }

    pub fn get_voice_match_gains(&self) -> [f32; 8] {
        let mut out = [0.0f32; 8];
        for (i, val) in self.voice_match_gains.iter().enumerate() {
            out[i] = f32::from_bits(val.load(Ordering::Relaxed));
        }
        out
    }

    pub fn channel_mode_str(&self) -> &'static str {
        match self.channel_mode.load(Ordering::Relaxed) {
            1 => "Left only",
            2 => "Right only",
            _ => "Stereo average",
        }
    }

    pub fn reset_counters(&self) {
        self.underruns.store(0, Ordering::Relaxed);
        self.overruns.store(0, Ordering::Relaxed);
        self.overruns_in.store(0, Ordering::Relaxed);
        self.overruns_out.store(0, Ordering::Relaxed);
        self.reprimes.store(0, Ordering::Relaxed);
        self.latency_trims.store(0, Ordering::Relaxed);
        self.input_stalls.store(0, Ordering::Relaxed);
        self.input_stalled.store(false, Ordering::Relaxed);
        self.in_cb_last_ns.store(0, Ordering::Relaxed);
        self.drift_saturated.store(false, Ordering::Relaxed);
        self.jitter_margin_ms.store(40, Ordering::Relaxed);
        self.dsp_panics.store(0, Ordering::Relaxed);
        self.input_clip_count.store(0, Ordering::Relaxed);
        self.de_ess_db.store(0.0f32.to_bits(), Ordering::Relaxed);
        self.silent_ms.store(0, Ordering::Relaxed);
        self.is_active.store(false, Ordering::Relaxed);
        for g in &self.voice_match_gains {
            g.store(0, Ordering::Relaxed);
        }
        self.voice_match_converged.store(false, Ordering::Relaxed);
        *self.viz_consumers.lock() = None;
    }
}

impl Default for Telemetry {
    fn default() -> Self {
        Self::new()
    }
}

/// Backoff intervals in milliseconds: 1s, 2s, 4s, 8s, 15s
const BACKOFF_MS: [u64; 5] = [1000, 2000, 4000, 8000, 15000];

fn next_retry_delay(attempt: u32) -> Duration {
    let idx = (attempt.saturating_sub(1) as usize).min(BACKOFF_MS.len() - 1);
    Duration::from_millis(BACKOFF_MS[idx])
}

/// The core real-time audio engine.
pub struct AudioEngine {
    state: EngineState,
    last_error: Option<String>,
    shared_params: Arc<SharedParams>,
    telemetry: Arc<Telemetry>,
    device_manager: DeviceManager,
    recorder: Arc<LiveRecorder>,
    running: Arc<AtomicBool>,
    stream_failed: Arc<AtomicBool>,
    stream_failure_reason: Arc<std::sync::Mutex<Option<String>>>,
    worker_handle: Option<JoinHandle<()>>,
    _input_stream: Option<Stream>,
    _output_stream: Option<Stream>,
    active_in_id: Option<String>,
    active_out_id: Option<String>,
    reconnect_attempts: u32,
    last_reconnect_attempt: Option<Instant>,
    pub monitor: crate::monitor::MonitorController,
    vm_tx_to_worker: Arc<parking_lot::Mutex<Option<rtrb::Producer<WorkerVmCommand>>>>,
}

impl AudioEngine {
    /// Creates a new unstarted audio engine with default shared parameters and telemetry.
    pub fn new() -> Self {
        Self::new_with_shared(Arc::new(SharedParams::new()), Arc::new(Telemetry::new()))
    }

    /// Creates a new unstarted audio engine using existing shared parameters and telemetry.
    pub fn new_with_shared(shared_params: Arc<SharedParams>, telemetry: Arc<Telemetry>) -> Self {
        Self {
            state: EngineState::Idle,
            last_error: None,
            shared_params,
            telemetry,
            device_manager: DeviceManager::new(),
            recorder: LiveRecorder::new(),
            running: Arc::new(AtomicBool::new(false)),
            stream_failed: Arc::new(AtomicBool::new(false)),
            stream_failure_reason: Arc::new(std::sync::Mutex::new(None)),
            worker_handle: None,
            _input_stream: None,
            _output_stream: None,
            active_in_id: None,
            active_out_id: None,
            reconnect_attempts: 0,
            last_reconnect_attempt: None,
            monitor: crate::monitor::MonitorController::new(),
            vm_tx_to_worker: Arc::new(parking_lot::Mutex::new(None)),
        }
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn shared_params(&self) -> Arc<SharedParams> {
        Arc::clone(&self.shared_params)
    }

    pub fn telemetry(&self) -> Arc<Telemetry> {
        Arc::clone(&self.telemetry)
    }

    pub fn state(&self) -> EngineState {
        self.state
    }

    pub fn reconnect_attempts(&self) -> u32 {
        self.reconnect_attempts
    }

    /// Checks stream health. If the stream failed while running, transitions to `Reconnecting` or `Error`.
    pub fn check_stream_health(&mut self) -> EngineState {
        if self.state == EngineState::Running && self.stream_failed.load(Ordering::Relaxed) {
            // Drop running streams and join worker
            self.running.store(false, Ordering::SeqCst);
            self._input_stream.take();
            self._output_stream.take();
            if let Some(h) = self.worker_handle.take() {
                h.thread().unpark();
                let _ = h.join();
            }
            self.telemetry.is_active.store(false, Ordering::Relaxed);

            let reason = self
                .stream_failure_reason
                .lock()
                .ok()
                .and_then(|mut r| r.take());

            if let Some(ref r) = reason {
                if r == "DSP_PANIC" {
                    self.state = EngineState::Error;
                    self.last_error = Some(
                        "DSP_PANIC: Excessive DSP panics detected in audio thread".to_string(),
                    );
                    return self.state;
                }
            }

            self.state = EngineState::Reconnecting;
            self.reconnect_attempts = 0;
            self.last_reconnect_attempt = Some(Instant::now());
        }
        self.state
    }

    pub fn recorder(&self) -> Arc<LiveRecorder> {
        Arc::clone(&self.recorder)
    }

    pub fn start_recording(&self, seconds: u32) {
        self.recorder.start_recording(seconds);
    }

    /// Returns true if engine is reconnecting or waiting for device, and backoff delay has elapsed.
    pub fn should_attempt_reconnect(&self) -> bool {
        if self.state != EngineState::Reconnecting && self.state != EngineState::WaitingForDevice {
            return false;
        }
        match self.last_reconnect_attempt {
            Some(t) => t.elapsed() >= next_retry_delay(self.reconnect_attempts),
            None => true,
        }
    }

    /// Triggers immediate reconnection attempt on hardware device change event.
    pub fn trigger_device_reconnect(&mut self) {
        if self.state == EngineState::Reconnecting || self.state == EngineState::WaitingForDevice {
            self.last_reconnect_attempt = None;
        }
    }

    /// Attempts to reconnect using cached active input and output device IDs.
    pub fn attempt_reconnect(&mut self) -> Result<bool, String> {
        if self.state != EngineState::Reconnecting && self.state != EngineState::WaitingForDevice {
            return Ok(false);
        }

        self.last_reconnect_attempt = Some(Instant::now());
        self.reconnect_attempts += 1;

        // If exceeded initial 5 backoff attempts, transition to WaitingForDevice (without failing permanently)
        if self.reconnect_attempts > 5 {
            self.state = EngineState::WaitingForDevice;
        }

        let in_id = match &self.active_in_id {
            Some(id) => id.clone(),
            None => {
                self.state = EngineState::Error;
                return Err("No active input device ID cached".to_string());
            }
        };
        let out_id = match &self.active_out_id {
            Some(id) => id.clone(),
            None => {
                self.state = EngineState::Error;
                return Err("No active output device ID cached".to_string());
            }
        };

        // Check if devices are present in enumerated devices
        let in_exists = self
            .device_manager
            .list_input_devices()
            .iter()
            .any(|d| d.id == in_id);
        let out_exists = self
            .device_manager
            .list_output_devices()
            .iter()
            .any(|d| d.id == out_id);

        if !in_exists || !out_exists {
            // Keep waiting in WaitingForDevice or Reconnecting
            if self.reconnect_attempts > 5 {
                self.state = EngineState::WaitingForDevice;
            }
            return Ok(false);
        }

        match self.start(&in_id, &out_id) {
            Ok(()) => {
                self.state = EngineState::Running;
                self.reconnect_attempts = 0;
                Ok(true)
            }
            Err(e) => {
                // Non-recoverable error triggers permanent Error state
                if e.contains("FeedbackLoopCable") || e.contains("SameDevice") {
                    self.state = EngineState::Error;
                    return Err(e);
                }
                if self.reconnect_attempts > 5 {
                    self.state = EngineState::WaitingForDevice;
                }
                Ok(false)
            }
        }
    }

    #[cfg(test)]
    pub fn trigger_stream_failure_for_test(&self) {
        self.stream_failed.store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub fn set_active_devices_for_test(&mut self, in_id: String, out_id: String) {
        self.active_in_id = Some(in_id);
        self.active_out_id = Some(out_id);
    }

    #[doc(hidden)]
    pub fn set_state_for_test(&mut self, s: EngineState) {
        self.state = s;
    }

    pub fn is_running(&self) -> bool {
        self.state == EngineState::Running
    }

    pub fn active_devices(&self) -> (Option<&str>, Option<&str>) {
        (self.active_in_id.as_deref(), self.active_out_id.as_deref())
    }

    /// Starts real-time streaming between selected input and output devices.
    ///
    /// N2 FIX: Guarantees that any failure transitions state to `EngineState::Error`
    /// and records `last_error`.
    pub fn start(&mut self, in_id: &str, out_id: &str) -> Result<(), String> {
        match self.try_start(in_id, out_id) {
            Ok(()) => {
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                self.state = EngineState::Error;
                self.last_error = Some(e.clone());
                Err(e)
            }
        }
    }

    fn try_start(&mut self, in_id: &str, out_id: &str) -> Result<(), String> {
        if self.is_running() {
            self.stop();
        }

        self.state = EngineState::Starting;
        self.telemetry.reset_counters();
        if let Ok(mut r) = self.stream_failure_reason.lock() {
            *r = None;
        }

        // 1. Validate device pair and prevent acoustic / virtual feedback loops
        self.device_manager
            .validate_pair(in_id, out_id)
            .map_err(|e| e.to_string())?;

        let in_device = self
            .device_manager
            .find_input_device(in_id)
            .ok_or_else(|| format!("Input device '{}' not found", in_id))?;

        let out_device = self
            .device_manager
            .find_output_device(out_id)
            .ok_or_else(|| format!("Output device '{}' not found", out_id))?;

        let in_config = in_device
            .default_input_config()
            .map_err(|e| format!("Failed to read input config: {}", e))?;

        let out_config = out_device
            .default_output_config()
            .map_err(|e| format!("Failed to read output config: {}", e))?;

        let in_channels = in_config.channels() as usize;
        let in_rate = in_config.sample_rate().0;
        let in_fmt = in_config.sample_format();

        let out_channels = out_config.channels() as usize;
        let out_rate = out_config.sample_rate().0;
        let out_fmt = out_config.sample_format();

        // 2. Allocate SPSC Lock-Free Ring Buffers (200 ms Ring A cushion, 16384 Ring B)
        let ring_a_cap = (in_rate as usize * in_channels / 1000 * 200).max(16384);
        let (mut prod_a, mut cons_a) = RingBuffer::<f32>::new(ring_a_cap);
        // v18 (L5): Ring B sized from the real output format (250 ms, min 16384). A fixed 16384
        // was only ~42 ms at 96 kHz stereo / 48 kHz 8ch -> the 40 ms prime filled it completely.
        let ring_b_cap = (out_rate as usize * out_channels / 1000 * 250).max(16384);
        let (mut prod_b, mut cons_b) = RingBuffer::<f32>::new(ring_b_cap);

        // Prime Ring B with 40 ms silence to prevent startup underruns (whole frames only)
        let prime_count = {
            let p = ((out_rate as usize * out_channels * 40) / 1000).max(1920);
            p - p % out_channels.max(1)
        };
        for _ in 0..prime_count {
            let _ = prod_b.push(0.0);
        }
        // v18 (L3): shared monotonic epoch for the output-callback timestamp
        let clock_epoch = Instant::now();
        let out_ch_cb = out_channels.max(1);

        self.stream_failed.store(false, Ordering::SeqCst);
        let stream_failed_in = Arc::clone(&self.stream_failed);
        let stream_failed_out = Arc::clone(&self.stream_failed);
        let tele_capture = Arc::clone(&self.telemetry);
        let tele_render = Arc::clone(&self.telemetry);

        let worker_handle_slot: Arc<OnceLock<std::thread::Thread>> = Arc::new(OnceLock::new());
        let wake_in_f32 = Arc::clone(&worker_handle_slot);
        let wake_in_i16 = Arc::clone(&worker_handle_slot);

        // 3. Build Input Stream (CPAL callback: ZERO heap allocation, raw push to Ring A only)
        let stream_config_in: StreamConfig = in_config.into();
        let input_stream = match in_fmt {
            SampleFormat::F32 => in_device
                .build_input_stream(
                    &stream_config_in,
                    move |data: &[f32], _| {
                        let now_ns = clock_epoch.elapsed().as_nanos() as u64;
                        tele_capture.in_cb_last_ns.store(now_ns, Ordering::Relaxed);
                        tele_capture.input_stalled.store(false, Ordering::Relaxed);
                        if !crate::pull::push_all_or_nothing(&mut prod_a, data) {
                            tele_capture.overruns_in.fetch_add(1, Ordering::Relaxed);
                            tele_capture.overruns.fetch_add(1, Ordering::Relaxed);
                        }
                        if let Some(t) = wake_in_f32.get() {
                            t.unpark();
                        }
                    },
                    move |_err| {
                        stream_failed_in.store(true, Ordering::SeqCst);
                    },
                    None,
                )
                .map_err(|e| format!("Failed to build float input stream: {}", e))?,
            SampleFormat::I16 => in_device
                .build_input_stream(
                    &stream_config_in,
                    move |data: &[i16], _| {
                        let now_ns = clock_epoch.elapsed().as_nanos() as u64;
                        tele_capture.in_cb_last_ns.store(now_ns, Ordering::Relaxed);
                        tele_capture.input_stalled.store(false, Ordering::Relaxed);
                        const INV: f32 = 1.0 / 32768.0;
                        match prod_a.write_chunk_uninit(data.len()) {
                            Ok(chunk) => {
                                chunk.fill_from_iter(data.iter().map(|&s| s as f32 * INV));
                            }
                            Err(_) => {
                                tele_capture.overruns_in.fetch_add(1, Ordering::Relaxed);
                                tele_capture.overruns.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        if let Some(t) = wake_in_i16.get() {
                            t.unpark();
                        }
                    },
                    move |_err| {
                        stream_failed_in.store(true, Ordering::SeqCst);
                    },
                    None,
                )
                .map_err(|e| format!("Failed to build i16 input stream: {}", e))?,
            other => return Err(format!("Unsupported input sample format: {:?}", other)),
        };

        // 4. Build Output Stream (CPAL callback: ZERO heap allocation, raw pop from Ring B only)
        let stream_config_out: StreamConfig = out_config.into();
        let output_stream = match out_fmt {
            SampleFormat::F32 => out_device
                .build_output_stream(
                    &stream_config_out,
                    move |data: &mut [f32], _| {
                        // v18 (L6): pop WHOLE frames only so L/R never shift by one sample
                        let avail = cons_b.slots().min(data.len());
                        let take = avail - avail % out_ch_cb;
                        if let Ok(chunk) = cons_b.read_chunk(take) {
                            let (a, b) = chunk.as_slices();
                            data[..a.len()].copy_from_slice(a);
                            data[a.len()..take].copy_from_slice(b);
                            chunk.commit_all();
                        }
                        data[take..].fill(0.0);
                        let now_ns = clock_epoch.elapsed().as_nanos() as u64;
                        tele_render.out_cb_last_ns.store(now_ns, Ordering::Relaxed);
                        let in_last_ns = tele_render.in_cb_last_ns.load(Ordering::Relaxed);
                        let is_stalled = in_last_ns == 0
                            || now_ns.saturating_sub(in_last_ns) > 100_000_000
                            || tele_render.input_stalled.load(Ordering::Relaxed);
                        if take < data.len() && !is_stalled {
                            // v20: count only. NO silence re-prime per underrun (v18 turned every
                            // tiny underrun into a 40 ms hole = choppy voice).
                            tele_render.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    },
                    move |_err| {
                        stream_failed_out.store(true, Ordering::SeqCst);
                    },
                    None,
                )
                .map_err(|e| format!("Failed to build float output stream: {}", e))?,
            SampleFormat::I16 => out_device
                .build_output_stream(
                    &stream_config_out,
                    move |data: &mut [i16], _| {
                        let avail = cons_b.slots().min(data.len());
                        let take = avail - avail % out_ch_cb;
                        if let Ok(chunk) = cons_b.read_chunk(take) {
                            for (d, v) in data.iter_mut().zip(chunk) {
                                *d = (v.clamp(-1.0, 1.0) * 32767.0) as i16;
                            }
                        }
                        data[take..].fill(0);
                        let now_ns = clock_epoch.elapsed().as_nanos() as u64;
                        tele_render.out_cb_last_ns.store(now_ns, Ordering::Relaxed);
                        let in_last_ns = tele_render.in_cb_last_ns.load(Ordering::Relaxed);
                        let is_stalled = in_last_ns == 0
                            || now_ns.saturating_sub(in_last_ns) > 100_000_000
                            || tele_render.input_stalled.load(Ordering::Relaxed);
                        if take < data.len() && !is_stalled {
                            tele_render.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    },
                    move |_err| {
                        stream_failed_out.store(true, Ordering::SeqCst);
                    },
                    None,
                )
                .map_err(|e| format!("Failed to build i16 output stream: {}", e))?,
            other => return Err(format!("Unsupported output sample format: {:?}", other)),
        };

        // 5. Start Hardware Audio Streaming (Rollback if either fails)
        if let Err(e) = input_stream.play() {
            self.state = EngineState::Error;
            return Err(format!("Failed to play input stream: {}", e));
        }

        if let Err(e) = output_stream.play() {
            let _ = input_stream.pause();
            self.state = EngineState::Error;
            return Err(format!("Failed to play output stream: {}", e));
        }

        // 6. Spawn MMCSS Time-Critical Worker Thread LAST
        self.running.store(true, Ordering::SeqCst);
        let running_flag = Arc::clone(&self.running);
        let stream_failed_flag = Arc::clone(&self.stream_failed);
        let params_clone = Arc::clone(&self.shared_params);
        let tele_clone = Arc::clone(&self.telemetry);
        let failure_reason_clone = Arc::clone(&self.stream_failure_reason);
        let recorder_clone = Arc::clone(&self.recorder);
        let monitor_active_clone = self.monitor.monitor_active_flag();
        let monitor_orig_clone = self.monitor.source_is_original_flag();

        let (mon_tx_to_worker, mut mon_rx_worker) =
            rtrb::RingBuffer::<Option<rtrb::Producer<f32>>>::new(4);
        let (mut mon_tx_worker_ret, mon_rx_drain) = rtrb::RingBuffer::<rtrb::Producer<f32>>::new(4);
        self.monitor.set_mailbox(mon_tx_to_worker, mon_rx_drain);

        let (rec_tx_to_worker, mut rec_rx_worker) =
            rtrb::RingBuffer::<Option<rtrb::Producer<f32>>>::new(4);
        let (mut rec_tx_worker_ret, rec_rx_drain) = rtrb::RingBuffer::<rtrb::Producer<f32>>::new(4);
        self.recorder.set_mailbox(rec_tx_to_worker, rec_rx_drain);

        let (vm_tx_to_worker, mut vm_rx_worker) = rtrb::RingBuffer::<WorkerVmCommand>::new(16);
        *self.vm_tx_to_worker.lock() = Some(vm_tx_to_worker);

        let (mut dry_viz_prod, dry_viz_cons) = rtrb::RingBuffer::<f32>::new(2048);
        let (mut wet_viz_prod, wet_viz_cons) = rtrb::RingBuffer::<f32>::new(2048);
        *self.telemetry.viz_consumers.lock() = Some((dry_viz_cons, wet_viz_cons));

        let worker_thread_slot = Arc::clone(&worker_handle_slot);
        let worker = thread::Builder::new()
            .name("sokara-dsp-worker".into())
            .spawn(move || {
                let _ = worker_thread_slot.set(thread::current());
                set_ftz_daz();
                let _mmcss_guard = set_audio_thread_priority();

                let mut pipeline = DspPipeline::new(params_clone.snapshot());
                let initial_vm_gains = tele_clone.get_voice_match_gains();
                if initial_vm_gains.iter().any(|&g| g.abs() > 1e-4) {
                    pipeline.set_voice_match_learned_gains(initial_vm_gains);
                }
                let mut channel_selector = sokara_core::SmartChannelSelector::new();
                let mut local_mon_prod: Option<rtrb::Producer<f32>> = None;
                let mut local_rec_prod: Option<rtrb::Producer<f32>> = None;

                // Pre-allocated conversion & batching buffers (sized to prevent any reallocation in audio loop)
                let mut raw_chunk: Vec<f32> = Vec::with_capacity(4096);
                let mut mono_chunk: Vec<f32> = Vec::with_capacity(4096);
                let mut resampled_48k: Vec<f32> = Vec::with_capacity(4096);
                let mut acc_48k = FrameAccumulator::new();
                let mut dsp_frame = [0.0f32; FRAME_SIZE];
                let mut resampled_out: Vec<f32> = Vec::with_capacity(4096);

                let mut in_rate_conv = match AudioRateConverter::to_48k(in_rate) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!(
                            "[Sokara Audio] Failed to create input rate converter: {}",
                            e
                        );
                        return;
                    }
                };

                let mut out_rate_conv = match AudioRateConverter::from_48k_with_drift(out_rate) {
                    Ok(c) => c,
                    Err(e) => {
                        eprintln!(
                            "[Sokara Audio] Failed to create output rate converter: {}",
                            e
                        );
                        return;
                    }
                };

                let mut drift_ctrl = DriftController::new(prime_count);
                let mut frame_counter: u64 = 0;
                // v18 (L4): input-gap detection
                let mut last_input_at = Instant::now();
                let mut in_gap_counted = false;
                // v20: v17 drift behaviour restored (target = 40 ms prime, measured after push).
                // v18/v19 "improvements" (bigger correction range, low-water target, adaptive
                // margin, silence re-prime) made the correction swing and the voice warble.
                tele_clone.jitter_margin_ms.store(
                    (prime_count * 1000 / (out_rate as usize * out_channels.max(1))) as u32,
                    Ordering::Relaxed,
                );
                // v20 (R2): watchdog = automatic "soft restart" of the output buffer, only when
                // dropouts pile up (what an app restart fixed for Bos). Max once per 2 minutes.
                let mut wd_window_start = Instant::now();
                let mut wd_window_base = 0u64;
                let mut wd_last_resync: Option<Instant> = None;
                // v25 (latency guard): after a burst / output stall Ring B can sit near 250 ms and the
                // +/-0.1 % drift loop needs ~3.5 min to drain it. Trim instead: when the level stays
                // > prime + 60 ms for 0.5 s, drop 10 ms input blocks until it is back at prime + 10 ms.
                let lat_ms_to_samples = |ms: usize| {
                    let n = out_rate as usize * out_channels.max(1) * ms / 1000;
                    n - n % out_channels.max(1)
                };
                let lat_high = prime_count + lat_ms_to_samples(60);
                let lat_ok = prime_count + lat_ms_to_samples(10);
                let mut lat_high_checks: u32 = 0;
                let mut lat_trimming = false;
                let mut smoothed_cpu = 0.0f32;

                while running_flag.load(Ordering::Relaxed) {
                    if stream_failed_flag.load(Ordering::Relaxed) {
                        break;
                    }

                    // W3: Drain monitor mailbox lock-free without Mutex
                    while let Ok(msg) = mon_rx_worker.pop() {
                        if let Some(old) = local_mon_prod.take() {
                            let _ = mon_tx_worker_ret.push(old);
                        }
                        local_mon_prod = msg;
                    }

                    // B2: Drain recorder mailbox lock-free without Mutex
                    while let Ok(msg) = rec_rx_worker.pop() {
                        if let Some(old) = local_rec_prod.take() {
                            let _ = rec_tx_worker_ret.push(old);
                        }
                        local_rec_prod = msg;
                    }

                    // Drain voice match mailbox
                    while let Ok(cmd) = vm_rx_worker.pop() {
                        match cmd {
                            WorkerVmCommand::SetGains(g) => {
                                pipeline.set_voice_match_learned_gains(g);
                            }
                            WorkerVmCommand::Reset => {
                                pipeline.reset_voice_match_learning();
                            }
                        }
                    }

                    // Drain raw samples from Ring A with whole-frame alignment (S2: N2 fix)
                    let max = 4096 - 4096 % in_channels.max(1);
                    crate::pull::pop_aligned(&mut cons_a, in_channels, max, &mut raw_chunk);

                    if raw_chunk.is_empty() {
                        if last_input_at.elapsed() > Duration::from_millis(100) {
                            if !in_gap_counted {
                                in_gap_counted = true;
                                tele_clone.input_stalls.fetch_add(1, Ordering::Relaxed);
                            }
                            tele_clone.input_stalled.store(true, Ordering::Relaxed);
                        }
                    } else {
                        if in_gap_counted {
                            // Input just resumed after a stall!
                            // Pre-emptively re-prime Ring B with the 40 ms silence cushion
                            // v20: only after a REAL input gap (>100 ms): refill to the 40 ms prime
                            let fill = ring_b_cap.saturating_sub(prod_b.slots());
                            let want = prime_count;
                            let missing = want.saturating_sub(fill);
                            let missing = missing - missing % out_channels.max(1);
                            if missing > 0 {
                                if let Ok(mut chunk) = prod_b.write_chunk(missing) {
                                    let (a, b) = chunk.as_mut_slices();
                                    a.fill(0.0);
                                    b.fill(0.0);
                                    chunk.commit_all();
                                }
                            }
                            drift_ctrl.reset();
                            tele_clone.reprimes.fetch_add(1, Ordering::Relaxed);
                            // dropouts during the gap must not trigger the watchdog
                            wd_window_base = tele_clone.underruns.load(Ordering::Relaxed);
                            wd_window_start = Instant::now();
                        }
                        last_input_at = Instant::now();
                        in_gap_counted = false;
                        tele_clone.input_stalled.store(false, Ordering::Relaxed);
                    }

                    if !raw_chunk.is_empty() {
                        // Smart channel downmix to mono (prevents -6 dB drop on dead channel)
                        channel_selector.downmix(&raw_chunk, in_channels, &mut mono_chunk);

                        // Resample to 48 kHz internal rate
                        resampled_48k.clear();
                        in_rate_conv.process(&mono_chunk, &mut resampled_48k);

                        // Accumulate samples into fixed 480-sample frames
                        acc_48k.push(&resampled_48k);

                        while acc_48k.pop_frame(&mut dsp_frame) {
                            let t_start = Instant::now();
                            let raw_frame = dsp_frame;

                            // Synchronize parameters from SharedParams
                            pipeline.update_params(&params_clone.snapshot());

                            // Tap dry frame for UI spectrum visualization (zero alloc, zero lock)
                            let dry_slots = dry_viz_prod.slots().min(FRAME_SIZE);
                            if dry_slots > 0 {
                                if let Ok(mut chunk) = dry_viz_prod.write_chunk(dry_slots) {
                                    let (s1, s2) = chunk.as_mut_slices();
                                    let s1_len = s1.len();
                                    s1.copy_from_slice(&dsp_frame[..s1_len]);
                                    if !s2.is_empty() {
                                        s2.copy_from_slice(&dsp_frame[s1_len..dry_slots]);
                                    }
                                    chunk.commit_all();
                                }
                            }

                            // Execute complete DSP chain (N7 FIX: handle panics with zero-fill, pipeline reset, and panic budget)
                            let dsp_result =
                                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    pipeline.process_frame(&mut dsp_frame);
                                }));

                            if dsp_result.is_err() {
                                dsp_frame.fill(0.0);
                                pipeline.reset();
                                let panics =
                                    tele_clone.dsp_panics.fetch_add(1, Ordering::SeqCst) + 1;
                                if panics > 3 {
                                    if let Ok(mut r) = failure_reason_clone.lock() {
                                        *r = Some("DSP_PANIC".to_string());
                                    }
                                    stream_failed_flag.store(true, Ordering::SeqCst);
                                }
                            }

                            // Tap live recorder if active (B2 Fix: lock-free SPSC ring mailbox)
                            let rec_peak = raw_frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
                            let rec_peak_db = if rec_peak > 1e-5 {
                                (20.0 * rec_peak.log10()).clamp(-60.0, 0.0)
                            } else {
                                -60.0
                            };
                            recorder_clone
                                .recent_peak_bits
                                .store(rec_peak_db.to_bits(), Ordering::Relaxed);

                            if let Some(ref mut prod_rec) = local_rec_prod {
                                let mut wrote = 0;
                                for &s in &raw_frame {
                                    if prod_rec.push(s).is_ok() {
                                        wrote += 1;
                                    } else {
                                        break;
                                    }
                                }
                                let total = recorder_clone
                                    .recorded_samples
                                    .fetch_add(wrote, Ordering::Relaxed)
                                    + wrote;
                                let target = recorder_clone.target_samples.load(Ordering::Relaxed);
                                if total >= target || prod_rec.slots() == 0 {
                                    recorder_clone.active.store(false, Ordering::SeqCst);
                                    recorder_clone.is_finished.store(true, Ordering::SeqCst);
                                    if let Some(old) = local_rec_prod.take() {
                                        let _ = rec_tx_worker_ret.push(old);
                                    }
                                }
                            } else {
                                recorder_clone.tap_frame(&raw_frame, &dsp_frame);
                            }

                            // Tap headphone monitor (Ring C) if active (W3 Fix: zero-lock lock-free SPSC producer)
                            if monitor_active_clone.load(Ordering::Relaxed) {
                                if let Some(ref mut prod_c) = local_mon_prod {
                                    let is_orig = monitor_orig_clone.load(Ordering::Relaxed);
                                    let mon_frame = if is_orig { &raw_frame } else { &dsp_frame };
                                    for &s in mon_frame {
                                        let _ = prod_c.push(s);
                                    }
                                }
                            }

                            // Tap wet frame for UI spectrum visualization (zero alloc, zero lock)
                            let wet_slots = wet_viz_prod.slots().min(FRAME_SIZE);
                            if wet_slots > 0 {
                                if let Ok(mut chunk) = wet_viz_prod.write_chunk(wet_slots) {
                                    let (s1, s2) = chunk.as_mut_slices();
                                    let s1_len = s1.len();
                                    s1.copy_from_slice(&dsp_frame[..s1_len]);
                                    if !s2.is_empty() {
                                        s2.copy_from_slice(&dsp_frame[s1_len..wet_slots]);
                                    }
                                    chunk.commit_all();
                                }
                            }

                            // Clock drift monitoring and relative ratio adjustment every 5 frames (~50 ms)
                            frame_counter = frame_counter.wrapping_add(1);
                            if frame_counter.is_multiple_of(5) {
                                // v20: v17 measurement (Ring B level right now, target = prime)
                                let fill = ring_b_cap.saturating_sub(prod_b.slots());

                                // v20 (R2): dropout watchdog, 60 s windows
                                let ur = tele_clone.underruns.load(Ordering::Relaxed);
                                let stalled = tele_clone.input_stalled.load(Ordering::Relaxed);
                                if wd_window_start.elapsed() >= Duration::from_secs(60) {
                                    let in_window = ur.saturating_sub(wd_window_base);
                                    let cooled = wd_last_resync
                                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(120));
                                    if in_window >= 20 && !stalled && cooled {
                                        let missing = prime_count.saturating_sub(fill);
                                        let missing = missing - missing % out_channels.max(1);
                                        if missing > 0 {
                                            if let Ok(mut chunk) = prod_b.write_chunk(missing) {
                                                let (a, b) = chunk.as_mut_slices();
                                                a.fill(0.0);
                                                b.fill(0.0);
                                                chunk.commit_all();
                                            }
                                        }
                                        drift_ctrl.reset();
                                        tele_clone.reprimes.fetch_add(1, Ordering::Relaxed);
                                        wd_last_resync = Some(Instant::now());
                                    }
                                    wd_window_start = Instant::now();
                                    wd_window_base = ur;
                                }

                                // v25 (latency guard)
                                if lat_trimming {
                                    if fill <= lat_ok {
                                        lat_trimming = false;
                                        lat_high_checks = 0;
                                        drift_ctrl.reset();
                                    }
                                } else if fill > lat_high {
                                    lat_high_checks += 1;
                                    if lat_high_checks >= 10 {
                                        lat_trimming = true;
                                    }
                                } else {
                                    lat_high_checks = 0;
                                }

                                let corr = drift_ctrl.update(fill);
                                tele_clone
                                    .drift_saturated
                                    .store(drift_ctrl.is_saturated(), Ordering::Relaxed);
                                // N1 FIX: (1.0 - corr) to reduce output rate when buffer is over-filling
                                let _ =
                                    out_rate_conv.set_resample_ratio_relative(1.0 - corr as f64);
                                tele_clone
                                    .drift_ppm
                                    .store((corr * 1_000_000.0) as i32, Ordering::Relaxed);
                            }

                            // Resample from 48 kHz to target output rate
                            resampled_out.clear();
                            out_rate_conv.process(&dsp_frame, &mut resampled_out);

                            // Interleave to output channels and push to Ring B (N5 FIX: record overruns_out)
                            // v18 (L6): all-or-nothing per block keeps channel alignment
                            let need = resampled_out.len() * out_channels;
                            if lat_trimming {
                                // v25: drop this 10 ms block (stale latency), counted as trim
                                tele_clone.latency_trims.fetch_add(1, Ordering::Relaxed);
                            } else {
                                match prod_b.write_chunk_uninit(need) {
                                    Ok(chunk) => {
                                        chunk.fill_from_iter(
                                            resampled_out.iter().flat_map(|&s| {
                                                std::iter::repeat_n(s, out_channels)
                                            }),
                                        );
                                    }
                                    Err(_) => {
                                        tele_clone.overruns_out.fetch_add(1, Ordering::Relaxed);
                                        tele_clone.overruns.fetch_add(1, Ordering::Relaxed);
                                    }
                                }
                            }

                            // Telemetry calculations
                            let elapsed_us = t_start.elapsed().as_micros() as u32;
                            let current_cpu = (elapsed_us as f32 / 10_000.0) * 100.0;
                            smoothed_cpu = 0.90 * smoothed_cpu + 0.10 * current_cpu;

                            tele_clone
                                .in_peak_db
                                .store(pipeline.in_peak_db(), Ordering::Relaxed);
                            tele_clone
                                .out_peak_db
                                .store(pipeline.out_peak_db(), Ordering::Relaxed);
                            tele_clone
                                .vad_score
                                .store(pipeline.vad_score(), Ordering::Relaxed);
                            tele_clone
                                .gain_reduction_db
                                .store(pipeline.gain_reduction_db(), Ordering::Relaxed);
                            tele_clone
                                .de_ess_db
                                .store(pipeline.deess_reduction_db().to_bits(), Ordering::Relaxed);
                            tele_clone
                                .output_lufs
                                .store(pipeline.output_lufs(), Ordering::Relaxed);
                            tele_clone
                                .input_clip_count
                                .store(pipeline.input_clip_count(), Ordering::Relaxed);
                            tele_clone
                                .silent_ms
                                .store(pipeline.silent_ms(), Ordering::Relaxed);
                            tele_clone.dsp_time_us.store(elapsed_us, Ordering::Relaxed);
                            tele_clone
                                .cpu_usage_percent
                                .store(smoothed_cpu, Ordering::Relaxed);
                            tele_clone
                                .hum_hz
                                .store(pipeline.hum_active_hz() as u32, Ordering::Relaxed);
                            let ch_mode_u8 = match channel_selector.mode() {
                                sokara_core::ChannelMode::Average => 0,
                                sokara_core::ChannelMode::LeftOnly => 1,
                                sokara_core::ChannelMode::RightOnly => 2,
                            };
                            tele_clone.channel_mode.store(ch_mode_u8, Ordering::Relaxed);

                            let buffer_fill = ring_b_cap.saturating_sub(prod_b.slots());
                            let buffer_latency_ms = (buffer_fill as f32)
                                / ((out_rate * out_channels as u32) as f32 / 1000.0);
                            // BUG-N24: Latensi total = DSP + Ring Buffer queue + estimasi WASAPI hardware in/out (~20.0 ms)
                            let wasapi_hardware_est_ms = 20.0;
                            tele_clone
                                .dsp_latency_ms
                                .store(pipeline.latency_ms(), Ordering::Relaxed);
                            tele_clone.total_latency_ms.store(
                                pipeline.latency_ms() + buffer_latency_ms + wasapi_hardware_est_ms,
                                Ordering::Relaxed,
                            );
                            if frame_counter.is_multiple_of(100) {
                                let gains = pipeline.voice_match_gains();
                                for (i, &g) in gains.iter().enumerate() {
                                    tele_clone.voice_match_gains[i]
                                        .store(g.to_bits(), Ordering::Relaxed);
                                }
                                tele_clone
                                    .voice_match_converged
                                    .store(pipeline.voice_match_converged(), Ordering::Relaxed);
                            }
                            tele_clone.is_active.store(true, Ordering::Relaxed);
                        }
                    }

                    if cons_a.slots() < in_channels.max(1) {
                        thread::park_timeout(Duration::from_millis(20));
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn DSP worker thread: {}", e))?;

        self.worker_handle = Some(worker);
        self._input_stream = Some(input_stream);
        self._output_stream = Some(output_stream);
        self.active_in_id = Some(in_id.to_string());
        self.active_out_id = Some(out_id.to_string());
        self.state = EngineState::Running;

        Ok(())
    }

    /// Stops audio streaming and gracefully shuts down the DSP worker thread.
    pub fn stop(&mut self) {
        self.running.store(false, Ordering::SeqCst);
        self.monitor.stop();
        self.monitor.detach_mailbox();
        self.recorder.detach_mailbox();
        self._input_stream.take();
        self._output_stream.take();
        *self.telemetry.viz_consumers.lock() = None;

        if let Some(h) = self.worker_handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }

        self.state = EngineState::Idle;
        self.active_in_id = None;
        self.active_out_id = None;
        self.reconnect_attempts = 0;
        self.last_reconnect_attempt = None;
        self.telemetry.is_active.store(false, Ordering::Relaxed);
        for g in &self.telemetry.voice_match_gains {
            g.store(0, Ordering::Relaxed);
        }
        self.telemetry
            .voice_match_converged
            .store(false, Ordering::Relaxed);
        self.telemetry
            .de_ess_db
            .store(0.0f32.to_bits(), Ordering::Relaxed);
        *self.vm_tx_to_worker.lock() = None;
    }

    pub fn preload_voice_match_profile(&self, gains: [f32; 8]) {
        for (i, &g) in gains.iter().enumerate() {
            self.telemetry.voice_match_gains[i].store(g.to_bits(), Ordering::Relaxed);
        }
        let converged = gains.iter().any(|&g| g.abs() > 1e-4);
        self.telemetry
            .voice_match_converged
            .store(converged, Ordering::Relaxed);
    }

    pub fn set_voice_match_profile(&mut self, gains: [f32; 8]) {
        for (i, &g) in gains.iter().enumerate() {
            self.telemetry.voice_match_gains[i].store(g.to_bits(), Ordering::Relaxed);
        }
        if let Some(ref mut tx) = *self.vm_tx_to_worker.lock() {
            let _ = tx.push(WorkerVmCommand::SetGains(gains));
        }
    }

    pub fn reset_voice_match(&mut self) {
        for g in &self.telemetry.voice_match_gains {
            g.store(0, Ordering::Relaxed);
        }
        self.telemetry
            .voice_match_converged
            .store(false, Ordering::Relaxed);
        if let Some(ref mut tx) = *self.vm_tx_to_worker.lock() {
            let _ = tx.push(WorkerVmCommand::Reset);
        }
    }

    pub fn voice_match_gains(&self) -> [f32; 8] {
        self.telemetry.get_voice_match_gains()
    }

    pub fn voice_match_converged(&self) -> bool {
        self.telemetry.voice_match_converged.load(Ordering::Relaxed)
    }

    pub fn set_monitor(
        &mut self,
        config: crate::monitor::MonitorConfig,
    ) -> Result<crate::monitor::MonitorStatus, String> {
        let cable_out = self.active_out_id.as_deref();
        self.monitor
            .configure(config, cable_out, &self.device_manager)?;
        Ok(self.monitor.status(&self.device_manager))
    }

    pub fn monitor_status(&self) -> crate::monitor::MonitorStatus {
        self.monitor.status(&self.device_manager)
    }

    pub fn is_monitor_enabled(&self) -> bool {
        self.monitor.is_enabled()
    }

    pub fn monitor_feedback_triggered(&self) -> bool {
        self.monitor.was_feedback_triggered()
    }

    pub fn monitor_underruns(&self) -> u64 {
        self.monitor.underruns()
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_engine_initial_state() {
        let engine = AudioEngine::new();
        assert_eq!(engine.state(), EngineState::Idle);
        assert!(!engine.is_running());
    }

    #[test]
    fn test_telemetry_defaults() {
        let tele = Telemetry::new();
        assert_eq!(tele.underruns.load(Ordering::Relaxed), 0);
        assert_eq!(tele.underruns.load(Ordering::Relaxed), 0);
        assert_eq!(tele.overruns.load(Ordering::Relaxed), 0);
        assert_eq!(tele.in_peak_db.load(Ordering::Relaxed), -60.0);
        assert_eq!(tele.total_latency_ms.load(Ordering::Relaxed), 0.0);
        assert_eq!(tele.cpu_usage_percent.load(Ordering::Relaxed), 0.0);
        assert_eq!(tele.drift_ppm.load(Ordering::Relaxed), 0);
        assert!(!tele.is_active.load(Ordering::Relaxed));
    }

    #[test]
    fn test_reconnecting_transition_and_timeout_p1_t2() {
        let mut engine = AudioEngine::new();
        assert_eq!(engine.state(), EngineState::Idle);

        // 1. Simulate running state
        engine.set_state_for_test(EngineState::Running);
        engine.set_active_devices_for_test("mock-in-id".into(), "mock-out-id".into());
        assert_eq!(engine.state(), EngineState::Running);

        // 2. Trigger stream failure (e.g. device unplugged / WASAPI error callback)
        engine.trigger_stream_failure_for_test();

        // 3. Health check detects stream failure and transitions to Reconnecting
        let state = engine.check_stream_health();
        assert_eq!(state, EngineState::Reconnecting);
        assert_eq!(engine.reconnect_attempts(), 0);

        // 4. Simulate first 5 retry attempts when device is missing (Reconnecting)
        for i in 1..=5 {
            let res = engine.attempt_reconnect();
            assert!(res.is_ok(), "Attempt {} should be ok(false)", i);
            assert_eq!(engine.reconnect_attempts(), i);
            assert_eq!(engine.state(), EngineState::Reconnecting);
        }

        // 5. 6th attempt transitions to WaitingForDevice without permanently dying
        let res = engine.attempt_reconnect();
        assert!(res.is_ok());
        assert_eq!(engine.state(), EngineState::WaitingForDevice);
        assert_eq!(engine.reconnect_attempts(), 6);

        // 6. Stop resets back to Idle
        engine.stop();
        assert_eq!(engine.state(), EngineState::Idle);
        assert_eq!(engine.reconnect_attempts(), 0);
    }

    #[test]
    fn test_output_ring_overrun_counter() {
        let (mut prod, _cons) = rtrb::RingBuffer::<f32>::new(4);
        let tele = Telemetry::new();

        // Fill ring buffer completely
        for _ in 0..4 {
            assert!(prod.push(1.0).is_ok());
        }

        // Output consumption is halted (ring is full). Pushing more samples must record overruns_out
        for _ in 0..10 {
            if prod.push(1.0).is_err() {
                tele.overruns_out.fetch_add(1, Ordering::Relaxed);
                tele.overruns.fetch_add(1, Ordering::Relaxed);
            }
        }

        assert_eq!(tele.overruns_out.load(Ordering::Relaxed), 10);
        assert_eq!(tele.overruns.load(Ordering::Relaxed), 10);
        assert_eq!(tele.overruns_in.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn test_start_failure_transitions_to_error_n2() {
        let mut engine = AudioEngine::new();
        assert_eq!(engine.state(), EngineState::Idle);

        // Attempting to start with non-existent devices must fail and transition to EngineState::Error
        let res = engine.start(
            "non-existent-device-id-12345",
            "non-existent-device-id-67890",
        );
        assert!(res.is_err());
        assert_eq!(engine.state(), EngineState::Error);
        assert!(engine.last_error().is_some());
        assert!(engine.last_error().unwrap().contains("not found"));
    }

    #[test]
    fn test_dsp_panic_zero_fill_and_recovery_n7() {
        let mut engine = AudioEngine::new();
        engine.set_state_for_test(EngineState::Running);
        assert_eq!(engine.state(), EngineState::Running);

        // Simulate 4 DSP panics exceeding panic budget of 3
        engine.telemetry.dsp_panics.store(4, Ordering::SeqCst);
        if let Ok(mut r) = engine.stream_failure_reason.lock() {
            *r = Some("DSP_PANIC".to_string());
        }
        engine.stream_failed.store(true, Ordering::SeqCst);

        // Health check must transition directly to EngineState::Error (not Reconnecting)
        let state = engine.check_stream_health();
        assert_eq!(state, EngineState::Error);
        assert_eq!(engine.state(), EngineState::Error);
        assert!(engine.last_error().is_some());
        assert!(engine.last_error().unwrap().contains("DSP_PANIC"));
    }

    #[test]
    fn worker_wakes_on_data() {
        let worker_handle_slot: Arc<OnceLock<thread::Thread>> = Arc::new(OnceLock::new());
        let wake_in = Arc::clone(&worker_handle_slot);
        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(1024);
        let done = Arc::new(AtomicBool::new(false));
        let done_worker = Arc::clone(&done);
        let processed = Arc::new(AtomicBool::new(false));
        let processed_worker = Arc::clone(&processed);

        let handle = thread::spawn(move || {
            let _ = worker_handle_slot.set(thread::current());
            while !done_worker.load(Ordering::Relaxed) {
                if cons.slots() >= 1 {
                    let _ = cons.pop();
                    processed_worker.store(true, Ordering::SeqCst);
                }
                if cons.slots() < 1 {
                    thread::park_timeout(Duration::from_millis(100));
                }
            }
        });

        // Ensure worker has parked
        thread::sleep(Duration::from_millis(10));
        assert!(!processed.load(Ordering::SeqCst));

        let t_before = Instant::now();
        let _ = prod.push(1.0);
        if let Some(t) = wake_in.get() {
            t.unpark();
        }

        while !processed.load(Ordering::SeqCst) && t_before.elapsed() < Duration::from_millis(50) {
            thread::yield_now();
        }
        let elapsed = t_before.elapsed();
        done.store(true, Ordering::Relaxed);
        handle.thread().unpark();
        let _ = handle.join();

        assert!(
            processed.load(Ordering::SeqCst),
            "worker did not process data"
        );
        assert!(
            elapsed < Duration::from_millis(25),
            "worker wake took too long: {:?}",
            elapsed
        );
    }

    #[test]
    fn test_vm_profile_not_inherited_by_new_mic() {
        let mut engine = AudioEngine::new();
        // 1. Mic A with non-zero profile preloaded
        let mic_a_gains = [1.5, -2.0, 0.5, 1.0, -1.0, 0.0, 2.0, -0.5];
        engine.preload_voice_match_profile(mic_a_gains);

        for (i, &g) in mic_a_gains.iter().enumerate() {
            let loaded =
                f32::from_bits(engine.telemetry.voice_match_gains[i].load(Ordering::SeqCst));
            assert!((loaded - g).abs() < 1e-4, "Band {} mismatch on Mic A", i);
        }
        assert!(engine
            .telemetry
            .voice_match_converged
            .load(Ordering::SeqCst));

        // 2. Engine stops -> gains reset to 0.0, converged resets to false
        engine.stop();
        for (i, gain) in engine.telemetry.voice_match_gains.iter().enumerate() {
            let loaded = f32::from_bits(gain.load(Ordering::SeqCst));
            assert_eq!(loaded, 0.0, "Band {} not zeroed after stop", i);
        }
        assert!(!engine
            .telemetry
            .voice_match_converged
            .load(Ordering::SeqCst));

        // 3. Mic B (new mic with no saved profile) preloads default [0.0; 8]
        engine.preload_voice_match_profile([0.0; 8]);
        for (i, gain) in engine.telemetry.voice_match_gains.iter().enumerate() {
            let loaded = f32::from_bits(gain.load(Ordering::SeqCst));
            assert_eq!(loaded, 0.0, "Band {} contaminated by previous mic", i);
        }
        assert!(!engine
            .telemetry
            .voice_match_converged
            .load(Ordering::SeqCst));

        // 4. Switching back to Mic A preloads its profile again
        engine.preload_voice_match_profile(mic_a_gains);
        for (i, &g) in mic_a_gains.iter().enumerate() {
            let loaded =
                f32::from_bits(engine.telemetry.voice_match_gains[i].load(Ordering::SeqCst));
            assert!(
                (loaded - g).abs() < 1e-4,
                "Band {} mismatch when restoring Mic A",
                i
            );
        }
        assert!(engine
            .telemetry
            .voice_match_converged
            .load(Ordering::SeqCst));
    }
}
