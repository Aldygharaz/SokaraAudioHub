//! View model (read-only snapshot the studio draws) + UiAction (what the user asked for).
//!
//! The studio view NEVER talks to the control thread directly. `SokaraNativeApp` fills a
//! `StudioModel` each frame from its own state/telemetry, calls `view::show()`, then maps
//! the returned `UiAction`s to control messages. This keeps the UI unit-testable with a
//! headless `egui::Context` (see tests in view.rs).

use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum EngineView {
    #[default]
    Idle,
    Starting,
    Running,
    Reconnecting,
    WaitingForDevice,
    Error,
}

impl EngineView {
    /// Map `build_status_json()["state"]` (Debug string of EngineState) to the view state.
    pub fn from_state_str(s: &str) -> Self {
        match s {
            "Running" => Self::Running,
            "Starting" => Self::Starting,
            "Reconnecting" => Self::Reconnecting,
            "WaitingForDevice" => Self::WaitingForDevice,
            "Error" => Self::Error,
            _ => Self::Idle,
        }
    }
    pub fn is_busy(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Reconnecting | Self::WaitingForDevice
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeviceItem {
    pub id: String,
    pub name: String,
    pub is_virtual_cable: bool,
    pub is_default: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Loudness {
    Quiet,
    #[default]
    Standard,
    Loud,
    Off,
}

impl Loudness {
    pub const ALL: [Loudness; 4] = [
        Loudness::Quiet,
        Loudness::Standard,
        Loudness::Loud,
        Loudness::Off,
    ];
    /// Value sent with `set_param outputLoudness` (OutputLoudness::from_str_loose).
    pub fn as_param(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Standard => "Standard",
            Self::Loud => "Loud",
            Self::Off => "Off",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Quiet => "Quiet",
            Self::Standard => "Standard",
            Self::Loud => "Loud",
            Self::Off => "Off",
        }
    }
    pub fn lufs(self) -> Option<i32> {
        match self {
            Self::Quiet => Some(-23),
            Self::Standard => Some(-18),
            Self::Loud => Some(-14),
            Self::Off => None,
        }
    }
    pub fn from_param(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "quiet" => Self::Quiet,
            "loud" => Self::Loud,
            "off" => Self::Off,
            _ => Self::Standard,
        }
    }
}

/// Preset ids exactly as `PresetId` parses them (`set_preset presetId`).
pub const PRESETS: [(&str, &str, &str); 7] = [
    ("natural", "Natural", "True to your voice"),
    ("clear", "Clear", "Crisp, intelligible"),
    ("hangat", "Warm", "Round & rich"),
    ("streaming", "Streaming", "Punchy, present"),
    ("podcast", "Podcast", "Broadcast body"),
    ("meeting", "Meeting", "Voice in focus"),
    ("berisik", "Noisy Room", "Maximum cleanup"),
];

pub fn preset_index(id: &str) -> usize {
    PRESETS.iter().position(|p| p.0 == id).unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sheet {
    #[default]
    None,
    VoiceTest,
    Diagnostics,
    Settings,
    Guide,
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VtPhase {
    #[default]
    Idle,
    Recording,
    Analyzing,
    Done,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Track {
    Original,
    Processed,
}

#[derive(Debug, Clone)]
pub struct VoiceTestView {
    pub phase: VtPhase,
    pub seconds: u32,
    pub progress: f32,
    pub level_db: f32,
    pub valid_speech: bool,
    pub original_lufs: f32,
    pub processed_lufs: f32,
    pub noise_reduction_db: f32,
    pub peak_db: f32,
    pub clip_count: u32,
    /// v23: raw mic background level (dBFS) and "mic is noisy before Sokara" flag
    pub raw_noise_floor_db: f32,
    pub mic_noisy: bool,
    pub dry_peaks: Arc<[f32]>,
    pub wet_peaks: Arc<[f32]>,
    pub playing: Option<Track>,
    pub play_pos: f32,
    pub duration: f32,
    pub match_loudness: bool,
    pub error: Option<String>,
}

impl Default for VoiceTestView {
    fn default() -> Self {
        Self {
            phase: VtPhase::Idle,
            seconds: 0,
            progress: 0.0,
            level_db: -90.0,
            valid_speech: false,
            original_lufs: -70.0,
            processed_lufs: -70.0,
            noise_reduction_db: 0.0,
            peak_db: -90.0,
            clip_count: 0,
            raw_noise_floor_db: -120.0,
            mic_noisy: false,
            dry_peaks: Arc::from([]),
            wet_peaks: Arc::from([]),
            playing: None,
            play_pos: 0.0,
            duration: 0.0,
            match_loudness: false,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct StudioModel {
    pub engine: EngineView,
    pub muted: bool,
    pub bypass: bool,
    pub listen_on: bool,
    pub vb_cable_installed: bool,
    pub inputs: Arc<[DeviceItem]>,
    pub outputs: Arc<[DeviceItem]>,
    pub selected_input: Option<Arc<str>>,
    pub selected_output: Option<Arc<str>>,
    pub latency_ms: f32,
    pub in_db: f32,
    pub out_db: f32,
    pub in_hold_db: f32,
    pub out_hold_db: f32,
    /// 0..1 per band, already smoothed by the app (see `SpectrumSmoother`).
    pub spec_in: [f32; 48],
    pub spec_out: [f32; 48],
    pub eq_gains: [f32; 4],
    pub active_preset: usize,
    pub preset_modified: bool,
    pub denoise: f32,
    pub warmth_db: f32,
    pub preamp_db: f32,
    pub loudness: Loudness,
    pub cpu_pct: f32,
    pub dropouts: u64,
    /// v18 (L7): dropouts in the last 60 s (what the user actually cares about)
    pub dropouts_last_min: u64,
    /// v18 (L2): drift controller pinned at its limit -> show a hint
    pub clock_drift_warning: bool,
    pub drift_ppm: i32,
    pub reprimes: u64,
    pub input_stalls: u64,
    /// v18 (L4): true while mic is not delivering buffers (mic turned off, muted, or disconnected)
    pub input_stalled: bool,
    /// v19 (M3): current adaptive jitter margin in milliseconds
    pub jitter_margin_ms: u32,
    pub overruns_in: u64,
    pub overruns_out: u64,
    pub sample_rate: u32,
    pub build_stamp: &'static str,
    pub hum_hz: Option<u32>,
    pub last_error: Option<String>,
    pub voice_test: VoiceTestView,
    pub sheet: Sheet,
    pub settings: SettingsView,
    pub advanced: AdvancedView,
    pub guide_tab: usize,
    pub sound_report_busy: bool,
}

impl Default for StudioModel {
    fn default() -> Self {
        Self {
            engine: EngineView::Idle,
            muted: false,
            bypass: false,
            listen_on: false,
            vb_cable_installed: true,
            inputs: Arc::from([]),
            outputs: Arc::from([]),
            selected_input: None,
            selected_output: None,
            latency_ms: 0.0,
            in_db: -90.0,
            out_db: -90.0,
            in_hold_db: -90.0,
            out_hold_db: -90.0,
            spec_in: [0.0; 48],
            spec_out: [0.0; 48],
            eq_gains: [0.0; 4],
            active_preset: 0,
            preset_modified: false,
            denoise: 1.0,
            warmth_db: 0.0,
            preamp_db: 0.0,
            loudness: Loudness::Standard,
            cpu_pct: 0.0,
            dropouts: 0,
            dropouts_last_min: 0,
            clock_drift_warning: false,
            drift_ppm: 0,
            reprimes: 0,
            input_stalls: 0,
            input_stalled: false,
            jitter_margin_ms: 15,
            overruns_in: 0,
            overruns_out: 0,
            sample_rate: 48_000,
            build_stamp: concat!("v", env!("CARGO_PKG_VERSION")),
            hum_hz: None,
            last_error: None,
            voice_test: VoiceTestView::default(),
            sheet: Sheet::None,
            settings: SettingsView::default(),
            advanced: AdvancedView::default(),
            guide_tab: 0,
            sound_report_busy: false,
        }
    }
}

/// Values shown in the Settings sheet (mirror of AppSettings fields).
#[derive(Debug, Clone)]
pub struct SettingsView {
    pub launch_at_login: bool,
    pub auto_start_engine: bool,
    pub close_to_tray: bool,
    pub mute_hotkey: bool,
    pub mute_hotkey_label: Arc<str>,
    pub mute_chime: bool,
    pub hum_mode: usize, // 0 Off, 1 Auto, 2 50 Hz, 3 60 Hz
}

impl Default for SettingsView {
    fn default() -> Self {
        Self {
            launch_at_login: false,
            auto_start_engine: false,
            close_to_tray: true,
            mute_hotkey: false,
            mute_hotkey_label: Arc::from(""),
            mute_chime: true,
            hum_mode: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKey {
    /// `launchAtLogin` (registry Run key, starts minimized to tray)
    LaunchAtLogin,
    /// `autoStart` (start the engine automatically when the app opens)
    AutoStartEngine,
    CloseToTray,
    MuteHotkey,
    MuteChime,
}

/// Values shown in the Advanced sheet (`set_param` keys in comments).
#[derive(Debug, Clone, Default)]
pub struct AdvancedView {
    pub tone: f32,           // voiceTone   -1..1
    pub room_reduction: f32, // roomReduction 0..1
    pub voice_match: f32,    // voiceMatch  0..1
    pub de_ess: f32,         // deEss       0..1
    pub gate_mode: usize,    // gateMode    0 Off, 1 Gate, 2 Expander
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdvancedKey {
    Tone,
    RoomReduction,
    VoiceMatch,
    DeEss,
}

impl AdvancedKey {
    pub fn param(self) -> &'static str {
        match self {
            Self::Tone => "voiceTone",
            Self::RoomReduction => "roomReduction",
            Self::VoiceMatch => "voiceMatch",
            Self::DeEss => "deEss",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    TogglePower,
    ToggleMute,
    ToggleBypass,
    ToggleListen,
    SelectInput(String),
    SelectOutput(String),
    SelectPreset(usize),
    /// `commit = false` while dragging (live), `true` on release / keyboard step.
    SetDenoise {
        value: f32,
        commit: bool,
    },
    SetWarmth {
        db: f32,
        commit: bool,
    },
    SetPreamp {
        db: f32,
        commit: bool,
    },
    SetLoudness(Loudness),
    SetEqBand {
        band: usize,
        db: f32,
        commit: bool,
    },
    OpenSheet(Sheet),
    CloseSheet,
    VoiceTestRecord(u32),
    VoiceTestCancel,
    VoiceTestPlay(Track),
    VoiceTestStop,
    VoiceTestSeek(f32),
    VoiceTestMatchLoudness(bool),
    VoiceTestSave,
    SetSetting(SettingKey, bool),
    SetHumMode(usize),
    SetAdvanced {
        key: AdvancedKey,
        value: f32,
        commit: bool,
    },
    SetGateMode(usize),
    SetGuideTab(usize),
    SaveSoundReport,
    OpenLogsFolder,
}

/// Exponential smoothing for the 48-band spectrum (fast attack, slow release) so the
/// visualizer looks fluid at 30 fps. Kept outside the view so it runs once per frame.
#[derive(Debug, Clone)]
pub struct SpectrumSmoother {
    pub bands: [f32; 48],
}

impl Default for SpectrumSmoother {
    fn default() -> Self {
        Self { bands: [0.0; 48] }
    }
}

impl SpectrumSmoother {
    /// `raw` = analyzer output 0..255. `dt` = seconds since last frame.
    pub fn update(&mut self, raw: &[u8; 48], dt: f32) {
        let up = 1.0 - (-dt / 0.030).exp(); // 30 ms attack
        let down = 1.0 - (-dt / 0.220).exp(); // 220 ms release
        for (b, &r) in self.bands.iter_mut().zip(raw.iter()) {
            let target = r as f32 / 255.0;
            let k = if target > *b { up } else { down };
            *b += (target - *b) * k;
        }
    }
}

/// v18 (L7): rolling 60-second dropout counter. Samples the cumulative engine counter at most
/// once per second; robust to irregular UI ticks (tray-hidden, throttled repaint) and to the
/// counter being reset by an engine restart.
#[derive(Debug, Default, Clone)]
pub struct DropWindow {
    samples: std::collections::VecDeque<(std::time::Instant, u64)>,
}

impl DropWindow {
    pub fn tick(&mut self, now: std::time::Instant, total: u64) -> u64 {
        if let Some(&(_, last)) = self.samples.back() {
            if total < last {
                self.samples.clear(); // engine restarted -> counter reset
            }
        }
        let due = self
            .samples
            .back()
            .is_none_or(|&(t, _)| now.duration_since(t).as_secs_f32() >= 1.0);
        if due {
            self.samples.push_back((now, total));
        }
        while self.samples.len() > 1 && now.duration_since(self.samples[0].0).as_secs_f32() > 60.0 {
            self.samples.pop_front();
        }
        self.samples
            .front()
            .map_or(0, |&(_, first)| total.saturating_sub(first))
    }
}

#[cfg(test)]
mod drop_window_tests {
    use super::DropWindow;
    use std::time::{Duration, Instant};

    #[test]
    fn rolling_minute_and_restart() {
        let t0 = Instant::now();
        let mut w = DropWindow::default();
        assert_eq!(w.tick(t0, 1000), 0);
        assert_eq!(w.tick(t0 + Duration::from_secs(30), 1005), 5);
        assert_eq!(w.tick(t0 + Duration::from_secs(90), 1005), 0);
        assert_eq!(w.tick(t0 + Duration::from_secs(91), 1008), 3);
        // engine restart resets the counter
        assert_eq!(w.tick(t0 + Duration::from_secs(92), 2), 0);
    }
}
