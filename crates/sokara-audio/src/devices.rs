//! Audio hardware device enumeration, default detection, VB-Cable recognition,
//! and feedback prevention.

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{Device, Host};
use std::collections::HashMap;

/// Describes an audio endpoint device (input or output).
#[derive(Debug, Clone, PartialEq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub is_virtual_cable: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

/// Structured error for invalid device pairing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DevicePairError {
    SameDevice,
    FeedbackLoopCable,
    MissingDevice,
}

impl std::fmt::Display for DevicePairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SameDevice => write!(
                f,
                "Input and output cannot be the same device."
            ),
            Self::FeedbackLoopCable => write!(
                f,
                "Feedback loop detected: CABLE Output cannot be used as microphone while sending to CABLE Input."
            ),
            Self::MissingDevice => write!(f, "Selected audio device was not found on the system."),
        }
    }
}

impl std::error::Error for DevicePairError {}

/// cpal 0.15 caches its WASAPI device enumerator in a process-wide static, but initialises COM
/// per thread. Once every COM thread has exited, the next enumeration can crash with an access
/// violation, so hold one MTA reference for the lifetime of the process.
#[cfg(windows)]
fn keep_com_alive() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| unsafe {
        let mut cookie = std::mem::zeroed();
        // never released on purpose
        windows_sys::Win32::System::Com::CoIncrementMTAUsage(&mut cookie);
    });
}

/// Device manager using WASAPI (or standard CPAL host).
pub struct DeviceManager {
    host: Host,
}

impl DeviceManager {
    pub fn new() -> Self {
        #[cfg(windows)]
        keep_com_alive();
        Self {
            host: cpal::default_host(),
        }
    }

    /// Enumerates all active input (capture) devices with guaranteed unique IDs.
    pub fn list_input_devices(&self) -> Vec<AudioDeviceInfo> {
        let default_name = self.host.default_input_device().and_then(|d| d.name().ok());
        let mut list = Vec::new();
        let mut name_counts: HashMap<String, usize> = HashMap::new();

        if let Ok(devices) = self.host.input_devices() {
            for d in devices {
                if let Ok(name) = d.name() {
                    let is_default = default_name.as_deref() == Some(&name);
                    let is_virtual_cable = is_cable_name(&name);
                    let (channels, sample_rate) = query_device_config(&d, true);

                    let count = name_counts.entry(name.clone()).or_insert(0);
                    *count += 1;
                    let id = if *count > 1 {
                        format!("{} #{}", name, count)
                    } else {
                        name.clone()
                    };

                    list.push(AudioDeviceInfo {
                        id,
                        name,
                        is_default,
                        is_virtual_cable,
                        channels,
                        sample_rate,
                    });
                }
            }
        }

        list
    }

    /// Enumerates all active output (playback / virtual mic) devices with guaranteed unique IDs.
    pub fn list_output_devices(&self) -> Vec<AudioDeviceInfo> {
        let default_name = self
            .host
            .default_output_device()
            .and_then(|d| d.name().ok());
        let mut list = Vec::new();
        let mut name_counts: HashMap<String, usize> = HashMap::new();

        if let Ok(devices) = self.host.output_devices() {
            for d in devices {
                if let Ok(name) = d.name() {
                    let is_default = default_name.as_deref() == Some(&name);
                    let is_virtual_cable = is_cable_name(&name);
                    let (channels, sample_rate) = query_device_config(&d, false);

                    let count = name_counts.entry(name.clone()).or_insert(0);
                    *count += 1;
                    let id = if *count > 1 {
                        format!("{} #{}", name, count)
                    } else {
                        name.clone()
                    };

                    list.push(AudioDeviceInfo {
                        id,
                        name,
                        is_default,
                        is_virtual_cable,
                        channels,
                        sample_rate,
                    });
                }
            }
        }

        list
    }

    /// Checks if VB-Cable input ("CABLE Input") is installed on this system.
    pub fn is_vbcable_installed(&self) -> bool {
        self.list_output_devices()
            .iter()
            .any(|d| d.is_virtual_cable || d.name.to_lowercase().contains("cable input"))
    }

    /// Finds a device by ID or base name.
    pub fn find_input_device(&self, id: &str) -> Option<Device> {
        let clean_name = id.split(" #").next().unwrap_or(id);
        self.host
            .input_devices()
            .ok()?
            .find(|d| d.name().ok().as_deref() == Some(clean_name))
    }

    pub fn find_output_device(&self, id: &str) -> Option<Device> {
        let clean_name = id.split(" #").next().unwrap_or(id);
        self.host
            .output_devices()
            .ok()?
            .find(|d| d.name().ok().as_deref() == Some(clean_name))
    }

    pub fn default_output_device(&self) -> Option<Device> {
        self.host.default_output_device()
    }

    /// Validates that input and output do not create acoustic or virtual feedback loops.
    pub fn validate_pair(&self, in_id: &str, out_id: &str) -> Result<(), DevicePairError> {
        let in_clean = in_id.trim();
        let out_clean = out_id.trim();

        if in_clean.eq_ignore_ascii_case(out_clean) {
            return Err(DevicePairError::SameDevice);
        }

        let in_lower = in_clean.to_lowercase();
        let out_lower = out_clean.to_lowercase();

        // Detect Virtual Cable loopback: Inputting from CABLE Output while outputting to CABLE Input
        let in_is_cable_out = in_lower.contains("cable output")
            || (in_lower.contains("cable") && in_lower.contains("output"));
        let out_is_cable_in = out_lower.contains("cable input")
            || (out_lower.contains("cable") && out_lower.contains("input"));

        if in_is_cable_out && out_is_cable_in {
            return Err(DevicePairError::FeedbackLoopCable);
        }

        Ok(())
    }
}

impl Default for DeviceManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Classification of virtual audio devices (Task A-T9 / BUG-N21).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VirtualDeviceKind {
    VbCable,
    Voicemeeter,
    Other,
    None,
}

impl VirtualDeviceKind {
    pub fn as_str(&self) -> Option<&'static str> {
        match self {
            Self::VbCable => Some("vbcable"),
            Self::Voicemeeter => Some("voicemeeter"),
            Self::Other => Some("other"),
            Self::None => None,
        }
    }
}

/// Detects the specific kind of virtual device based on driver and hardware signatures.
pub fn detect_virtual_kind(name: &str) -> VirtualDeviceKind {
    let lower = name.to_lowercase();

    // Explicit exclusions for gaming and display virtual audio devices
    if lower.contains("nvidia")
        || lower.contains("steam")
        || lower.contains("oculus")
        || lower.contains("virtual desktop")
    {
        return VirtualDeviceKind::Other;
    }

    if lower.contains("cable input")
        || lower.contains("cable output")
        || (lower.contains("cable") && lower.contains("vb-audio"))
    {
        VirtualDeviceKind::VbCable
    } else if lower.contains("voicemeeter") {
        VirtualDeviceKind::Voicemeeter
    } else if lower.contains("virtual") {
        VirtualDeviceKind::Other
    } else {
        VirtualDeviceKind::None
    }
}

/// Checks if a device name strictly indicates a VB-Cable or Voicemeeter interface (N21 strict check).
pub fn is_cable_name(name: &str) -> bool {
    matches!(
        detect_virtual_kind(name),
        VirtualDeviceKind::VbCable | VirtualDeviceKind::Voicemeeter
    )
}

fn query_device_config(device: &Device, is_input: bool) -> (u16, u32) {
    let supported = if is_input {
        device.default_input_config()
    } else {
        device.default_output_config()
    };

    match supported {
        Ok(c) => (c.channels(), c.sample_rate().0),
        Err(_) => (1, 48000), // Standard safe fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_cable_name() {
        assert!(is_cable_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_cable_name("VoiceMeeter Aux Input"));
        assert!(!is_cable_name("Microphone (Realtek Audio)"));
    }

    #[test]
    fn test_strict_vbcable_detection() {
        // True VB-Cable and Voicemeeter devices
        assert_eq!(
            detect_virtual_kind("CABLE Input (VB-Audio Virtual Cable)"),
            VirtualDeviceKind::VbCable
        );
        assert_eq!(
            detect_virtual_kind("CABLE Output (VB-Audio Point)"),
            VirtualDeviceKind::VbCable
        );
        assert_eq!(
            detect_virtual_kind("VB-Audio Cable"),
            VirtualDeviceKind::VbCable
        );
        assert_eq!(
            detect_virtual_kind("VoiceMeeter Aux Input (VB-Audio VoiceMeeter)"),
            VirtualDeviceKind::Voicemeeter
        );
        assert_eq!(
            detect_virtual_kind("VoiceMeeter Output"),
            VirtualDeviceKind::Voicemeeter
        );

        // Non-cable virtual devices that MUST NOT be detected as VB-Cable (Fix N21)
        assert_eq!(
            detect_virtual_kind("NVIDIA Virtual Audio Device (Wave Extensible) (WDM)"),
            VirtualDeviceKind::Other
        );
        assert!(!is_cable_name(
            "NVIDIA Virtual Audio Device (Wave Extensible) (WDM)"
        ));

        assert_eq!(
            detect_virtual_kind("Steam Streaming Speakers"),
            VirtualDeviceKind::Other
        );
        assert!(!is_cable_name("Steam Streaming Speakers"));

        assert_eq!(
            detect_virtual_kind("Steam Streaming Microphone"),
            VirtualDeviceKind::Other
        );
        assert!(!is_cable_name("Steam Streaming Microphone"));

        assert_eq!(
            detect_virtual_kind("Virtual Desktop Audio"),
            VirtualDeviceKind::Other
        );
        assert!(!is_cable_name("Virtual Desktop Audio"));

        // Physical devices
        assert_eq!(
            detect_virtual_kind("Microphone (Realtek High Definition Audio)"),
            VirtualDeviceKind::None
        );
        assert_eq!(
            detect_virtual_kind("Speakers (Realtek(R) Audio)"),
            VirtualDeviceKind::None
        );
        assert_eq!(
            detect_virtual_kind("Headset (Jabra Evolve 65)"),
            VirtualDeviceKind::None
        );
    }

    #[test]
    fn test_feedback_pair_validation() {
        let mgr = DeviceManager::new();
        assert_eq!(
            mgr.validate_pair("Microphone (USB Audio)", "Microphone (USB Audio)"),
            Err(DevicePairError::SameDevice)
        );
        assert_eq!(
            mgr.validate_pair(
                "CABLE Output (VB-Audio Virtual Cable)",
                "CABLE Input (VB-Audio Virtual Cable)"
            ),
            Err(DevicePairError::FeedbackLoopCable)
        );
        assert!(mgr
            .validate_pair("Microphone (Realtek)", "CABLE Input")
            .is_ok());
    }

    #[test]
    fn test_device_enumeration_runs() {
        let mgr = DeviceManager::new();
        let inputs = mgr.list_input_devices();
        let outputs = mgr.list_output_devices();
        println!("Found {} inputs, {} outputs", inputs.len(), outputs.len());
    }
}
