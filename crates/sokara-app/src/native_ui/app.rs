//! `SokaraNativeApp`: owns app state, talks to the control thread, and drives the custom
//! studio view (`native_ui::studio`). Single process, zero WebView.
//!
//! Frame flow:
//!   logic()  -> drain UserEvents (runs even while the window is hidden in the tray)
//!   ui()     -> build `StudioModel` (state + SharedParams/Telemetry atomics)
//!            -> `studio::view::show()` -> Vec<UiAction> -> `dispatch()` -> control thread
//!
//! v0.16 functional fixes folded in here (see PLAN_v16 §2):
//!  F1 StateEvent is FLAT (`state`, `activeInputDevice`, ...) - v0.15 read `status.isRunning`
//!     which never exists, so the UI never knew the engine was running.
//!  F2 MonitorEvent field is `enabled` (v0.15 read `active`), so Listen could never be turned off.
//!  F3 Events are processed in `logic()` so tray / hotkey / ShowWindow work while hidden.
//!  F4 Voice Test WAVs are loaded from `VoiceTestStore` on `done` (v0.15 never filled them,
//!     so Play did nothing). Progress uses the real `progress` field.
//!  F5 Tray menu (Open / Mute / Original / Quit) and SyncTrayParams are handled.
//!  F6 IpcResponse errors are shown as toasts; `start_voice_test` jobId is captured.
//!  F7 The UI never calls `settings.save()` (the control thread owns settings.json).
//!  F8 Spectrum uses a rolling 1024-sample window; repaint is 30 fps only while visible+running.

use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::time::{Duration, Instant};

use global_hotkey::{hotkey::HotKey, GlobalHotKeyManager};
use sokara_audio::SpectrumAnalyzer;
use sokara_core::{PresetConfig, PresetId};

use crate::control::ControlHandle;
use crate::native_audio_player::{decode_wav_pcm16_to_f32, peaks, NativeVoicePlayer};
use crate::native_ui::studio::model::*;
use crate::native_ui::studio::overlay::{self, Toast};
use crate::native_ui::studio::view::{self, StudioUiState};
use crate::settings::AppSettings;
use crate::voice_test::VoiceTestStore;
use crate::UserEvent;

/// Tray objects created in main.rs. They must live on the UI (main) thread.
pub struct TrayHandles {
    pub tray: Option<tray_icon::TrayIcon>,
    pub id_open: tray_icon::menu::MenuId,
    pub id_mute: tray_icon::menu::MenuId,
    pub id_orig: tray_icon::menu::MenuId,
    pub id_quit: tray_icon::menu::MenuId,
    pub item_mute: tray_icon::menu::CheckMenuItem,
    pub item_orig: tray_icon::menu::CheckMenuItem,
}

/// Rolling window of the last 1024 samples (F8).
struct Window1024 {
    buf: [f32; 1024],
    w: usize,
}

impl Window1024 {
    fn new() -> Self {
        Self {
            buf: [0.0; 1024],
            w: 0,
        }
    }
    fn push(&mut self, s: f32) {
        self.buf[self.w] = s;
        self.w = (self.w + 1) & 1023;
    }
    fn linear(&self, out: &mut [f32; 1024]) {
        let (a, b) = self.buf.split_at(self.w);
        out[..b.len()].copy_from_slice(b);
        out[b.len()..].copy_from_slice(a);
    }
}

struct VtClips {
    original: Arc<Vec<f32>>,
    processed: Arc<Vec<f32>>,
    matched: Arc<Vec<f32>>,
}

pub struct SokaraNativeApp {
    control: ControlHandle,
    event_rx: Receiver<UserEvent>,
    settings: AppSettings,
    vt_store: VoiceTestStore,
    tray: Option<TrayHandles>,
    hotkeys: Option<(GlobalHotKeyManager, Option<HotKey>)>,
    quitting: bool,
    hwnd: isize,
    /// v0.17: true while the window is hidden in the tray. egui's `viewport().visible()` can
    /// NOT be used for this on Windows: winit never sends `Occluded` there, so `visible()`
    /// stays `None` -> `unwrap_or(true)` and the app kept rendering at 30 fps + feeding the
    /// visualizer while hidden (CPU/GPU while gaming).
    hidden_in_tray: bool,
    /// v18 (L7)
    drop_window: crate::native_ui::studio::model::DropWindow,
    dropouts_last_min: u64,
    warmup_frames: u8,

    engine: EngineView,
    last_error: Option<String>,
    vb_cable: bool,
    inputs: Arc<[DeviceItem]>,
    outputs: Arc<[DeviceItem]>,
    selected_input: Option<Arc<str>>,
    selected_output: Option<Arc<str>>,
    mute_hotkey_combo: Arc<str>,
    listen_on: bool,
    active_preset: PresetId,

    analyzer: SpectrumAnalyzer,
    dry: Window1024,
    wet: Window1024,
    lin_dry: [f32; 1024],
    lin_wet: [f32; 1024],
    smooth_in: SpectrumSmoother,
    smooth_out: SpectrumSmoother,
    in_hold: (f32, Instant),
    out_hold: (f32, Instant),
    last_frame: Instant,

    ui_state: StudioUiState,
    sheet: Sheet,
    guide_tab: usize,
    vt: VoiceTestView,
    vt_job: Option<String>,
    vt_clips: Option<VtClips>,
    player: NativeVoicePlayer,
    sound_report_busy: bool,
    toasts: Vec<Toast>,
}

fn parse_devices(v: Option<&serde_json::Value>) -> Arc<[DeviceItem]> {
    let list: Vec<DeviceItem> = v
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|d| {
                    Some(DeviceItem {
                        id: d.get("id")?.as_str()?.to_string(),
                        name: d.get("name")?.as_str()?.to_string(),
                        is_default: d
                            .get("isDefault")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                        is_virtual_cable: d
                            .get("isVirtualCable")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Arc::from(list)
}

impl SokaraNativeApp {
    pub fn new(
        cc: &eframe::CreationContext,
        control: ControlHandle,
        event_rx: Receiver<UserEvent>,
        settings: AppSettings,
        vt_store: VoiceTestStore,
        tray: Option<TrayHandles>,
        hotkeys: Option<(GlobalHotKeyManager, Option<HotKey>)>,
    ) -> Self {
        crate::native_ui::studio::fonts::install(&cc.egui_ctx);
        let active_preset = settings.active_preset.parse().unwrap_or(PresetId::Natural);
        let mut me = Self {
            selected_input: settings.input_device_id.clone().map(Arc::from),
            selected_output: settings.output_device_id.clone().map(Arc::from),
            mute_hotkey_combo: Arc::from(settings.hotkey_mute.combo.as_str()),
            warmup_frames: 10,
            control,
            event_rx,
            settings,
            vt_store,
            tray,
            hotkeys,
            quitting: false,
            hwnd: 0,
            hidden_in_tray: std::env::args().any(|a| a == "--minimized"),
            engine: EngineView::Idle,
            last_error: None,
            vb_cable: true,
            inputs: Arc::from([]),
            outputs: Arc::from([]),
            listen_on: false,
            active_preset,
            analyzer: SpectrumAnalyzer::new(),
            dry: Window1024::new(),
            wet: Window1024::new(),
            lin_dry: [0.0; 1024],
            lin_wet: [0.0; 1024],
            smooth_in: SpectrumSmoother::default(),
            drop_window: Default::default(),
            dropouts_last_min: 0,
            smooth_out: SpectrumSmoother::default(),
            in_hold: (-90.0, Instant::now()),
            out_hold: (-90.0, Instant::now()),
            last_frame: Instant::now(),
            ui_state: StudioUiState::default(),
            sheet: Sheet::None,
            guide_tab: 0,
            vt: VoiceTestView {
                match_loudness: true,
                ..Default::default()
            },
            vt_job: None,
            vt_clips: None,
            player: NativeVoicePlayer::new(),
            sound_report_busy: false,
            toasts: Vec::new(),
        };
        // ask the control thread for a full snapshot right away (devices + status)
        me.send("init", "get_initial_state", serde_json::json!({}));
        if me.hidden_in_tray {
            cc.egui_ctx
                .send_viewport_cmd(egui::ViewportCommand::Visible(false));
            #[cfg(windows)]
            {
                let h = me.get_hwnd();
                if h != 0 {
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                            h as _,
                            windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                        );
                    }
                }
                crate::process_info::trim_process_working_set();
            }
        }
        me
    }

    // ------------------------------------------------------------------ helpers
    fn send(&self, id: &str, cmd: &str, args: serde_json::Value) {
        let msg = serde_json::json!({ "id": id, "cmd": cmd, "args": args });
        let _ = self.control.send_raw(msg.to_string());
    }

    fn set_param(&self, key: &str, value: serde_json::Value) {
        self.send(
            &format!("set_param:{key}"),
            "set_param",
            serde_json::json!({ "key": key, "value": value }),
        );
    }

    fn toast(&mut self, ctx: &egui::Context, msg: impl Into<String>, is_error: bool) {
        self.toasts.push(Toast {
            message: msg.into(),
            is_error,
            born: ctx.input(|i| i.time),
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
    }

    fn apply_status(&mut self, v: &serde_json::Value) {
        if let Some(s) = v.get("state").and_then(|s| s.as_str()) {
            self.engine = EngineView::from_state_str(s);
        }
        if let Some(id) = v
            .get("activeInputDevice")
            .and_then(|d| d.get("id"))
            .and_then(|d| d.as_str())
        {
            self.selected_input = Some(Arc::from(id));
        }
        if let Some(id) = v
            .get("activeOutputDevice")
            .and_then(|d| d.get("id"))
            .and_then(|d| d.as_str())
        {
            self.selected_output = Some(Arc::from(id));
        }
        if let Some(p) = v
            .get("activePreset")
            .and_then(|p| p.as_str())
            .and_then(|p| p.parse().ok())
        {
            self.active_preset = p;
        }
        if let Some(b) = v.get("vbCableInstalled").and_then(|b| b.as_bool()) {
            self.vb_cable = b;
        }
        self.last_error = v
            .get("lastError")
            .and_then(|e| e.as_str())
            .map(String::from);
    }

    fn apply_devices(&mut self, v: &serde_json::Value) {
        self.inputs = parse_devices(v.get("inputs"));
        self.outputs = parse_devices(v.get("outputs"));
        // sensible defaults when nothing is saved yet: default mic + first VB-Cable output
        if self
            .selected_input
            .as_ref()
            .is_none_or(|id| !self.inputs.iter().any(|d| d.id.as_str() == id.as_ref()))
        {
            self.selected_input = self
                .inputs
                .iter()
                .find(|d| d.is_default)
                .or(self.inputs.first())
                .map(|d| Arc::from(d.id.as_str()));
        }
        if self
            .selected_output
            .as_ref()
            .is_none_or(|id| !self.outputs.iter().any(|d| d.id.as_str() == id.as_ref()))
        {
            self.selected_output = self
                .outputs
                .iter()
                .find(|d| d.is_virtual_cable)
                .map(|d| Arc::from(d.id.as_str()));
        }
    }

    fn load_voice_test_clips(&mut self, job: &str) {
        let get = |name: &str| {
            self.vt_store
                .get_wav_bytes(job, name)
                .map(|b| Arc::new(decode_wav_pcm16_to_f32(&b)))
        };
        match (
            get("original.wav"),
            get("processed.wav"),
            get("original-matched.wav"),
        ) {
            (Some(o), Some(p), Some(m)) => {
                self.vt.dry_peaks = Arc::from(peaks(&o, 120));
                self.vt.wet_peaks = Arc::from(peaks(&p, 120));
                self.vt.duration = p.len() as f32 / 48_000.0;
                self.vt_clips = Some(VtClips {
                    original: o,
                    processed: p,
                    matched: m,
                });
            }
            _ => self.vt_clips = None,
        }
    }

    // ---------------------------------------------------------- event handling
    fn process_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.event_rx.try_recv() {
            match ev {
                UserEvent::StateEvent(s) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                        self.apply_status(&v); // F1: flat payload
                    }
                }
                UserEvent::Devices(s) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                        self.apply_devices(&v);
                    }
                }
                UserEvent::MonitorEvent(s) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                        self.listen_on =
                            v.get("enabled").and_then(|b| b.as_bool()).unwrap_or(false); // F2
                        if let Some(e) = v.get("lastError").and_then(|e| e.as_str()) {
                            self.toast(ctx, e.to_owned(), true);
                        }
                    }
                }
                UserEvent::IpcResponse(id, body) => self.on_response(ctx, &id, &body),
                UserEvent::VoiceTestEvent(s) => self.on_voice_test_event(ctx, &s),
                UserEvent::SoundReportEvent(s) => {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                        match v.get("phase").and_then(|p| p.as_str()).unwrap_or_default() {
                            "recording" => self.sound_report_busy = true,
                            "done" => {
                                self.sound_report_busy = false;
                                self.toast(ctx, "Sound report saved", false);
                            }
                            "error" => {
                                self.sound_report_busy = false;
                                let e = v
                                    .get("error")
                                    .and_then(|e| e.as_str())
                                    .unwrap_or("Could not save the report")
                                    .to_owned();
                                self.toast(ctx, e, true);
                            }
                            _ => {}
                        }
                    }
                }
                UserEvent::GlobalHotkey(e) => {
                    // Guard: verify hotkey mute is actually enabled in settings
                    if !self.settings.hotkey_mute.enabled {
                        continue; // v0.17: `return` here skipped every later event in the queue
                    }
                    // only on key DOWN (v0.15 toggled on press AND release = no change)
                    if e.state == global_hotkey::HotKeyState::Pressed {
                        let muted = !self.control.shared_params().mute.load(Ordering::Relaxed);
                        // Send with "hotkey_mute" ID so control thread plays the chime confirmation
                        self.send(
                            "hotkey_mute",
                            "set_param",
                            serde_json::json!({ "key": "mute", "value": muted }),
                        );
                    }
                }
                UserEvent::Menu(e) => self.on_tray_menu(ctx, &e.id),
                UserEvent::Tray(tray_icon::TrayIconEvent::DoubleClick { .. })
                | UserEvent::Tray(tray_icon::TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                })
                | UserEvent::ShowWindow => {
                    self.hidden_in_tray = false;
                    self.warmup_frames = 10;
                    let now_t = ctx.input(|i| i.time);
                    for toast in &mut self.toasts {
                        toast.born = now_t;
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    ctx.request_repaint();
                    #[cfg(windows)]
                    {
                        let h = self.get_hwnd();
                        if h != 0 {
                            unsafe {
                                windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                                    h as _,
                                    windows_sys::Win32::UI::WindowsAndMessaging::SW_RESTORE,
                                );
                                windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(
                                    h as _,
                                );
                            }
                        }
                    }
                }
                UserEvent::SetUiVisible(v) => {
                    self.hidden_in_tray = !v;
                    if v {
                        self.warmup_frames = 10;
                        let now_t = ctx.input(|i| i.time);
                        for toast in &mut self.toasts {
                            toast.born = now_t;
                        }
                    } else if self.engine != EngineView::Running {
                        // Only trim memory when NOT actively streaming audio to prevent soft page fault glitches
                        crate::process_info::trim_process_working_set();
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(v));
                    ctx.request_repaint();
                    #[cfg(windows)]
                    {
                        let h = self.get_hwnd();
                        if h != 0 {
                            unsafe {
                                let cmd = if v {
                                    windows_sys::Win32::UI::WindowsAndMessaging::SW_RESTORE
                                } else {
                                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE
                                };
                                windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                                    h as _, cmd,
                                );
                                if v {
                                    windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h as _);
                                }
                            }
                        }
                    }
                }
                UserEvent::SyncTrayParams {
                    mute,
                    bypass,
                    tooltip,
                } => {
                    if let Some(t) = &self.tray {
                        t.item_mute.set_checked(mute);
                        t.item_orig.set_checked(bypass);
                        if let (Some(tray), Some(tip)) = (&t.tray, tooltip) {
                            let _ = tray.set_tooltip(Some(tip));
                        }
                    }
                }
                UserEvent::UpdateHotkey(s) => {
                    self.settings = *s;
                    if let Some((mgr, current_hk)) = &mut self.hotkeys {
                        if let Some(old) = current_hk.take() {
                            let _ = mgr.unregister(old);
                        }
                        if self.settings.hotkey_mute.enabled {
                            if let Ok(hk) = self.settings.hotkey_mute.combo.parse::<HotKey>() {
                                if mgr.register(hk).is_ok() {
                                    *current_hk = Some(hk);
                                } else {
                                    self.toast(
                                        ctx,
                                        format!(
                                            "{} is used by another app. Pick another shortcut.",
                                            self.settings.hotkey_mute.combo
                                        ),
                                        true,
                                    );
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn on_tray_menu(&mut self, ctx: &egui::Context, id: &tray_icon::menu::MenuId) {
        let Some(t) = &self.tray else { return };
        if id == &t.id_open {
            // v0.17: same path as double-click (flag + SW_RESTORE), not just Visible(true)
            self.hidden_in_tray = false;
            self.warmup_frames = 10;
            let now_t = ctx.input(|i| i.time);
            for toast in &mut self.toasts {
                toast.born = now_t;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
            #[cfg(windows)]
            {
                let h = self.get_hwnd();
                if h != 0 {
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                            h as _,
                            windows_sys::Win32::UI::WindowsAndMessaging::SW_RESTORE,
                        );
                        windows_sys::Win32::UI::WindowsAndMessaging::SetForegroundWindow(h as _);
                    }
                }
            }
        } else if id == &t.id_mute {
            let m = !self.control.shared_params().mute.load(Ordering::Relaxed);
            self.set_param("mute", serde_json::json!(m));
        } else if id == &t.id_orig {
            let b = !self.control.shared_params().bypass.load(Ordering::Relaxed);
            self.set_param("bypass", serde_json::json!(b));
        } else if id == &t.id_quit {
            self.shutdown_and_exit(Some(ctx));
        }
    }

    fn on_response(&mut self, ctx: &egui::Context, id: &str, body: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(body) else {
            return;
        };
        let ok = v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false);
        let data = v.get("data");
        if !ok {
            let msg = v
                .pointer("/error/message")
                .and_then(|m| m.as_str())
                .unwrap_or("Something went wrong")
                .to_owned();
            if id == "start_voice_test" {
                self.vt.phase = VtPhase::Idle;
            }
            self.toast(ctx, msg, true); // F6
            return;
        }
        match id {
            "init" => {
                if let Some(d) = data {
                    if let Some(devs) = d.get("devices") {
                        self.apply_devices(devs);
                    }
                    if let Some(st) = d.get("status") {
                        self.apply_status(st);
                    }
                }
            }
            "start_voice_test" => {
                self.vt_job = data
                    .and_then(|d| d.get("jobId"))
                    .and_then(|j| j.as_str())
                    .map(String::from)
            }
            "save_voice_test" => self.toast(ctx, "Recordings saved", false),
            _ => {}
        }
    }

    fn on_voice_test_event(&mut self, ctx: &egui::Context, s: &str) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else {
            return;
        };
        let job = v.get("jobId").and_then(|j| j.as_str()).map(String::from);
        match v.get("phase").and_then(|p| p.as_str()).unwrap_or_default() {
            "recording" => {
                self.vt.phase = VtPhase::Recording;
                self.vt.progress = v.get("progress").and_then(|p| p.as_f64()).unwrap_or(0.0) as f32;
                self.vt.level_db =
                    v.get("levelDb").and_then(|p| p.as_f64()).unwrap_or(-90.0) as f32;
            }
            "analyzing" | "processing" => self.vt.phase = VtPhase::Analyzing,
            "done" => {
                let m = v.get("metrics");
                let f = |k: &str, d: f64| {
                    m.and_then(|m| m.get(k))
                        .and_then(|x| x.as_f64())
                        .unwrap_or(d) as f32
                };
                self.vt.phase = VtPhase::Done;
                self.vt.valid_speech = m
                    .and_then(|m| m.get("validSpeech"))
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                self.vt.original_lufs = f("originalLufs", -70.0);
                self.vt.processed_lufs = f("processedLufs", -70.0);
                self.vt.noise_reduction_db = f("noiseReductionDb", 0.0);
                self.vt.peak_db = f("peakDb", -90.0);
                self.vt.raw_noise_floor_db = f("rawNoiseFloorDb", -120.0);
                self.vt.mic_noisy = m
                    .and_then(|m| m.get("micNoisy"))
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                self.vt.clip_count = m
                    .and_then(|m| m.get("clipCount"))
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0) as u32;
                if let Some(j) = job.or(self.vt_job.clone()) {
                    self.load_voice_test_clips(&j); // F4
                    self.vt_job = Some(j);
                }
            }
            "error" => {
                self.vt.phase = VtPhase::Error;
                self.vt.error = v.get("error").and_then(|e| e.as_str()).map(String::from);
                let msg = self
                    .vt
                    .error
                    .clone()
                    .unwrap_or_else(|| "Voice test failed".into());
                self.toast(ctx, msg, true);
            }
            "cancelled" => self.vt.phase = VtPhase::Idle,
            _ => {}
        }
    }

    // ------------------------------------------------------------- per frame
    fn update_meters_and_spectrum(&mut self, dt: f32) {
        let tele = self.control.telemetry();
        let mut fed = false;
        if let Some((dry, wet)) = tele.viz_consumers.lock().as_mut() {
            while let Ok(s) = dry.pop() {
                self.dry.push(s);
                fed = true;
            }
            while let Ok(s) = wet.pop() {
                self.wet.push(s);
            }
        }
        let mut raw_in = [0u8; 48];
        let mut raw_out = [0u8; 48];
        if fed && self.engine == EngineView::Running {
            self.dry.linear(&mut self.lin_dry);
            self.wet.linear(&mut self.lin_wet);
            let (a, b) = self.analyzer.compute_spectrum(&self.lin_dry, &self.lin_wet);
            raw_in = a;
            raw_out = b;
        }
        self.smooth_in.update(&raw_in, dt);
        self.smooth_out.update(&raw_out, dt);
        self.dropouts_last_min = self
            .drop_window
            .tick(Instant::now(), tele.underruns.load(Ordering::Relaxed));

        let now = Instant::now();
        let hold = |h: &mut (f32, Instant), db: f32| {
            if db >= h.0 || now.duration_since(h.1) > Duration::from_millis(1500) {
                *h = (db, now);
            }
        };
        hold(&mut self.in_hold, tele.in_peak_db.load(Ordering::Relaxed));
        hold(&mut self.out_hold, tele.out_peak_db.load(Ordering::Relaxed));
    }

    fn build_model(&self) -> StudioModel {
        let p = self.control.shared_params();
        let t = self.control.telemetry();
        let eq = [
            p.eq_warm_db.load(Ordering::Relaxed),
            p.eq_body_db.load(Ordering::Relaxed),
            p.eq_pres_db.load(Ordering::Relaxed),
            p.eq_air_db.load(Ordering::Relaxed),
        ];
        let preset = PresetConfig::get(self.active_preset).to_snapshot();
        let denoise = p.denoise_mix.load(Ordering::Relaxed);
        let modified = eq
            .iter()
            .zip(preset.eq_gains_db.iter())
            .any(|(a, b)| (a - b).abs() > 0.05)
            || (denoise - preset.denoise_mix).abs() > 0.005;
        let hum = t.hum_hz.load(Ordering::Relaxed);
        let running = self.engine == EngineView::Running;
        let mut vt = self.vt.clone();
        vt.play_pos = self.player.position_sec();
        StudioModel {
            engine: self.engine,
            muted: p.mute.load(Ordering::Relaxed),
            bypass: p.bypass.load(Ordering::Relaxed),
            listen_on: self.listen_on,
            vb_cable_installed: self.vb_cable,
            inputs: Arc::clone(&self.inputs),
            outputs: Arc::clone(&self.outputs),
            selected_input: self.selected_input.clone(),
            selected_output: self.selected_output.clone(),
            latency_ms: t.total_latency_ms.load(Ordering::Relaxed),
            in_db: if running {
                t.in_peak_db.load(Ordering::Relaxed)
            } else {
                -90.0
            },
            out_db: if running {
                t.out_peak_db.load(Ordering::Relaxed)
            } else {
                -90.0
            },
            in_hold_db: if running { self.in_hold.0 } else { -90.0 },
            out_hold_db: if running { self.out_hold.0 } else { -90.0 },
            spec_in: self.smooth_in.bands,
            spec_out: self.smooth_out.bands,
            eq_gains: eq,
            active_preset: preset_index(self.active_preset.as_str()),
            preset_modified: modified,
            denoise,
            warmth_db: eq[0],
            preamp_db: p.preamp_db.load(Ordering::Relaxed),
            loudness: match p.output_loudness.load(Ordering::Relaxed) {
                0 => Loudness::Quiet,
                2 => Loudness::Loud,
                3 => Loudness::Off,
                _ => Loudness::Standard,
            },
            cpu_pct: t.cpu_usage_percent.load(Ordering::Relaxed),
            dropouts: t.underruns.load(Ordering::Relaxed),
            dropouts_last_min: self.dropouts_last_min,
            clock_drift_warning: running && t.drift_saturated.load(Ordering::Relaxed),
            drift_ppm: t.drift_ppm.load(Ordering::Relaxed),
            reprimes: t.reprimes.load(Ordering::Relaxed),
            input_stalls: t.input_stalls.load(Ordering::Relaxed),
            input_stalled: running && t.input_stalled.load(Ordering::Relaxed),
            jitter_margin_ms: t.jitter_margin_ms.load(Ordering::Relaxed),
            overruns_in: t.overruns_in.load(Ordering::Relaxed),
            overruns_out: t.overruns_out.load(Ordering::Relaxed),
            sample_rate: 48_000,
            build_stamp: concat!("v", env!("CARGO_PKG_VERSION")),
            hum_hz: (running && hum > 0).then_some(hum),
            last_error: self.last_error.clone(),
            voice_test: vt,
            sheet: self.sheet,
            settings: SettingsView {
                launch_at_login: self.settings.launch_at_login,
                auto_start_engine: self.settings.auto_start,
                close_to_tray: self.settings.close_to_tray,
                mute_hotkey: self.settings.hotkey_mute.enabled,
                mute_hotkey_label: Arc::clone(&self.mute_hotkey_combo),
                mute_chime: self.settings.mute_sound_confirm,
                hum_mode: p.hum_mode.load(Ordering::Relaxed) as usize,
            },
            advanced: AdvancedView {
                tone: p.voice_tilt.load(Ordering::Relaxed),
                room_reduction: p.room_reduction.load(Ordering::Relaxed),
                voice_match: p.voice_match.load(Ordering::Relaxed),
                de_ess: p.de_ess.load(Ordering::Relaxed),
                gate_mode: p.gate_mode.load(Ordering::Relaxed) as usize,
            },
            guide_tab: self.guide_tab,
            sound_report_busy: self.sound_report_busy,
        }
    }

    fn start_engine(&self) {
        if let (Some(i), Some(o)) = (&self.selected_input, &self.selected_output) {
            self.send("start", "start", serde_json::json!({ "inputDeviceId": i.as_ref(), "outputDeviceId": o.as_ref(), "presetId": self.active_preset.as_str() }));
        }
    }

    fn save_setting_obj(&self, obj: serde_json::Value) {
        self.send(
            "save_settings",
            "save_settings",
            serde_json::json!({ "settings": obj }),
        );
    }

    fn save_setting(&self, key: &str, value: serde_json::Value) {
        // F7: only the control thread writes settings.json
        self.send(
            "save_settings",
            "save_settings",
            serde_json::json!({ "settings": { key: value } }),
        );
    }

    fn dispatch(&mut self, ctx: &egui::Context, a: UiAction) {
        match a {
            UiAction::TogglePower => {
                if self.engine == EngineView::Running || self.engine.is_busy() {
                    self.send("stop", "stop", serde_json::json!({}));
                } else if self.selected_input.is_none() || self.selected_output.is_none() {
                    self.toast(ctx, "Pick your microphone and the CABLE output first", true);
                } else {
                    self.engine = EngineView::Starting; // optimistic, corrected by StateEvent
                    self.start_engine();
                }
            }
            UiAction::ToggleMute => {
                let m = !self.control.shared_params().mute.load(Ordering::Relaxed);
                self.set_param("mute", serde_json::json!(m));
            }
            UiAction::ToggleBypass => {
                let b = !self.control.shared_params().bypass.load(Ordering::Relaxed);
                self.set_param("bypass", serde_json::json!(b));
            }
            UiAction::ToggleListen => self.send(
                "set_monitor",
                "set_monitor",
                serde_json::json!({ "enabled": !self.listen_on }),
            ),
            UiAction::SelectInput(id) => {
                self.selected_input = Some(Arc::from(id));
                if self.engine == EngineView::Running {
                    self.start_engine();
                }
            }
            UiAction::SelectOutput(id) => {
                self.selected_output = Some(Arc::from(id));
                if self.engine == EngineView::Running {
                    self.start_engine();
                }
            }
            UiAction::SelectPreset(i) => {
                if let Ok(p) = PRESETS[i.min(6)].0.parse::<PresetId>() {
                    self.active_preset = p;
                    self.send(
                        "set_preset",
                        "set_preset",
                        serde_json::json!({ "presetId": p.as_str() }),
                    );
                }
            }
            UiAction::SetDenoise { value, .. } => {
                self.set_param("denoiseMix", serde_json::json!(value))
            }
            UiAction::SetWarmth { db, .. } => self.set_param("warmthDb", serde_json::json!(db)),
            UiAction::SetPreamp { db, .. } => self.set_param("preampDb", serde_json::json!(db)),
            UiAction::SetLoudness(l) => {
                self.set_param("outputLoudness", serde_json::json!(l.as_param()))
            }
            UiAction::SetEqBand { band, db, .. } => {
                self.set_param("eqBand", serde_json::json!({ "index": band, "gainDb": db }))
            }
            UiAction::OpenSheet(s) => self.sheet = s,
            UiAction::CloseSheet => {
                if self.sheet == Sheet::VoiceTest {
                    self.player.stop();
                    self.vt.playing = None;
                    if self.vt.phase == VtPhase::Recording {
                        self.send(
                            "cancel_voice_test",
                            "cancel_voice_test",
                            serde_json::json!({ "jobId": self.vt_job }),
                        );
                    }
                    // D1: free RAM held by the last test
                    self.vt_clips = None;
                    self.vt = VoiceTestView {
                        match_loudness: self.vt.match_loudness,
                        ..Default::default()
                    };
                    self.send(
                        "clear_voice_tests",
                        "clear_voice_tests",
                        serde_json::json!({}),
                    );
                }
                self.sheet = Sheet::None;
            }
            UiAction::VoiceTestRecord(sec) => {
                self.player.stop();
                self.vt = VoiceTestView {
                    phase: VtPhase::Recording,
                    match_loudness: self.vt.match_loudness,
                    ..Default::default()
                };
                self.vt_clips = None;
                self.send(
                    "start_voice_test",
                    "start_voice_test",
                    serde_json::json!({ "seconds": sec }),
                );
            }
            UiAction::VoiceTestCancel => {
                self.send(
                    "cancel_voice_test",
                    "cancel_voice_test",
                    serde_json::json!({ "jobId": self.vt_job }),
                );
                self.vt.phase = VtPhase::Idle;
            }
            UiAction::VoiceTestPlay(track) => {
                let clip = self.vt_clips.as_ref().map(|c| match track {
                    Track::Original if self.vt.match_loudness => Arc::clone(&c.matched),
                    Track::Original => Arc::clone(&c.original),
                    Track::Processed => Arc::clone(&c.processed),
                });
                match clip {
                    Some(c) => {
                        let start = if self.vt.playing.is_some() {
                            self.player.position_sec()
                        } else {
                            0.0
                        };
                        match self.player.play(c, start) {
                            Ok(()) => self.vt.playing = Some(track),
                            Err(e) => {
                                self.vt.playing = None;
                                self.toast(ctx, e, true);
                            }
                        }
                    }
                    None => self.toast(ctx, "Recording not available. Please record again.", true),
                }
            }
            UiAction::VoiceTestStop => {
                self.player.stop();
                self.vt.playing = None;
            }
            UiAction::VoiceTestSeek(sec) => self.player.seek(sec),
            UiAction::VoiceTestMatchLoudness(b) => {
                self.vt.match_loudness = b;
                if self.vt.playing == Some(Track::Original) {
                    self.dispatch(ctx, UiAction::VoiceTestPlay(Track::Original));
                    // swap clip, keep position
                }
            }
            UiAction::VoiceTestSave => {
                if let Some(j) = self.vt_job.clone() {
                    self.send(
                        "save_voice_test",
                        "save_voice_test",
                        serde_json::json!({ "jobId": j }),
                    );
                }
            }
            UiAction::SetSetting(k, v) => match k {
                SettingKey::LaunchAtLogin => {
                    self.settings.launch_at_login = v;
                    self.save_setting("launchAtLogin", serde_json::json!(v));
                }
                SettingKey::AutoStartEngine => {
                    self.settings.auto_start = v;
                    self.save_setting("autoStart", serde_json::json!(v));
                }
                SettingKey::CloseToTray => {
                    self.settings.close_to_tray = v;
                    self.settings.close_to_tray_migrated = Some(true);
                    self.save_setting("closeToTray", serde_json::json!(v));
                }
                SettingKey::MuteHotkey => {
                    self.settings.hotkey_mute.enabled = v;
                    self.settings.hotkey_mute_enabled = v;
                    self.settings.hotkey_mute_migrated = Some(true);
                    self.save_setting("hotkeyMuteEnabled", serde_json::json!(v));
                    self.save_setting(
                        "hotkeyMute",
                        serde_json::to_value(&self.settings.hotkey_mute).unwrap_or_default(),
                    );
                }
                SettingKey::MuteChime => {
                    self.settings.mute_sound_confirm = v;
                    self.save_setting("muteSoundConfirm", serde_json::json!(v));
                }
            },
            UiAction::SetHumMode(i) => self.set_param(
                "humMode",
                serde_json::json!(["off", "auto", "50", "60"][i.min(3)]),
            ),
            UiAction::SetAdvanced { key, value, .. } => {
                self.set_param(key.param(), serde_json::json!(value))
            }
            UiAction::SetGateMode(i) => self.set_param(
                "gateMode",
                serde_json::json!(["off", "gate", "expander"][i.min(2)]),
            ),
            UiAction::SetGuideTab(i) => self.guide_tab = i,
            UiAction::SaveSoundReport => {
                self.sound_report_busy = true;
                self.send(
                    "save_sound_report",
                    "save_sound_report",
                    serde_json::json!({}),
                );
            }
            UiAction::OpenLogsFolder => self.send(
                "open_logs_folder",
                "open_logs_folder",
                serde_json::json!({}),
            ),
        }
    }

    /// Performs an atomic, guaranteed clean shutdown and process termination:
    /// 1. Persists window geometry and settings to disk.
    /// 2. Stops WASAPI audio streams and worker control threads.
    /// 3. Destroys the system tray icon immediately from Windows notification area.
    /// 4. Releases named mutex `Local\SokaraAudioHub`.
    /// 5. Terminates process cleanly with exit code 0.
    pub fn shutdown_and_exit(&mut self, ctx: Option<&egui::Context>) -> ! {
        if self.quitting {
            std::process::exit(0);
        }
        self.quitting = true;

        // v0.17: the UI only holds a STALE copy of AppSettings (voice profiles, device ids and
        // slider overrides live in the control thread). Never `self.settings.save()` here -
        // send the geometry as a message and let the control thread do the single, final write.
        if let Some(ctx) = ctx {
            if let Some(r) = ctx.input(|i| i.viewport().inner_rect) {
                if !self.hidden_in_tray && r.width() >= 1000.0 && r.height() >= 680.0 {
                    self.save_setting_obj(serde_json::json!({
                        "windowWidth": r.width(),
                        "windowHeight": r.height(),
                    }));
                }
            }
        }
        // Stops WASAPI streams, saves voice profile + settings.json, then the thread exits.
        if !self.control.shutdown_and_wait(Duration::from_millis(2500)) {
            tracing::warn!("control thread did not finish within 2.5 s; exiting anyway");
        }
        drop(self.tray.take());
        drop(self.hotkeys.take());
        crate::release_single_instance_mutex();

        std::process::exit(0);
    }

    /// v0.17: "can the user see the window?" (tray flag + minimized; see `hidden_in_tray`).
    fn is_shown(&self, ctx: &egui::Context) -> bool {
        !self.hidden_in_tray && !ctx.input(|i| i.viewport().minimized.unwrap_or(false))
    }

    #[inline]
    pub fn get_hwnd(&mut self) -> isize {
        if self.hwnd != 0 {
            return self.hwnd;
        }
        #[cfg(windows)]
        unsafe {
            let title = crate::to_wide_null(crate::WINDOW_TITLE);
            let mut h = windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW(
                core::ptr::null(),
                title.as_ptr(),
            ) as isize;
            if h == 0 {
                unsafe extern "system" fn enum_proc(
                    hwnd: windows_sys::Win32::Foundation::HWND,
                    lparam: windows_sys::Win32::Foundation::LPARAM,
                ) -> windows_sys::Win32::Foundation::BOOL {
                    let mut pid = 0;
                    windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(
                        hwnd, &mut pid,
                    );
                    if pid == windows_sys::Win32::System::Threading::GetCurrentProcessId()
                        && windows_sys::Win32::UI::WindowsAndMessaging::GetParent(hwnd) == 0
                    {
                        *(lparam as *mut isize) = hwnd;
                        return 0;
                    }
                    1
                }
                let mut found_hwnd: isize = 0;
                windows_sys::Win32::UI::WindowsAndMessaging::EnumWindows(
                    Some(enum_proc),
                    &mut found_hwnd as *mut isize as _,
                );
                h = found_hwnd;
            }
            if h != 0 {
                self.hwnd = h;
                let map_name = crate::to_wide_null("Local\\SokaraAudioHub.hwnd");
                let mapping = windows_sys::Win32::System::Memory::CreateFileMappingW(
                    windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
                    core::ptr::null(),
                    windows_sys::Win32::System::Memory::PAGE_READWRITE,
                    0,
                    std::mem::size_of::<isize>() as u32,
                    map_name.as_ptr(),
                );
                if mapping != 0 {
                    let view = windows_sys::Win32::System::Memory::MapViewOfFile(
                        mapping,
                        windows_sys::Win32::System::Memory::FILE_MAP_WRITE,
                        0,
                        0,
                        std::mem::size_of::<isize>(),
                    );
                    if !view.Value.is_null() {
                        *(view.Value as *mut isize) = h;
                        windows_sys::Win32::System::Memory::UnmapViewOfFile(view);
                    }
                    windows_sys::Win32::Foundation::CloseHandle(mapping);
                }
            }
            self.hwnd
        }
        #[cfg(not(windows))]
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    HideToTray,
    QuitProcess,
}

/// Evaluates whether a close request (X button / Alt+F4) should hide to tray or quit the process.
#[inline]
pub fn decide_close_action(close_to_tray: bool, quitting: bool) -> CloseDecision {
    if close_to_tray && !quitting {
        CloseDecision::HideToTray
    } else {
        CloseDecision::QuitProcess
    }
}

impl eframe::App for SokaraNativeApp {
    /// F3: runs every time `request_repaint` is called, EVEN WHILE HIDDEN in the tray.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.process_events(ctx);
        if self.player.poll() {
            self.vt.playing = None;
        }

        // Window close requested (user clicked [X] on title bar, pressed Alt+F4, or system close)
        if ctx.input(|i| i.viewport().close_requested()) {
            match decide_close_action(self.settings.close_to_tray, self.quitting) {
                CloseDecision::HideToTray => {
                    self.hidden_in_tray = true;
                    self.player.stop(); // no Voice Test audio from an invisible window
                    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
                    ctx.request_repaint();
                    self.sheet = Sheet::None;
                    self.control
                        .telemetry()
                        .viz_enabled
                        .store(false, Ordering::Relaxed);

                    #[cfg(windows)]
                    {
                        let h = self.get_hwnd();
                        if h != 0 {
                            unsafe {
                                windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                                    h as _,
                                    windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                                );
                            }
                        }
                        // Only trim memory when NOT actively streaming audio to prevent soft page fault glitches
                        if self.engine != EngineView::Running {
                            crate::process_info::trim_process_working_set();
                        }
                    }
                    return;
                }
                CloseDecision::QuitProcess => {
                    self.shutdown_and_exit(Some(ctx));
                }
            }
        }

        // Ctrl+Q shortcut to cleanly exit the application
        if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Q)) {
            self.shutdown_and_exit(Some(ctx));
        }

        // stop feeding the visualizer while nobody can see it (CPU)
        let visible = self.is_shown(ctx);
        self.control
            .telemetry()
            .viz_enabled
            .store(visible, Ordering::Relaxed);

        // If hidden in tray, enforce Win32 SW_HIDE whenever the window is reported visible
        // (prevents unpainted black window on Windows boot or display reconnect)
        #[cfg(windows)]
        if self.hidden_in_tray {
            let h = self.get_hwnd();
            if h != 0 {
                unsafe {
                    if windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(h as _) != 0 {
                        windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                            h as _,
                            windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                        );
                    }
                }
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.shutdown_and_exit(None);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // 1. Guard: if hidden in tray, enforce Win32 SW_HIDE and return immediately.
        // Zero mesh calculations, zero vertices, zero premature warm-up frame consumption.
        if self.hidden_in_tray {
            #[cfg(windows)]
            {
                let h = self.get_hwnd();
                if h != 0 {
                    unsafe {
                        if windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(h as _) != 0
                        {
                            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                                h as _,
                                windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
                            );
                        }
                    }
                }
            }
            self.last_frame = Instant::now();
            return;
        }

        // 2. Warm-up frames: guaranteed 60fps repaints when the window is actually visible
        if self.warmup_frames > 0 {
            self.warmup_frames -= 1;
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;

        self.update_meters_and_spectrum(dt);
        let model = self.build_model();
        let actions = view::show(ui, &model, &mut self.ui_state);
        for a in actions {
            self.dispatch(&ctx, a);
        }
        let t = ctx.input(|i| i.time);
        self.toasts.retain(|x| t - x.born < 4.0);
        overlay::toasts(&ctx, &self.toasts);

        // F8: 30 fps only when visible and something moves; zero repaints when hidden in tray (zero gaming lag)
        let visible = self.is_shown(&ctx);
        let animating = self.engine == EngineView::Running
            || self.engine.is_busy()
            || self.player.is_playing()
            || matches!(self.vt.phase, VtPhase::Recording | VtPhase::Analyzing)
            || self.sound_report_busy
            || !self.toasts.is_empty();
        if animating && visible {
            ctx.request_repaint_after(Duration::from_millis(33));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_decide_close_action_default_hides_to_tray() {
        // In v0.16+, default settings has close_to_tray = true: X button MUST hide to tray
        let def = AppSettings::default();
        assert!(def.close_to_tray);
        assert_eq!(
            decide_close_action(def.close_to_tray, false),
            CloseDecision::HideToTray
        );
    }

    #[test]
    fn test_decide_close_action_disabled_close_to_tray_quits() {
        // When close_to_tray is explicitly turned off: X button MUST quit the process completely
        assert_eq!(
            decide_close_action(false, false),
            CloseDecision::QuitProcess
        );
    }

    #[test]
    fn test_decide_close_action_close_to_tray_enabled_hides() {
        // close_to_tray = true: X button hides to tray
        assert_eq!(decide_close_action(true, false), CloseDecision::HideToTray);
    }

    #[test]
    fn test_decide_close_action_tray_quit_always_quits() {
        // When quitting is initiated (e.g. from tray menu), it MUST quit even if close_to_tray is true
        assert_eq!(decide_close_action(true, true), CloseDecision::QuitProcess);
        assert_eq!(decide_close_action(false, true), CloseDecision::QuitProcess);
    }
}
