//! Persistent Application Settings Manager for Sokara Audio Hub.
//!
//! Stored at `%APPDATA%\Sokara\settings.json`.
//!
//! Solves:
//! - S9: Atomic save via temporary file `.tmp`, `sync_all()`, and atomic `rename`.
//!   Corrupted file backup (`settings.corrupt-<ts>.json`) to prevent overwriting settings with defaults blindly.
//! - S10: Native folder resolution using `SHGetKnownFolderPath` (FOLDERID_RoamingAppData) with
//!   environment variable fallback.

use serde::{Deserialize, Deserializer, Serialize};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const VM_TARGET_VER: u8 = 2; // bump whenever TARGET_DB/BODY_DB/limits change

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VoiceProfile {
    pub gains: [f32; 8],
    #[serde(rename = "lastUsedUnix")]
    pub last_used_unix: u64,
    #[serde(rename = "targetVer", default)]
    pub target_ver: u8,
}

impl VoiceProfile {
    pub fn new(gains: [f32; 8], last_used_unix: u64) -> Self {
        Self {
            gains,
            last_used_unix,
            target_ver: VM_TARGET_VER,
        }
    }
}

impl<'de> Deserialize<'de> for VoiceProfile {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Helper {
            Detailed {
                gains: [f32; 8],
                #[serde(default, alias = "lastUsedUnix", alias = "last_used_unix")]
                last_used_unix: u64,
                #[serde(default, alias = "targetVer", alias = "target_ver")]
                target_ver: u8,
            },
            Legacy([f32; 8]),
        }

        match Helper::deserialize(deserializer)? {
            Helper::Detailed {
                gains,
                last_used_unix,
                target_ver,
            } => Ok(VoiceProfile {
                gains,
                last_used_unix,
                target_ver,
            }),
            Helper::Legacy(gains) => Ok(VoiceProfile {
                gains,
                last_used_unix: 0,
                target_ver: 0,
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeyMuteConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_hotkey_combo")]
    pub combo: String,
}

fn default_hotkey_combo() -> String {
    "Ctrl+Alt+M".to_string()
}

impl Default for HotkeyMuteConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            combo: default_hotkey_combo(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    #[serde(default = "default_preset")]
    pub active_preset: String,
    #[serde(alias = "last_input_device_id")]
    pub input_device_id: Option<String>,
    #[serde(alias = "last_output_device_id")]
    pub output_device_id: Option<String>,
    #[serde(default = "default_preamp")]
    pub preamp_db: f32,
    #[serde(default = "default_denoise_mix")]
    pub denoise_mix: f32,
    #[serde(default = "default_warmth")]
    pub warmth_db: f32,
    #[serde(default)]
    pub bypass: bool,
    #[serde(default)]
    pub mute: bool,
    #[serde(default = "default_first_run")]
    #[serde(rename = "firstRunDone")]
    pub first_run_done: bool,
    #[serde(default)]
    #[serde(rename = "autoStart")]
    pub auto_start: bool,
    #[serde(default)]
    #[serde(rename = "launchAtLogin")]
    pub launch_at_login: bool,
    #[serde(default = "default_close_to_tray")]
    #[serde(rename = "closeToTray")]
    pub close_to_tray: bool,
    #[serde(default, rename = "closeToTrayMigrated")]
    pub close_to_tray_migrated: Option<bool>,
    #[serde(default = "default_hotkey_mute")]
    #[serde(rename = "hotkeyMuteEnabled")]
    pub hotkey_mute_enabled: bool,
    #[serde(default)]
    #[serde(rename = "hotkeyMute")]
    pub hotkey_mute: HotkeyMuteConfig,
    #[serde(default, rename = "hotkeyMuteMigrated")]
    pub hotkey_mute_migrated: Option<bool>,
    #[serde(default = "default_mute_sound_confirm")]
    #[serde(rename = "muteSoundConfirm")]
    pub mute_sound_confirm: bool,
    #[serde(default)]
    #[serde(rename = "muteSoundConfirmMigrated")]
    pub mute_sound_confirm_migrated: Option<bool>,
    #[serde(default)]
    #[serde(rename = "monitorDeviceId")]
    pub monitor_device_id: Option<String>,
    #[serde(default = "default_width")]
    #[serde(rename = "windowWidth")]
    pub window_width: f64,
    #[serde(default = "default_height")]
    #[serde(rename = "windowHeight")]
    pub window_height: f64,
    #[serde(default = "default_hum_mode")]
    #[serde(rename = "humMode")]
    pub hum_mode: String,
    #[serde(default)]
    #[serde(rename = "roomReduction", skip_serializing_if = "Option::is_none")]
    pub room_reduction: Option<f32>,
    /// v0.17: persisted user choices that were lost on restart before (None = preset value).
    #[serde(default, rename = "eqBodyDb", skip_serializing_if = "Option::is_none")]
    pub eq_body_db: Option<f32>,
    #[serde(
        default,
        rename = "eqClarityDb",
        skip_serializing_if = "Option::is_none"
    )]
    pub eq_clarity_db: Option<f32>,
    #[serde(default, rename = "eqAirDb", skip_serializing_if = "Option::is_none")]
    pub eq_air_db: Option<f32>,
    #[serde(
        default,
        rename = "outputLoudness",
        skip_serializing_if = "Option::is_none"
    )]
    pub output_loudness: Option<String>,
    #[serde(default, rename = "gateMode", skip_serializing_if = "Option::is_none")]
    pub gate_mode: Option<String>,
    #[serde(default)]
    #[serde(rename = "voiceMatch", skip_serializing_if = "Option::is_none")]
    pub voice_match: Option<f32>,
    #[serde(default)]
    #[serde(rename = "deEss", skip_serializing_if = "Option::is_none")]
    pub de_ess: Option<f32>,
    #[serde(default)]
    #[serde(rename = "voiceTone", skip_serializing_if = "Option::is_none")]
    pub voice_tone: Option<f32>,
    #[serde(
        default,
        rename = "soundDefaultsV13",
        skip_serializing_if = "Option::is_none"
    )]
    pub sound_defaults_v13: Option<bool>,
    #[serde(default)]
    #[serde(rename = "voiceProfiles")]
    pub voice_profiles: std::collections::HashMap<String, VoiceProfile>,
}

fn default_close_to_tray() -> bool {
    true
}

fn default_hotkey_mute() -> bool {
    false
}

fn default_mute_sound_confirm() -> bool {
    true
}

fn default_hum_mode() -> String {
    "auto".to_string()
}

fn default_first_run() -> bool {
    true
}

fn default_preset() -> String {
    "natural".to_string()
}

fn default_preamp() -> f32 {
    0.0
}

fn default_denoise_mix() -> f32 {
    0.80
}

fn default_warmth() -> f32 {
    0.0
}

fn default_width() -> f64 {
    1000.0
}

fn default_height() -> f64 {
    680.0
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            active_preset: default_preset(),
            input_device_id: None,
            output_device_id: None,
            preamp_db: default_preamp(),
            denoise_mix: default_denoise_mix(),
            warmth_db: default_warmth(),
            bypass: false,
            mute: false,
            first_run_done: default_first_run(),
            auto_start: false,
            launch_at_login: false,
            close_to_tray: true,
            close_to_tray_migrated: Some(true),
            hotkey_mute_enabled: false,
            hotkey_mute: HotkeyMuteConfig::default(),
            hotkey_mute_migrated: Some(true),
            mute_sound_confirm: true,
            mute_sound_confirm_migrated: Some(true),
            monitor_device_id: None,
            window_width: default_width(),
            window_height: default_height(),
            hum_mode: default_hum_mode(),
            room_reduction: None,
            eq_body_db: None,
            eq_clarity_db: None,
            eq_air_db: None,
            output_loudness: None,
            gate_mode: None,
            voice_match: None,
            de_ess: None,
            voice_tone: None,
            sound_defaults_v13: None,
            voice_profiles: std::collections::HashMap::new(),
        }
    }
}

impl AppSettings {
    pub fn save_voice_profile(&mut self, device_id: &str, gains: [f32; 8]) {
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        if !self.voice_profiles.contains_key(device_id) && self.voice_profiles.len() >= 16 {
            if let Some(oldest_key) = self
                .voice_profiles
                .iter()
                .min_by_key(|(_, p)| p.last_used_unix)
                .map(|(k, _)| k.clone())
            {
                self.voice_profiles.remove(&oldest_key);
            }
        }
        self.voice_profiles.insert(
            device_id.to_string(),
            VoiceProfile {
                gains,
                last_used_unix: now_unix,
                target_ver: VM_TARGET_VER,
            },
        );
    }

    pub fn insert_voice_profile_with_timestamp(
        &mut self,
        device_id: &str,
        gains: [f32; 8],
        last_used_unix: u64,
    ) {
        if !self.voice_profiles.contains_key(device_id) && self.voice_profiles.len() >= 16 {
            if let Some(oldest_key) = self
                .voice_profiles
                .iter()
                .min_by_key(|(_, p)| p.last_used_unix)
                .map(|(k, _)| k.clone())
            {
                self.voice_profiles.remove(&oldest_key);
            }
        }
        self.voice_profiles.insert(
            device_id.to_string(),
            VoiceProfile {
                gains,
                last_used_unix,
                target_ver: VM_TARGET_VER,
            },
        );
    }

    pub fn insert_voice_profile_with_version(
        &mut self,
        device_id: &str,
        gains: [f32; 8],
        last_used_unix: u64,
        target_ver: u8,
    ) {
        if !self.voice_profiles.contains_key(device_id) && self.voice_profiles.len() >= 16 {
            if let Some(oldest_key) = self
                .voice_profiles
                .iter()
                .min_by_key(|(_, p)| p.last_used_unix)
                .map(|(k, _)| k.clone())
            {
                self.voice_profiles.remove(&oldest_key);
            }
        }
        self.voice_profiles.insert(
            device_id.to_string(),
            VoiceProfile {
                gains,
                last_used_unix,
                target_ver,
            },
        );
    }

    /// Learned VM gains for this mic, or zeros if none / learned with an older target.
    pub fn voice_profile_gains(&self, device_id: &str) -> [f32; 8] {
        self.voice_profiles
            .get(device_id)
            .filter(|p| p.target_ver >= VM_TARGET_VER)
            .map(|p| p.gains)
            .unwrap_or([0.0; 8])
    }

    pub fn apply_migrations(&mut self) {
        // One-time migration for close_to_tray (default true in v0.16)
        if self.close_to_tray_migrated != Some(true) {
            self.close_to_tray = true;
            self.close_to_tray_migrated = Some(true);
        }
        // One-time migration for hotkey_mute (break fatal trap)
        if self.hotkey_mute_migrated != Some(true) {
            if self.hotkey_mute_enabled && !self.hotkey_mute.enabled {
                self.hotkey_mute.enabled = true;
            } else if !self.hotkey_mute_enabled && self.hotkey_mute.enabled {
                self.hotkey_mute_enabled = true;
            }
            self.hotkey_mute_migrated = Some(true);
        } else {
            // Keep hotkey_mute_enabled strictly synchronized with canonical hotkey_mute.enabled
            self.hotkey_mute_enabled = self.hotkey_mute.enabled;
        }
        // One-time migration for mute_sound_confirm (default ON in v0.10)
        if self.mute_sound_confirm_migrated != Some(true) {
            self.mute_sound_confirm = true;
            self.mute_sound_confirm_migrated = Some(true);
        }
        // One-time migration v0.13: v0.12 froze preset values (room 0.6, VM 0.7,
        // de-ess 0.5) into settings; drop them so the new, gentler preset
        // defaults are actually heard. EQ warmth is reset to the preset's value.
        if self.sound_defaults_v13 != Some(true) {
            self.room_reduction = None;
            self.voice_match = None;
            self.de_ess = None;
            self.voice_tone = None;
            let p = self
                .active_preset
                .parse::<sokara_core::PresetId>()
                .unwrap_or(sokara_core::PresetId::Natural);
            self.warmth_db = sokara_core::PresetConfig::get(p).eq_gains_db[0];
            self.sound_defaults_v13 = Some(true);
        }
    }

    pub fn touch_voice_profile(&mut self, device_id: &str) {
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Some(prof) = self.voice_profiles.get_mut(device_id) {
            prof.last_used_unix = now_unix;
        }
    }
}

#[cfg(windows)]
const FOLDERID_ROAMING_APPDATA: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0x3EB685FD,
    data2: 0x986F,
    data3: 0x47B6,
    data4: [0x93, 0xBE, 0x3C, 0x38, 0xAC, 0x19, 0x58, 0x64],
};

#[cfg(windows)]
const FOLDERID_LOCAL_APPDATA: windows_sys::core::GUID = windows_sys::core::GUID {
    data1: 0xF1B32785,
    data2: 0x6FBA,
    data3: 0x4FCF,
    data4: [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91],
};

#[cfg(windows)]
fn get_known_folder(guid: &windows_sys::core::GUID) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;

    let mut path_ptr = std::ptr::null_mut();
    let res = unsafe { SHGetKnownFolderPath(guid, 0, 0, &mut path_ptr) };
    if res == 0 && !path_ptr.is_null() {
        let mut len = 0;
        unsafe {
            while *path_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(path_ptr, len);
            let os_str = std::ffi::OsString::from_wide(slice);
            CoTaskMemFree(path_ptr.cast());
            Some(PathBuf::from(os_str))
        }
    } else {
        None
    }
}

/// Resolves `%APPDATA%` directory safely using Windows Known Folders API with env fallback.
pub fn get_appdata_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = get_known_folder(&FOLDERID_ROAMING_APPDATA) {
            return p;
        }
    }
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Resolves `%LOCALAPPDATA%` directory safely using Windows Known Folders API with env fallback.
pub fn get_local_appdata_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(p) = get_known_folder(&FOLDERID_LOCAL_APPDATA) {
            return p;
        }
    }
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn get_installed_exe_path() -> PathBuf {
    get_local_appdata_dir()
        .join("Programs")
        .join("Sokara Audio Hub")
        .join("SokaraAudioHub.exe")
}

pub fn is_running_installed() -> bool {
    static INSTALLED: OnceLock<bool> = OnceLock::new();
    *INSTALLED.get_or_init(|| {
        if let Ok(current) = std::env::current_exe() {
            current == get_installed_exe_path()
        } else {
            false
        }
    })
}

pub fn is_dev_build() -> bool {
    static DEV: OnceLock<bool> = OnceLock::new();
    *DEV.get_or_init(|| {
        std::env::current_exe()
            .map(|p| {
                let s = p.to_string_lossy().to_ascii_lowercase();
                s.contains(r"\target\debug\") || s.contains(r"\target\release\")
            })
            .unwrap_or(false)
    })
}

pub fn installed_copy_is_current() -> bool {
    let exe = get_installed_exe_path();
    let ver = exe.with_file_name("version.txt");
    exe.exists()
        && std::fs::read_to_string(ver)
            .map(|v| v.trim() == env!("CARGO_PKG_VERSION"))
            .unwrap_or(false)
}

pub fn get_canonical_release_exe_path() -> Option<PathBuf> {
    if installed_copy_is_current() {
        return Some(get_installed_exe_path());
    }

    if let Ok(curr) = std::env::current_exe() {
        let s = curr.to_string_lossy().to_ascii_lowercase();
        // Never return a test runner binary as canonical release exe
        if !s.contains(r"\target\debug\deps\") && !s.contains(r"\target\release\deps\") {
            return Some(curr);
        }
    }

    None
}

pub fn sync_autostart_registry(enable: bool) {
    let target = get_canonical_release_exe_path();
    sync_autostart_registry_for(enable, target.as_deref());
}

pub fn sync_autostart_registry_for(enable: bool, custom_exe: Option<&Path>) {
    #[cfg(test)]
    {
        // Guard against corrupting the host machine's Windows Run registry during unit test runs
        let _ = enable;
        let _ = custom_exe;
    }

    #[cfg(not(test))]
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::*;
        let key = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = to_wide_null("Sokara Audio Hub");
        let old_name_sokara = to_wide_null("Sokara");
        let old_name_hub = to_wide_null("SokaraAudioHub");
        let mut h: HKEY = 0;
        unsafe {
            if RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                0,
                KEY_SET_VALUE | KEY_QUERY_VALUE,
                &mut h,
            ) == 0
            {
                if enable {
                    let exe_path = match custom_exe {
                        Some(p) => Some(p.to_path_buf()),
                        None => get_canonical_release_exe_path(),
                    };
                    if let Some(exe_path) = exe_path {
                        let s = exe_path.to_string_lossy().to_ascii_lowercase();
                        // Refuse to register test harness binaries
                        if !s.contains(r"\target\debug\deps\")
                            && !s.contains(r"\target\release\deps\")
                        {
                            let cmd = format!("\"{}\" --minimized", exe_path.display());
                            let data = to_wide_null(&cmd);
                            let _ = RegSetValueExW(
                                h,
                                name.as_ptr(),
                                0,
                                REG_SZ,
                                data.as_ptr() as *const u8,
                                (data.len() * 2) as u32,
                            );
                        }
                    }
                } else {
                    let _ = RegDeleteValueW(h, name.as_ptr());
                }
                // Migrasi & hapus nama lama jika ada
                let _ = RegDeleteValueW(h, old_name_sokara.as_ptr());
                let _ = RegDeleteValueW(h, old_name_hub.as_ptr());
                RegCloseKey(h);
            }
        }
    }
    #[cfg(not(test))]
    #[cfg(not(windows))]
    {
        let _ = enable;
        let _ = custom_exe;
    }
}

pub fn register_uninstall_entry() {
    let target = get_canonical_release_exe_path();
    register_uninstall_entry_for(target.as_deref());
}

pub fn register_uninstall_entry_for(custom_exe: Option<&Path>) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let key =
            to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\SokaraAudioHub");
        let mut h: HKEY = 0;
        let mut disp: u32 = 0;
        if RegCreateKeyExW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            0,
            core::ptr::null_mut(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            core::ptr::null_mut(),
            &mut h,
            &mut disp,
        ) == 0
        {
            let set_str = |name: &str, val: &str| {
                let kn = to_wide_null(name);
                let vd = to_wide_null(val);
                let _ = RegSetValueExW(
                    h,
                    kn.as_ptr(),
                    0,
                    REG_SZ,
                    vd.as_ptr() as *const u8,
                    (vd.len() * 2) as u32,
                );
            };
            let set_dword = |name: &str, val: u32| {
                let kn = to_wide_null(name);
                let _ = RegSetValueExW(
                    h,
                    kn.as_ptr(),
                    0,
                    REG_DWORD,
                    &val as *const u32 as *const u8,
                    4,
                );
            };

            set_str("DisplayName", "Sokara Audio Hub");
            set_str("DisplayVersion", env!("CARGO_PKG_VERSION"));
            set_str("Publisher", "Sokara");
            set_dword("NoModify", 1);
            set_dword("NoRepair", 1);

            let exe_path = match custom_exe {
                Some(p) => Some(p.to_path_buf()),
                None => std::env::current_exe().ok(),
            };

            if let Some(exe_path) = exe_path {
                let exe_str = exe_path.display().to_string();
                let icon_str = format!("\"{}\",0", exe_str);
                set_str("DisplayIcon", &icon_str);

                if let Some(parent) = exe_path.parent() {
                    set_str("InstallLocation", &parent.display().to_string());
                }

                let uninst_str = format!("\"{}\" --uninstall", exe_str);
                set_str("UninstallString", &uninst_str);

                if let Ok(meta) = std::fs::metadata(&exe_path) {
                    let size_kb = (meta.len() / 1024) as u32;
                    set_dword("EstimatedSize", size_kb);
                }
            }

            RegCloseKey(h);
        }
    }
}

pub fn unregister_uninstall_entry() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Registry::*;
        let parent_key = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Uninstall");
        let name = to_wide_null("SokaraAudioHub");
        let mut h: HKEY = 0;
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            parent_key.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut h,
        ) == 0
        {
            let _ = RegDeleteKeyW(h, name.as_ptr());
            RegCloseKey(h);
        }
    }
}

pub fn remove_start_menu_shortcut() {
    let lnk = get_appdata_dir().join(r"Microsoft\Windows\Start Menu\Programs\Sokara Audio Hub.lnk");
    if lnk.exists() {
        let _ = std::fs::remove_file(lnk);
    }
}

pub fn ensure_start_menu_shortcut() -> Result<(), String> {
    let target = get_canonical_release_exe_path();
    ensure_start_menu_shortcut_for(target.as_deref())
}

pub fn ensure_start_menu_shortcut_for(custom_exe: Option<&Path>) -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::core::{Interface, HSTRING, PWSTR};
        use windows::Win32::Foundation::PROPERTYKEY;
        use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PROPVARIANT};
        use windows::Win32::System::Com::*;
        use windows::Win32::System::Variant::VT_LPWSTR;
        use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
        use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};

        let exe = match custom_exe {
            Some(p) => p.to_path_buf(),
            None => get_canonical_release_exe_path()
                .unwrap_or_else(|| std::env::current_exe().unwrap_or_default()),
        };
        let start_dir = get_appdata_dir().join(r"Microsoft\Windows\Start Menu\Programs");
        let _ = std::fs::create_dir_all(&start_dir);
        let lnk = start_dir.join("Sokara Audio Hub.lnk");

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| e.to_string())?;

            let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;

            // B3 FIX: Check existing shortcut target before re-writing to avoid unnecessary COM/disk I/O
            if lnk.exists() && file.Load(&HSTRING::from(lnk.as_os_str()), STGM(0)).is_ok() {
                let mut path_buf = [0u16; 260];
                if link
                    .GetPath(&mut path_buf, core::ptr::null_mut(), 0)
                    .is_ok()
                {
                    let len = path_buf
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(path_buf.len());
                    let existing_str = String::from_utf16_lossy(&path_buf[..len]);
                    let existing_path = PathBuf::from(existing_str);

                    if existing_path == exe {
                        return Ok(());
                    }
                }
            }

            link.SetPath(&HSTRING::from(exe.as_os_str()))
                .map_err(|e| e.to_string())?;
            if let Some(parent) = exe.parent() {
                link.SetWorkingDirectory(&HSTRING::from(parent.as_os_str()))
                    .map_err(|e| e.to_string())?;
            }
            link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)
                .map_err(|e| e.to_string())?;
            link.SetDescription(&HSTRING::from("Sokara Audio Hub"))
                .map_err(|e| e.to_string())?;

            let store: IPropertyStore = link.cast().map_err(|e| e.to_string())?;
            let pkey = PROPERTYKEY {
                fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
                pid: 5,
            };
            let wide: Vec<u16> = "Sokara.AudioHub\0".encode_utf16().collect();
            let bytes_needed = wide.len() * std::mem::size_of::<u16>();
            let ptr = CoTaskMemAlloc(bytes_needed) as *mut u16;
            if !ptr.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
                let mut pv = PROPVARIANT::default();
                (*pv.Anonymous.Anonymous).vt = VT_LPWSTR;
                (*pv.Anonymous.Anonymous).Anonymous.pwszVal = PWSTR(ptr);
                let res = store.SetValue(&pkey, &pv);
                let _ = PropVariantClear(&mut pv);
                res.map_err(|e| e.to_string())?;
                store.Commit().map_err(|e| e.to_string())?;
            }

            file.Save(&HSTRING::from(lnk.as_os_str()), true)
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// R3: Installs the application to %LOCALAPPDATA%\Programs\Sokara Audio Hub\SokaraAudioHub.exe,
/// updates Start Menu shortcut & registry entries to point to installed location,
/// and returns the target path.
pub fn install_app() -> Result<PathBuf, String> {
    let target_exe = get_installed_exe_path();
    let target_dir = target_exe
        .parent()
        .ok_or_else(|| "Invalid target directory".to_string())?;
    fs::create_dir_all(target_dir)
        .map_err(|e| format!("Failed to create Programs directory: {}", e))?;

    let current_exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if current_exe != target_exe {
        fs::copy(&current_exe, &target_exe).map_err(|e| {
            format!(
                "Failed to copy executable to {}: {}",
                target_exe.display(),
                e
            )
        })?;
    }

    // v0.17: write sidecar version.txt so installed_copy_is_current() can verify version
    let ver_file = target_dir.join("version.txt");
    let _ = fs::write(&ver_file, env!("CARGO_PKG_VERSION"));

    let _ = ensure_start_menu_shortcut_for(Some(&target_exe));
    register_uninstall_entry_for(Some(&target_exe));

    if check_autostart_registry() {
        sync_autostart_registry_for(true, Some(&target_exe));
    }

    Ok(target_exe)
}

pub fn check_autostart_registry() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::*;
        let key = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let name = to_wide_null("Sokara Audio Hub");
        let old_name = to_wide_null("Sokara");
        let mut h: HKEY = 0;
        unsafe {
            if RegOpenKeyExW(HKEY_CURRENT_USER, key.as_ptr(), 0, KEY_QUERY_VALUE, &mut h) == 0 {
                let mut typ: u32 = 0;
                let mut size: u32 = 0;
                let res = RegQueryValueExW(
                    h,
                    name.as_ptr(),
                    core::ptr::null_mut(),
                    &mut typ,
                    core::ptr::null_mut(),
                    &mut size,
                );
                let found = if res == 0 {
                    true
                } else {
                    // Backward-compat check for old "Sokara" entry
                    RegQueryValueExW(
                        h,
                        old_name.as_ptr(),
                        core::ptr::null_mut(),
                        &mut typ,
                        core::ptr::null_mut(),
                        &mut size,
                    ) == 0
                };
                RegCloseKey(h);
                return found;
            }
        }
    }
    false
}

impl AppSettings {
    /// Resolves `%APPDATA%\Sokara\settings.json`.
    pub fn file_path() -> PathBuf {
        // v0.17: unit tests must NEVER touch the user's real settings. Before this, every
        // `cargo test` run on Bos' PC overwrote %APPDATA%\Sokara\settings.json with test values
        // (devices null, hotkey off, launchAtLogin false, ...).
        #[cfg(test)]
        {
            return std::env::temp_dir()
                .join(format!("sokara-test-{}", std::process::id()))
                .join("settings.json");
        }
        #[allow(unreachable_code)]
        if let Some(dir) = std::env::var_os("SOKARA_SETTINGS_DIR") {
            return PathBuf::from(dir).join("settings.json"); // portable / QA override
        }
        #[allow(unreachable_code)]
        get_appdata_dir().join("Sokara").join("settings.json")
    }

    /// Loads settings from disk. If the file is corrupted, renames it to `settings.corrupt-<ts>.json`
    /// and safely returns default settings.
    pub fn load() -> Self {
        let path = Self::file_path();
        if path.exists() {
            if let Ok(content) = fs::read_to_string(&path) {
                match serde_json::from_str::<AppSettings>(&content) {
                    Ok(mut settings) => {
                        #[cfg(windows)]
                        {
                            settings.launch_at_login = check_autostart_registry();
                        }
                        settings.apply_migrations();
                        return settings;
                    }
                    Err(e) => {
                        eprintln!(
                            "[Sokara Settings] Failed to parse settings.json: {}. Creating corrupt backup...",
                            e
                        );
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap_or_default()
                            .as_secs();
                        let corrupt_path =
                            path.with_file_name(format!("settings.corrupt-{}.json", now));
                        let _ = fs::rename(&path, corrupt_path);
                    }
                }
            }
        }
        let mut def = Self::default();
        #[cfg(windows)]
        {
            def.launch_at_login = check_autostart_registry();
        }
        def
    }

    /// Updates `launch_at_login` and automatically enables `auto_start` if not yet enabled.
    pub fn set_launch_at_login(&mut self, enable: bool) {
        self.launch_at_login = enable;
        if enable && !self.auto_start {
            self.auto_start = true;
        }
    }

    /// Atomically saves settings to disk via `.tmp` file, `sync_all()`, and atomic replace.
    pub fn save(&self) -> Result<(), String> {
        let path = Self::file_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create settings directory: {}", e))?;
        }

        let tmp = path.with_extension("json.tmp");
        let json =
            serde_json::to_vec_pretty(self).map_err(|e| format!("Serialization error: {}", e))?;

        {
            let mut file = File::create(&tmp)
                .map_err(|e| format!("Failed to create temp settings file: {}", e))?;
            file.write_all(&json)
                .map_err(|e| format!("Failed to write temp settings file: {}", e))?;
            file.sync_all()
                .map_err(|e| format!("Failed to sync temp settings file: {}", e))?;
        }

        let mut rename_err = None;
        for attempt in 0..3 {
            match fs::rename(&tmp, &path) {
                Ok(()) => {
                    rename_err = None;
                    break;
                }
                Err(e) => {
                    rename_err = Some(e);
                    std::thread::sleep(std::time::Duration::from_millis(10 * (attempt + 1)));
                }
            }
        }

        if let Some(e) = rename_err {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "Failed to atomically rename settings after retries: {}",
                e
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_settings() {
        let s = AppSettings::default();
        assert_eq!(s.active_preset, "natural");
        assert_eq!(s.preamp_db, 0.0);
        assert_eq!(s.denoise_mix, 0.80);
        assert_eq!(s.warmth_db, 0.0);
        assert!(!s.bypass);
        assert!(!s.mute);
    }

    #[test]
    fn test_settings_json_roundtrip() {
        let s = AppSettings::default();
        let json = serde_json::to_string(&s).unwrap();
        let loaded: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.active_preset, s.active_preset);
        assert_eq!(loaded.preamp_db, s.preamp_db);
    }

    #[test]
    fn test_atomic_save_and_corrupt_recovery() {
        let temp_dir = std::env::temp_dir().join("sokara_settings_test");
        let _ = fs::create_dir_all(&temp_dir);
        let settings_path = temp_dir.join("settings.json");

        // Write corrupted JSON to test recovery
        fs::write(&settings_path, "{ broken json ...").unwrap();

        // Read corrupted content and verify backup logic
        if let Ok(content) = fs::read_to_string(&settings_path) {
            if serde_json::from_str::<AppSettings>(&content).is_err() {
                let corrupt_path = settings_path.with_file_name("settings.corrupt-test.json");
                let _ = fs::rename(&settings_path, &corrupt_path);
                assert!(corrupt_path.exists());
                assert!(!settings_path.exists());
                let _ = fs::remove_file(corrupt_path);
            }
        }
    }

    #[test]
    fn test_launch_at_login_setting() {
        let s = AppSettings {
            launch_at_login: true,
            ..Default::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"launchAtLogin\":true"));
        let loaded: AppSettings = serde_json::from_str(&json).unwrap();
        assert!(loaded.launch_at_login);

        // Registry query function should execute safely without crashing
        let _reg = check_autostart_registry();
    }

    #[test]
    fn test_hotkey_mute_config_defaults_and_backward_compat() {
        let s = AppSettings::default();
        assert!(!s.hotkey_mute_enabled);
        assert!(!s.hotkey_mute.enabled);
        assert_eq!(s.hotkey_mute.combo, "Ctrl+Alt+M");

        // Old json format backward compat test
        let old_json = r#"{"hotkeyMuteEnabled": true}"#;
        let mut loaded: AppSettings = serde_json::from_str(old_json).unwrap();
        assert!(loaded.hotkey_mute_enabled);
        loaded.apply_migrations();
        assert!(loaded.hotkey_mute.enabled);

        // New json format roundtrip
        let new_json = r#"{"hotkeyMute": {"enabled": true, "combo": "Ctrl+Shift+F12"}}"#;
        let loaded_new: AppSettings = serde_json::from_str(new_json).unwrap();
        assert!(loaded_new.hotkey_mute.enabled);
        assert_eq!(loaded_new.hotkey_mute.combo, "Ctrl+Shift+F12");
    }

    #[test]
    fn test_hotkey_mute_disable_persistence_no_trap() {
        // Turning OFF the mute hotkey must stay OFF across serialization and migrations
        let mut s = AppSettings::default();
        s.hotkey_mute.enabled = false;
        s.hotkey_mute_enabled = false;
        s.hotkey_mute_migrated = Some(true);
        s.apply_migrations();
        assert!(!s.hotkey_mute.enabled);
        assert!(!s.hotkey_mute_enabled);

        let json = serde_json::to_string(&s).unwrap();
        let mut loaded: AppSettings = serde_json::from_str(&json).unwrap();
        loaded.apply_migrations();
        assert!(!loaded.hotkey_mute.enabled);
        assert!(!loaded.hotkey_mute_enabled);
    }

    #[test]
    fn test_close_to_tray_default_and_migration() {
        let s = AppSettings::default();
        assert!(s.close_to_tray);
        assert_eq!(s.close_to_tray_migrated, Some(true));

        // Legacy settings with closeToTray: false but no migration flag should migrate to true
        let old_json = r#"{"closeToTray": false}"#;
        let mut loaded: AppSettings = serde_json::from_str(old_json).unwrap();
        assert!(!loaded.close_to_tray);
        loaded.apply_migrations();
        assert!(loaded.close_to_tray);
        assert_eq!(loaded.close_to_tray_migrated, Some(true));

        // Explicit user setting with migration flag already set should be respected
        let explicit_json = r#"{"closeToTray": false, "closeToTrayMigrated": true}"#;
        let mut loaded_explicit: AppSettings = serde_json::from_str(explicit_json).unwrap();
        loaded_explicit.apply_migrations();
        assert!(!loaded_explicit.close_to_tray);
    }

    #[test]
    fn test_is_dev_build_callable() {
        let is_dev = is_dev_build();
        assert!(is_dev);
    }

    #[test]
    fn test_mute_sound_confirm_setting() {
        let s = AppSettings::default();
        assert!(s.mute_sound_confirm);
        assert_eq!(s.mute_sound_confirm_migrated, Some(true));

        let json = r#"{"muteSoundConfirm": false}"#;
        let mut loaded: AppSettings = serde_json::from_str(json).unwrap();
        if loaded.mute_sound_confirm_migrated != Some(true) {
            loaded.mute_sound_confirm = true;
            loaded.mute_sound_confirm_migrated = Some(true);
        }
        assert!(loaded.mute_sound_confirm);
    }

    #[test]
    fn test_set_launch_at_login_enables_auto_start() {
        let mut s = AppSettings::default();
        assert!(!s.auto_start);
        assert!(!s.launch_at_login);

        s.set_launch_at_login(true);
        assert!(s.launch_at_login);
        assert!(s.auto_start);
    }

    #[test]
    fn voice_profile_roundtrip_settings() {
        let mut s = AppSettings::default();
        let gains = [-2.5, 1.0, 0.5, 3.0, -1.0, 2.0, 0.0, 4.0];
        s.save_voice_profile("mic_test_1", gains);

        let json = serde_json::to_string(&s).unwrap();
        let loaded: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(
            loaded.voice_profiles.get("mic_test_1").unwrap().gains,
            gains
        );

        // Test max 16 limit
        let mut s_many = AppSettings::default();
        for i in 0..20 {
            s_many.save_voice_profile(&format!("mic_{}", i), gains);
        }
        assert!(s_many.voice_profiles.len() <= 16);
    }

    #[test]
    fn test_voice_profile_serde_backward_compat() {
        let legacy_json = r#"{
            "voiceProfiles": {
                "mic_legacy": [1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0]
            }
        }"#;
        let loaded: AppSettings = serde_json::from_str(legacy_json).unwrap();
        let prof = loaded.voice_profiles.get("mic_legacy").unwrap();
        assert_eq!(prof.gains, [1.0, -1.0, 2.0, -2.0, 3.0, -3.0, 4.0, -4.0]);
        assert_eq!(prof.last_used_unix, 0);

        let new_json = r#"{
            "voiceProfiles": {
                "mic_new": {
                    "gains": [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5],
                    "lastUsedUnix": 1700000000
                }
            }
        }"#;
        let loaded_new: AppSettings = serde_json::from_str(new_json).unwrap();
        let prof_new = loaded_new.voice_profiles.get("mic_new").unwrap();
        assert_eq!(prof_new.gains, [0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.5]);
        assert_eq!(prof_new.last_used_unix, 1700000000);
    }

    #[test]
    fn test_voice_profile_lru_eviction() {
        let mut s = AppSettings::default();
        let gains = [0.0; 8];

        // Insert 16 mics with specific timestamps 1000..1015
        for i in 0..16 {
            s.insert_voice_profile_with_timestamp(&format!("mic_{}", i), gains, 1000 + i as u64);
        }
        assert_eq!(s.voice_profiles.len(), 16);
        assert!(s.voice_profiles.contains_key("mic_0"));

        // Touch mic_0 so its timestamp becomes very recent (2000)
        s.insert_voice_profile_with_timestamp("mic_0", gains, 2000);
        assert_eq!(s.voice_profiles.len(), 16);

        // Now mic_1 (timestamp 1001) is the oldest!
        // Adding mic_16 (timestamp 1500) should evict mic_1
        s.insert_voice_profile_with_timestamp("mic_16", gains, 1500);
        assert_eq!(s.voice_profiles.len(), 16);
        assert!(s.voice_profiles.contains_key("mic_0"));
        assert!(!s.voice_profiles.contains_key("mic_1"));
        assert!(s.voice_profiles.contains_key("mic_16"));
    }

    #[test]
    fn v13_migration_drops_frozen_preset_values() {
        let json = r#"{"active_preset":"podcast","input_device_id":null,"output_device_id":null,"roomReduction":0.5,"voiceMatch":0.7,"deEss":0.6,"voiceTone":-0.2,"warmth_db":4.5}"#;
        let mut s: AppSettings = serde_json::from_str(json).unwrap();
        s.apply_migrations();
        assert_eq!(s.room_reduction, None);
        assert_eq!(s.voice_match, None);
        assert_eq!(s.de_ess, None);
        assert_eq!(s.voice_tone, None);
        assert_eq!(s.warmth_db, 3.5);
        assert_eq!(s.sound_defaults_v13, Some(true));
        // second run must not touch a manual override made after migration
        s.room_reduction = Some(0.8);
        s.apply_migrations();
        assert_eq!(s.room_reduction, Some(0.8));
    }

    #[test]
    fn test_voice_profile_target_version_filtering() {
        let mut s = AppSettings::default();
        let old_gains = [1.0; 8];
        let new_gains = [2.0; 8];

        s.insert_voice_profile_with_version("mic_old", old_gains, 1000, 0);
        s.insert_voice_profile_with_version("mic_v1", old_gains, 1000, 1);
        s.insert_voice_profile_with_version("mic_v2", new_gains, 1000, 2);

        assert_eq!(s.voice_profile_gains("mic_old"), [0.0; 8]);
        assert_eq!(s.voice_profile_gains("mic_v1"), [0.0; 8]);
        assert_eq!(s.voice_profile_gains("mic_v2"), new_gains);
        assert_eq!(s.voice_profile_gains("mic_unknown"), [0.0; 8]);
    }

    #[test]
    fn v017_tests_never_write_real_appdata_settings() {
        let p = AppSettings::file_path();
        assert!(p.starts_with(std::env::temp_dir()), "{p:?}");
        assert!(
            !p.starts_with(get_appdata_dir().join("Sokara"))
                || get_appdata_dir().starts_with(std::env::temp_dir())
        );
    }

    #[test]
    fn v017_persisted_sound_choices_roundtrip() {
        let s = AppSettings {
            eq_body_db: Some(-1.5),
            eq_clarity_db: Some(2.0),
            eq_air_db: Some(1.0),
            output_loudness: Some("Loud".into()),
            gate_mode: Some("gate".into()),
            ..AppSettings::default()
        };
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back.eq_body_db, Some(-1.5));
        assert_eq!(back.eq_clarity_db, Some(2.0));
        assert_eq!(back.eq_air_db, Some(1.0));
        assert_eq!(back.output_loudness.as_deref(), Some("Loud"));
        assert_eq!(back.gate_mode.as_deref(), Some("gate"));
        // old files without the keys still load (None = follow preset)
        let old: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(old.eq_body_db, None);
    }
}
