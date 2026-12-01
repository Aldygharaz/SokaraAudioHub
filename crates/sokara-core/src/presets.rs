//! Standard Voice Profiles (Presets v2) for Sokara Audio Hub.
//!
//! Includes 7 golden reference presets:
//! 1. `natural`: Natural speech, mild denoise (80% wet, max 15 dB depth), expander (-10 dB), flat EQ, 90 Hz HPF.
//! 2. `clear`: Profile for deep/heavy voices (Bos profile), 90 Hz HPF, 95% denoise (max 24 dB), expander (-15 dB), EQ [-2, -1, +2.5, +2], -24 dB/3:1 comp.
//! 3. `hangat`: Warm radio-style vocal, 70 Hz HPF, 95% denoise (max 24 dB), expander (-15 dB), EQ [+3.5, +1.5, -1, -1.5], mild compressor.
//! 4. `streaming`: Clear speech cutting through game audio, 80 Hz HPF, 95% denoise, +3 dB clarity, +2 dB air.
//! 5. `podcast`: Broadcast-grade closeness, 70 Hz HPF, 90% denoise, EQ [+4.5, +1.5, 0, 0], 4:1 compression.
//! 6. `meeting`: High intelligibility for calls, 90 Hz HPF, 100% denoise (max 30 dB), expander (-20 dB), typing sound cut.
//! 7. `berisik`: Extreme noise removal, 100 Hz HPF, 100% denoise (max 40 dB), expander (-25 dB), +3 dB clarity.

use crate::gate::GateMode;
use crate::leveler::OutputLoudness;
use crate::params::DspParamsSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PresetId {
    Natural,
    Clear,
    Hangat,
    Streaming,
    Podcast,
    Meeting,
    Berisik,
    Bypass,
}

impl PresetId {
    pub const ALL: [PresetId; 7] = [
        PresetId::Natural,
        PresetId::Clear,
        PresetId::Hangat,
        PresetId::Streaming,
        PresetId::Podcast,
        PresetId::Meeting,
        PresetId::Berisik,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            PresetId::Natural => "natural",
            PresetId::Clear => "clear",
            PresetId::Hangat => "hangat",
            PresetId::Streaming => "streaming",
            PresetId::Podcast => "podcast",
            PresetId::Meeting => "meeting",
            PresetId::Berisik => "berisik",
            PresetId::Bypass => "bypass",
        }
    }
}

impl std::str::FromStr for PresetId {
    type Err = ();

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        match name.to_lowercase().as_str() {
            "natural" => Ok(PresetId::Natural),
            "clear" => Ok(PresetId::Clear),
            "hangat" | "warm" => Ok(PresetId::Hangat),
            "streaming" => Ok(PresetId::Streaming),
            "podcast" => Ok(PresetId::Podcast),
            "meeting" => Ok(PresetId::Meeting),
            "berisik" | "noisy_room" | "noisy room" => Ok(PresetId::Berisik),
            "bypass" => Ok(PresetId::Bypass),
            _ => Err(()),
        }
    }
}

/// Dynamic compressor parameters for presets.
#[derive(Debug, Clone, PartialEq)]
pub struct CompConfig {
    pub thr_db: f32,
    pub ratio: f32,
    pub attack_ms: f32,
    pub release_ms: f32,
    pub makeup_db: f32,
}

impl CompConfig {
    pub const fn new(thr_db: f32, ratio: f32, makeup_db: f32) -> Self {
        Self {
            thr_db,
            ratio,
            attack_ms: 10.0,
            release_ms: 80.0,
            makeup_db,
        }
    }
}

/// Static configuration describing a voice preset profile.
#[derive(Debug, Clone, PartialEq)]
pub struct PresetConfig {
    pub id: PresetId,
    pub name: &'static str,
    pub description: &'static str,
    pub hpf_cutoff_hz: f32,
    pub preamp_db: f32,
    pub denoise_mix: f32,
    pub max_reduction_db: f32,
    pub gate_mode: GateMode,
    pub expander_range_db: f32,
    pub eq_gains_db: [f32; 4], // [Warmth@150Hz, Body@300Hz, Clarity@3200Hz, Air@10000Hz]
    pub comp: Option<CompConfig>,
    pub limiter_ceil_db: f32,
    pub room_reduction: f32,
    pub voice_match: f32,
    pub de_ess: f32,
    pub voice_tilt: f32,
    pub target_lufs: f32,
}

impl PresetConfig {
    /// Returns the preset configuration for the specified `PresetId`.
    pub fn get(id: PresetId) -> Self {
        match id {
            PresetId::Bypass => Self {
                id: PresetId::Bypass,
                name: "Bypass",
                description: "DSP processing disabled, pure passthrough",
                hpf_cutoff_hz: 20.0,
                preamp_db: 0.0,
                denoise_mix: 0.0,
                max_reduction_db: 0.0,
                gate_mode: GateMode::Off,
                expander_range_db: 0.0,
                eq_gains_db: [0.0, 0.0, 0.0, 0.0],
                comp: None,
                limiter_ceil_db: -1.0,
                room_reduction: 0.0,
                voice_match: 0.0,
                de_ess: 0.0,
                voice_tilt: 0.0,
                target_lufs: -18.0,
            },
            PresetId::Natural => Self {
                id: PresetId::Natural,
                name: "Natural",
                description: "Clean and true to your voice",
                hpf_cutoff_hz: 90.0,
                preamp_db: 0.0,
                denoise_mix: 0.80,
                max_reduction_db: 18.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -10.0,
                eq_gains_db: [0.0, 0.0, 0.0, 0.0],
                comp: Some(CompConfig::new(-22.0, 2.0, 0.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.3,
                voice_match: 0.5,
                de_ess: 0.35,
                voice_tilt: -0.1,
                target_lufs: -18.0,
            },
            PresetId::Clear => Self {
                id: PresetId::Clear,
                name: "Clear",
                description: "For deep voices: less boom, more clarity",
                hpf_cutoff_hz: 90.0,
                preamp_db: 0.0,
                denoise_mix: 0.95,
                max_reduction_db: 24.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -15.0,
                eq_gains_db: [-0.5, -1.0, 1.5, 1.0],
                comp: Some(CompConfig::new(-24.0, 3.0, 6.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.3,
                voice_match: 0.5,
                de_ess: 0.4,
                voice_tilt: 0.0,
                target_lufs: -18.0,
            },
            PresetId::Hangat => Self {
                id: PresetId::Hangat,
                name: "Warm",
                description: "Rich, radio-style warmth",
                hpf_cutoff_hz: 70.0,
                preamp_db: 0.0,
                denoise_mix: 0.95,
                max_reduction_db: 24.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -15.0,
                eq_gains_db: [2.5, -1.0, 0.5, 0.0],
                comp: Some(CompConfig::new(-24.0, 3.0, 6.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.3,
                voice_match: 0.5,
                de_ess: 0.35,
                voice_tilt: -0.4,
                target_lufs: -18.0,
            },
            PresetId::Streaming => Self {
                id: PresetId::Streaming,
                name: "Streaming",
                description: "Cuts through game audio",
                hpf_cutoff_hz: 80.0,
                preamp_db: 0.0,
                denoise_mix: 0.95,
                max_reduction_db: 24.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -15.0,
                eq_gains_db: [1.5, -1.0, 1.5, 1.5],
                comp: Some(CompConfig::new(-24.0, 3.0, 6.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.3,
                voice_match: 0.5,
                de_ess: 0.4,
                voice_tilt: 0.0,
                target_lufs: -16.0,
            },
            PresetId::Podcast => Self {
                id: PresetId::Podcast,
                name: "Podcast",
                description: "Full, close and polished",
                hpf_cutoff_hz: 70.0,
                preamp_db: 0.0,
                denoise_mix: 0.90,
                max_reduction_db: 20.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -12.0,
                eq_gains_db: [3.5, 0.5, 0.5, 0.5],
                comp: Some(CompConfig::new(-26.0, 4.0, 8.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.3,
                voice_match: 0.5,
                de_ess: 0.4,
                voice_tilt: 0.0,
                target_lufs: -16.0,
            },
            PresetId::Meeting => Self {
                id: PresetId::Meeting,
                name: "Meeting",
                description: "Clear speech, typing removed",
                hpf_cutoff_hz: 90.0,
                preamp_db: 0.0,
                denoise_mix: 1.00,
                max_reduction_db: 30.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -20.0,
                eq_gains_db: [-1.0, -1.5, 2.0, 0.0],
                comp: Some(CompConfig::new(-22.0, 2.0, 4.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.45,
                voice_match: 0.4,
                de_ess: 0.35,
                voice_tilt: 0.0,
                target_lufs: -18.0,
            },
            PresetId::Berisik => Self {
                id: PresetId::Berisik,
                name: "Noisy Room",
                description: "Maximum noise removal",
                hpf_cutoff_hz: 100.0,
                preamp_db: 0.0,
                denoise_mix: 1.00,
                max_reduction_db: 40.0,
                gate_mode: GateMode::Expander,
                expander_range_db: -25.0,
                eq_gains_db: [-0.5, -1.5, 2.5, 0.5],
                comp: Some(CompConfig::new(-24.0, 3.0, 6.0)),
                limiter_ceil_db: -1.0,
                room_reduction: 0.45,
                voice_match: 0.5,
                de_ess: 0.4,
                voice_tilt: 0.0,
                target_lufs: -18.0,
            },
        }
    }

    /// Looks up a preset by lowercase string name.
    pub fn by_name(name: &str) -> Option<Self> {
        name.parse::<PresetId>().ok().map(Self::get)
    }

    /// Converts this preset into a `DspParamsSnapshot`.
    pub fn to_snapshot(&self) -> DspParamsSnapshot {
        let (
            comp_enabled,
            comp_thr_db,
            comp_ratio,
            comp_attack_ms,
            comp_release_ms,
            comp_makeup_db,
        ) = if let Some(c) = &self.comp {
            (
                true,
                c.thr_db,
                c.ratio,
                c.attack_ms,
                c.release_ms,
                c.makeup_db,
            )
        } else {
            (false, -24.0, 3.0, 10.0, 80.0, 0.0)
        };

        DspParamsSnapshot {
            preamp_db: self.preamp_db,
            denoise_mix: self.denoise_mix,
            max_reduction_db: self.max_reduction_db,
            gate_mode: self.gate_mode,
            expander_range_db: self.expander_range_db,
            hpf_cutoff_hz: self.hpf_cutoff_hz,
            eq_gains_db: self.eq_gains_db,
            comp_enabled,
            comp_thr_db,
            comp_ratio,
            comp_attack_ms,
            comp_release_ms,
            comp_makeup_db,
            output_loudness: OutputLoudness::Standard,
            hum_mode: crate::dehum::HumMode::Auto,
            limiter_ceil_db: self.limiter_ceil_db,
            room_reduction: self.room_reduction,
            voice_match: self.voice_match,
            de_ess: self.de_ess,
            voice_tilt: self.voice_tilt,
            bypass: self.id == PresetId::Bypass,
            mute: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_7_presets_exist_and_unique() {
        assert_eq!(PresetId::ALL.len(), 7);
        for id in PresetId::ALL {
            let config = PresetConfig::get(id);
            assert_eq!(config.id, id);
            assert!(!config.name.is_empty());
            assert!((0.0..=1.0).contains(&config.denoise_mix));
            assert_eq!(id.as_str().parse::<PresetId>(), Ok(id));
        }
    }

    #[test]
    fn test_preset_conversion_to_snapshot() {
        let podcast = PresetConfig::get(PresetId::Podcast);
        let snap = podcast.to_snapshot();

        assert_eq!(snap.denoise_mix, 0.90);
        assert_eq!(snap.max_reduction_db, 20.0);
        assert_eq!(snap.gate_mode, GateMode::Expander);
        assert_eq!(snap.expander_range_db, -12.0);
        assert_eq!(snap.hpf_cutoff_hz, 70.0);
        assert_eq!(snap.eq_gains_db, [3.5, 0.5, 0.5, 0.5]);
        assert_eq!(snap.room_reduction, 0.3);
        assert_eq!(snap.voice_match, 0.5);
        assert_eq!(snap.de_ess, 0.4);
        assert_eq!(snap.voice_tilt, 0.0);
        assert!(snap.comp_enabled);
        assert_eq!(snap.comp_thr_db, -26.0);

        let clear = PresetConfig::get(PresetId::Clear);
        let clear_snap = clear.to_snapshot();
        assert_eq!(clear_snap.denoise_mix, 0.95);
        assert_eq!(clear_snap.max_reduction_db, 24.0);
        assert_eq!(clear_snap.gate_mode, GateMode::Expander);
        assert_eq!(clear_snap.expander_range_db, -15.0);
        assert_eq!(clear_snap.hpf_cutoff_hz, 90.0);
        assert_eq!(clear_snap.eq_gains_db, [-0.5, -1.0, 1.5, 1.0]);
        assert_eq!(clear_snap.room_reduction, 0.3);
        assert_eq!(clear_snap.voice_match, 0.5);
        assert_eq!(clear_snap.de_ess, 0.4);
        assert_eq!(clear_snap.voice_tilt, 0.0);
        assert!(clear_snap.comp_enabled);
        assert_eq!(clear_snap.comp_thr_db, -24.0);
        assert_eq!(clear_snap.comp_ratio, 3.0);
    }
}
