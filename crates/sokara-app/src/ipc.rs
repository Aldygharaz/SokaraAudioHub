//! Shared IPC data structures and JSON serializable types for Sokara Audio Hub.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sokara_audio::AudioDeviceInfo;
use sokara_core::PresetConfig;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfoJson {
    pub id: String,
    pub name: String,
    #[serde(rename = "isDefault")]
    pub is_default: bool,
    #[serde(rename = "isVirtualCable")]
    pub is_virtual_cable: bool,
    pub channels: u16,
    #[serde(rename = "sampleRate")]
    pub sample_rate: u32,
}

impl From<AudioDeviceInfo> for AudioDeviceInfoJson {
    fn from(d: AudioDeviceInfo) -> Self {
        Self {
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            is_virtual_cable: d.is_virtual_cable,
            channels: d.channels,
            sample_rate: d.sample_rate,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresetConfigJson {
    pub id: String,
    pub name: String,
    pub description: String,
    #[serde(rename = "preampDb")]
    pub preamp_db: f32,
    #[serde(rename = "denoiseMix")]
    pub denoise_mix: f32,
    #[serde(rename = "gateMode")]
    pub gate_mode: String,
    #[serde(rename = "eqGainsDb")]
    pub eq_gains_db: [f32; 4],
    #[serde(rename = "compThresholdDb")]
    pub comp_threshold_db: f32,
    #[serde(rename = "compRatio")]
    pub comp_ratio: f32,
    #[serde(rename = "compMakeupDb")]
    pub comp_makeup_db: f32,
    #[serde(rename = "limiterCeilDb")]
    pub limiter_ceil_db: f32,
    #[serde(rename = "roomReduction", skip_serializing_if = "Option::is_none")]
    pub room_reduction: Option<f32>,
    #[serde(rename = "voiceMatch", skip_serializing_if = "Option::is_none")]
    pub voice_match: Option<f32>,
    #[serde(rename = "deEss", skip_serializing_if = "Option::is_none")]
    pub de_ess: Option<f32>,
    #[serde(rename = "voiceTone", skip_serializing_if = "Option::is_none")]
    pub voice_tone: Option<f32>,
    #[serde(rename = "targetLufs", skip_serializing_if = "Option::is_none")]
    pub target_lufs: Option<f32>,
}

impl From<PresetConfig> for PresetConfigJson {
    fn from(cfg: PresetConfig) -> Self {
        Self {
            id: cfg.id.as_str().to_string(),
            name: cfg.name.to_string(),
            description: cfg.description.to_string(),
            preamp_db: cfg.preamp_db,
            denoise_mix: cfg.denoise_mix,
            gate_mode: format!("{:?}", cfg.gate_mode),
            eq_gains_db: cfg.eq_gains_db,
            comp_threshold_db: cfg.comp.as_ref().map(|c| c.thr_db).unwrap_or(0.0),
            comp_ratio: cfg.comp.as_ref().map(|c| c.ratio).unwrap_or(1.0),
            comp_makeup_db: cfg.comp.as_ref().map(|c| c.makeup_db).unwrap_or(0.0),
            limiter_ceil_db: cfg.limiter_ceil_db,
            room_reduction: Some(cfg.room_reduction),
            voice_match: Some(cfg.voice_match),
            de_ess: Some(cfg.de_ess),
            voice_tone: Some(cfg.voice_tilt),
            target_lufs: Some(cfg.target_lufs),
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct IpcRequest {
    pub id: String,
    pub cmd: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcError>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcError {
    pub code: String,
    pub message: String,
}

#[allow(dead_code)]
pub fn is_valid_req_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}
