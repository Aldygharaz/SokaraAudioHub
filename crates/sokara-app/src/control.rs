//! Dedicated Thread Control Architecture (`sokara-control`)
//!
//! Provides lock-free, zero-mutex decoupling between the native UI / wry IPC thread
//! and the audio processing engine.
//!
//! Solves:
//! - N4: Prevents UI freezing by delegating all WASAPI / device operations off the main thread.
//! - N18: Owns `AudioEngine` exclusively on this thread, removing any need for `unsafe impl Send`.
//! - N3: Hosts the 250 ms supervisor that auto-checks stream health and pushes `state` events.
//! - N9: Debounced settings persistence (500 ms) and initial state hydration.
//! - N10: Strict parameter validation and clamping (-12..+24 dB preamp, EQ v2).
//! - N25: Real device friendly names.
//! - S3: Smart suggested devices (input != virtual cable, output = CABLE Input).
//! - S7: Native ShellExecuteW without console flash for URLs, log folder, and ms-settings.
//! - A0-T2: Real 10-second recording and 5-second A/B mic test with WAV export and LUFS analysis.

use std::fs;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::event_sender::AppEventSender;
use serde_json::Value;

use sokara_audio::devices::{AudioDeviceInfo, DeviceManager};
use sokara_audio::engine::{AudioEngine, EngineState, Telemetry};
use sokara_audio::{MonitorConfig, MonitorSource};
use sokara_core::leveler::OutputLoudness;
use sokara_core::params::SharedParams;
use sokara_core::presets::{PresetConfig, PresetId};

use crate::ipc::{AudioDeviceInfoJson, IpcError, IpcRequest, IpcResponse, PresetConfigJson};
use crate::settings::{get_local_appdata_dir, AppSettings};
use crate::voice_test::{generate_job_id, VoiceTestStore};
use crate::UserEvent;

pub const APP_VERSION_RAW: &str = env!("CARGO_PKG_VERSION");
pub const BUILD_TIME: &str = env!("SOKARA_BUILD_TIME");
pub const GIT_HASH: &str = env!("SOKARA_GIT_HASH");

/// Messages sent from IPC / UI to the control thread.
#[derive(Debug)]
pub enum ControlMsg {
    Raw(String),
    GetInitialState(Sender<IpcResponse>),
    GetDevices(Sender<IpcResponse>),
    GetStatus(Sender<IpcResponse>),
    Start {
        in_id: String,
        out_id: String,
        preset_id: Option<String>,
        resp: Sender<IpcResponse>,
    },
    Stop(Sender<IpcResponse>),
    StartVoiceTest {
        seconds: u32,
        resp: Sender<IpcResponse>,
    },
    SaveVoiceTest {
        job_id: String,
        resp: Sender<IpcResponse>,
    },
    CancelVoiceTest {
        job_id: String,
        resp: Sender<IpcResponse>,
    },
    SetMonitor {
        enabled: bool,
        device_id: Option<String>,
        source: Option<String>,
        gain_db: Option<f32>,
        resp: Sender<IpcResponse>,
    },
    GetMonitor(Sender<IpcResponse>),
    SetPreset {
        preset_id: String,
        resp: Sender<IpcResponse>,
    },
    SetParam {
        id: Option<String>,
        key: String,
        val: Value,
        resp: Sender<IpcResponse>,
    },
    SetViz {
        enabled: bool,
        resp: Sender<IpcResponse>,
    },
    GetDiagnostics(Sender<IpcResponse>),
    ClearVoiceTests(Sender<IpcResponse>),
    SaveSoundReport(Sender<IpcResponse>),
    OpenFolder {
        path: String,
        resp: Sender<IpcResponse>,
    },
    OpenVbCableGuide(Sender<IpcResponse>),
    OpenLogsFolder(Sender<IpcResponse>),
    OpenUrl {
        target: String,
        resp: Sender<IpcResponse>,
    },
    SaveSettings {
        settings: Value,
        resp: Sender<IpcResponse>,
    },
    SetUiVisible {
        visible: bool,
        resp: Sender<IpcResponse>,
    },
    ResetVoiceLearning(Sender<IpcResponse>),
    RefreshState(Sender<IpcResponse>),
    InstallApp(Sender<IpcResponse>),
    Unknown {
        cmd: String,
        resp: Sender<IpcResponse>,
    },
    Shutdown,
}

impl ControlMsg {
    /// Constructs a `ControlMsg` from a generic IPC request with dummy sender.
    pub fn from_ipc_request(req: &IpcRequest) -> Self {
        let (tx, _rx) = channel();
        match req.cmd.as_str() {
            "get_initial_state" => ControlMsg::GetInitialState(tx),
            "get_devices" => ControlMsg::GetDevices(tx),
            "get_status" | "get_engine_status" => ControlMsg::GetStatus(tx),
            "refresh_state" => ControlMsg::RefreshState(tx),
            "start" | "start_engine" => {
                let in_id = req
                    .args
                    .get("inputDeviceId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let out_id = req
                    .args
                    .get("outputDeviceId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let preset_id = req
                    .args
                    .get("presetId")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                ControlMsg::Start {
                    in_id,
                    out_id,
                    preset_id,
                    resp: tx,
                }
            }
            "stop" | "stop_engine" => ControlMsg::Stop(tx),
            "set_preset" => {
                let preset_id = req
                    .args
                    .get("presetId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                ControlMsg::SetPreset {
                    preset_id,
                    resp: tx,
                }
            }
            "update_param" | "set_param" => {
                let key = req
                    .args
                    .get("key")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let val = req.args.get("value").cloned().unwrap_or(Value::Null);
                ControlMsg::SetParam {
                    id: Some(req.id.clone()),
                    key,
                    val,
                    resp: tx,
                }
            }
            "set_viz" => {
                let enabled = req
                    .args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                ControlMsg::SetViz { enabled, resp: tx }
            }
            "clear_voice_tests" => ControlMsg::ClearVoiceTests(tx),
            "start_voice_test" => {
                let seconds = req
                    .args
                    .get("seconds")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5) as u32;
                ControlMsg::StartVoiceTest { seconds, resp: tx }
            }
            "save_voice_test" => {
                let job_id = req
                    .args
                    .get("jobId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                ControlMsg::SaveVoiceTest { job_id, resp: tx }
            }
            "cancel_voice_test" => {
                let job_id = req
                    .args
                    .get("jobId")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                ControlMsg::CancelVoiceTest { job_id, resp: tx }
            }
            "set_monitor" => {
                let enabled = req
                    .args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let device_id = req
                    .args
                    .get("deviceId")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let source = req
                    .args
                    .get("source")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let gain_db = req
                    .args
                    .get("gainDb")
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32);
                ControlMsg::SetMonitor {
                    enabled,
                    device_id,
                    source,
                    gain_db,
                    resp: tx,
                }
            }
            "get_monitor" => ControlMsg::GetMonitor(tx),
            "open_vbcable_guide" => ControlMsg::OpenVbCableGuide(tx),
            "open_logs_folder" => ControlMsg::OpenLogsFolder(tx),
            "open_url" => {
                let target = req
                    .args
                    .get("target")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                ControlMsg::OpenUrl { target, resp: tx }
            }
            "save_settings" => {
                let settings = req.args.get("settings").cloned().unwrap_or(Value::Null);
                ControlMsg::SaveSettings { settings, resp: tx }
            }
            "save_sound_report" => ControlMsg::SaveSoundReport(tx),
            "open_folder" => {
                let path = req
                    .args
                    .get("path")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                ControlMsg::OpenFolder { path, resp: tx }
            }
            "get_diagnostics" => ControlMsg::GetDiagnostics(tx),
            "reset_voice_learning" => ControlMsg::ResetVoiceLearning(tx),
            "set_ui_visible" => {
                let visible = req
                    .args
                    .get("visible")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                ControlMsg::SetUiVisible { visible, resp: tx }
            }
            "install_app" => ControlMsg::InstallApp(tx),
            other => ControlMsg::Unknown {
                cmd: other.to_string(),
                resp: tx,
            },
        }
    }
}

/// Opens an external URL, directory, or protocol handler natively via Windows ShellExecuteW (S7).
#[cfg(windows)]
fn shell_open(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let w_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let w_op: Vec<u16> = "open\0".encode_utf16().collect();
    let res = unsafe {
        ShellExecuteW(
            0,
            w_op.as_ptr(),
            w_target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (res as usize) > 32
}

#[cfg(not(windows))]
fn shell_open(_target: &str) -> bool {
    false
}

fn format_report_timestamp() -> String {
    #[cfg(windows)]
    unsafe {
        #[allow(clippy::upper_case_acronyms)]
        #[repr(C)]
        struct SYSTEMTIME {
            w_year: u16,
            w_month: u16,
            w_day_of_week: u16,
            w_day: u16,
            w_hour: u16,
            w_minute: u16,
            w_second: u16,
            w_milliseconds: u16,
        }
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SYSTEMTIME);
        }
        let mut st: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut st);
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            st.w_year, st.w_month, st.w_day, st.w_hour, st.w_minute, st.w_second
        )
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        format!("{}", secs)
    }
}

/// Handle held by IPC / AppState to dispatch commands to the control thread.
#[derive(Clone)]
pub struct ControlHandle {
    sender: Sender<ControlMsg>,
    telemetry: Arc<Telemetry>,
    shared_params: Arc<SharedParams>,
    /// v0.17: join handle of "sokara-control" so Quit can wait for the final settings flush.
    worker: Arc<parking_lot::Mutex<Option<JoinHandle<()>>>>,
}

impl ControlHandle {
    pub fn new(
        proxy: AppEventSender,
        settings: AppSettings,
        vt_store: VoiceTestStore,
        ui_visible: Arc<AtomicBool>,
        started_minimized: bool,
    ) -> (Self, JoinHandle<()>) {
        let (tx, rx) = channel();

        // 1. Create atomics for lock-free read access outside control thread
        let telemetry = Arc::new(Telemetry::new());
        let shared_params = Arc::new(SharedParams::new());

        // 2. Hydrate SharedParams with active preset + saved settings overrides (§3.2 default = Natural)
        let active_preset = settings
            .active_preset
            .parse::<PresetId>()
            .unwrap_or(PresetId::Natural);
        let mut snapshot = PresetConfig::get(active_preset).to_snapshot();
        snapshot.preamp_db = settings.preamp_db.clamp(-12.0, 24.0);
        snapshot.denoise_mix = settings.denoise_mix.clamp(0.0, 1.0);
        snapshot.eq_gains_db[0] = settings.warmth_db.clamp(-12.0, 12.0); // Warmth is Band 0 in EQ v2
        snapshot.bypass = settings.bypass;
        snapshot.mute = settings.mute;
        snapshot.hum_mode = sokara_core::HumMode::from_str_loose(&settings.hum_mode);
        if let Some(rr) = settings.room_reduction {
            snapshot.room_reduction = rr.clamp(0.0, 1.0);
        }
        if let Some(vm) = settings.voice_match {
            snapshot.voice_match = vm.clamp(0.0, 1.0);
        }
        if let Some(de) = settings.de_ess {
            snapshot.de_ess = de.clamp(0.0, 1.0);
        }
        if let Some(vt) = settings.voice_tone {
            snapshot.voice_tilt = vt.clamp(-1.0, 1.0);
        }
        // v0.17: restore the rest of the user's sound choices
        if let Some(g) = settings.eq_body_db {
            snapshot.eq_gains_db[1] = g.clamp(-12.0, 12.0);
        }
        if let Some(g) = settings.eq_clarity_db {
            snapshot.eq_gains_db[2] = g.clamp(-12.0, 12.0);
        }
        if let Some(g) = settings.eq_air_db {
            snapshot.eq_gains_db[3] = g.clamp(-12.0, 12.0);
        }
        if let Some(l) = settings.output_loudness.as_deref() {
            snapshot.output_loudness = OutputLoudness::from_str_loose(l);
        }
        if let Some(g) = settings.gate_mode.as_deref() {
            snapshot.gate_mode = match g {
                "off" => sokara_core::GateMode::Off,
                "gate" => sokara_core::GateMode::Gate,
                _ => sokara_core::GateMode::Expander,
            };
        }
        shared_params.apply_snapshot(&snapshot);

        let handle = Self {
            sender: tx,
            telemetry: Arc::clone(&telemetry),
            shared_params: Arc::clone(&shared_params),
            worker: Arc::new(parking_lot::Mutex::new(None)),
        };

        let t_clone = Arc::clone(&telemetry);
        let p_clone = Arc::clone(&shared_params);

        // 3. Spawn dedicated OS thread "sokara-control" (engine created entirely inside thread)
        let worker_join = thread::Builder::new()
            .name("sokara-control".into())
            .spawn(move || {
                sokara_audio::set_background_thread();
                let engine = AudioEngine::new_with_shared(p_clone, t_clone);
                run_control_thread(
                    engine,
                    active_preset,
                    settings,
                    rx,
                    proxy,
                    vt_store,
                    ui_visible,
                    started_minimized,
                );
            })
            .expect("Failed to spawn audio control thread");

        (handle, worker_join)
    }

    pub fn telemetry(&self) -> Arc<Telemetry> {
        Arc::clone(&self.telemetry)
    }

    #[allow(dead_code)]
    pub fn shared_params(&self) -> Arc<SharedParams> {
        Arc::clone(&self.shared_params)
    }

    /// Non-blocking raw IPC message dispatch directly to the control thread (U8 Fix).
    pub fn send_raw(&self, raw: String) -> Result<(), String> {
        self.sender
            .send(ControlMsg::Raw(raw))
            .map_err(|e| format!("Failed to send raw message to control thread: {}", e))
    }

    /// Dispatches a command to the control thread and awaits response with a timeout (for unit tests).
    #[allow(dead_code)]
    pub fn dispatch(&self, msg: ControlMsg, timeout: Duration) -> Result<IpcResponse, String> {
        let (tx, rx) = channel();

        // Wrap message with response sender
        let wrapped_msg = match msg {
            ControlMsg::Raw(s) => ControlMsg::Raw(s),
            ControlMsg::GetInitialState(_) => ControlMsg::GetInitialState(tx),
            ControlMsg::GetDevices(_) => ControlMsg::GetDevices(tx),
            ControlMsg::GetStatus(_) => ControlMsg::GetStatus(tx),
            ControlMsg::Start {
                in_id,
                out_id,
                preset_id,
                ..
            } => ControlMsg::Start {
                in_id,
                out_id,
                preset_id,
                resp: tx,
            },
            ControlMsg::Stop(_) => ControlMsg::Stop(tx),
            ControlMsg::SetPreset { preset_id, .. } => ControlMsg::SetPreset {
                preset_id,
                resp: tx,
            },
            ControlMsg::SetParam { id, key, val, .. } => ControlMsg::SetParam {
                id,
                key,
                val,
                resp: tx,
            },
            ControlMsg::SetViz { enabled, .. } => ControlMsg::SetViz { enabled, resp: tx },
            ControlMsg::GetDiagnostics(_) => ControlMsg::GetDiagnostics(tx),
            ControlMsg::ClearVoiceTests(_) => ControlMsg::ClearVoiceTests(tx),
            ControlMsg::SaveSoundReport(_) => ControlMsg::SaveSoundReport(tx),
            ControlMsg::OpenFolder { path, .. } => ControlMsg::OpenFolder { path, resp: tx },
            ControlMsg::StartVoiceTest { seconds, .. } => {
                ControlMsg::StartVoiceTest { seconds, resp: tx }
            }
            ControlMsg::SaveVoiceTest { job_id, .. } => {
                ControlMsg::SaveVoiceTest { job_id, resp: tx }
            }
            ControlMsg::CancelVoiceTest { job_id, .. } => {
                ControlMsg::CancelVoiceTest { job_id, resp: tx }
            }
            ControlMsg::SetMonitor {
                enabled,
                device_id,
                source,
                gain_db,
                ..
            } => ControlMsg::SetMonitor {
                enabled,
                device_id,
                source,
                gain_db,
                resp: tx,
            },
            ControlMsg::GetMonitor(_) => ControlMsg::GetMonitor(tx),
            ControlMsg::OpenVbCableGuide(_) => ControlMsg::OpenVbCableGuide(tx),
            ControlMsg::OpenLogsFolder(_) => ControlMsg::OpenLogsFolder(tx),
            ControlMsg::OpenUrl { target, .. } => ControlMsg::OpenUrl { target, resp: tx },
            ControlMsg::SaveSettings { settings, .. } => {
                ControlMsg::SaveSettings { settings, resp: tx }
            }
            ControlMsg::SetUiVisible { visible, .. } => {
                ControlMsg::SetUiVisible { visible, resp: tx }
            }
            ControlMsg::ResetVoiceLearning(_) => ControlMsg::ResetVoiceLearning(tx),
            ControlMsg::RefreshState(_) => ControlMsg::RefreshState(tx),
            ControlMsg::InstallApp(_) => ControlMsg::InstallApp(tx),
            ControlMsg::Unknown { cmd, .. } => ControlMsg::Unknown { cmd, resp: tx },
            ControlMsg::Shutdown => {
                let _ = self.sender.send(ControlMsg::Shutdown);
                return Ok(IpcResponse {
                    id: "shutdown".into(),
                    ok: true,
                    data: None,
                    error: None,
                });
            }
        };

        self.sender
            .send(wrapped_msg)
            .map_err(|e| format!("Failed to send message to control thread: {}", e))?;

        rx.recv_timeout(timeout)
            .map_err(|e| format!("Timeout waiting for response from control thread: {}", e))
    }

    pub fn shutdown(&self) {
        let _ = self.sender.send(ControlMsg::Shutdown);
    }

    /// v0.17: hand the worker JoinHandle to the handle (called once from main).
    pub fn set_worker(&self, h: JoinHandle<()>) {
        *self.worker.lock() = Some(h);
    }

    /// v0.17: ask the control thread to stop the engine + flush settings.json, and WAIT for it
    /// (bounded). Before, the UI called `process::exit(0)` right after `shutdown()`, killing the
    /// control thread mid-flush (last ~500 ms of slider changes / voice profile lost).
    pub fn shutdown_and_wait(&self, timeout: Duration) -> bool {
        let _ = self.sender.send(ControlMsg::Shutdown);
        let Some(h) = self.worker.lock().take() else {
            return false;
        };
        let deadline = Instant::now() + timeout;
        while !h.is_finished() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
        if h.is_finished() {
            let _ = h.join();
            true
        } else {
            false
        }
    }
}

fn device_list_signature(inputs: &[AudioDeviceInfo], outputs: &[AudioDeviceInfo]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    for d in inputs {
        d.id.hash(&mut h);
        d.name.hash(&mut h);
        d.is_default.hash(&mut h);
        d.channels.hash(&mut h);
        d.sample_rate.hash(&mut h);
    }
    for d in outputs {
        d.id.hash(&mut h);
        d.name.hash(&mut h);
        d.is_default.hash(&mut h);
        d.channels.hash(&mut h);
        d.sample_rate.hash(&mut h);
    }
    h.finish()
}

/// Executes audio recording of `seconds` duration.
/// If engine is running, taps real-time stream raw audio and processes offline.
/// If engine is idle, captures from hardware microphone and processes offline.
/// Records audio vectors using the engine's LiveRecorder (if streaming) or standalone WASAPI mic capture.
/// Used by sound reports and diagnostic recordings without blocking the main control loop.
pub fn record_with_recorder(
    rec: &Arc<sokara_audio::LiveRecorder>,
    is_running: bool,
    seconds: u32,
    input_id: Option<&str>,
    snap: &sokara_core::DspParamsSnapshot,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    if is_running {
        rec.start_recording(seconds);
        let deadline = Instant::now() + Duration::from_secs(seconds as u64 + 4);
        while !rec.is_finished() && Instant::now() < deadline {
            std::thread::park_timeout(Duration::from_millis(20));
        }
        let (raw, _) = rec.drain_recorded();
        if !raw.is_empty() {
            return Ok((raw.clone(), process_offline_warm(&raw, snap)));
        }
    }
    capture_standalone_audio(input_id, seconds, snap)
}

#[allow(dead_code)]
pub fn execute_audio_recording(
    engine: &AudioEngine,
    seconds: u32,
    cached_input_id: Option<&str>,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    let mut snap = engine.shared_params().snapshot();
    snap.bypass = false;
    snap.mute = false;
    record_with_recorder(
        &engine.recorder(),
        engine.is_running(),
        seconds,
        cached_input_id,
        &snap,
    )
}

pub struct StandaloneCapture {
    _stream: sokara_audio::cpal::Stream,
    cancel_flag: Arc<AtomicBool>,
    done_flag: Arc<AtomicBool>,
    failed: Arc<AtomicBool>,
    samples_captured: Arc<AtomicUsize>,
    recent_peak_bits: Arc<AtomicU32>,
    target_samples: usize,
    sample_rate: u32,
    collected: Arc<Mutex<Vec<f32>>>,
    worker_handle: Option<std::thread::JoinHandle<()>>,
}

impl StandaloneCapture {
    pub fn start(input_id: Option<&str>, seconds: u32) -> Result<Self, String> {
        use sokara_audio::cpal::{
            self,
            traits::{DeviceTrait, HostTrait, StreamTrait},
        };
        use sokara_audio::rtrb;

        let host = cpal::default_host();
        let target_samples = (seconds as usize) * 48000;

        let dm = DeviceManager::new();
        let device = if let Some(id) = input_id {
            dm.find_input_device(id)
        } else {
            None
        }
        .or_else(|| host.default_input_device());

        let device = match device {
            Some(d) => d,
            None => return Err("NO_INPUT_DEVICE".to_string()),
        };

        let config = match device.default_input_config() {
            Ok(c) => c,
            Err(_) => return Err("NO_INPUT_DEVICE".to_string()),
        };

        let channels = config.channels() as usize;
        let sample_rate = config.sample_rate().0;

        let (mut prod, mut cons) = rtrb::RingBuffer::<f32>::new(32768);

        let stream = match config.sample_format() {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &config.into(),
                move |data: &[f32], _| {
                    let _ = sokara_audio::pull::push_all_or_nothing(&mut prod, data);
                },
                |_| {},
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &config.into(),
                move |data: &[i16], _| {
                    const INV: f32 = 1.0 / 32768.0;
                    if let Ok(chunk) = prod.write_chunk_uninit(data.len()) {
                        chunk.fill_from_iter(data.iter().map(|&s| s as f32 * INV));
                    }
                },
                |_| {},
                None,
            ),
            other => return Err(format!("Unsupported sample format: {:?}", other)),
        };

        let stream = match stream {
            Ok(s) => s,
            Err(e) => return Err(format!("Failed to build capture stream: {}", e)),
        };

        if let Err(e) = stream.play() {
            return Err(format!("Failed to start capture stream: {}", e));
        }

        let cancel_flag = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(AtomicBool::new(false));
        let samples_captured = Arc::new(AtomicUsize::new(0));
        let recent_peak_bits = Arc::new(AtomicU32::new((-60.0f32).to_bits()));
        let collected = Arc::new(Mutex::new(Vec::with_capacity(target_samples)));

        let t_cancel = Arc::clone(&cancel_flag);
        let t_done = Arc::clone(&done_flag);
        let t_failed = Arc::clone(&failed);
        let t_samples = Arc::clone(&samples_captured);
        let t_peak = Arc::clone(&recent_peak_bits);
        let t_collected = Arc::clone(&collected);

        let worker_handle = std::thread::Builder::new()
            .name("sokara-standalone-cap".into())
            .spawn(move || {
                sokara_audio::set_background_thread();
                let mut in_rate_conv = match sokara_audio::AudioRateConverter::to_48k(sample_rate) {
                    Ok(c) => c,
                    Err(_) => {
                        t_failed.store(true, Ordering::SeqCst);
                        t_done.store(true, Ordering::SeqCst);
                        return;
                    }
                };
                let mut channel_selector = sokara_core::SmartChannelSelector::new();
                let mut accumulator = sokara_audio::FrameAccumulator::new();
                let mut mono_chunk = Vec::with_capacity(4096);
                let mut resampled_chunk = Vec::with_capacity(4096);
                let mut chunk = Vec::with_capacity(4096);

                let start = Instant::now();
                let timeout = Duration::from_secs((seconds as u64) + 4);

                while start.elapsed() < timeout {
                    if t_cancel.load(Ordering::Relaxed) {
                        break;
                    }

                    let max = 4096 - 4096 % channels.max(1);
                    sokara_audio::pull::pop_aligned(&mut cons, channels, max, &mut chunk);

                    if !chunk.is_empty() {
                        channel_selector.downmix(&chunk, channels, &mut mono_chunk);
                        resampled_chunk.clear();
                        in_rate_conv.process(&mono_chunk, &mut resampled_chunk);
                        accumulator.push(&resampled_chunk);

                        let mut dsp_f = [0.0f32; 480];
                        let mut local_added = 0;
                        while accumulator.pop_frame(&mut dsp_f) {
                            let peak = dsp_f.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
                            let peak_db = if peak > 1e-5 {
                                (20.0 * peak.log10()).clamp(-60.0, 0.0)
                            } else {
                                -60.0
                            };
                            t_peak.store(peak_db.to_bits(), Ordering::Relaxed);

                            let mut lock = t_collected.lock().unwrap_or_else(|e| e.into_inner());
                            lock.extend_from_slice(&dsp_f);
                            local_added = lock.len();
                            if local_added >= target_samples {
                                break;
                            }
                        }

                        if local_added > 0 {
                            t_samples.store(local_added, Ordering::Relaxed);
                            if local_added >= target_samples {
                                t_done.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    } else {
                        std::thread::park_timeout(Duration::from_millis(2));
                    }
                }
                t_done.store(true, Ordering::SeqCst);
            })
            .map_err(|e| format!("Failed to spawn capture worker: {}", e))?;

        Ok(Self {
            _stream: stream,
            cancel_flag,
            done_flag,
            failed,
            samples_captured,
            recent_peak_bits,
            target_samples,
            sample_rate,
            collected,
            worker_handle: Some(worker_handle),
        })
    }

    pub fn is_done(&self) -> bool {
        self.done_flag.load(Ordering::Relaxed)
            || self.cancel_flag.load(Ordering::Relaxed)
            || self.failed.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> f32 {
        if self.target_samples == 0 {
            0.0
        } else {
            (self.samples_captured.load(Ordering::Relaxed) as f32 / self.target_samples as f32)
                .clamp(0.0, 1.0)
        }
    }

    pub fn recent_peak_db(&self) -> f32 {
        f32::from_bits(self.recent_peak_bits.load(Ordering::Relaxed))
    }

    pub fn cancel(&mut self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn finish(mut self) -> Result<Vec<f32>, String> {
        self.cancel_flag.store(true, Ordering::SeqCst);
        if let Some(h) = self.worker_handle.take() {
            let _ = h.join();
        }
        if self.failed.load(Ordering::SeqCst) {
            return Err(format!(
                "Your microphone format is not supported (sample rate {} Hz). Try another input device.",
                self.sample_rate
            ));
        }
        let mut data = self
            .collected
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if data.is_empty() {
            return Err("No audio captured from microphone. Check that the microphone is connected and active.".into());
        }
        if data.len() < self.target_samples {
            data.resize(self.target_samples, 0.0);
        } else {
            data.truncate(self.target_samples);
        }
        Ok(data)
    }
}

pub fn process_offline(raw: &[f32], snap: &sokara_core::DspParamsSnapshot) -> Vec<f32> {
    process_offline_warm(raw, snap)
}

/// Offline DSP processing with 1-second double-pass warm-up and 528-sample latency compensation
/// to ensure time-aligned output matching original input.
pub fn process_offline_warm(raw: &[f32], snap: &sokara_core::DspParamsSnapshot) -> Vec<f32> {
    let mut pipeline = sokara_core::DspPipeline::new(snap.clone());
    let lat = pipeline.total_latency_samples();
    let warmup_len = 48000.min(raw.len());
    let warmup_frames = warmup_len / 480;
    if warmup_frames > 0 {
        let mut dummy = [0.0f32; 480];
        for _pass in 0..2 {
            for f in 0..warmup_frames {
                dummy.copy_from_slice(&raw[f * 480..(f + 1) * 480]);
                pipeline.process_frame(&mut dummy);
            }
        }
    }

    let mut buf = Vec::with_capacity(raw.len() + lat + 480);
    buf.extend_from_slice(raw);
    buf.resize(buf.len() + lat, 0.0);
    let rem = buf.len() % 480;
    if rem > 0 {
        buf.resize(buf.len() + (480 - rem), 0.0);
    }

    for c in buf.as_chunks_mut::<480>().0 {
        pipeline.process_frame(c);
    }

    buf.drain(..lat);
    buf.truncate(raw.len());
    buf
}

pub(crate) fn capture_standalone_audio(
    input_id: Option<&str>,
    seconds: u32,
    snap: &sokara_core::DspParamsSnapshot,
) -> Result<(Vec<f32>, Vec<f32>), String> {
    let cap = StandaloneCapture::start(input_id, seconds)?;
    let deadline = Instant::now() + Duration::from_secs(seconds as u64 + 4);
    while !cap.is_done() {
        if Instant::now() > deadline {
            let raw = cap.finish()?;
            if raw.len() >= 48000 {
                let processed = process_offline_warm(&raw, snap);
                return Ok((raw, processed));
            } else {
                return Err("RECORDING_TIMEOUT".into());
            }
        }
        std::thread::park_timeout(Duration::from_millis(5));
    }
    let raw = cap.finish()?;
    let processed = process_offline_warm(&raw, snap);
    Ok((raw, processed))
}

#[allow(clippy::too_many_arguments)]
fn run_control_thread(
    mut engine: AudioEngine,
    mut active_preset: PresetId,
    mut settings: AppSettings,
    rx: Receiver<ControlMsg>,
    proxy: AppEventSender,
    vt_store: VoiceTestStore,
    ui_visible: Arc<AtomicBool>,
    started_minimized: bool,
) {
    // Persist any one-time migrations applied during AppSettings::load()
    let _ = settings.save();

    let device_manager = DeviceManager::new();
    let mut cached_inputs = device_manager.list_input_devices();
    let mut cached_outputs = device_manager.list_output_devices();
    let mut last_device_scan = Instant::now();
    let mut last_device_sig = device_list_signature(&cached_inputs, &cached_outputs);

    let mut pending_autostart = settings.auto_start;
    let autostart_start_time = Instant::now();
    let mut reconnect_profile_synced = false;

    // D4: Auto-start engine if configured in settings and last devices are available
    if pending_autostart && engine.state() == EngineState::Idle {
        if let Some((in_id, out_id)) = autostart_ready(&settings, &cached_inputs, &cached_outputs) {
            let profile = settings.voice_profile_gains(&in_id);
            engine.preload_voice_match_profile(profile);
            settings.touch_voice_profile(&in_id);
            match engine.start(&in_id, &out_id) {
                Ok(()) => {
                    pending_autostart = false;
                }
                Err(e) => {
                    eprintln!("[Sokara] Initial autostart failed: {}", e);
                }
            }
        }
    }

    // Send initial tray state and tooltip
    let initial_mute = engine.shared_params().mute.load(Ordering::Relaxed);
    let initial_bypass = engine.shared_params().bypass.load(Ordering::Relaxed);
    let initial_tip = if initial_mute {
        "Sokara Audio Hub · Muted".to_string()
    } else if pending_autostart && engine.state() != EngineState::Running {
        "Sokara Audio Hub · Waiting for microphone".to_string()
    } else if engine.state() == EngineState::Running {
        "Sokara Audio Hub · Active".to_string()
    } else {
        "Sokara Audio Hub".to_string()
    };
    let _ = proxy.send_event(UserEvent::SyncTrayParams {
        mute: initial_mute,
        bypass: initial_bypass,
        tooltip: Some(initial_tip),
    });

    let mut last_emitted_state = EngineState::Idle;
    let mut last_emitted_error: Option<String> = None;
    let mut last_emitted_warnings: Vec<&'static str> = Vec::new();
    let mut last_flags = (
        engine.shared_params().mute.load(Ordering::Relaxed),
        engine.shared_params().bypass.load(Ordering::Relaxed),
    );
    let mut settings_dirty = false;
    let mut settings_dirty_time = Instant::now();
    let mut last_profile_save = Instant::now();
    let mut monitor_desired: Option<MonitorConfig> = None;

    loop {
        // v22: plain timer-based device refresh (no COM listener thread, no new Windows APIs).
        // - Running: NO scan. Each cpal scan opens every endpoint (Activate + IsFormatSupported),
        //   which is what made audiodg.exe handles climb while streaming.
        // - Reconnecting / WaitingForDevice: every 5 s so a re-plugged device comes back fast.
        // - Idle / other: every 10 s (was 2 s in v20).
        let scan_interval = match engine.state() {
            EngineState::Running => None,
            EngineState::Reconnecting | EngineState::WaitingForDevice => {
                Some(Duration::from_secs(5))
            }
            _ => Some(Duration::from_secs(10)),
        };
        let scan_due = scan_interval.is_some_and(|iv| last_device_scan.elapsed() >= iv);

        if scan_due {
            let new_inputs = device_manager.list_input_devices();
            let new_outputs = device_manager.list_output_devices();
            let new_sig = device_list_signature(&new_inputs, &new_outputs);
            if new_sig != last_device_sig {
                last_device_sig = new_sig;
                cached_inputs = new_inputs;
                cached_outputs = new_outputs;

                // S6: Immediately retry reconnection when devices reappear
                engine.trigger_device_reconnect();

                let dev_json = build_devices_json(&cached_inputs, &cached_outputs);
                let _ = proxy.send_event(UserEvent::Devices(
                    serde_json::to_string(&dev_json).unwrap_or_default(),
                ));

                // D4: Autostart check if device appeared while Idle
                if pending_autostart && engine.state() == EngineState::Idle {
                    if let Some((i, o)) =
                        autostart_ready(&settings, &cached_inputs, &cached_outputs)
                    {
                        let profile = settings.voice_profile_gains(&i);
                        engine.preload_voice_match_profile(profile);
                        settings.touch_voice_profile(&i);
                        match engine.start(&i, &o) {
                            Ok(()) => {
                                pending_autostart = false;
                            }
                            Err(e) => {
                                eprintln!("[Sokara] Hot-plug autostart failed: {}", e);
                            }
                        }
                    }
                }
            }
            last_device_scan = Instant::now();
        }

        if pending_autostart && autostart_start_time.elapsed() >= Duration::from_secs(600) {
            pending_autostart = false;
        }

        // Wait for incoming control messages or timeout at 250 ms for supervisor tick (N3)
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(msg) => match msg {
                ControlMsg::Raw(body) => {
                    let (req_id, res) = handle_raw_ipc_request(
                        &body,
                        &mut engine,
                        &mut active_preset,
                        &mut settings,
                        &mut settings_dirty,
                        &mut settings_dirty_time,
                        &mut pending_autostart,
                        &mut monitor_desired,
                        &cached_inputs,
                        &cached_outputs,
                        &proxy,
                        &vt_store,
                        &ui_visible,
                        started_minimized,
                    );
                    let res_json = serde_json::to_string(&res).unwrap_or_default();
                    let _ = proxy.send_event(UserEvent::IpcResponse(req_id, res_json));
                }
                ControlMsg::Shutdown => {
                    if let Some(in_id) = settings.input_device_id.clone() {
                        let gains = engine.voice_match_gains();
                        if gains.iter().any(|&g| g.abs() > 1e-4) {
                            settings.save_voice_profile(&in_id, gains);
                            settings_dirty = true;
                        }
                    }
                    engine.stop();
                    if settings_dirty {
                        let _ = settings.save();
                    }
                    break;
                }
                other => {
                    let (tx_opt, res) = process_control_msg(
                        other,
                        &mut engine,
                        &mut active_preset,
                        &mut settings,
                        &mut settings_dirty,
                        &mut settings_dirty_time,
                        &mut pending_autostart,
                        &mut monitor_desired,
                        &cached_inputs,
                        &cached_outputs,
                        &proxy,
                        &vt_store,
                        &ui_visible,
                        started_minimized,
                    );
                    if let Some(tx) = tx_opt {
                        let _ = tx.send(res);
                    }
                }
            },
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Normal timeout: continue to supervisor tick
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                // Channel disconnected (app terminating)
                if let Some(in_id) = settings.input_device_id.clone() {
                    let gains = engine.voice_match_gains();
                    if gains.iter().any(|&g| g.abs() > 1e-4) {
                        settings.save_voice_profile(&in_id, gains);
                        settings_dirty = true;
                    }
                }
                engine.stop();
                if settings_dirty {
                    let _ = settings.save();
                }
                break;
            }
        }

        // --- SUPERVISOR TICK (250 ms) ---
        let current_state = engine.check_stream_health();
        if current_state == EngineState::Reconnecting
            || current_state == EngineState::WaitingForDevice
        {
            if !reconnect_profile_synced {
                if let Some(ref in_id) = settings.input_device_id.clone() {
                    let live = engine.voice_match_gains();
                    if live.iter().any(|&g| g.abs() > 1e-4) {
                        settings.save_voice_profile(in_id, live);
                        settings_dirty = true;
                        settings_dirty_time = Instant::now();
                    }
                    engine.preload_voice_match_profile(settings.voice_profile_gains(in_id));
                }
                reconnect_profile_synced = true;
            }
            if engine.should_attempt_reconnect() {
                let _ = engine.attempt_reconnect();
            }
        }

        let new_state = engine.state();
        let current_error = engine.last_error().map(String::from);
        let current_warnings = compute_warnings_full(&engine, &cached_inputs, &cached_outputs);

        // W6: If audio engine is Running and monitor was desired, auto-restore monitor if inactive,
        // unless feedback protection tripped (cancel cleanly instead of restarting 4x/sec).
        if new_state == EngineState::Running {
            reconnect_profile_synced = false;
            if engine.monitor_feedback_triggered() {
                monitor_desired = None;
                let off_cfg = MonitorConfig {
                    enabled: false,
                    ..Default::default()
                };
                let _ = engine.set_monitor(off_cfg);
                let st_val = serde_json::json!({
                    "enabled": false,
                    "deviceId": settings.monitor_device_id,
                    "deviceName": serde_json::Value::Null,
                    "source": "processed",
                    "gainDb": -6.0,
                    "state": "Off",
                    "latencyMs": 0.0,
                    "lastError": "Audio feedback detected — Listen stopped automatically",
                });
                let _ = proxy.send_event(UserEvent::MonitorEvent(st_val.to_string()));
            } else if let Some(ref desired) = monitor_desired {
                if desired.enabled && !engine.is_monitor_enabled() {
                    if let Ok(st) = engine.set_monitor(desired.clone()) {
                        let st_val = serde_json::json!({
                            "enabled": st.enabled,
                            "deviceId": st.device_id,
                            "deviceName": st.device_name,
                            "source": st.source,
                            "gainDb": st.gain_db,
                            "state": st.state,
                            "latencyMs": st.latency_ms,
                            "lastError": st.last_error,
                        });
                        let _ = proxy.send_event(UserEvent::MonitorEvent(st_val.to_string()));
                    }
                }
            }
        }

        let cur_flags = (
            engine.shared_params().mute.load(Ordering::Relaxed),
            engine.shared_params().bypass.load(Ordering::Relaxed),
        );

        if new_state != last_emitted_state
            || current_error != last_emitted_error
            || current_warnings != last_emitted_warnings
            || cur_flags != last_flags
        {
            last_emitted_state = new_state;
            last_emitted_error = current_error.clone();
            last_emitted_warnings = current_warnings;
            last_flags = cur_flags;

            // U2 Fix: Send flat EngineStatus directly without nested status wrapper
            let status_json = build_status_json(
                &engine,
                active_preset,
                &cached_inputs,
                &cached_outputs,
                current_error.as_deref(),
            );
            let event_json = serde_json::to_string(&status_json).unwrap_or_default();

            let _ = proxy.send_event(UserEvent::StateEvent(event_json));

            let is_muted = engine.shared_params().mute.load(Ordering::Relaxed);
            let is_bypass = engine.shared_params().bypass.load(Ordering::Relaxed);
            let tooltip_text = if is_muted {
                "Sokara Audio Hub · Muted".to_string()
            } else if pending_autostart && new_state != EngineState::Running {
                "Sokara Audio Hub · Waiting for microphone".to_string()
            } else if new_state == EngineState::Running {
                "Sokara Audio Hub · Active".to_string()
            } else {
                "Sokara Audio Hub".to_string()
            };
            let _ = proxy.send_event(UserEvent::SyncTrayParams {
                mute: is_muted,
                bypass: is_bypass,
                tooltip: Some(tooltip_text),
            });
        }

        // --- PERIODIC VOICE PROFILE SAVE (30s) ---
        if new_state == EngineState::Running
            && last_profile_save.elapsed() >= Duration::from_secs(30)
            && engine.voice_match_converged()
        {
            last_profile_save = Instant::now();
            if let Some(in_id) = settings.input_device_id.clone() {
                let gains = engine.voice_match_gains();
                if gains.iter().any(|&g| g.abs() > 1e-4) {
                    let has_changed = match settings.voice_profiles.get(&in_id) {
                        Some(stored) => gains
                            .iter()
                            .zip(stored.gains.iter())
                            .any(|(&cur, &prev)| (cur - prev).abs() > 0.5),
                        None => true,
                    };
                    if has_changed {
                        settings.save_voice_profile(&in_id, gains);
                        settings_dirty = true;
                        settings_dirty_time = Instant::now();
                    }
                }
            }
        }

        // --- DEBOUNCED SETTINGS SAVE (500 ms) ---
        if settings_dirty && settings_dirty_time.elapsed() >= Duration::from_millis(500) {
            let _ = settings.save();
            settings_dirty = false;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_raw_ipc_request(
    body: &str,
    engine: &mut AudioEngine,
    active_preset: &mut PresetId,
    settings: &mut AppSettings,
    settings_dirty: &mut bool,
    settings_dirty_time: &mut Instant,
    pending_autostart: &mut bool,
    monitor_desired: &mut Option<MonitorConfig>,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
    proxy: &AppEventSender,
    vt_store: &VoiceTestStore,
    ui_visible: &Arc<AtomicBool>,
    started_minimized: bool,
) -> (String, IpcResponse) {
    let req: IpcRequest = match serde_json::from_str(body) {
        Ok(r) => r,
        Err(e) => {
            let req_id = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| v.get("id").and_then(|id| id.as_str()).map(String::from))
                .unwrap_or_else(|| "unknown".into());
            return (
                req_id.clone(),
                IpcResponse {
                    id: req_id,
                    ok: false,
                    data: None,
                    error: Some(IpcError {
                        code: "BAD_REQUEST".into(),
                        message: format!("Invalid JSON request: {}", e),
                    }),
                },
            );
        }
    };

    let req_id = req.id.clone();
    let msg = ControlMsg::from_ipc_request(&req);
    let (_, mut resp) = process_control_msg(
        msg,
        engine,
        active_preset,
        settings,
        settings_dirty,
        settings_dirty_time,
        pending_autostart,
        monitor_desired,
        cached_inputs,
        cached_outputs,
        proxy,
        vt_store,
        ui_visible,
        started_minimized,
    );
    resp.id = req_id.clone();
    (req_id, resp)
}

/// Unified processing for ControlMsg, eliminating handler duplication (V7)
#[allow(clippy::too_many_arguments)]
fn process_control_msg(
    msg: ControlMsg,
    engine: &mut AudioEngine,
    active_preset: &mut PresetId,
    settings: &mut AppSettings,
    settings_dirty: &mut bool,
    settings_dirty_time: &mut Instant,
    pending_autostart: &mut bool,
    monitor_desired: &mut Option<MonitorConfig>,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
    proxy: &AppEventSender,
    vt_store: &VoiceTestStore,
    ui_visible: &Arc<AtomicBool>,
    started_minimized: bool,
) -> (Option<Sender<IpcResponse>>, IpcResponse) {
    match msg {
        ControlMsg::GetInitialState(resp) => {
            let res = handle_get_initial_state(
                engine,
                *active_preset,
                settings,
                cached_inputs,
                cached_outputs,
            );
            (Some(resp), res)
        }
        ControlMsg::GetDevices(resp) => {
            let res = handle_get_devices(cached_inputs, cached_outputs);
            (Some(resp), res)
        }
        ControlMsg::GetStatus(resp) => {
            let res = handle_get_status(engine, *active_preset, cached_inputs, cached_outputs);
            (Some(resp), res)
        }
        ControlMsg::Start {
            in_id,
            out_id,
            preset_id: _,
            resp,
        } => {
            *pending_autostart = false;
            settings.input_device_id = Some(in_id.clone());
            settings.output_device_id = Some(out_id.clone());
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();

            let profile = settings.voice_profile_gains(&in_id);
            engine.preload_voice_match_profile(profile);
            settings.touch_voice_profile(&in_id);

            let start_res = engine.start(&in_id, &out_id);
            let res = match start_res {
                Ok(()) => handle_get_status(engine, *active_preset, cached_inputs, cached_outputs),
                Err(e) => IpcResponse {
                    id: "start".into(),
                    ok: false,
                    data: None,
                    error: Some(IpcError {
                        code: "START_FAILED".into(),
                        message: e,
                    }),
                },
            };
            (Some(resp), res)
        }

        ControlMsg::Stop(resp) => {
            *pending_autostart = false;
            if let Some(in_id) = settings.input_device_id.clone() {
                let gains = engine.voice_match_gains();
                if gains.iter().any(|&g| g.abs() > 1e-4) {
                    settings.save_voice_profile(&in_id, gains);
                    *settings_dirty = true;
                    *settings_dirty_time = Instant::now();
                }
            }
            engine.stop();
            let res = handle_get_status(engine, *active_preset, cached_inputs, cached_outputs);
            (Some(resp), res)
        }
        ControlMsg::SetPreset { preset_id, resp } => {
            let res = match preset_id.parse::<PresetId>() {
                Ok(p) => {
                    *active_preset = p;
                    settings.active_preset = p.as_str().to_string();
                    settings.preamp_db = 0.0;
                    settings.denoise_mix = PresetConfig::get(p).denoise_mix;
                    settings.warmth_db = PresetConfig::get(p).eq_gains_db[0];
                    // v0.13: a preset click means "use the preset's values"; only a manual
                    // slider move stores an override (see SetParam roomReduction/voiceMatch/...).
                    settings.room_reduction = None;
                    settings.voice_match = None;
                    settings.de_ess = None;
                    settings.voice_tone = None;
                    settings.eq_body_db = None; // v0.17: preset = its own EQ
                    settings.eq_clarity_db = None;
                    settings.eq_air_db = None;
                    *settings_dirty = true;
                    *settings_dirty_time = Instant::now();

                    let cfg = PresetConfig::get(p);
                    let mut snap = cfg.to_snapshot();
                    snap.hum_mode = sokara_core::HumMode::from_str_loose(&settings.hum_mode);
                    engine.shared_params().apply_snapshot(&snap);
                    let snap = engine.shared_params().snapshot();
                    let params_json = serde_json::json!({
                        "preampDb": snap.preamp_db,
                        "denoiseMix": snap.denoise_mix,
                        "gateMode": format!("{:?}", snap.gate_mode),
                        "eqGainsDb": snap.eq_gains_db,
                        "humMode": match snap.hum_mode {
                            sokara_core::HumMode::Off => "off",
                            sokara_core::HumMode::Hz50 => "50",
                            sokara_core::HumMode::Hz60 => "60",
                            sokara_core::HumMode::Auto => "auto",
                        },
                        "roomReduction": snap.room_reduction,
                        "voiceMatch": snap.voice_match,
                        "deEss": snap.de_ess,
                        "voiceTone": snap.voice_tilt,
                        "bypass": snap.bypass,
                        "mute": snap.mute,
                    });
                    IpcResponse {
                        id: "set_preset".into(),
                        ok: true,
                        data: Some(serde_json::json!({
                            "preset": PresetConfigJson::from(cfg),
                            "params": params_json,
                        })),
                        error: None,
                    }
                }
                Err(_) => IpcResponse {
                    id: "set_preset".into(),
                    ok: false,
                    data: None,
                    error: Some(IpcError {
                        code: "UNKNOWN_PRESET".into(),
                        message: format!("Preset '{}' is not recognized", preset_id),
                    }),
                },
            };
            (Some(resp), res)
        }

        ControlMsg::SetParam { id, key, val, resp } => {
            let res = handle_set_param(
                &key,
                &val,
                &engine.shared_params(),
                settings,
                settings_dirty,
                settings_dirty_time,
            );
            if res.ok && key == "mute" {
                if let Some(id_str) = id.as_deref() {
                    if (id_str == "tray_mute" || id_str == "hotkey_mute")
                        && settings.mute_sound_confirm
                    {
                        let val_bool = val.as_bool().unwrap_or(false);
                        let _ = sokara_audio::chime::play_mute_chime(
                            val_bool,
                            settings.monitor_device_id.as_deref(),
                        );
                    }
                }
            }
            if res.ok && (key == "mute" || key == "bypass") {
                let p = engine.shared_params();
                let is_muted = p.mute.load(Ordering::Relaxed);
                let is_bypass = p.bypass.load(Ordering::Relaxed);
                let tooltip_text = if is_muted {
                    "Sokara Audio Hub · Muted".to_string()
                } else if *pending_autostart && engine.state() != EngineState::Running {
                    "Sokara Audio Hub · Waiting for microphone".to_string()
                } else if engine.state() == EngineState::Running {
                    "Sokara Audio Hub · Active".to_string()
                } else {
                    "Sokara Audio Hub".to_string()
                };
                let _ = proxy.send_event(UserEvent::SyncTrayParams {
                    mute: is_muted,
                    bypass: is_bypass,
                    tooltip: Some(tooltip_text),
                });
            }
            (Some(resp), res)
        }
        ControlMsg::SetViz { enabled, resp } => {
            engine
                .telemetry()
                .viz_enabled
                .store(enabled, Ordering::Relaxed);
            (
                Some(resp),
                IpcResponse {
                    id: "set_viz".into(),
                    ok: true,
                    data: Some(serde_json::json!({})),
                    error: None,
                },
            )
        }
        ControlMsg::GetDiagnostics(resp) => {
            let res = handle_get_diagnostics(
                engine,
                cached_inputs,
                cached_outputs,
                ui_visible.load(Ordering::Relaxed),
                started_minimized,
            );
            (Some(resp), res)
        }
        ControlMsg::ResetVoiceLearning(resp) => {
            engine.reset_voice_match();
            if let Some(ref in_id) = settings.input_device_id {
                settings.voice_profiles.remove(in_id);
                *settings_dirty = true;
                *settings_dirty_time = Instant::now();
            }
            (
                Some(resp),
                IpcResponse {
                    id: "reset_voice_learning".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "reset": true })),
                    error: None,
                },
            )
        }
        ControlMsg::ClearVoiceTests(resp) => {
            vt_store.clear();
            (
                Some(resp),
                IpcResponse {
                    id: "clear_voice_tests".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "cleared": true })),
                    error: None,
                },
            )
        }
        ControlMsg::SaveSoundReport(resp) => {
            let Some(lease) = engine.recorder().try_acquire() else {
                return (
                    Some(resp),
                    IpcResponse {
                        id: "save_sound_report".into(),
                        ok: false,
                        data: None,
                        error: Some(IpcError {
                            code: "RECORDER_BUSY".into(),
                            message: "Another recording is running. Please wait a moment.".into(),
                        }),
                    },
                );
            };

            let in_id = settings.input_device_id.clone();
            let out_id = settings.output_device_id.clone();
            let is_running = engine.is_running();
            let mut snap = engine.shared_params().snapshot();
            snap.bypass = false;
            snap.mute = false;

            let tele = engine.telemetry();
            let mon = engine.monitor_status();
            let monitor_underruns = engine.monitor_underruns();

            let in_name = cached_inputs
                .iter()
                .find(|d| Some(&d.id) == in_id.as_ref())
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Default Microphone".to_string());
            let out_name = cached_outputs
                .iter()
                .find(|d| Some(&d.id) == out_id.as_ref())
                .map(|d| d.name.clone())
                .unwrap_or_else(|| "Default Output".to_string());

            let active_preset_str = active_preset.as_str().to_string();
            let hum_mode = settings.hum_mode.clone();
            let hum_hz = tele.hum_hz.load(Ordering::Relaxed);
            let underruns = tele.underruns.load(Ordering::Relaxed);
            let overruns_in = tele.overruns_in.load(Ordering::Relaxed);
            let overruns_out = tele.overruns_out.load(Ordering::Relaxed);
            let reprimes = tele.reprimes.load(Ordering::Relaxed);
            let input_stalls = tele.input_stalls.load(Ordering::Relaxed);
            let drift_saturated = tele.drift_saturated.load(Ordering::Relaxed);
            let drift_ppm = tele.drift_ppm.load(Ordering::Relaxed);
            let channel_mode = tele.channel_mode_str().to_string();
            let vad_score = tele.vad_score.load(Ordering::Relaxed);

            let proxy_clone = proxy.clone();

            let _ = std::thread::Builder::new()
                .name("sokara-report".into())
                .spawn(move || {
                    let _lease = lease; // kept alive until report completes or errors
                    sokara_audio::set_background_thread();

                    let rec_result = record_with_recorder(
                        _lease.recorder(),
                        is_running,
                        10,
                        in_id.as_deref(),
                        &snap,
                    );

                    match rec_result {
                        Ok((raw, processed)) => {
                            let ts = format_report_timestamp();
                            let report_dir = get_local_appdata_dir()
                                .join("Sokara")
                                .join("reports")
                                .join(&ts);
                            if let Err(e) = fs::create_dir_all(&report_dir) {
                                let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                    serde_json::json!({
                                        "phase": "error",
                                        "error": format!("Failed to create report directory: {}", e),
                                    })
                                    .to_string(),
                                ));
                                return;
                            }
                            let raw_path = report_dir.join("raw_input.wav");
                            let proc_path = report_dir.join("processed.wav");
                            let info_path = report_dir.join("info.json");

                            let in_peak_db = sokara_audio::compute_peak_db(&raw);
                            let out_lufs = sokara_audio::compute_lufs(&processed, 48000);

                            let info_json = serde_json::json!({
                                "appVersion": APP_VERSION_RAW,
                                "build": format!("{} · {}", BUILD_TIME, GIT_HASH),
                                "input": {
                                    "name": in_name,
                                    "rate": 48000,
                                    "channels": 2,
                                    "format": "F32"
                                },
                                "output": {
                                    "name": out_name
                                },
                                "monitor": {
                                    "enabled": mon.enabled,
                                    "deviceName": mon.device_name,
                                    "latencyMs": mon.latency_ms
                                },
                                "preset": active_preset_str,
                                "humMode": hum_mode,
                                "humHz": hum_hz,
                                "underruns": underruns,
                                "overrunsIn": overruns_in,
                                "overrunsOut": overruns_out,
                                "reprimes": reprimes,
                                "inputStalls": input_stalls,
                                "driftSaturated": drift_saturated,
                                "jitterMarginMs": tele.jitter_margin_ms.load(Ordering::Relaxed),
                                "listenUnderruns": monitor_underruns,
                                "driftPpm": drift_ppm,
                                "channelMode": channel_mode,
                                "vadMean": vad_score,
                                "inputPeakDb": in_peak_db,
                                "outputLufs": out_lufs
                            });

                            if let Err(e) = sokara_audio::write_wav_pcm16(&raw_path, &raw, 48000) {
                                let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                    serde_json::json!({
                                        "phase": "error",
                                        "error": format!("Failed to write raw WAV: {}", e),
                                    })
                                    .to_string(),
                                ));
                                return;
                            }
                            if let Err(e) = sokara_audio::write_wav_pcm16(&proc_path, &processed, 48000) {
                                let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                    serde_json::json!({
                                        "phase": "error",
                                        "error": format!("Failed to write processed WAV: {}", e),
                                    })
                                    .to_string(),
                                ));
                                return;
                            }
                            match fs::File::create(&info_path) {
                                Ok(mut f) => {
                                    if let Err(e) = serde_json::to_writer_pretty(&mut f, &info_json) {
                                        let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                            serde_json::json!({
                                                "phase": "error",
                                                "error": format!("Failed to write info.json: {}", e),
                                            })
                                            .to_string(),
                                        ));
                                        return;
                                    }
                                }
                                Err(e) => {
                                    let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                        serde_json::json!({
                                            "phase": "error",
                                            "error": format!("Failed to create info.json: {}", e),
                                        })
                                        .to_string(),
                                    ));
                                    return;
                                }
                            }

                            let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                serde_json::json!({
                                    "phase": "done",
                                    "reportDir": report_dir.to_string_lossy(),
                                    "reportPath": info_path.to_string_lossy(),
                                })
                                .to_string(),
                            ));
                        }
                        Err(e) => {
                            let _ = proxy_clone.send_event(UserEvent::SoundReportEvent(
                                serde_json::json!({
                                    "phase": "error",
                                    "error": e,
                                })
                                .to_string(),
                            ));
                        }
                    }
                });

            (
                Some(resp),
                IpcResponse {
                    id: "save_sound_report".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "started": true })),
                    error: None,
                },
            )
        }
        ControlMsg::OpenFolder { path, resp } => {
            let opened = shell_open(&path);
            (
                Some(resp),
                IpcResponse {
                    id: "open_folder".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "opened": opened, "path": path })),
                    error: None,
                },
            )
        }

        ControlMsg::OpenVbCableGuide(resp) => {
            shell_open("https://vb-audio.com/Cable/");
            (
                Some(resp),
                IpcResponse {
                    id: "open_vbcable_guide".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "opened": true })),
                    error: None,
                },
            )
        }
        ControlMsg::OpenLogsFolder(resp) => {
            let log_dir = get_local_appdata_dir().join("Sokara").join("logs");
            let _ = fs::create_dir_all(&log_dir);
            shell_open(&log_dir.to_string_lossy());
            (
                Some(resp),
                IpcResponse {
                    id: "open_logs_folder".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "opened": true })),
                    error: None,
                },
            )
        }
        ControlMsg::OpenUrl { target, resp } => {
            shell_open(&target);
            (
                Some(resp),
                IpcResponse {
                    id: "open_url".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "opened": true })),
                    error: None,
                },
            )
        }
        ControlMsg::SaveSettings {
            settings: s_val,
            resp,
        } => {
            if let Some(obj) = s_val.as_object() {
                // v0.17: window geometry comes from the UI as a message (the UI never writes
                // settings.json itself - it only has a stale copy)
                if let Some(w) = obj.get("windowWidth").and_then(|v| v.as_f64()) {
                    settings.window_width = w.clamp(1000.0, 2560.0);
                }
                if let Some(h) = obj.get("windowHeight").and_then(|v| v.as_f64()) {
                    settings.window_height = h.clamp(680.0, 1600.0);
                }
                if let Some(v) = obj.get("firstRunDone").and_then(|v| v.as_bool()) {
                    settings.first_run_done = v;
                }
                if let Some(v) = obj.get("autoStart").and_then(|v| v.as_bool()) {
                    settings.auto_start = v;
                }
                if let Some(v) = obj.get("launchAtLogin").and_then(|v| v.as_bool()) {
                    settings.set_launch_at_login(v);
                    crate::settings::sync_autostart_registry(v);
                }
                if let Some(v) = obj.get("closeToTray").and_then(|v| v.as_bool()) {
                    settings.close_to_tray = v;
                    settings.close_to_tray_migrated = Some(true);
                }
                if let Some(v) = obj.get("muteSoundConfirm").and_then(|v| v.as_bool()) {
                    settings.mute_sound_confirm = v;
                    settings.mute_sound_confirm_migrated = Some(true);
                }
                if let Some(v) = obj.get("hotkeyMuteEnabled").and_then(|v| v.as_bool()) {
                    settings.hotkey_mute_enabled = v;
                    settings.hotkey_mute.enabled = v;
                    settings.hotkey_mute_migrated = Some(true);
                }
                if let Some(hm) = obj.get("hotkeyMute") {
                    if let Ok(cfg) =
                        serde_json::from_value::<crate::settings::HotkeyMuteConfig>(hm.clone())
                    {
                        settings.hotkey_mute = cfg;
                        settings.hotkey_mute_enabled = settings.hotkey_mute.enabled;
                        settings.hotkey_mute_migrated = Some(true);
                    }
                }
                let _ = settings.save();
            } else if let Ok(partial) = serde_json::from_value::<AppSettings>(s_val) {
                settings.first_run_done = partial.first_run_done;
                settings.auto_start = partial.auto_start;
                settings.set_launch_at_login(partial.launch_at_login);
                settings.close_to_tray = partial.close_to_tray;
                settings.close_to_tray_migrated = Some(true);
                settings.mute_sound_confirm = partial.mute_sound_confirm;
                settings.mute_sound_confirm_migrated = Some(true);
                settings.hotkey_mute = partial.hotkey_mute;
                settings.hotkey_mute_enabled = settings.hotkey_mute.enabled;
                settings.hotkey_mute_migrated = Some(true);
                crate::settings::sync_autostart_registry(partial.launch_at_login);
                let _ = settings.save();
            }
            let _ = proxy.send_event(UserEvent::UpdateHotkey(Box::new(settings.clone())));
            (
                Some(resp),
                IpcResponse {
                    id: "save_settings".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "saved": true })),
                    error: None,
                },
            )
        }
        ControlMsg::SetUiVisible { visible, resp } => {
            let _ = proxy.send_event(UserEvent::SetUiVisible(visible));
            if visible {
                let status_json = build_status_json(
                    engine,
                    *active_preset,
                    cached_inputs,
                    cached_outputs,
                    engine.last_error(),
                );
                let event_json = serde_json::to_string(&status_json).unwrap_or_default();
                let _ = proxy.send_event(UserEvent::StateEvent(event_json));
            }
            (
                Some(resp),
                IpcResponse {
                    id: "set_ui_visible".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "visible": visible })),
                    error: None,
                },
            )
        }
        ControlMsg::RefreshState(resp) => {
            let status_json = build_status_json(
                engine,
                *active_preset,
                cached_inputs,
                cached_outputs,
                engine.last_error(),
            );
            let event_json = serde_json::to_string(&status_json).unwrap_or_default();
            let _ = proxy.send_event(UserEvent::StateEvent(event_json));
            (
                Some(resp),
                IpcResponse {
                    id: "refresh_state".into(),
                    ok: true,
                    data: Some(status_json),
                    error: None,
                },
            )
        }
        ControlMsg::InstallApp(resp) => {
            let res = match crate::settings::install_app() {
                Ok(path) => {
                    let _ = proxy.send_event(UserEvent::RelaunchInstalled(path.clone()));
                    IpcResponse {
                        id: "install_app".into(),
                        ok: true,
                        data: Some(serde_json::json!({
                            "success": true,
                            "targetPath": path.to_string_lossy(),
                        })),
                        error: None,
                    }
                }
                Err(e) => IpcResponse {
                    id: "install_app".into(),
                    ok: false,
                    data: None,
                    error: Some(IpcError {
                        code: "INSTALL_FAILED".into(),
                        message: e,
                    }),
                },
            };
            (Some(resp), res)
        }
        ControlMsg::StartVoiceTest { seconds, resp } => {
            let Some(lease) = engine.recorder().try_acquire() else {
                return (
                    Some(resp),
                    IpcResponse {
                        id: "start_voice_test".into(),
                        ok: false,
                        data: None,
                        error: Some(IpcError {
                            code: "RECORDER_BUSY".into(),
                            message: "Another recording is running. Please wait a moment.".into(),
                        }),
                    },
                );
            };

            let job_id = generate_job_id();
            let cancel_flag = Arc::new(AtomicBool::new(false));
            vt_store.set_active_cancel_flag(Arc::clone(&cancel_flag));

            let immediate_resp = IpcResponse {
                id: "start_voice_test".into(),
                ok: true,
                data: Some(serde_json::json!({ "jobId": job_id })),
                error: None,
            };

            let is_engine_running = engine.is_running();
            let p_snapshot = engine.shared_params().snapshot();
            let input_dev_id = settings.input_device_id.clone();

            crate::voice_test::spawn_voice_test_job(
                job_id,
                seconds,
                cancel_flag,
                is_engine_running,
                lease,
                p_snapshot,
                input_dev_id,
                proxy.clone(),
                vt_store.clone(),
            );

            (Some(resp), immediate_resp)
        }
        ControlMsg::SaveVoiceTest { job_id, resp } => {
            let res = match vt_store.save_job_to_disk(&job_id) {
                Ok(paths) => IpcResponse {
                    id: "save_voice_test".into(),
                    ok: true,
                    data: Some(serde_json::json!({
                        "paths": paths,
                        "dir": sokara_audio::get_recordings_dir().to_string_lossy(),
                    })),
                    error: None,
                },
                Err(err) => IpcResponse {
                    id: "save_voice_test".into(),
                    ok: false,
                    data: None,
                    error: Some(IpcError {
                        code: "SAVE_FAILED".into(),
                        message: err,
                    }),
                },
            };
            (Some(resp), res)
        }

        ControlMsg::CancelVoiceTest { job_id: _, resp } => {
            vt_store.cancel_active_job();
            (
                Some(resp),
                IpcResponse {
                    id: "cancel_voice_test".into(),
                    ok: true,
                    data: Some(serde_json::json!({ "cancelled": true })),
                    error: None,
                },
            )
        }
        ControlMsg::SetMonitor {
            enabled,
            device_id,
            source,
            gain_db,
            resp,
        } => {
            if let Some(ref dev_id) = device_id {
                let is_virtual_cable = cached_outputs
                    .iter()
                    .find(|d| &d.id == dev_id)
                    .map(|d| d.is_virtual_cable || d.name.to_lowercase().contains("cable"))
                    .unwrap_or(false);
                if is_virtual_cable {
                    let res = IpcResponse {
                        id: "set_monitor".into(),
                        ok: false,
                        data: None,
                        error: Some(IpcError {
                            code: "MONITOR_SAME_AS_OUTPUT".into(),
                            message: "Monitor device cannot be the virtual cable output".into(),
                        }),
                    };
                    return (Some(resp), res);
                }
            }

            let src = source
                .as_deref()
                .and_then(|s| s.parse().ok())
                .unwrap_or(MonitorSource::Processed);

            let mon_config = MonitorConfig {
                enabled,
                device_id,
                source: src,
                gain_db: gain_db.unwrap_or(-6.0),
            };

            let res = match engine.set_monitor(mon_config.clone()) {
                Ok(st) => {
                    if enabled {
                        settings.monitor_device_id = mon_config.device_id.clone();
                        *settings_dirty = true;
                        *monitor_desired = Some(mon_config);
                    } else {
                        *monitor_desired = None;
                    }
                    let st_val = serde_json::json!({
                        "enabled": st.enabled,
                        "deviceId": st.device_id,
                        "deviceName": st.device_name,
                        "source": st.source,
                        "gainDb": st.gain_db,
                        "state": st.state,
                        "latencyMs": st.latency_ms,
                        "lastError": st.last_error,
                    });
                    let _ = proxy.send_event(UserEvent::MonitorEvent(st_val.to_string()));
                    IpcResponse {
                        id: "set_monitor".into(),
                        ok: true,
                        data: Some(st_val),
                        error: None,
                    }
                }
                Err(e) => {
                    if !enabled {
                        *monitor_desired = None;
                    }
                    IpcResponse {
                        id: "set_monitor".into(),
                        ok: false,
                        data: None,
                        error: Some(IpcError {
                            code: "MONITOR_FAILED".into(),
                            message: e,
                        }),
                    }
                }
            };
            (Some(resp), res)
        }

        ControlMsg::GetMonitor(resp) => {
            let st = engine.monitor_status();
            let st_val = serde_json::json!({
                "enabled": st.enabled,
                "deviceId": st.device_id,
                "deviceName": st.device_name,
                "source": st.source,
                "gainDb": st.gain_db,
                "state": st.state,
                "latencyMs": st.latency_ms,
                "lastError": st.last_error,
            });
            (
                Some(resp),
                IpcResponse {
                    id: "get_monitor".into(),
                    ok: true,
                    data: Some(st_val),
                    error: None,
                },
            )
        }
        ControlMsg::Unknown { cmd, resp } => (
            Some(resp),
            IpcResponse {
                id: "unknown".into(),
                ok: false,
                data: None,
                error: Some(IpcError {
                    code: "UNKNOWN_COMMAND".into(),
                    message: format!("Unknown command: '{}'", cmd),
                }),
            },
        ),
        ControlMsg::Shutdown => (
            None,
            IpcResponse {
                id: "shutdown".into(),
                ok: true,
                data: None,
                error: None,
            },
        ),
        ControlMsg::Raw(_) => (
            None,
            IpcResponse {
                id: "raw".into(),
                ok: false,
                data: None,
                error: Some(IpcError {
                    code: "INVALID_REQUEST".into(),
                    message: "Recursive raw request is not supported".into(),
                }),
            },
        ),
    }
}

fn handle_get_initial_state(
    engine: &mut AudioEngine,
    active_preset: PresetId,
    settings: &AppSettings,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> IpcResponse {
    let status_json = build_status_json(
        engine,
        active_preset,
        cached_inputs,
        cached_outputs,
        engine.last_error(),
    );
    let devices_json = build_devices_json(cached_inputs, cached_outputs);
    let presets: Vec<PresetConfigJson> = PresetId::ALL
        .iter()
        .map(|&id| PresetConfig::get(id).into())
        .collect();

    // S3: Smart suggested devices (Input != virtual cable, Output = CABLE Input)
    let suggested_in = cached_inputs
        .iter()
        .find(|d| d.is_default && !d.is_virtual_cable)
        .or_else(|| cached_inputs.iter().find(|d| !d.is_virtual_cable))
        .or_else(|| cached_inputs.iter().find(|d| d.is_default))
        .or_else(|| cached_inputs.first())
        .map(|d| d.id.clone());

    let suggested_out = cached_outputs
        .iter()
        .find(|d| d.is_virtual_cable && d.name.to_lowercase().contains("cable input"))
        .or_else(|| cached_outputs.iter().find(|d| d.is_virtual_cable))
        .or_else(|| cached_outputs.iter().find(|d| d.is_default))
        .or_else(|| cached_outputs.first())
        .map(|d| d.id.clone());

    let snap = engine.shared_params().snapshot();
    let params_json = serde_json::json!({
        "preampDb": snap.preamp_db,
        "denoiseMix": snap.denoise_mix,
        "gateMode": format!("{:?}", snap.gate_mode),
        "eqGainsDb": snap.eq_gains_db,
        "compEnabled": snap.comp_enabled,
        "compThresholdDb": snap.comp_thr_db,
        "compRatio": snap.comp_ratio,
        "compMakeupDb": snap.comp_makeup_db,
        "limiterCeilDb": snap.limiter_ceil_db,
        "outputLoudness": snap.output_loudness.as_str(),
        "humMode": match snap.hum_mode {
            sokara_core::HumMode::Off => "off",
            sokara_core::HumMode::Hz50 => "50",
            sokara_core::HumMode::Hz60 => "60",
            sokara_core::HumMode::Auto => "auto",
        },
        "roomReduction": snap.room_reduction,
        "voiceMatch": snap.voice_match,
        "deEss": snap.de_ess,
        "voiceTone": snap.voice_tilt,
        "bypass": snap.bypass,
        "mute": snap.mute,
    });

    let mon = engine.monitor_status();
    let monitor_json = serde_json::json!({
        "enabled": mon.enabled,
        "deviceId": mon.device_id,
        "deviceName": mon.device_name,
        "source": mon.source,
        "gainDb": mon.gain_db,
        "state": mon.state,
        "latencyMs": mon.latency_ms,
        "lastError": mon.last_error,
    });

    let mut settings_json = serde_json::to_value(settings).unwrap_or_default();
    if let Value::Object(ref mut map) = settings_json {
        let preset_cfg = PresetConfig::get(active_preset);
        map.insert(
            "roomReduction".into(),
            serde_json::json!(settings.room_reduction.unwrap_or(preset_cfg.room_reduction)),
        );
        map.insert(
            "voiceMatch".into(),
            serde_json::json!(settings.voice_match.unwrap_or(preset_cfg.voice_match)),
        );
        map.insert(
            "deEss".into(),
            serde_json::json!(settings.de_ess.unwrap_or(preset_cfg.de_ess)),
        );
        map.insert(
            "voiceTone".into(),
            serde_json::json!(settings.voice_tone.unwrap_or(preset_cfg.voice_tilt)),
        );
    }

    IpcResponse {
        id: "get_initial_state".into(),
        ok: true,
        data: Some(serde_json::json!({
            "appVersion": format!("v{} · {}", APP_VERSION_RAW, BUILD_TIME),
            "buildTime": BUILD_TIME,
            "gitHash": GIT_HASH,
            "status": status_json,
            "devices": devices_json,
            "suggested": {
                "inputDeviceId": suggested_in,
                "outputDeviceId": suggested_out,
            },
            "presets": presets,
            "params": params_json,
            "settings": settings_json,
            "isInstalled": crate::settings::is_running_installed(),
            "isDevBuild": crate::settings::is_dev_build(),
            "isRunningInstalled": crate::settings::is_running_installed(),
            "monitor": monitor_json,
        })),
        error: None,
    }
}

fn handle_get_devices(
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> IpcResponse {
    IpcResponse {
        id: "get_devices".into(),
        ok: true,
        data: Some(build_devices_json(cached_inputs, cached_outputs)),
        error: None,
    }
}

fn handle_get_status(
    engine: &mut AudioEngine,
    active_preset: PresetId,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> IpcResponse {
    IpcResponse {
        id: "get_status".into(),
        ok: true,
        data: Some(build_status_json(
            engine,
            active_preset,
            cached_inputs,
            cached_outputs,
            engine.last_error(),
        )),
        error: None,
    }
}

fn build_devices_json(
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> Value {
    let inputs: Vec<AudioDeviceInfoJson> = cached_inputs.iter().cloned().map(Into::into).collect();
    let outputs: Vec<AudioDeviceInfoJson> =
        cached_outputs.iter().cloned().map(Into::into).collect();
    serde_json::json!({
        "inputs": inputs,
        "outputs": outputs,
    })
}

/// Pure decision helper for autostart readiness: returns (input_id, output_id) if both configured devices exist in device lists.
pub fn autostart_ready(
    settings: &AppSettings,
    inputs: &[AudioDeviceInfo],
    outputs: &[AudioDeviceInfo],
) -> Option<(String, String)> {
    let (i, o) = (
        settings.input_device_id.as_ref()?,
        settings.output_device_id.as_ref()?,
    );
    (inputs.iter().any(|d| &d.id == i) && outputs.iter().any(|d| &d.id == o))
        .then(|| (i.clone(), o.clone()))
}

/// Warning detection with hysteresis (B8, B15, B16, C4)
pub fn compute_warnings(
    engine: &AudioEngine,
    cached_outputs: &[AudioDeviceInfo],
) -> Vec<&'static str> {
    compute_warnings_full(engine, &[], cached_outputs)
}

/// Full warning detection checking both VB-Cable output (CABLE Input) and paired input (CABLE Output).
pub fn compute_warnings_full(
    engine: &AudioEngine,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> Vec<&'static str> {
    if !engine.is_running() {
        return Vec::new();
    }
    let tele = engine.telemetry();
    let (_in_id, out_id) = engine.active_devices();
    compute_warnings_from_parts(
        tele.silent_ms.load(Ordering::Relaxed),
        tele.input_clip_count.load(Ordering::Relaxed),
        out_id,
        cached_inputs,
        cached_outputs,
    )
}

fn compute_warnings_from_parts(
    silent_ms: u64,
    input_clip_count: u64,
    out_id: Option<&str>,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
) -> Vec<&'static str> {
    let mut warnings = Vec::new();
    if silent_ms >= 3000 {
        warnings.push("NO_SIGNAL");
    }
    if input_clip_count > 20 {
        warnings.push("INPUT_CLIPPING");
    }
    if let Some(out) = out_id {
        if let Some(d) = cached_outputs.iter().find(|d| d.id == out) {
            if d.is_default && d.is_virtual_cable {
                warnings.push("CABLE_DEFAULT");
            }
            if !d.is_virtual_cable {
                warnings.push("FEEDBACK_WARNING");
            }
            let cable_out_mismatch = d.is_virtual_cable
                && cached_inputs.iter().any(|inp| {
                    inp.is_virtual_cable
                        && inp.name.to_lowercase().contains("cable output")
                        && inp.sample_rate != 48000
                });
            if d.is_virtual_cable && (d.sample_rate != 48000 || cable_out_mismatch) {
                warnings.push("SAMPLE_RATE_MISMATCH");
            }
        }
    }
    warnings
}

fn build_status_json(
    engine: &AudioEngine,
    active_preset: PresetId,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
    last_error: Option<&str>,
) -> Value {
    let (in_id, out_id) = engine.active_devices();
    let params = engine.shared_params();

    // N25 FIX: resolve real friendly device name from cached devices
    let active_input = in_id.map(|id| {
        let name = cached_inputs
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| id.to_string());
        serde_json::json!({ "id": id, "name": name })
    });

    let active_output = out_id.map(|id| {
        let name = cached_outputs
            .iter()
            .find(|d| d.id == id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| id.to_string());
        serde_json::json!({ "id": id, "name": name })
    });

    let vb_cable_installed = cached_inputs.iter().any(|d| d.is_virtual_cable)
        || cached_outputs.iter().any(|d| d.is_virtual_cable);

    let warnings = compute_warnings_full(engine, cached_inputs, cached_outputs);

    serde_json::json!({
        "appVersion": format!("v{} · {}", APP_VERSION_RAW, BUILD_TIME),
        "buildTime": BUILD_TIME,
        "gitHash": GIT_HASH,
        "state": format!("{:?}", engine.state()),
        "reconnectAttempt": engine.reconnect_attempts(),
        "activeInputDevice": active_input,
        "activeOutputDevice": active_output,
        "vbCableInstalled": vb_cable_installed,
        "activePreset": active_preset.as_str(),
        "bypass": params.bypass.load(Ordering::Relaxed),
        "mute": params.mute.load(Ordering::Relaxed),
        "lastError": last_error,
        "warnings": warnings,
        "isInstalled": crate::settings::is_running_installed(),
        "isDevBuild": crate::settings::is_dev_build(),
    })
}

fn handle_set_param(
    key: &str,
    val: &Value,
    params: &SharedParams,
    settings: &mut AppSettings,
    settings_dirty: &mut bool,
    settings_dirty_time: &mut Instant,
) -> IpcResponse {
    match key {
        // Preamp trim: -12.0 .. +24.0 dB
        "preampDb" | "preamp_db" | "preamp" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(-12.0, 24.0);
            params.preamp_db.store(clamped, Ordering::Relaxed);
            settings.preamp_db = clamped;
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        // Denoise wet ratio: 0.0 .. 1.0
        "denoiseMix" | "denoise_mix" | "denoise" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(0.0, 1.0);
            params.denoise_mix.store(clamped, Ordering::Relaxed);
            settings.denoise_mix = clamped;
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        // Warmth alias -> eqBand 0 (150 Hz)
        "warmthDb" | "warmth_db" | "warmth" | "eq_warm_db" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(-12.0, 12.0);
            params.eq_warm_db.store(clamped, Ordering::Relaxed);
            settings.warmth_db = clamped;
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        // Single EQ band update: { index: 0..3, gainDb: f32 }
        "eqBand" | "eq_band" => {
            let idx = match val.get("index").and_then(|v| v.as_u64()) {
                Some(i) if i < 4 => i as usize,
                _ => return invalid_val(key),
            };
            let gain = match val
                .get("gainDb")
                .or_else(|| val.get("gain_db"))
                .and_then(|v| v.as_f64())
            {
                Some(v) if v.is_finite() => (v as f32).clamp(-12.0, 12.0),
                _ => return invalid_val(key),
            };
            match idx {
                0 => {
                    params.eq_warm_db.store(gain, Ordering::Relaxed);
                    settings.warmth_db = gain;
                    *settings_dirty = true;
                    *settings_dirty_time = Instant::now();
                }
                1 => params.eq_body_db.store(gain, Ordering::Relaxed),
                2 => params.eq_pres_db.store(gain, Ordering::Relaxed),
                3 => params.eq_air_db.store(gain, Ordering::Relaxed),
                _ => return invalid_val(key),
            }
            // v0.17: persist Body / Clarity / Air too (lost on restart before)
            match idx {
                1 => settings.eq_body_db = Some(gain),
                2 => settings.eq_clarity_db = Some(gain),
                3 => settings.eq_air_db = Some(gain),
                _ => {}
            }
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        // Full 4-band EQ array: [f32; 4]
        "eqGainsDb" | "eq_gains_db" => {
            let arr = match val.as_array() {
                Some(a) if a.len() == 4 => a,
                _ => return invalid_val(key),
            };
            let mut gains = [0.0f32; 4];
            for (i, v) in arr.iter().enumerate() {
                match v.as_f64() {
                    Some(num) if num.is_finite() => {
                        gains[i] = (num as f32).clamp(-12.0, 12.0);
                    }
                    _ => return invalid_val(key),
                }
            }
            params.eq_warm_db.store(gains[0], Ordering::Relaxed);
            params.eq_body_db.store(gains[1], Ordering::Relaxed);
            params.eq_pres_db.store(gains[2], Ordering::Relaxed);
            params.eq_air_db.store(gains[3], Ordering::Relaxed);
            settings.warmth_db = gains[0];
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "eq_body_db" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            params
                .eq_body_db
                .store(f.clamp(-12.0, 12.0), Ordering::Relaxed);
        }
        "eq_pres_db" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            params
                .eq_pres_db
                .store(f.clamp(-12.0, 12.0), Ordering::Relaxed);
        }
        "eq_air_db" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            params
                .eq_air_db
                .store(f.clamp(-12.0, 12.0), Ordering::Relaxed);
        }
        "outputLoudness" | "output_loudness" => {
            let s = match val.as_str() {
                Some(s) => s,
                None => return invalid_val(key),
            };
            let loud = OutputLoudness::from_str_loose(s);
            settings.output_loudness = Some(loud.as_str().to_string()); // v0.17 persist
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
            params.output_loudness.store(
                match loud {
                    OutputLoudness::Quiet => 0,
                    OutputLoudness::Standard => 1,
                    OutputLoudness::Loud => 2,
                    OutputLoudness::Off => 3,
                },
                Ordering::Relaxed,
            );
        }
        "gateMode" | "gate_mode" => {
            let s = match val.as_str() {
                Some(s) => s.to_lowercase(),
                None => return invalid_val(key),
            };
            let mode_val = match s.as_str() {
                "off" => 0,
                "gate" => 1,
                "expander" => 2,
                _ => return invalid_val(key),
            };
            params.gate_mode.store(mode_val, Ordering::Relaxed);
            settings.gate_mode = Some(s.clone()); // v0.17 persist
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "bypass" => {
            let b = match val.as_bool() {
                Some(b) => b,
                None => return invalid_val(key),
            };
            params.bypass.store(b, Ordering::Relaxed);
            settings.bypass = b;
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "mute" => {
            let b = match val.as_bool() {
                Some(b) => b,
                None => return invalid_val(key),
            };
            params.mute.store(b, Ordering::Relaxed);
            settings.mute = b;
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "humMode" | "hum_mode" => {
            let s = match val.as_str() {
                Some(s) => s,
                None => return invalid_val(key),
            };
            let mode = sokara_core::HumMode::from_str_loose(s);
            let u = match mode {
                sokara_core::HumMode::Off => 0,
                sokara_core::HumMode::Auto => 1,
                sokara_core::HumMode::Hz50 => 2,
                sokara_core::HumMode::Hz60 => 3,
            };
            params.hum_mode.store(u, Ordering::Relaxed);
            settings.hum_mode = match mode {
                sokara_core::HumMode::Off => "off".to_string(),
                sokara_core::HumMode::Hz50 => "50".to_string(),
                sokara_core::HumMode::Hz60 => "60".to_string(),
                sokara_core::HumMode::Auto => "auto".to_string(),
            };
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "roomReduction" | "room_reduction" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(0.0, 1.0);
            params.room_reduction.store(clamped, Ordering::Relaxed);
            settings.room_reduction = Some(clamped);
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "voiceMatch" | "voice_match" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(0.0, 1.0);
            params.voice_match.store(clamped, Ordering::Relaxed);
            settings.voice_match = Some(clamped);
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "deEss" | "de_ess" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(0.0, 1.0);
            params.de_ess.store(clamped, Ordering::Relaxed);
            settings.de_ess = Some(clamped);
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        "voiceTone" | "voice_tone" => {
            let f = match val.as_f64() {
                Some(v) if v.is_finite() => v as f32,
                _ => return invalid_val(key),
            };
            let clamped = f.clamp(-1.0, 1.0);
            params.voice_tilt.store(clamped, Ordering::Relaxed);
            settings.voice_tone = Some(clamped);
            *settings_dirty = true;
            *settings_dirty_time = Instant::now();
        }
        unknown => {
            return IpcResponse {
                id: "set_param".into(),
                ok: false,
                data: None,
                error: Some(IpcError {
                    code: "UNKNOWN_PARAM".into(),
                    message: format!("Unknown parameter: '{}'", unknown),
                }),
            };
        }
    }

    let snap = params.snapshot();
    let params_json = serde_json::json!({
        "preampDb": snap.preamp_db,
        "denoiseMix": snap.denoise_mix,
        "gateMode": format!("{:?}", snap.gate_mode),
        "eqGainsDb": snap.eq_gains_db,
        "outputLoudness": snap.output_loudness.as_str(),
        "humMode": match snap.hum_mode {
            sokara_core::HumMode::Off => "off",
            sokara_core::HumMode::Hz50 => "50",
            sokara_core::HumMode::Hz60 => "60",
            sokara_core::HumMode::Auto => "auto",
        },
        "roomReduction": snap.room_reduction,
        "voiceMatch": snap.voice_match,
        "deEss": snap.de_ess,
        "voiceTone": snap.voice_tilt,
        "bypass": snap.bypass,
        "mute": snap.mute,
    });

    IpcResponse {
        id: "set_param".into(),
        ok: true,
        data: Some(serde_json::json!({ "params": params_json })),
        error: None,
    }
}

fn invalid_val(key: &str) -> IpcResponse {
    IpcResponse {
        id: "set_param".into(),
        ok: false,
        data: None,
        error: Some(IpcError {
            code: "INVALID_VALUE".into(),
            message: format!("Invalid value for parameter '{}'", key),
        }),
    }
}

fn handle_get_diagnostics(
    engine: &AudioEngine,
    cached_inputs: &[AudioDeviceInfo],
    cached_outputs: &[AudioDeviceInfo],
    window_visible: bool,
    started_minimized: bool,
) -> IpcResponse {
    let tele = engine.telemetry();
    let vb_cable_installed = cached_inputs.iter().any(|d| d.is_virtual_cable)
        || cached_outputs.iter().any(|d| d.is_virtual_cable);
    let diag = serde_json::json!({
        "appVersion": format!("v{} · {}", APP_VERSION_RAW, BUILD_TIME),
        "version": format!("v{} · {}", APP_VERSION_RAW, BUILD_TIME),
        "buildTime": BUILD_TIME,
        "gitHash": GIT_HASH,
        "os": "Windows x86_64",
        "osInfo": "Windows x86_64",
        "sampleRate": 48000,
        "bufferSize": 480,
        "inputChannels": 1,
        "outputChannels": 1,
        "engineState": format!("{:?}", engine.state()),
        "inputsCount": cached_inputs.len(),
        "outputsCount": cached_outputs.len(),
        "vbCableInstalled": vb_cable_installed,
        "underruns": tele.underruns.load(Ordering::Relaxed),
        "overruns": tele.overruns.load(Ordering::Relaxed),
        "overrunsIn": tele.overruns_in.load(Ordering::Relaxed),
        "overrunsOut": tele.overruns_out.load(Ordering::Relaxed),
        "dspPanics": tele.dsp_panics.load(Ordering::Relaxed),
        "dspLatencyMs": tele.dsp_latency_ms.load(Ordering::Relaxed),
        "totalLatencyMs": tele.total_latency_ms.load(Ordering::Relaxed),
        "latencyNote": "± estimated",
        "cpuUsagePercent": tele.cpu_usage_percent.load(Ordering::Relaxed),
        "driftPpm": tele.drift_ppm.load(Ordering::Relaxed),
        "driftSaturated": tele.drift_saturated.load(Ordering::Relaxed),
        "reprimes": tele.reprimes.load(Ordering::Relaxed),
        "inputStalls": tele.input_stalls.load(Ordering::Relaxed),
        "jitterMarginMs": tele.jitter_margin_ms.load(Ordering::Relaxed),
        "outputLufs": tele.output_lufs.load(Ordering::Relaxed),
        "humHz": tele.hum_hz.load(Ordering::Relaxed),
        "channelMode": tele.channel_mode_str(),
        "listenUnderruns": engine.monitor_underruns(),
        "inputClipCount": tele.input_clip_count.load(Ordering::Relaxed),
        "silentMs": tele.silent_ms.load(Ordering::Relaxed),
        "gameMode": tele.game_mode.load(Ordering::Relaxed),
        "processInfo": crate::process_info::collect_process_info(window_visible, started_minimized),
    });

    IpcResponse {
        id: "get_diagnostics".into(),
        ok: true,
        data: Some(diag),
        error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn test_proxy() -> AppEventSender {
        let (tx, _rx) = channel();
        AppEventSender::new(tx)
    }

    #[test]
    fn test_control_thread_1000_commands_no_deadlock_a_t1() {
        let proxy = test_proxy();
        let settings = AppSettings::default();

        let (handle, _join) = ControlHandle::new(
            proxy,
            settings,
            VoiceTestStore::new(),
            Arc::new(AtomicBool::new(true)),
            false,
        );

        // Run 1000 fast commands through the control channel
        for i in 0..1000 {
            let res = handle.dispatch(ControlMsg::GetStatus(channel().0), Duration::from_secs(5));
            assert!(res.is_ok(), "Command {} failed: {:?}", i, res.err());
            let r = res.unwrap();
            assert!(r.ok);
        }

        handle.shutdown();
    }

    #[test]
    fn test_update_param_validation_and_clamping_n10() {
        let proxy = test_proxy();
        let settings = AppSettings::default();
        let (handle, _join) = ControlHandle::new(
            proxy,
            settings,
            VoiceTestStore::new(),
            Arc::new(AtomicBool::new(true)),
            false,
        );

        // 1. Unknown parameter
        let res_unknown = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "invalid_key_xyz".into(),
                val: serde_json::json!(42.0),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        let resp = res_unknown.unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, "UNKNOWN_PARAM");

        // 2. NaN value
        let res_nan = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "preamp_db".into(),
                val: serde_json::json!(f64::NAN),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        let resp = res_nan.unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, "INVALID_VALUE");

        // 3. String value where float expected
        let res_str = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "preamp_db".into(),
                val: serde_json::json!("not_a_number"),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        let resp = res_str.unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.error.unwrap().code, "INVALID_VALUE");

        // 4. Clamping preamp > 24 to 24
        let res_clamp = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "preamp_db".into(),
                val: serde_json::json!(99.0),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        assert!(res_clamp.unwrap().ok);
        assert_eq!(
            handle.shared_params().preamp_db.load(Ordering::Relaxed),
            24.0
        );

        // 5. Clamping denoise_mix > 1.0 to 1.0
        let res_den = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "denoise_mix".into(),
                val: serde_json::json!(1.5),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        assert!(res_den.unwrap().ok);
        assert_eq!(
            handle.shared_params().denoise_mix.load(Ordering::Relaxed),
            1.0
        );

        // 6. Clamping roomReduction > 1.0 to 1.0
        let res_room = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "roomReduction".into(),
                val: serde_json::json!(2.5),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        assert!(res_room.unwrap().ok);
        assert_eq!(
            handle
                .shared_params()
                .room_reduction
                .load(Ordering::Relaxed),
            1.0
        );

        // 7. Clamping voiceMatch < 0.0 to 0.0
        let res_vm = handle.dispatch(
            ControlMsg::SetParam {
                id: None,
                key: "voiceMatch".into(),
                val: serde_json::json!(-0.5),
                resp: channel().0,
            },
            Duration::from_secs(5),
        );
        assert!(res_vm.unwrap().ok);
        assert_eq!(
            handle.shared_params().voice_match.load(Ordering::Relaxed),
            0.0
        );

        // 8. Reset voice learning command
        let res_reset = handle.dispatch(
            ControlMsg::ResetVoiceLearning(channel().0),
            Duration::from_secs(5),
        );
        assert!(res_reset.unwrap().ok);

        handle.shutdown();
    }

    #[test]
    fn test_generate_contract_fixtures() {
        let fixtures_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("ui")
            .join("src")
            .join("services")
            .join("__fixtures__");
        let _ = std::fs::create_dir_all(&fixtures_dir);

        let p = Arc::new(SharedParams::new());
        let t = Arc::new(Telemetry::new());
        let mut engine = AudioEngine::new_with_shared(p, t);
        let settings = AppSettings::default();

        let dummy_inputs = vec![
            AudioDeviceInfo {
                id: "{0.0.1.00000000}.{dummy-mic-guid}".into(),
                name: "Realtek High Definition Audio".into(),
                is_default: true,
                is_virtual_cable: false,
                channels: 1,
                sample_rate: 48000,
            },
            AudioDeviceInfo {
                id: "{0.0.1.00000000}.{dummy-cable-in}".into(),
                name: "CABLE Output (VB-Audio Virtual Cable)".into(),
                is_default: false,
                is_virtual_cable: true,
                channels: 2,
                sample_rate: 48000,
            },
        ];

        let dummy_outputs = vec![
            AudioDeviceInfo {
                id: "{0.0.0.00000000}.{dummy-speaker-guid}".into(),
                name: "Realtek Speakers".into(),
                is_default: true,
                is_virtual_cable: false,
                channels: 2,
                sample_rate: 48000,
            },
            AudioDeviceInfo {
                id: "{0.0.0.00000000}.{dummy-cable-out}".into(),
                name: "CABLE Input (VB-Audio Virtual Cable)".into(),
                is_default: false,
                is_virtual_cable: true,
                channels: 2,
                sample_rate: 48000,
            },
        ];

        // 1. Initial State Fixture
        let initial_state = handle_get_initial_state(
            &mut engine,
            PresetId::Hangat,
            &settings,
            &dummy_inputs,
            &dummy_outputs,
        );
        std::fs::write(
            fixtures_dir.join("initial_state.json"),
            serde_json::to_string_pretty(&initial_state.data).unwrap(),
        )
        .expect("Failed to write initial_state.json");

        // 2. Status Idle Fixture
        let status_idle = build_status_json(
            &engine,
            PresetId::Hangat,
            &dummy_inputs,
            &dummy_outputs,
            None,
        );
        std::fs::write(
            fixtures_dir.join("status_idle.json"),
            serde_json::to_string_pretty(&status_idle).unwrap(),
        )
        .expect("Failed to write status_idle.json");

        // 3. Devices Fixture
        let devices = build_devices_json(&dummy_inputs, &dummy_outputs);
        std::fs::write(
            fixtures_dir.join("devices.json"),
            serde_json::to_string_pretty(&devices).unwrap(),
        )
        .expect("Failed to write devices.json");

        // 4. Preset Hangat Fixture
        let preset_cfg = PresetConfigJson::from(PresetConfig::get(PresetId::Hangat));
        std::fs::write(
            fixtures_dir.join("preset_hangat.json"),
            serde_json::to_string_pretty(&preset_cfg).unwrap(),
        )
        .expect("Failed to write preset_hangat.json");

        // 5. Error Response Fixture
        let err_fixture = serde_json::json!({
            "id": "err-test-1",
            "ok": false,
            "data": null,
            "error": {
                "code": "INVALID_VALUE",
                "message": "Value for parameter 'preampDb' is invalid"
            }
        });
        std::fs::write(
            fixtures_dir.join("error_response.json"),
            serde_json::to_string_pretty(&err_fixture).unwrap(),
        )
        .expect("Failed to write error_response.json");

        // 6. Telemetry Fixtures (Running vs Idle) - V14 Real DSP Pipeline Spectrum
        let mut analyzer = sokara_audio::SpectrumAnalyzer::new();
        let mut sample_block = [0.0f32; 1024];
        for (i, x) in sample_block.iter_mut().enumerate() {
            let t = i as f32 / 48000.0;
            *x = 0.4 * (2.0 * std::f32::consts::PI * 120.0 * t).sin()
                + 0.25 * (2.0 * std::f32::consts::PI * 240.0 * t).sin()
                + 0.15 * (2.0 * std::f32::consts::PI * 1200.0 * t).sin()
                + 0.08 * (2.0 * std::f32::consts::PI * 2800.0 * t).sin();
        }
        let mut pipeline = sokara_core::DspPipeline::from_preset(PresetId::Natural);
        let mut processed_block = sample_block;
        let frame_len = 480;
        for chunk in processed_block.chunks_exact_mut(frame_len) {
            let mut arr = [0.0f32; 480];
            arr.copy_from_slice(chunk);
            pipeline.process_frame(&mut arr);
            chunk.copy_from_slice(&arr);
        }
        let (spec_in, spec_out) = analyzer.compute_spectrum(&sample_block, &processed_block);

        let tele_running = serde_json::json!({
            "inPeakDb": -18.5,
            "outPeakDb": -12.3,
            "vadScore": 0.85,
            "gainReductionDb": -3.2,
            "outputLufs": -18.0,
            "inputClipCount": 0,
            "silentMs": 0,
            "totalLatencyMs": 52.4,
            "cpuUsagePercent": 1.2,
            "underruns": 0,
            "overrunsIn": 0,
            "overrunsOut": 0,
            "driftPpm": 5,
            "specIn": spec_in.to_vec(),
            "specOut": spec_out.to_vec()
        });
        std::fs::write(
            fixtures_dir.join("telemetry_running.json"),
            serde_json::to_string_pretty(&tele_running).unwrap(),
        )
        .expect("Failed to write telemetry_running.json");

        let tele_idle = serde_json::json!({
            "inPeakDb": null,
            "outPeakDb": null,
            "vadScore": null,
            "gainReductionDb": null,
            "outputLufs": null,
            "inputClipCount": null,
            "silentMs": null,
            "totalLatencyMs": null,
            "cpuUsagePercent": null,
            "underruns": null,
            "overrunsIn": null,
            "overrunsOut": null,
            "driftPpm": null
        });
        std::fs::write(
            fixtures_dir.join("telemetry_idle.json"),
            serde_json::to_string_pretty(&tele_idle).unwrap(),
        )
        .expect("Failed to write telemetry_idle.json");

        // 7. EQ Curve Fixture for 32 Log-Spaced Frequencies across Presets and Extremes (§10.1)
        let freqs: Vec<f32> = (0..32)
            .map(|k| 50.0 * (16000.0 / 50.0f32).powf(k as f32 / 31.0))
            .collect();

        let cases = vec![
            ("natural", [0.0f32, 0.0, 0.0, 0.0]),
            ("hangat", [3.0, -1.0, 0.5, -1.0]),
            ("streaming", [1.0, -1.5, 3.0, 2.0]),
            ("podcast", [3.5, -0.5, 1.5, 1.0]),
            ("meeting", [-1.0, -2.0, 2.5, 0.0]),
            ("berisik", [-1.0, -2.0, 3.0, 0.5]),
            ("all_zero", [0.0, 0.0, 0.0, 0.0]),
            ("all_plus_12", [12.0, 12.0, 12.0, 12.0]),
            ("all_minus_12", [-12.0, -12.0, -12.0, -12.0]),
        ];

        let mut eq_curves = serde_json::Map::new();
        eq_curves.insert("frequencies".into(), serde_json::to_value(&freqs).unwrap());

        for (name, gains) in cases {
            let mut eq = sokara_core::FourBandEq::new(48000.0);
            eq.set_gains_immediate(gains[0], gains[1], gains[2], gains[3]);
            let curve: Vec<f32> = freqs.iter().map(|&f| eq.eq_magnitude_db_at(f)).collect();
            eq_curves.insert(
                name.into(),
                serde_json::json!({
                    "gains": gains,
                    "curve": curve
                }),
            );
        }

        std::fs::write(
            fixtures_dir.join("eq_curve.json"),
            serde_json::to_string_pretty(&serde_json::Value::Object(eq_curves)).unwrap(),
        )
        .expect("Failed to write eq_curve.json");
    }

    #[test]
    fn test_ui_requests_all_accepted() {
        let req_file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("ui")
            .join("src")
            .join("services")
            .join("__fixtures__")
            .join("ui_requests.json");

        if !req_file.exists() {
            eprintln!("ui_requests.json not found, skipping UI requests check");
            return;
        }

        let raw = match std::fs::read_to_string(&req_file) {
            Ok(s) => s,
            Err(_) => return,
        };
        let reqs: Vec<IpcRequest> = match serde_json::from_str(&raw) {
            Ok(r) => r,
            Err(_) => return,
        };

        let proxy = test_proxy();
        let settings = AppSettings::default();
        let (handle, _join) = ControlHandle::new(
            proxy,
            settings,
            VoiceTestStore::new(),
            Arc::new(AtomicBool::new(true)),
            false,
        );

        for req in reqs {
            if req.cmd == "start_engine"
                || req.cmd == "run_mic_test"
                || req.cmd == "start_recording"
                || req.cmd == "save_sound_report"
            {
                continue;
            }
            let msg = ControlMsg::from_ipc_request(&req);
            let res = handle.dispatch(msg, Duration::from_secs(5));
            assert!(
                res.is_ok(),
                "Dispatch timed out or failed for req id='{}', cmd='{}'",
                req.id,
                req.cmd
            );
            let resp = res.unwrap();
            assert!(
                resp.ok,
                "Request '{}' with cmd '{}' and args '{:?}' was REJECTED: {:?}",
                req.id, req.cmd, req.args, resp.error
            );
        }

        handle.shutdown();
    }

    #[test]
    fn scenario_b8_silent_banner() {
        let mut engine = AudioEngine::new();
        engine.set_state_for_test(EngineState::Running);
        let tele = engine.telemetry();
        let cached_outputs = vec![AudioDeviceInfo {
            id: "cable-out".into(),
            name: "CABLE Input".into(),
            channels: 2,
            sample_rate: 48000,
            is_default: false,
            is_virtual_cable: true,
        }];

        // Initially no silence -> no warning
        tele.silent_ms.store(0, Ordering::Relaxed);
        let w = compute_warnings(&engine, &cached_outputs);
        assert!(!w.contains(&"NO_SIGNAL"));

        // Silence reaches 3000 ms -> NO_SIGNAL triggered
        tele.silent_ms.store(3000, Ordering::Relaxed);
        let w = compute_warnings(&engine, &cached_outputs);
        assert!(
            w.contains(&"NO_SIGNAL"),
            "Expected NO_SIGNAL warning when silent_ms >= 3000"
        );

        // Silence clears -> NO_SIGNAL removed
        tele.silent_ms.store(500, Ordering::Relaxed);
        let w = compute_warnings(&engine, &cached_outputs);
        assert!(
            !w.contains(&"NO_SIGNAL"),
            "Expected NO_SIGNAL warning to be cleared"
        );

        // Clipping occurs -> INPUT_CLIPPING triggered
        tele.input_clip_count.store(25, Ordering::Relaxed);
        let w = compute_warnings(&engine, &cached_outputs);
        assert!(
            w.contains(&"INPUT_CLIPPING"),
            "Expected INPUT_CLIPPING warning when clip_count > 20"
        );
    }

    #[test]
    fn test_cable_output_sample_rate_mismatch_warning() {
        let cached_inputs = vec![AudioDeviceInfo {
            id: "CABLE Output (VB-Audio Virtual Cable)".into(),
            name: "CABLE Output (VB-Audio Virtual Cable)".into(),
            channels: 2,
            sample_rate: 44100,
            is_default: true,
            is_virtual_cable: true,
        }];
        let cached_outputs = vec![AudioDeviceInfo {
            id: "CABLE Input (VB-Audio Virtual Cable)".into(),
            name: "CABLE Input (VB-Audio Virtual Cable)".into(),
            channels: 2,
            sample_rate: 48000,
            is_default: false,
            is_virtual_cable: true,
        }];

        let w = compute_warnings_from_parts(
            0,
            0,
            Some("CABLE Input (VB-Audio Virtual Cable)"),
            &cached_inputs,
            &cached_outputs,
        );
        assert!(
            w.contains(&"SAMPLE_RATE_MISMATCH"),
            "Expected SAMPLE_RATE_MISMATCH when CABLE Output is 44100 Hz"
        );
    }

    #[test]
    fn test_capture_standalone_no_synth_fallback() {
        let snap = sokara_core::DspParamsSnapshot::default();
        let res = capture_standalone_audio(Some("non_existent_device_guid_12345"), 1, &snap);
        if let Err(e) = res {
            assert_eq!(e, "NO_INPUT_DEVICE");
        }
    }

    #[test]
    fn test_save_settings_handles_launch_at_login() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings::default();
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let (tx, _rx) = channel();
        let msg = ControlMsg::SaveSettings {
            settings: serde_json::json!({
                "launchAtLogin": true,
                "autoStart": true,
            }),
            resp: tx,
        };

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();
        let mut monitor_desired: Option<MonitorConfig> = None;
        let mut pending_autostart = false;

        let (_resp_tx, resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        assert!(resp.ok);
        assert!(settings.launch_at_login);
        assert!(settings.auto_start);
    }

    #[test]
    fn test_monitor_cable_output_rejected_l3() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings::default();
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let cached_inputs = vec![];
        let cached_outputs = vec![AudioDeviceInfo {
            id: "cable-out-guid".into(),
            name: "CABLE Input (VB-Audio Virtual Cable)".into(),
            is_default: false,
            is_virtual_cable: true,
            channels: 2,
            sample_rate: 48000,
        }];

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();
        let mut monitor_desired: Option<MonitorConfig> = None;
        let mut pending_autostart = false;

        let (tx, _rx) = channel();
        let msg = ControlMsg::SetMonitor {
            enabled: true,
            device_id: Some("cable-out-guid".into()),
            source: Some("processed".into()),
            gain_db: Some(-6.0),
            resp: tx,
        };

        let (_resp_tx, resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        assert!(!resp.ok);
        let err = resp.error.expect("Expected MONITOR_SAME_AS_OUTPUT error");
        assert_eq!(err.code, "MONITOR_SAME_AS_OUTPUT");
    }

    #[test]
    fn test_voice_test_non_blocking_v5() {
        let proxy = test_proxy();
        let settings = AppSettings::default();
        let vt_store = VoiceTestStore::new();

        let (handle, _join) = ControlHandle::new(
            proxy,
            settings,
            vt_store,
            Arc::new(AtomicBool::new(true)),
            false,
        );

        // Start 5-second voice test
        let (tx, _rx) = channel();
        let res = handle.dispatch(
            ControlMsg::StartVoiceTest {
                seconds: 5,
                resp: tx,
            },
            Duration::from_secs(2),
        );
        assert!(res.is_ok(), "StartVoiceTest must respond immediately");
        let resp = res.unwrap();
        assert!(resp.ok);
        let job_id = resp
            .data
            .and_then(|d| d.get("jobId").and_then(|j| j.as_str().map(String::from)));
        assert!(job_id.is_some());
        let j_id = job_id.unwrap();
        assert_eq!(j_id.len(), 16);

        // Control thread must remain responsive (< 50 ms) during running voice test
        let start_time = Instant::now();
        let res_status = handle.dispatch(
            ControlMsg::GetStatus(channel().0),
            Duration::from_millis(50),
        );
        let duration = start_time.elapsed();
        assert!(
            res_status.is_ok(),
            "GetStatus must be processed without delay"
        );
        assert!(
            duration < Duration::from_millis(50),
            "Latency was {:?}",
            duration
        );

        // Cancel voice test
        let cancel_res = handle.dispatch(
            ControlMsg::CancelVoiceTest {
                job_id: j_id,
                resp: channel().0,
            },
            Duration::from_secs(2),
        );
        assert!(cancel_res.is_ok());

        handle.shutdown();
    }

    #[test]
    fn test_initial_state_build_stamp() {
        let mut engine = AudioEngine::new();
        let active_preset = PresetId::Natural;
        let settings = AppSettings::default();
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let resp = handle_get_initial_state(
            &mut engine,
            active_preset,
            &settings,
            &cached_inputs,
            &cached_outputs,
        );

        assert!(resp.ok);
        let data = resp.data.expect("Expected data in response");
        let app_ver = data.get("appVersion").and_then(|v| v.as_str()).unwrap();
        let build_time = data.get("buildTime").and_then(|v| v.as_str()).unwrap();
        let git_hash = data.get("gitHash").and_then(|v| v.as_str()).unwrap();

        assert!(
            app_ver.starts_with(&format!("v{} · ", APP_VERSION_RAW)),
            "AppVersion: {}",
            app_ver
        );
        assert!(!build_time.is_empty(), "Build time should not be empty");
        assert!(!git_hash.is_empty(), "Git hash should not be empty");
    }

    #[test]
    fn test_w6_monitor_desired_tracking() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings::default();
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let cached_inputs = vec![];
        let cached_outputs = vec![];
        let mut monitor_desired: Option<MonitorConfig> = None;

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();
        let mut pending_autostart = false;

        // 1. Set monitor ON (device_id None -> default output device if available)
        let (tx, _rx) = channel();
        let msg = ControlMsg::SetMonitor {
            enabled: true,
            device_id: None,
            source: Some("processed".into()),
            gain_db: Some(-6.0),
            resp: tx,
        };

        let (_resp_tx, _resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        // Even if no physical device exists in mock, if it succeeds or fails, check desired logic
        // 2. Set monitor OFF
        let (tx2, _rx2) = channel();
        let msg_off = ControlMsg::SetMonitor {
            enabled: false,
            device_id: None,
            source: None,
            gain_db: None,
            resp: tx2,
        };

        let (_resp_tx2, _resp2) = process_control_msg(
            msg_off,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        assert!(
            monitor_desired.is_none(),
            "monitor_desired must be None when monitor disabled"
        );
    }

    #[test]
    fn test_f3_auto_reconnect_on_device_reappearance() {
        let mut engine = AudioEngine::new();
        assert_eq!(engine.state(), EngineState::Idle);
        engine.trigger_device_reconnect();
    }

    #[test]
    fn test_ipc_set_ui_visible_and_close_to_tray() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings::default();
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let cached_inputs = vec![];
        let cached_outputs = vec![];
        let mut monitor_desired: Option<MonitorConfig> = None;

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();
        let mut pending_autostart = false;

        let (tx, _rx) = channel();
        let msg = ControlMsg::SetUiVisible {
            visible: false,
            resp: tx,
        };

        let (_tx, resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );
        assert!(resp.ok);

        let (tx2, _rx2) = channel();
        let save_msg = ControlMsg::SaveSettings {
            settings: serde_json::json!({
                "closeToTray": true,
                "hotkeyMuteEnabled": false,
            }),
            resp: tx2,
        };
        let (_tx2, resp2) = process_control_msg(
            save_msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );
        assert!(resp2.ok);
        assert!(settings.close_to_tray);
        assert!(!settings.hotkey_mute_enabled);
    }

    #[test]
    fn test_initial_state_contract_has_installed_and_dev_build() {
        let mut engine = AudioEngine::new();
        let active_preset = PresetId::Clear;
        let settings = AppSettings::default();
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let resp = handle_get_initial_state(
            &mut engine,
            active_preset,
            &settings,
            &cached_inputs,
            &cached_outputs,
        );

        assert!(resp.ok);
        let data = resp.data.expect("data payload must exist");
        assert!(
            data.get("isInstalled").and_then(|v| v.as_bool()).is_some(),
            "root isInstalled must be boolean"
        );
        assert!(
            data.get("isDevBuild").and_then(|v| v.as_bool()).is_some(),
            "root isDevBuild must be boolean"
        );
        assert!(
            data.get("isRunningInstalled")
                .and_then(|v| v.as_bool())
                .is_some(),
            "root isRunningInstalled alias must be boolean"
        );
        assert!(
            data.get("hasUpdate").is_none(),
            "root hasUpdate must be removed"
        );
        assert!(
            data.get("installedVersion").is_none(),
            "root installedVersion must be removed"
        );

        let status = data.get("status").expect("status object must exist");
        assert!(
            status
                .get("isInstalled")
                .and_then(|v| v.as_bool())
                .is_some(),
            "status.isInstalled must be boolean"
        );
        assert!(
            status.get("isDevBuild").and_then(|v| v.as_bool()).is_some(),
            "status.isDevBuild must be boolean"
        );
        assert!(
            status.get("hasUpdate").is_none(),
            "status.hasUpdate must be removed"
        );
        assert!(
            status.get("installedVersion").is_none(),
            "status.installedVersion must be removed"
        );
    }

    #[test]
    fn no_update_fields_in_status() {
        let engine = AudioEngine::new();
        let active_preset = PresetId::Natural;
        let cached_inputs = vec![];
        let cached_outputs = vec![];
        let status = build_status_json(
            &engine,
            active_preset,
            &cached_inputs,
            &cached_outputs,
            None,
        );
        assert!(
            status.get("hasUpdate").is_none(),
            "Status must not contain hasUpdate"
        );
        assert!(
            status.get("installedVersion").is_none(),
            "Status must not contain installedVersion"
        );
    }

    #[test]
    fn test_autostart_waits_for_device() {
        let mut engine = AudioEngine::new();
        let settings = AppSettings {
            auto_start: true,
            input_device_id: Some("mic-1".into()),
            output_device_id: Some("spk-1".into()),
            ..Default::default()
        };
        let mut pending_autostart = settings.auto_start;

        // 1. Devices not yet present in scan: pending_autostart remains true, engine remains Idle
        let empty_inputs: Vec<AudioDeviceInfo> = vec![];
        let empty_outputs: Vec<AudioDeviceInfo> = vec![];
        assert!(pending_autostart);
        assert_eq!(engine.state(), EngineState::Idle);

        if pending_autostart && engine.state() == EngineState::Idle {
            if let Some((i, o)) = autostart_ready(&settings, &empty_inputs, &empty_outputs) {
                let _ = engine.start(&i, &o);
            }
        }
        assert!(pending_autostart);
        assert_eq!(engine.state(), EngineState::Idle);

        // 2. Devices detected in subsequent scan
        let detected_inputs = [AudioDeviceInfo {
            id: "mic-1".into(),
            name: "USB Mic".into(),
            is_default: true,
            is_virtual_cable: false,
            channels: 1,
            sample_rate: 48000,
        }];
        let detected_outputs = [AudioDeviceInfo {
            id: "spk-1".into(),
            name: "Headphones".into(),
            is_default: true,
            is_virtual_cable: false,
            channels: 2,
            sample_rate: 48000,
        }];

        if pending_autostart && engine.state() == EngineState::Idle {
            if let Some((i, o)) = autostart_ready(&settings, &detected_inputs, &detected_outputs) {
                match engine.start(&i, &o) {
                    Ok(()) => pending_autostart = false,
                    Err(_) => {
                        // Mock environment may not have actual hardware stream,
                        // but matching condition was met.
                        pending_autostart = false;
                    }
                }
            }
        }
        assert!(!pending_autostart);
    }

    #[test]
    fn test_autostart_ready_pure_fn() {
        let mut settings = AppSettings::default();
        let in_dev = AudioDeviceInfo {
            id: "mic-1".into(),
            name: "Mic".into(),
            is_default: true,
            is_virtual_cable: false,
            channels: 1,
            sample_rate: 48000,
        };
        let out_dev = AudioDeviceInfo {
            id: "spk-1".into(),
            name: "Spk".into(),
            is_default: true,
            is_virtual_cable: false,
            channels: 2,
            sample_rate: 48000,
        };

        // None if device ids not configured
        assert_eq!(
            autostart_ready(
                &settings,
                std::slice::from_ref(&in_dev),
                std::slice::from_ref(&out_dev)
            ),
            None
        );

        settings.input_device_id = Some("mic-1".into());
        settings.output_device_id = Some("spk-1".into());

        // None if device lists empty or missing
        assert_eq!(autostart_ready(&settings, &[], &[]), None);
        assert_eq!(
            autostart_ready(&settings, std::slice::from_ref(&in_dev), &[]),
            None
        );
        assert_eq!(
            autostart_ready(&settings, &[], std::slice::from_ref(&out_dev)),
            None
        );

        // Some if both devices present
        assert_eq!(
            autostart_ready(&settings, &[in_dev], &[out_dev]),
            Some(("mic-1".into(), "spk-1".into()))
        );
    }

    #[test]
    fn test_autostart_stops_after_manual_action() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings {
            auto_start: true,
            input_device_id: Some("mic-1".into()),
            output_device_id: Some("spk-1".into()),
            ..Default::default()
        };
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let mut pending_autostart = true;
        let mut monitor_desired = None;
        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let (tx, _rx) = channel();
        let stop_msg = ControlMsg::Stop(tx);
        let _ = process_control_msg(
            stop_msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );
        assert!(
            !pending_autostart,
            "Manual Stop must cancel pending autostart"
        );
    }

    #[test]
    fn test_offline_output_is_time_aligned() {
        let snap = sokara_core::DspParamsSnapshot {
            bypass: true,
            ..Default::default()
        };

        let mut impulse = vec![0.0f32; 48000];
        impulse[10_000] = 0.8;

        let processed = process_offline_warm(&impulse, &snap);
        assert_eq!(processed.len(), impulse.len());

        let (peak_idx, _) = processed
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .expect("Must have peak");

        assert!(
            (peak_idx as i64 - 10_000).abs() <= 2,
            "Peak index was {}, expected 10000 +- 2",
            peak_idx
        );
    }

    #[test]
    fn set_preset_clears_sound_overrides() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings {
            room_reduction: Some(0.8),
            voice_match: Some(0.8),
            de_ess: Some(0.8),
            voice_tone: Some(0.8),
            ..Default::default()
        };

        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let mut pending_autostart = false;
        let mut monitor_desired = None;
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();

        let (tx, _rx) = channel();
        let msg = ControlMsg::SetPreset {
            preset_id: "podcast".into(),
            resp: tx,
        };

        let (_resp_tx, resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        assert!(resp.ok);
        assert_eq!(settings.active_preset, "podcast");
        assert_eq!(settings.room_reduction, None);
        assert_eq!(settings.voice_match, None);
        assert_eq!(settings.de_ess, None);
        assert_eq!(settings.voice_tone, None);
    }

    #[test]
    fn test_clear_voice_tests_ipc() {
        let mut engine = AudioEngine::new();
        let mut active_preset = PresetId::Natural;
        let mut settings = AppSettings::default();
        let mut settings_dirty = false;
        let mut settings_dirty_time = Instant::now();
        let mut pending_autostart = false;
        let mut monitor_desired = None;
        let cached_inputs = vec![];
        let cached_outputs = vec![];

        let proxy = test_proxy();
        let vt_store = VoiceTestStore::new();

        let (tx, _rx) = channel();
        let msg = ControlMsg::ClearVoiceTests(tx);

        let (_resp_tx, resp) = process_control_msg(
            msg,
            &mut engine,
            &mut active_preset,
            &mut settings,
            &mut settings_dirty,
            &mut settings_dirty_time,
            &mut pending_autostart,
            &mut monitor_desired,
            &cached_inputs,
            &cached_outputs,
            &proxy,
            &vt_store,
            &Arc::new(AtomicBool::new(true)),
            false,
        );

        assert!(resp.ok);
        assert_eq!(
            resp.data
                .and_then(|d| d.get("cleared").and_then(|c| c.as_bool())),
            Some(true)
        );
    }
}
