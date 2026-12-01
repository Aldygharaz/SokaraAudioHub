//! Thread-Safe DSP Parameters with Atomic Primitives.
//!
//! Provides lock-free parameter sharing between UI/IPC thread and the real-time audio thread.

use crate::dehum::HumMode;
use crate::gate::GateMode;
use crate::leveler::OutputLoudness;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering};

/// Lock-free 32-bit floating point atomic wrapper around `AtomicU32`.
#[derive(Debug)]
pub struct AtomicF32(AtomicU32);

impl AtomicF32 {
    /// Creates a new `AtomicF32` with initial value.
    pub const fn new(val: f32) -> Self {
        Self(AtomicU32::new(val.to_bits()))
    }

    /// Loads the current value with specified memory ordering.
    #[inline(always)]
    pub fn load(&self, order: Ordering) -> f32 {
        f32::from_bits(self.0.load(order))
    }

    /// Stores a new value with specified memory ordering.
    #[inline(always)]
    pub fn store(&self, val: f32, order: Ordering) {
        self.0.store(val.to_bits(), order);
    }

    /// Swaps a new value returning previous with specified ordering.
    #[inline(always)]
    pub fn swap(&self, val: f32, order: Ordering) -> f32 {
        f32::from_bits(self.0.swap(val.to_bits(), order))
    }
}

/// Plain struct holding a coherent snapshot of DSP parameters for a single processing frame.
#[derive(Debug, Clone, PartialEq)]
pub struct DspParamsSnapshot {
    pub preamp_db: f32,
    pub denoise_mix: f32,
    pub max_reduction_db: f32,
    pub gate_mode: GateMode,
    pub expander_range_db: f32,
    pub hpf_cutoff_hz: f32,
    pub eq_gains_db: [f32; 4],
    pub comp_enabled: bool,
    pub comp_thr_db: f32,
    pub comp_ratio: f32,
    pub comp_attack_ms: f32,
    pub comp_release_ms: f32,
    pub comp_makeup_db: f32,
    pub output_loudness: OutputLoudness,
    pub hum_mode: HumMode,
    pub limiter_ceil_db: f32,
    pub room_reduction: f32,
    pub voice_match: f32,
    pub de_ess: f32,
    pub voice_tilt: f32,
    pub bypass: bool,
    pub mute: bool,
}

impl Default for DspParamsSnapshot {
    fn default() -> Self {
        Self {
            preamp_db: 0.0,
            denoise_mix: 0.8,
            max_reduction_db: 24.0,
            gate_mode: GateMode::Expander,
            expander_range_db: -15.0,
            hpf_cutoff_hz: 80.0,
            eq_gains_db: [0.0, 0.0, 0.0, 0.0],
            comp_enabled: true,
            comp_thr_db: -24.0,
            comp_ratio: 3.0,
            comp_attack_ms: 10.0,
            comp_release_ms: 80.0,
            comp_makeup_db: 6.0,
            output_loudness: OutputLoudness::Standard,
            hum_mode: HumMode::Auto,
            limiter_ceil_db: -1.0,
            room_reduction: 0.6,
            voice_match: 0.7,
            de_ess: 0.5,
            voice_tilt: 0.0,
            bypass: false,
            mute: false,
        }
    }
}

/// Lock-free thread-safe parameter storage shared between UI/Tauri and the DSP worker.
#[derive(Debug)]
pub struct SharedParams {
    pub preamp_db: AtomicF32,
    pub denoise_mix: AtomicF32,
    pub max_reduction_db: AtomicF32,
    pub gate_mode: AtomicU8, // 0 = Off, 1 = Gate, 2 = Expander
    pub expander_range_db: AtomicF32,
    pub hpf_cutoff_hz: AtomicF32,
    pub eq_warm_db: AtomicF32,
    pub eq_body_db: AtomicF32,
    pub eq_pres_db: AtomicF32,
    pub eq_air_db: AtomicF32,
    pub comp_enabled: AtomicBool,
    pub comp_thr_db: AtomicF32,
    pub comp_ratio: AtomicF32,
    pub comp_attack_ms: AtomicF32,
    pub comp_release_ms: AtomicF32,
    pub comp_makeup_db: AtomicF32,
    pub output_loudness: AtomicU8, // 0 = Quiet, 1 = Standard, 2 = Loud, 3 = Off
    pub hum_mode: AtomicU8,        // 0 = Off, 1 = Auto, 2 = Hz50, 3 = Hz60
    pub limiter_ceil_db: AtomicF32,
    pub room_reduction: AtomicF32,
    pub voice_match: AtomicF32,
    pub de_ess: AtomicF32,
    pub voice_tilt: AtomicF32,
    pub bypass: AtomicBool,
    pub mute: AtomicBool,
}

impl SharedParams {
    /// Creates a new `SharedParams` with default studio values.
    pub fn new() -> Self {
        let def = DspParamsSnapshot::default();
        Self {
            preamp_db: AtomicF32::new(def.preamp_db),
            denoise_mix: AtomicF32::new(def.denoise_mix),
            max_reduction_db: AtomicF32::new(def.max_reduction_db),
            gate_mode: AtomicU8::new(match def.gate_mode {
                GateMode::Off => 0,
                GateMode::Gate => 1,
                GateMode::Expander => 2,
            }),
            expander_range_db: AtomicF32::new(def.expander_range_db),
            hpf_cutoff_hz: AtomicF32::new(def.hpf_cutoff_hz),
            eq_warm_db: AtomicF32::new(def.eq_gains_db[0]),
            eq_body_db: AtomicF32::new(def.eq_gains_db[1]),
            eq_pres_db: AtomicF32::new(def.eq_gains_db[2]),
            eq_air_db: AtomicF32::new(def.eq_gains_db[3]),
            comp_enabled: AtomicBool::new(def.comp_enabled),
            comp_thr_db: AtomicF32::new(def.comp_thr_db),
            comp_ratio: AtomicF32::new(def.comp_ratio),
            comp_attack_ms: AtomicF32::new(def.comp_attack_ms),
            comp_release_ms: AtomicF32::new(def.comp_release_ms),
            comp_makeup_db: AtomicF32::new(def.comp_makeup_db),
            output_loudness: AtomicU8::new(match def.output_loudness {
                OutputLoudness::Quiet => 0,
                OutputLoudness::Standard => 1,
                OutputLoudness::Loud => 2,
                OutputLoudness::Off => 3,
            }),
            hum_mode: AtomicU8::new(match def.hum_mode {
                HumMode::Off => 0,
                HumMode::Auto => 1,
                HumMode::Hz50 => 2,
                HumMode::Hz60 => 3,
            }),
            limiter_ceil_db: AtomicF32::new(def.limiter_ceil_db),
            room_reduction: AtomicF32::new(def.room_reduction),
            voice_match: AtomicF32::new(def.voice_match),
            de_ess: AtomicF32::new(def.de_ess),
            voice_tilt: AtomicF32::new(def.voice_tilt),
            bypass: AtomicBool::new(def.bypass),
            mute: AtomicBool::new(def.mute),
        }
    }

    /// Reads a coherent snapshot of all parameters for processing the next frame.
    pub fn snapshot(&self) -> DspParamsSnapshot {
        let gate_u8 = self.gate_mode.load(Ordering::Relaxed);
        let gate_mode = match gate_u8 {
            0 => GateMode::Off,
            1 => GateMode::Gate,
            _ => GateMode::Expander,
        };

        let loud_u8 = self.output_loudness.load(Ordering::Relaxed);
        let output_loudness = match loud_u8 {
            0 => OutputLoudness::Quiet,
            1 => OutputLoudness::Standard,
            2 => OutputLoudness::Loud,
            _ => OutputLoudness::Off,
        };

        let hum_u8 = self.hum_mode.load(Ordering::Relaxed);
        let hum_mode = match hum_u8 {
            0 => HumMode::Off,
            2 => HumMode::Hz50,
            3 => HumMode::Hz60,
            _ => HumMode::Auto,
        };

        DspParamsSnapshot {
            preamp_db: self.preamp_db.load(Ordering::Relaxed),
            denoise_mix: self.denoise_mix.load(Ordering::Relaxed),
            max_reduction_db: self.max_reduction_db.load(Ordering::Relaxed),
            gate_mode,
            expander_range_db: self.expander_range_db.load(Ordering::Relaxed),
            hpf_cutoff_hz: self.hpf_cutoff_hz.load(Ordering::Relaxed),
            eq_gains_db: [
                self.eq_warm_db.load(Ordering::Relaxed),
                self.eq_body_db.load(Ordering::Relaxed),
                self.eq_pres_db.load(Ordering::Relaxed),
                self.eq_air_db.load(Ordering::Relaxed),
            ],
            comp_enabled: self.comp_enabled.load(Ordering::Relaxed),
            comp_thr_db: self.comp_thr_db.load(Ordering::Relaxed),
            comp_ratio: self.comp_ratio.load(Ordering::Relaxed),
            comp_attack_ms: self.comp_attack_ms.load(Ordering::Relaxed),
            comp_release_ms: self.comp_release_ms.load(Ordering::Relaxed),
            comp_makeup_db: self.comp_makeup_db.load(Ordering::Relaxed),
            output_loudness,
            hum_mode,
            limiter_ceil_db: self.limiter_ceil_db.load(Ordering::Relaxed),
            room_reduction: self.room_reduction.load(Ordering::Relaxed),
            voice_match: self.voice_match.load(Ordering::Relaxed),
            de_ess: self.de_ess.load(Ordering::Relaxed),
            voice_tilt: self.voice_tilt.load(Ordering::Relaxed),
            bypass: self.bypass.load(Ordering::Relaxed),
            mute: self.mute.load(Ordering::Relaxed),
        }
    }

    /// Atomically updates parameter fields from an external snapshot.
    pub fn apply_snapshot(&self, snap: &DspParamsSnapshot) {
        self.preamp_db.store(snap.preamp_db, Ordering::Relaxed);
        self.denoise_mix.store(snap.denoise_mix, Ordering::Relaxed);
        self.max_reduction_db
            .store(snap.max_reduction_db, Ordering::Relaxed);
        self.gate_mode.store(
            match snap.gate_mode {
                GateMode::Off => 0,
                GateMode::Gate => 1,
                GateMode::Expander => 2,
            },
            Ordering::Relaxed,
        );
        self.expander_range_db
            .store(snap.expander_range_db, Ordering::Relaxed);
        self.hpf_cutoff_hz
            .store(snap.hpf_cutoff_hz, Ordering::Relaxed);
        self.eq_warm_db
            .store(snap.eq_gains_db[0], Ordering::Relaxed);
        self.eq_body_db
            .store(snap.eq_gains_db[1], Ordering::Relaxed);
        self.eq_pres_db
            .store(snap.eq_gains_db[2], Ordering::Relaxed);
        self.eq_air_db.store(snap.eq_gains_db[3], Ordering::Relaxed);
        self.comp_enabled
            .store(snap.comp_enabled, Ordering::Relaxed);
        self.comp_thr_db.store(snap.comp_thr_db, Ordering::Relaxed);
        self.comp_ratio.store(snap.comp_ratio, Ordering::Relaxed);
        self.comp_attack_ms
            .store(snap.comp_attack_ms, Ordering::Relaxed);
        self.comp_release_ms
            .store(snap.comp_release_ms, Ordering::Relaxed);
        self.comp_makeup_db
            .store(snap.comp_makeup_db, Ordering::Relaxed);
        self.output_loudness.store(
            match snap.output_loudness {
                OutputLoudness::Quiet => 0,
                OutputLoudness::Standard => 1,
                OutputLoudness::Loud => 2,
                OutputLoudness::Off => 3,
            },
            Ordering::Relaxed,
        );
        self.hum_mode.store(
            match snap.hum_mode {
                HumMode::Off => 0,
                HumMode::Auto => 1,
                HumMode::Hz50 => 2,
                HumMode::Hz60 => 3,
            },
            Ordering::Relaxed,
        );
        self.limiter_ceil_db
            .store(snap.limiter_ceil_db, Ordering::Relaxed);
        self.room_reduction
            .store(snap.room_reduction, Ordering::Relaxed);
        self.voice_match.store(snap.voice_match, Ordering::Relaxed);
        self.de_ess.store(snap.de_ess, Ordering::Relaxed);
        self.voice_tilt.store(snap.voice_tilt, Ordering::Relaxed);
        self.bypass.store(snap.bypass, Ordering::Relaxed);
        self.mute.store(snap.mute, Ordering::Relaxed);
    }

    pub fn set_room_reduction(&self, val: f32) {
        self.room_reduction.store(val, Ordering::Relaxed);
    }

    pub fn room_reduction(&self) -> f32 {
        self.room_reduction.load(Ordering::Relaxed)
    }

    pub fn set_voice_match(&self, val: f32) {
        self.voice_match.store(val, Ordering::Relaxed);
    }

    pub fn voice_match(&self) -> f32 {
        self.voice_match.load(Ordering::Relaxed)
    }

    pub fn set_de_ess(&self, val: f32) {
        self.de_ess.store(val, Ordering::Relaxed);
    }

    pub fn de_ess(&self) -> f32 {
        self.de_ess.load(Ordering::Relaxed)
    }

    pub fn set_voice_tilt(&self, val: f32) {
        self.voice_tilt.store(val, Ordering::Relaxed);
    }

    pub fn voice_tilt(&self) -> f32 {
        self.voice_tilt.load(Ordering::Relaxed)
    }
}

impl Default for SharedParams {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_atomic_f32_operations() {
        let val = AtomicF32::new(12.5);
        assert_eq!(val.load(Ordering::Relaxed), 12.5);

        val.store(-3.25, Ordering::Relaxed);
        assert_eq!(val.load(Ordering::Relaxed), -3.25);

        let old = val.swap(0.0, Ordering::Relaxed);
        assert_eq!(old, -3.25);
        assert_eq!(val.load(Ordering::Relaxed), 0.0);
    }

    #[test]
    fn test_shared_params_snapshot_roundtrip() {
        let params = SharedParams::new();
        let mut snap = params.snapshot();

        snap.preamp_db = 6.0;
        snap.denoise_mix = 0.95;
        snap.max_reduction_db = 30.0;
        snap.gate_mode = GateMode::Gate;
        snap.expander_range_db = -20.0;
        snap.hpf_cutoff_hz = 90.0;
        snap.eq_gains_db = [2.0, -1.0, 3.0, 1.5];
        snap.output_loudness = OutputLoudness::Loud;
        snap.room_reduction = 0.45;
        snap.voice_match = 0.85;
        snap.de_ess = 0.65;
        snap.voice_tilt = -0.25;
        snap.bypass = true;
        snap.mute = false;

        params.apply_snapshot(&snap);
        let read_back = params.snapshot();

        assert_eq!(snap, read_back);
    }
}
