//! Complete Studio DSP Pipeline Orchestrator v2.
//!
//! Connects the complete audio processing chain (V19/V20):
//! 1. Scale Input [-1.0, 1.0] -> [-32768.0, 32768.0]
//! 2. Sub-Sonic DC Blocker (~30 Hz HPF)
//! 3. 2nd-Order Butterworth HPF (60..100 Hz, V19: before preamp & denoiser)
//! 4. Preamp Gain (-12..+24 dB) + Tanh Soft-Knee Saturation Guard
//! 5. RNNoise Neural Denoise + Phase-Aligned Dry/Wet Delay Line (VAD always computed, V17)
//! 6. VAD-Driven Schmitt Trigger Expander / Gate (200 ms hold, 5 ms attack, 120 ms release)
//! 7. 4-Band Studio EQ (Warmth 150 Hz, Body 300 Hz, Clarity 3.2 kHz, Air 10 kHz)
//! 8. ITU-R BS.1770 K-Weighted VAD-Gated Auto Leveler (-18 LUFS standard, V20: before compressor)
//! 9. Feed-Forward Soft-Knee Compressor + Makeup Gain (V20: after leveler)
//! 10. Lookahead Brickwall Limiter (48 samples lookahead, zero overshoot)
//! 11. Scale Output [-32768.0, 32768.0] -> [-1.0, 1.0]
//!
//! Guarantees zero heap allocation inside `process_frame`.

use crate::compressor::Compressor;
use crate::convert::{slice_to_internal, slice_to_public};
use crate::dc_blocker::SubSonicDCBlocker;
use crate::deesser::DeEsser;
use crate::dehum::DeHum;
use crate::denoiser::{Denoiser, RnnoiseEngine, FRAME_SIZE};
use crate::dereverb::DeReverb;
use crate::eq::FourBandEq;
use crate::gate::VadGate;
use crate::input_stage::ClipDetector;
use crate::leveler::Leveler;
use crate::limiter::Limiter;
use crate::params::DspParamsSnapshot;
use crate::presets::{PresetConfig, PresetId};
use crate::soft_knee::PreampSoftKnee;
use crate::voice_match::VoiceMatch;

/// Delay introduced by RNNoise neural network frame processing.
pub const RNN_DELAY: usize = 480;

/// Total pipeline orchestrator managing audio flow and component state.
pub struct DspPipeline {
    params: DspParamsSnapshot,
    dc: SubSonicDCBlocker,
    dehum: DeHum,
    dereverb: DeReverb,
    deesser: DeEsser,
    voice_match: VoiceMatch,
    bypass_delay: [f32; RNN_DELAY],
    bypass_idx: usize,
    preamp: PreampSoftKnee,
    denoiser: RnnoiseEngine,
    gate: VadGate,
    eq: FourBandEq,
    comp: Compressor,
    leveler: Leveler,
    limiter: Limiter,
    clip_detector: ClipDetector,
    dry_buffer: [f32; RNN_DELAY],
    dry_idx: usize,
    wet_scratch: [f32; FRAME_SIZE],
    vad: f32,
    in_peak: f32,
    out_peak: f32,
    silent_ms: u64,
}

impl DspPipeline {
    /// Creates a pipeline configured with the specified parameter snapshot.
    pub fn new(params: DspParamsSnapshot) -> Self {
        let mut preamp = PreampSoftKnee::new();
        preamp.set_preamp_db(params.preamp_db);

        let mut eq = FourBandEq::new(48000.0);
        eq.set_hpf_cutoff(params.hpf_cutoff_hz);
        eq.set_gains(
            params.eq_gains_db[0],
            params.eq_gains_db[1],
            params.eq_gains_db[2],
            params.eq_gains_db[3],
        );

        let mut gate = VadGate::new(params.gate_mode);
        gate.set_expander_range_db(params.expander_range_db);

        let comp = Compressor::new(
            params.comp_thr_db,
            params.comp_ratio,
            params.comp_attack_ms,
            params.comp_release_ms,
            params.comp_makeup_db,
        );

        let mut leveler = Leveler::new();
        leveler.set_mode(params.output_loudness);

        let limiter = Limiter::new(params.limiter_ceil_db);

        let mut dehum = DeHum::new(48000.0);
        dehum.set_mode(params.hum_mode);

        let mut dereverb = DeReverb::new();
        dereverb.set_amount(params.room_reduction);

        let mut deesser = DeEsser::new(48_000.0);
        deesser.set_full_scale(32_768.0); // internal i16-like scale
        deesser.set_amount(params.de_ess);

        let mut voice_match = VoiceMatch::new();
        voice_match.set_amount(params.voice_match);
        voice_match.set_tilt(params.voice_tilt);

        Self {
            gate,
            params,
            dc: SubSonicDCBlocker::new(),
            dehum,
            dereverb,
            deesser,
            voice_match,
            bypass_delay: [0.0; RNN_DELAY],
            bypass_idx: 0,
            preamp,
            denoiser: RnnoiseEngine::new(),
            eq,
            comp,
            leveler,
            limiter,
            clip_detector: ClipDetector::new(),
            dry_buffer: [0.0; RNN_DELAY],
            dry_idx: 0,
            wet_scratch: [0.0; FRAME_SIZE],
            vad: 0.0,
            in_peak: 0.0,
            out_peak: 0.0,
            silent_ms: 0,
        }
    }

    /// Creates a pipeline configured with a standard preset profile.
    pub fn from_preset(preset: PresetId) -> Self {
        Self::new(PresetConfig::get(preset).to_snapshot())
    }

    /// Total system latency in samples (RNNoise frame delay + DeReverb delay + Limiter lookahead).
    #[inline(always)]
    pub fn total_latency_samples(&self) -> usize {
        RNN_DELAY + DeReverb::latency_samples() + Limiter::latency_samples()
    }

    /// Latency in milliseconds at 48 kHz (~21.0 ms).
    pub fn latency_ms(&self) -> f32 {
        (self.total_latency_samples() as f32 / 48000.0) * 1000.0
    }

    /// Room Reduction amount 0..1 (0 = off, still adds the same 10 ms delay).
    pub fn set_room_reduction(&mut self, amount: f32) {
        self.dereverb.set_amount(amount);
    }

    /// Voice Match amount 0..1.
    pub fn set_voice_match(&mut self, amount: f32) {
        self.voice_match.set_amount(amount);
    }

    pub fn voice_match_gains(&self) -> [f32; crate::voice_match::VM_BANDS] {
        self.voice_match.learned_gains()
    }

    /// Voice tone tilt -1 (warmer) .. +1 (brighter), applied to the Voice Match target.
    pub fn set_voice_tilt(&mut self, t: f32) {
        self.voice_match.set_tilt(t);
    }

    /// De-esser amount 0..1.
    pub fn set_deess(&mut self, a: f32) {
        self.deesser.set_amount(a);
    }

    pub fn deess_reduction_db(&self) -> f32 {
        self.deesser.last_reduction_db()
    }

    pub fn set_voice_match_learned_gains(&mut self, gains: [f32; crate::voice_match::VM_BANDS]) {
        self.voice_match.set_learned_gains(gains);
    }

    pub fn reset_voice_match_learning(&mut self) {
        self.voice_match.reset_learning();
    }

    pub fn voice_match_converged(&self) -> bool {
        self.voice_match.is_converged()
    }

    /// Returns 50/60 when hum removal is active, 0 otherwise.
    pub fn hum_active_hz(&self) -> f32 {
        self.dehum.active_hz()
    }

    /// Returns current VAD score [0.0, 1.0].
    #[inline(always)]
    pub fn vad_score(&self) -> f32 {
        self.vad
    }

    /// Returns input peak in dBFS [-60.0, 0.0].
    pub fn in_peak_db(&self) -> f32 {
        if !self.in_peak.is_finite() || self.in_peak < 1e-5 {
            -60.0
        } else {
            (20.0 * self.in_peak.log10()).clamp(-60.0, 0.0)
        }
    }

    /// Returns output peak in dBFS [-60.0, 0.0].
    pub fn out_peak_db(&self) -> f32 {
        if !self.out_peak.is_finite() || self.out_peak < 1e-5 {
            -60.0
        } else {
            (20.0 * self.out_peak.log10()).clamp(-60.0, 0.0)
        }
    }

    /// Returns compressor gain reduction in dB (always <= 0.0).
    pub fn gain_reduction_db(&self) -> f32 {
        if self.params.comp_enabled {
            let gr = self.comp.gain_reduction_db();
            if gr.is_finite() {
                gr.min(0.0)
            } else {
                0.0
            }
        } else {
            0.0
        }
    }

    /// Returns current measured output LUFS.
    pub fn output_lufs(&self) -> f32 {
        let in_lufs = self.leveler.measured_lufs();
        if in_lufs <= -70.0 {
            -70.0
        } else {
            in_lufs + self.leveler.current_gain_db()
        }
    }

    /// Returns total input clipped sample count.
    pub fn input_clip_count(&self) -> u64 {
        self.clip_detector.total_clips()
    }

    /// Returns consecutive milliseconds of input silence (< -80 dBFS).
    pub fn silent_ms(&self) -> u64 {
        self.silent_ms
    }

    /// Returns true if input is currently clipping.
    pub fn is_input_clipping(&self) -> bool {
        self.clip_detector.is_clipping()
    }

    /// Updates dynamic parameters safely without memory allocation.
    pub fn update_params(&mut self, snap: &DspParamsSnapshot) {
        if self.params.preamp_db != snap.preamp_db {
            self.preamp.set_preamp_db(snap.preamp_db);
        }

        if self.params.gate_mode != snap.gate_mode {
            self.gate.set_mode(snap.gate_mode);
        }

        if self.params.expander_range_db != snap.expander_range_db {
            self.gate.set_expander_range_db(snap.expander_range_db);
        }

        if self.params.hpf_cutoff_hz != snap.hpf_cutoff_hz {
            self.eq.set_hpf_cutoff(snap.hpf_cutoff_hz);
        }

        if self.params.eq_gains_db != snap.eq_gains_db {
            self.eq.set_gains(
                snap.eq_gains_db[0],
                snap.eq_gains_db[1],
                snap.eq_gains_db[2],
                snap.eq_gains_db[3],
            );
        }

        if self.params.comp_thr_db != snap.comp_thr_db
            || self.params.comp_ratio != snap.comp_ratio
            || self.params.comp_attack_ms != snap.comp_attack_ms
            || self.params.comp_release_ms != snap.comp_release_ms
            || self.params.comp_makeup_db != snap.comp_makeup_db
        {
            self.comp.set_params(
                snap.comp_thr_db,
                snap.comp_ratio,
                snap.comp_attack_ms,
                snap.comp_release_ms,
                snap.comp_makeup_db,
            );
        }

        if self.params.output_loudness != snap.output_loudness {
            self.leveler.set_mode(snap.output_loudness);
        }

        if self.params.limiter_ceil_db != snap.limiter_ceil_db {
            self.limiter.set_ceiling(snap.limiter_ceil_db);
        }

        if self.params.hum_mode != snap.hum_mode {
            self.dehum.set_mode(snap.hum_mode);
        }

        if (self.params.room_reduction - snap.room_reduction).abs() > 1e-4 {
            self.dereverb.set_amount(snap.room_reduction);
        }

        if (self.params.voice_match - snap.voice_match).abs() > 1e-4 {
            self.voice_match.set_amount(snap.voice_match);
        }

        if (self.params.de_ess - snap.de_ess).abs() > 1e-4 {
            self.set_deess(snap.de_ess);
        }

        if (self.params.voice_tilt - snap.voice_tilt).abs() > 1e-4 {
            self.set_voice_tilt(snap.voice_tilt);
        }

        self.params = snap.clone();
    }

    /// Resets all internal DSP components and delay buffers.
    pub fn reset(&mut self) {
        self.dc.reset();
        self.dehum.reset();
        self.dereverb.reset();
        self.deesser.reset();
        self.bypass_delay.fill(0.0);
        self.bypass_idx = 0;
        self.denoiser.reset();
        self.gate.reset();
        self.eq.reset();
        self.comp.reset();
        self.leveler.reset();
        self.limiter.reset();
        self.clip_detector.reset();
        self.dry_buffer.fill(0.0);
        self.dry_idx = 0;
        self.wet_scratch.fill(0.0);
        self.vad = 0.0;
        self.in_peak = 0.0;
        self.out_peak = 0.0;
        self.silent_ms = 0;
    }

    /// Processes exactly 480 normalized samples `[-1.0, 1.0]` in-place.
    ///
    /// Hard real-time safe: Zero heap allocation, zero syscalls.
    pub fn process_frame(&mut self, buf: &mut [f32]) {
        if buf.len() != FRAME_SIZE {
            debug_assert_eq!(
                buf.len(),
                FRAME_SIZE,
                "DspPipeline requires exactly 480 samples per frame"
            );
            buf.fill(0.0);
            return;
        }

        // 0. Sanitize incoming samples against NaN, Infinity, and extreme out-of-bound DC
        for s in buf.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            } else {
                *s = s.clamp(-1.0, 1.0);
            }
        }

        // 1. Detect Input Clipping and Peak Level
        self.clip_detector.process_samples(buf);
        let in_max = buf.iter().copied().fold(0.0f32, |m, s| m.max(s.abs()));
        self.in_peak = in_max;

        if in_max < 1e-4 {
            // Silence (< -80 dBFS): accumulate 10 ms
            self.silent_ms = self.silent_ms.saturating_add(10);
        } else {
            self.silent_ms = 0;
        }

        // 2. Check Mute
        if self.params.mute {
            buf.fill(0.0);
            self.out_peak = 0.0;
            self.vad = 0.0;
            return;
        }

        // 3. Convert to internal domain [-32768.0, 32768.0]
        slice_to_internal(buf);

        // 4. Sub-Sonic DC Blocker (~30 Hz HPF)
        self.dc.process(buf);

        // V18: Check Bypass (Original Bypass Gain Match)
        // Passes through Leveler + Limiter with unity gain (bypassing HPF, preamp, denoise, expander, EQ, compressor)
        // so LUFS delta <= 1 dB, while preserving phase-aligned latency.
        if self.params.bypass {
            self.wet_scratch.copy_from_slice(buf);
            self.vad = self.denoiser.process_frame(&mut self.wet_scratch);

            for sample in buf.iter_mut() {
                let d = self.dry_buffer[self.dry_idx];
                self.dry_buffer[self.dry_idx] = *sample;
                self.dry_idx = (self.dry_idx + 1) % RNN_DELAY;
                *sample = d;
            }

            // match the Room Reduction STFT delay so A/B stays time-aligned
            for sample in buf.iter_mut() {
                let d = self.bypass_delay[self.bypass_idx];
                self.bypass_delay[self.bypass_idx] = *sample;
                self.bypass_idx = (self.bypass_idx + 1) % RNN_DELAY;
                *sample = d;
            }

            if let Ok(frame_ref) = <&mut [f32; 480]>::try_from(&mut buf[..480]) {
                self.leveler.process(frame_ref, self.vad);
            }
            self.limiter.process(buf);

            slice_to_public(buf);

            let mut out_max = 0.0f32;
            for s in buf.iter_mut() {
                if !s.is_finite() {
                    *s = 0.0;
                } else {
                    *s = s.clamp(-1.0, 1.0);
                    out_max = out_max.max(s.abs());
                }
            }
            self.out_peak = out_max;
            return;
        }

        // 4b. Auto De-Hum (mains 50/60 Hz + harmonics) BEFORE HPF / RNNoise
        self.dehum.process(buf, self.vad);

        // 5. HPF (2nd-Order Butterworth 60..100 Hz, V19: moved before preamp & denoiser)
        self.eq.process_hpf(buf);

        // 6. Preamp Gain + Tanh Soft-Knee Saturation Guard (-12..+24 dB)
        self.preamp.process(buf);

        // 7. RNNoise Neural Denoise + Dry/Wet Phase-Aligned Delay with max reduction floor
        // V17: RNNoise ALWAYS processes wet_scratch to compute VAD, even when denoise_mix == 0.0
        self.wet_scratch.copy_from_slice(buf);
        self.vad = self.denoiser.process_frame(&mut self.wet_scratch);

        let m = self.params.denoise_mix.clamp(0.0, 1.0);
        let max_depth_db = self.params.max_reduction_db.clamp(10.0, 60.0);
        let floor_lin = 10.0f32.powf(-max_depth_db / 20.0);

        for (i, sample) in buf.iter_mut().enumerate() {
            let d = self.dry_buffer[self.dry_idx];
            self.dry_buffer[self.dry_idx] = *sample;
            self.dry_idx = (self.dry_idx + 1) % RNN_DELAY;

            // When m == 0.0, wet is 0 and output is dry delayed sample (d)
            let bounded_wet = self.wet_scratch[i] + floor_lin * d;
            *sample = m * bounded_wet + (1.0 - m) * d;
        }

        // 8. VAD Schmitt Trigger Gate / Expander
        self.gate.update_vad(self.vad);
        self.gate.process(buf);

        // 8b. Room Reduction (late-reverb suppression) BEFORE EQ/compressor, so the
        //     compressor/leveler no longer lift the room tail.
        self.dereverb.set_speech_prob(self.vad);
        self.dereverb.process(buf);

        // 8c. Voice Match (adaptive tonal correction toward a broadcast voice)
        self.voice_match.process(buf, self.vad);

        // 9. 4-Band Peaking & Shelving Studio EQ (Warmth, Body, Clarity, Air)
        self.eq.process_eq(buf);

        // 10. Feed-Forward Compressor (B1 Fix: compressor operates BEFORE leveler with preset makeup gain)
        if self.params.comp_enabled {
            self.comp.process(buf);
        }

        // 11. ITU-R BS.1770 Auto Level Leveler (B1 Fix: leveler normalizes loudness right before limiter)
        if let Ok(frame_ref) = <&mut [f32; 480]>::try_from(&mut buf[..480]) {
            self.leveler.process(frame_ref, self.vad);
        }

        // 11b. De-esser (after leveler so its threshold sees the final level)
        self.deesser.process(buf);

        // 12. Lookahead Brickwall Limiter
        self.limiter.process(buf);

        // 13. Scale back to public normalized float [-1.0, 1.0]
        slice_to_public(buf);

        // 14. Sanitize output and calculate Output Peak
        let mut out_max = 0.0f32;
        for s in buf.iter_mut() {
            if !s.is_finite() {
                *s = 0.0;
            } else {
                *s = s.clamp(-1.0, 1.0);
                out_max = out_max.max(s.abs());
            }
        }
        self.out_peak = out_max;
    }
}

impl Default for DspPipeline {
    fn default() -> Self {
        Self::from_preset(PresetId::Natural)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn test_pipeline_total_latency() {
        let pipeline = DspPipeline::default();
        // 480 (RNNoise) + 480 (Room Reduction STFT) + 48 (Limiter) = 1008 samples = 21 ms
        assert_eq!(pipeline.total_latency_samples(), 1008);
        assert!((pipeline.latency_ms() - 21.0).abs() < 0.1);
    }

    #[test]
    fn test_pipeline_mute() {
        let snap = DspParamsSnapshot {
            mute: true,
            ..Default::default()
        };
        let mut pipeline = DspPipeline::new(snap);

        let mut frame = [0.5f32; FRAME_SIZE];
        pipeline.process_frame(&mut frame);

        for &sample in &frame {
            assert_eq!(sample, 0.0);
        }
        assert_eq!(pipeline.out_peak_db(), -60.0);
    }

    #[test]
    fn test_vad_runs_when_denoise_zero_v17() {
        let mut snap = PresetConfig::get(PresetId::Natural).to_snapshot();
        snap.denoise_mix = 0.0;
        let mut pipeline = DspPipeline::new(snap);

        // 1. Process 20 frames of silence / low noise
        let mut quiet_frame = [0.0001f32; FRAME_SIZE];
        for _ in 0..20 {
            pipeline.process_frame(&mut quiet_frame);
        }
        // VAD on silence must be low (< 0.3) even though denoise_mix == 0.0 (V17 fix)
        assert!(
            pipeline.vad_score() < 0.3,
            "Expected low VAD on silence when denoise_mix is 0.0, got {}",
            pipeline.vad_score()
        );

        // 2. Process synthetic voice tone (1 kHz sine at 0.5 amplitude)
        for i in 0..30 {
            let mut voice_frame = [0.0f32; FRAME_SIZE];
            for (j, sample) in voice_frame.iter_mut().enumerate() {
                let sample_idx = i * FRAME_SIZE + j;
                let phase = 2.0 * PI * 1000.0 * (sample_idx as f32) / 48000.0;
                *sample = phase.sin() * 0.5;
            }
            pipeline.process_frame(&mut voice_frame);
        }
        // VAD on tone must be high (> 0.5) even though denoise_mix == 0.0
        assert!(
            pipeline.vad_score() > 0.5,
            "Expected high VAD on voice tone when denoise_mix is 0.0, got {}",
            pipeline.vad_score()
        );
    }

    #[test]
    fn test_bypass_gain_matched_v18() {
        // Active pipeline (Natural)
        let mut pipe_active = DspPipeline::from_preset(PresetId::Natural);

        // Bypass pipeline (Original, level-matched)
        let mut snap_bypass = PresetConfig::get(PresetId::Natural).to_snapshot();
        snap_bypass.bypass = true;
        let mut pipe_bypass = DspPipeline::new(snap_bypass);

        // Feed speech-like tone over 400 frames (4.0 seconds) so Levelers fully settle
        for frame_idx in 0..400 {
            let mut frame_active = [0.0f32; FRAME_SIZE];
            let mut frame_bypass = [0.0f32; FRAME_SIZE];

            for (j, (act, byp)) in frame_active
                .iter_mut()
                .zip(frame_bypass.iter_mut())
                .enumerate()
            {
                let sample_idx = frame_idx * FRAME_SIZE + j;
                let phase = 2.0 * PI * 1000.0 * (sample_idx as f32) / 48000.0;
                let val = phase.sin() * 0.15;
                *act = val;
                *byp = val;
            }

            pipe_active.process_frame(&mut frame_active);
            pipe_bypass.process_frame(&mut frame_bypass);
        }

        let lufs_act = pipe_active.output_lufs();
        let lufs_byp = pipe_bypass.output_lufs();
        let delta_lufs = (lufs_act - lufs_byp).abs();

        assert!(
            delta_lufs <= 1.0,
            "LUFS delta between active ({} LUFS) and bypass ({} LUFS) must be <= 1.0 dB (V18), got {:.2} dB",
            lufs_act,
            lufs_byp,
            delta_lufs
        );
    }

    #[test]
    fn test_pipeline_audio_flow_and_no_clipping() {
        let mut pipeline = DspPipeline::from_preset(PresetId::Hangat);
        let mut frame = [0.0f32; FRAME_SIZE];

        // Synthesize 1 kHz sine tone at 0.5 amplitude
        for (i, sample) in frame.iter_mut().enumerate() {
            let phase = 2.0 * PI * 1000.0 * (i as f32) / 48000.0;
            *sample = phase.sin() * 0.5;
        }

        let src = frame;
        for _ in 0..4 {
            frame = src;
            pipeline.process_frame(&mut frame); // output is delayed ~21 ms
        }

        for &sample in &frame {
            assert!(
                (-1.0..=1.0).contains(&sample),
                "Sample {} clipped beyond [-1.0, 1.0]",
                sample
            );
        }
        assert!(pipeline.in_peak_db() > -60.0);
        assert!(pipeline.out_peak_db() > -60.0);
    }

    #[test]
    fn pipeline_bypass_and_processed_time_aligned() {
        let mut pipe_active = DspPipeline::from_preset(PresetId::Natural);
        pipe_active.set_voice_match(0.0); // neutral EQ for clean impulse peak detection
        pipe_active.set_room_reduction(0.0); // amount 0 = pure 480 delay

        let mut snap_bypass = PresetConfig::get(PresetId::Natural).to_snapshot();
        snap_bypass.bypass = true;
        let mut pipe_bypass = DspPipeline::new(snap_bypass);

        let total_lat = pipe_active.total_latency_samples();
        assert_eq!(total_lat, 1008);
        assert_eq!(pipe_bypass.total_latency_samples(), 1008);

        // Run 5 frames (2400 samples)
        let mut out_act = Vec::new();
        let mut out_byp = Vec::new();

        for f in 0..5 {
            let mut f_act = [0.0f32; FRAME_SIZE];
            let mut f_byp = [0.0f32; FRAME_SIZE];
            if f == 0 {
                f_act[0] = 0.8;
                f_byp[0] = 0.8;
            }
            pipe_active.process_frame(&mut f_act);
            pipe_bypass.process_frame(&mut f_byp);
            out_act.extend_from_slice(&f_act);
            out_byp.extend_from_slice(&f_byp);
        }

        let peak_act_idx = out_act
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .map(|(i, _)| i)
            .unwrap();

        let peak_byp_idx = out_byp
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap())
            .map(|(i, _)| i)
            .unwrap();

        assert!(
            (peak_act_idx as isize - 1008).abs() <= 2,
            "Active peak at {}, expected 1008 ±2",
            peak_act_idx
        );
        assert!(
            (peak_byp_idx as isize - 1008).abs() <= 2,
            "Bypass peak at {}, expected 1008 ±2",
            peak_byp_idx
        );
    }

    #[test]
    fn test_pipeline_nan_and_inf_resilience() {
        let mut pipeline = DspPipeline::default();
        let mut frame = [0.0f32; FRAME_SIZE];
        frame[0] = f32::NAN;
        frame[1] = f32::INFINITY;
        frame[2] = f32::NEG_INFINITY;
        frame[3] = 999.0;

        pipeline.process_frame(&mut frame);

        for &sample in &frame {
            assert!(
                sample.is_finite(),
                "Output contains non-finite float: {}",
                sample
            );
            assert!(
                (-1.0..=1.0).contains(&sample),
                "Output out of range: {}",
                sample
            );
        }
    }

    #[test]
    fn test_pipeline_parameter_sweep_no_click() {
        let mut pipeline = DspPipeline::default();
        let mut frame = [0.1f32; FRAME_SIZE];

        let mut snap = DspParamsSnapshot::default();
        for i in 0..10 {
            snap.preamp_db = (i as f32) * 2.0;
            snap.denoise_mix = 1.0 - (i as f32) * 0.1;
            snap.eq_gains_db = [i as f32, -(i as f32), i as f32 * 0.5, 0.0];
            pipeline.update_params(&snap);

            pipeline.process_frame(&mut frame);

            for &sample in &frame {
                assert!(sample.is_finite());
            }
        }
    }

    #[test]
    fn test_preset_natural_target_lufs_b1() {
        let mut pipeline = DspPipeline::from_preset(PresetId::Natural);
        let mut frame = [0.0f32; FRAME_SIZE];

        // Synthesize 1 kHz tone at ~ -23 dBFS (0.1 amplitude) for 300 frames (3 seconds)
        // so Leveler slew rate (+3 dB/s) has sufficient time to reach target -18 LUFS
        for f in 0..300 {
            for (i, sample) in frame.iter_mut().enumerate() {
                let t = (f * FRAME_SIZE + i) as f32 / 48000.0;
                *sample = (2.0 * PI * 1000.0 * t).sin() * 0.1;
            }
            pipeline.process_frame(&mut frame);
        }

        let lufs = pipeline.output_lufs();
        assert!(
            (lufs - (-18.0)).abs() <= 1.5,
            "Natural preset must achieve -18 ± 1.5 LUFS after leveler convergence, got {:.2} LUFS",
            lufs
        );
    }

    #[test]
    fn test_all_presets_target_lufs() {
        for preset in PresetId::ALL {
            let mut pipeline = DspPipeline::from_preset(preset);
            let mut frame = [0.0f32; FRAME_SIZE];
            let target = -18.0;

            for f in 0..300 {
                for (i, sample) in frame.iter_mut().enumerate() {
                    let t = (f * FRAME_SIZE + i) as f32 / 48000.0;
                    *sample = (2.0 * PI * 1000.0 * t).sin() * 0.1;
                }
                pipeline.process_frame(&mut frame);
            }

            let lufs = pipeline.output_lufs();
            assert!(
                (lufs - target).abs() <= 1.5,
                "Preset {:?} must achieve {} ± 1.5 LUFS after leveler convergence, got {:.2} LUFS",
                preset,
                target,
                lufs
            );
        }
    }

    #[test]
    fn test_dehum_transparent_on_clean_voice() {
        let snap_auto = DspParamsSnapshot {
            hum_mode: crate::dehum::HumMode::Auto,
            ..Default::default()
        };
        let mut pipe_auto = DspPipeline::new(snap_auto);

        let snap_off = DspParamsSnapshot {
            hum_mode: crate::dehum::HumMode::Off,
            ..Default::default()
        };
        let mut pipe_off = DspPipeline::new(snap_off);

        let mut f_auto = [0.0f32; FRAME_SIZE];
        let mut f_off = [0.0f32; FRAME_SIZE];

        for f in 0..100 {
            for (i, (sa, so)) in f_auto.iter_mut().zip(f_off.iter_mut()).enumerate() {
                let t = (f * FRAME_SIZE + i) as f32 / 48000.0;
                let val = (2.0 * PI * 1000.0 * t).sin() * 0.2;
                *sa = val;
                *so = val;
            }
            pipe_auto.process_frame(&mut f_auto);
            pipe_off.process_frame(&mut f_off);

            for (&a, &b) in f_auto.iter().zip(f_off.iter()) {
                assert!(
                    (a - b).abs() < 1e-5,
                    "DeHum Auto must be transparent on clean voice (diff: {})",
                    (a - b).abs()
                );
            }
        }
    }

    #[test]
    fn test_dehum_engages_and_attenuates_hum() {
        let snap_auto = DspParamsSnapshot {
            hum_mode: crate::dehum::HumMode::Auto,
            ..Default::default()
        };
        let mut pipe_auto = DspPipeline::new(snap_auto);

        let mut frame = [0.0f32; FRAME_SIZE];

        // Feed 50 Hz hum with harmonics during silence (3 seconds = 300 frames)
        for f in 0..300 {
            for (i, s) in frame.iter_mut().enumerate() {
                let t = (f * FRAME_SIZE + i) as f32 / 48000.0;
                *s = (1..=12)
                    .map(|k| (0.01 / k as f32) * (2.0 * PI * 50.0 * k as f32 * t).sin())
                    .sum();
            }
            pipe_auto.process_frame(&mut frame);
        }

        assert_eq!(
            pipe_auto.hum_active_hz(),
            50.0,
            "DeHum should have engaged on 50 Hz hum"
        );
    }

    #[test]
    fn test_golden_audio_processing_stability() {
        let sample_path =
            std::path::Path::new("../../cek_engine/sampel_suara/00_ucapan_bersih_asli.wav");
        if !sample_path.exists() {
            return;
        }

        let mut reader = hound::WavReader::open(sample_path).expect("failed to open golden wav");
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 48000);
        let samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .samples::<i32>()
                    .map(|s| s.unwrap() as f32 / max_val)
                    .collect()
            }
            hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
        };

        for preset_id in PresetId::ALL {
            let mut pipeline = DspPipeline::from_preset(preset_id);
            let mut frame = [0.0f32; FRAME_SIZE];
            let mut out_samples = Vec::with_capacity(samples.len());

            for chunk in samples.chunks(FRAME_SIZE) {
                frame.fill(0.0);
                frame[..chunk.len()].copy_from_slice(chunk);
                pipeline.process_frame(&mut frame);
                out_samples.extend_from_slice(&frame[..chunk.len()]);
            }

            for &s in &out_samples {
                assert!(
                    s.is_finite(),
                    "Output sample must be finite for preset {:?}",
                    preset_id
                );
            }
            let rms =
                (out_samples.iter().map(|&x| x * x).sum::<f32>() / out_samples.len() as f32).sqrt();
            assert!(
                rms > 0.001,
                "Processed output should maintain healthy signal energy for {:?}",
                preset_id
            );
        }
    }

    #[test]
    fn test_tonal_deviation_regression() {
        use realfft::num_complex::Complex32;
        use realfft::RealFftPlanner;

        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let candidate_paths = [
            manifest_dir.join("../../Suara recordku/demo_v12/1_rekaman_bos_ASLI.wav"),
            manifest_dir.join("../../Suara recordku/demo_v11/1_rekaman_bos_ASLI.wav"),
            manifest_dir.join("../../Suara recordku/hasil_sokara/0_asli_rekaman_bos.wav"),
            std::path::PathBuf::from("Suara recordku/demo_v12/1_rekaman_bos_ASLI.wav"),
        ];

        let bos_path = match candidate_paths.iter().find(|p| p.exists()) {
            Some(p) => p.clone(),
            None => {
                if std::env::var("SOKARA_SKIP_VOICE_FILES").is_ok() {
                    eprintln!("[tonal_deviation_regression] Bos recording wav not found, skipping due to SOKARA_SKIP_VOICE_FILES.");
                    return;
                }
                panic!(
                    "Bos voice recording wav not found in candidate paths: {:?}",
                    candidate_paths
                );
            }
        };

        let mut reader = hound::WavReader::open(&bos_path).expect("Failed to open Bos wav");
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 48000);
        let raw_samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .samples::<i32>()
                    .map(|s| s.unwrap() as f32 / max_val)
                    .collect()
            }
            hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
        };

        // Process through Natural preset
        let mut pipeline = DspPipeline::from_preset(PresetId::Natural);
        let mut frame = [0.0f32; FRAME_SIZE];

        // Pass 1: Learn voice profile
        for chunk in raw_samples.as_chunks::<FRAME_SIZE>().0 {
            frame.copy_from_slice(chunk);
            pipeline.process_frame(&mut frame);
        }

        // Pass 2: Process audio with learned profile
        let mut processed = Vec::with_capacity(raw_samples.len());
        for chunk in raw_samples.as_chunks::<FRAME_SIZE>().0 {
            frame.copy_from_slice(chunk);
            pipeline.process_frame(&mut frame);
            processed.extend_from_slice(&frame);
        }

        // Measure spectrum on speech frames of processed audio
        const N: usize = 960;
        const NB: usize = N / 2 + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N);
        let mut scratch = fft.make_scratch_vec();

        let mut win = [0.0f32; N];
        for (i, w) in win.iter_mut().enumerate() {
            *w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos();
        }

        let mut time = [0.0f32; N];
        let mut spec_out = [Complex32::new(0.0, 0.0); NB];
        let mut band_pow = [0.0f64; 8];
        let mut ref_pow = 0.0f64;
        let mut voiced_count = 0u32;
        let hz_per_bin = 48000.0 / N as f32;

        let edges = crate::voice_match::EDGES;
        let r_edges = crate::voice_match::REF;
        let target_db = crate::voice_match::TARGET_DB;

        for w in processed.windows(N).step_by(480) {
            let energy: f32 = w.iter().map(|&x| x * x).sum::<f32>() / N as f32;
            if energy < 1e-4 {
                continue; // Skip silence/noise frames
            }
            voiced_count += 1;
            for i in 0..N {
                time[i] = w[i] * win[i];
            }
            let _ = fft.process_with_scratch(&mut time, &mut spec_out, &mut scratch);

            for k in 0..8 {
                let (lo, hi) = edges[k];
                let b0 = (lo / hz_per_bin) as usize;
                let b1 = ((hi / hz_per_bin) as usize).min(NB - 1);
                let s: f64 = spec_out[b0..b1].iter().map(|c| c.norm_sqr() as f64).sum();
                band_pow[k] += s / (b1 - b0).max(1) as f64;
            }

            let b0 = (r_edges.0 / hz_per_bin) as usize;
            let b1 = (r_edges.1 / hz_per_bin) as usize;
            let s: f64 = spec_out[b0..b1].iter().map(|c| c.norm_sqr() as f64).sum();
            ref_pow += s / (b1 - b0).max(1) as f64;
        }

        assert!(
            voiced_count > 10,
            "Must have sufficient voiced frames in sample"
        );
        let mut sum_sq = 0.0f64;
        for k in 0..8 {
            let measured_db = 10.0 * (band_pow[k] / ref_pow).max(1e-12).log10();
            let delta = measured_db - target_db[k] as f64;
            sum_sq += delta * delta;
        }
        let rms_deviation = (sum_sq / 8.0).sqrt() as f32;
        println!(
            "[tonal_deviation_regression] Bos Natural RMS deviation: {:.2} dB",
            rms_deviation
        );
        assert!(
            rms_deviation <= 3.0,
            "Bos recording with Natural preset must achieve RMS deviation <= 3.0 dB (measured: {:.2} dB)",
            rms_deviation
        );
    }

    #[test]
    fn test_sibilance_regression() {
        let manifest_dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let candidate_paths = [
            manifest_dir.join("../../Suara recordku/demo_v12/1_rekaman_bos_ASLI.wav"),
            manifest_dir.join("../../Suara recordku/demo_v11/1_rekaman_bos_ASLI.wav"),
            manifest_dir.join("../../Suara recordku/hasil_sokara/0_asli_rekaman_bos.wav"),
            std::path::PathBuf::from("Suara recordku/demo_v12/1_rekaman_bos_ASLI.wav"),
        ];

        let bos_path = match candidate_paths.iter().find(|p| p.exists()) {
            Some(p) => p.clone(),
            None => {
                if std::env::var("SOKARA_SKIP_VOICE_FILES").is_ok() {
                    eprintln!("[sibilance_regression] Bos recording wav not found, skipping due to SOKARA_SKIP_VOICE_FILES.");
                    return;
                }
                panic!(
                    "Bos voice recording wav not found in candidate paths: {:?}",
                    candidate_paths
                );
            }
        };

        let mut reader = hound::WavReader::open(&bos_path).expect("Failed to open Bos wav");
        let spec = reader.spec();
        assert_eq!(spec.sample_rate, 48000);
        let raw_samples: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Int => {
                let max_val = (1i64 << (spec.bits_per_sample - 1)) as f32;
                reader
                    .samples::<i32>()
                    .map(|s| s.unwrap() as f32 / max_val)
                    .collect()
            }
            hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
        };

        // Render audio through Natural preset (with de-esser at 0.5)
        let mut pipeline = DspPipeline::from_preset(PresetId::Natural);
        let mut frame = [0.0f32; FRAME_SIZE];

        // Pass 1: Learn voice profile
        for chunk in raw_samples.as_chunks::<FRAME_SIZE>().0 {
            frame.copy_from_slice(chunk);
            pipeline.process_frame(&mut frame);
        }

        // Pass 2: Process audio with learned profile
        let mut processed = Vec::with_capacity(raw_samples.len());
        for chunk in raw_samples.as_chunks::<FRAME_SIZE>().0 {
            frame.copy_from_slice(chunk);
            pipeline.process_frame(&mut frame);
            processed.extend_from_slice(&frame);
        }

        // 5 ms frame analysis (240 samples per frame at 48 kHz)
        const N_5MS: usize = 240;
        let num_frames = processed.len() / N_5MS;
        assert!(num_frames > 20, "Audio too short for sibilance test");

        let mut frame_energy_db = Vec::with_capacity(num_frames);
        for f in 0..num_frames {
            let start = f * N_5MS;
            let slice = &processed[start..start + N_5MS];
            let mean_sq: f32 = slice.iter().map(|&x| x * x).sum::<f32>() / N_5MS as f32;
            frame_energy_db.push(10.0 * (mean_sq + 1e-12).log10());
        }

        let mut sorted_energy = frame_energy_db.clone();
        sorted_energy.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        fn percentile(sorted: &[f32], p: f32) -> f32 {
            if sorted.is_empty() {
                return 0.0;
            }
            let idx = (p / 100.0) * (sorted.len() - 1) as f32;
            let lo = idx.floor() as usize;
            let hi = idx.ceil() as usize;
            let frac = idx - lo as f32;
            sorted[lo] * (1.0 - frac) + sorted[hi] * frac
        }

        let sp80 = percentile(&sorted_energy, 80.0);
        let voiced_mask: Vec<bool> = frame_energy_db.iter().map(|&e| e > sp80 - 20.0).collect();

        let mut voiced_e: Vec<f32> = frame_energy_db
            .iter()
            .zip(voiced_mask.iter())
            .filter(|(_, &v)| v)
            .map(|(&e, _)| e)
            .collect();
        voiced_e.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let voice_lvl = percentile(&voiced_e, 50.0);

        // 4th-order Butterworth bandpass (5000-10000 Hz) at 48000 Hz
        struct Biquad {
            b0: f32,
            b1: f32,
            b2: f32,
            a1: f32,
            a2: f32,
            d1: f32,
            d2: f32,
        }
        impl Biquad {
            fn new(b0: f32, b1: f32, b2: f32, a1: f32, a2: f32) -> Self {
                Self {
                    b0,
                    b1,
                    b2,
                    a1,
                    a2,
                    d1: 0.0,
                    d2: 0.0,
                }
            }
            fn process(&mut self, x: f32) -> f32 {
                let y = self.b0 * x + self.d1;
                self.d1 = self.b1 * x - self.a1 * y + self.d2;
                self.d2 = self.b2 * x - self.a2 * y;
                y
            }
            fn hpf(fc: f32, q: f32, sr: f32) -> Self {
                let w0 = 2.0 * std::f32::consts::PI * fc / sr;
                let cos_w0 = w0.cos();
                let alpha = w0.sin() / (2.0 * q);
                let a0 = 1.0 + alpha;
                let b0 = (1.0 + cos_w0) * 0.5 / a0;
                let b1 = -(1.0 + cos_w0) / a0;
                let b2 = (1.0 + cos_w0) * 0.5 / a0;
                let a1 = -2.0 * cos_w0 / a0;
                let a2 = (1.0 - alpha) / a0;
                Self::new(b0, b1, b2, a1, a2)
            }
            fn lpf(fc: f32, q: f32, sr: f32) -> Self {
                let w0 = 2.0 * std::f32::consts::PI * fc / sr;
                let cos_w0 = w0.cos();
                let alpha = w0.sin() / (2.0 * q);
                let a0 = 1.0 + alpha;
                let b0 = (1.0 - cos_w0) * 0.5 / a0;
                let b1 = (1.0 - cos_w0) / a0;
                let b2 = (1.0 - cos_w0) * 0.5 / a0;
                let a1 = -2.0 * cos_w0 / a0;
                let a2 = (1.0 - alpha) / a0;
                Self::new(b0, b1, b2, a1, a2)
            }
        }

        let mut hpf1 = Biquad::hpf(5000.0, 0.541_196_1, 48000.0);
        let mut hpf2 = Biquad::hpf(5000.0, 1.306_563, 48000.0);
        let mut lpf1 = Biquad::lpf(10000.0, 0.541_196_1, 48000.0);
        let mut lpf2 = Biquad::lpf(10000.0, 1.306_563, 48000.0);

        let mut filtered = Vec::with_capacity(processed.len());
        for &s in &processed {
            let s1 = hpf1.process(s);
            let s2 = hpf2.process(s1);
            let s3 = lpf1.process(s2);
            let s4 = lpf2.process(s3);
            filtered.push(s4);
        }

        let mut hf_energy_db = Vec::with_capacity(num_frames);
        for f in 0..num_frames {
            let start = f * N_5MS;
            let slice = &filtered[start..start + N_5MS];
            let mean_sq: f32 = slice.iter().map(|&x| x * x).sum::<f32>() / N_5MS as f32;
            hf_energy_db.push(10.0 * (mean_sq + 1e-12).log10());
        }

        let mut voiced_he: Vec<f32> = hf_energy_db
            .iter()
            .zip(voiced_mask.iter())
            .filter(|(_, &v)| v)
            .map(|(&e, _)| e)
            .collect();
        voiced_he.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));

        let sib_peak = percentile(&voiced_he, 99.0) - voice_lvl;
        println!(
            "[sibilance_regression] Bos Natural 5-10kHz sibilance peak: {:.2} dB (threshold <= -0.5 dB)",
            sib_peak
        );

        assert!(
            sib_peak <= -0.5,
            "Sibilance peak must be <= -0.5 dB, got {:.2} dB",
            sib_peak
        );

        // Also verify RMS tonal deviation <= 3.0 dB
        use realfft::num_complex::Complex32;
        use realfft::RealFftPlanner;
        const N_FFT: usize = 960;
        const NB_FFT: usize = N_FFT / 2 + 1;
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(N_FFT);
        let mut scratch = fft.make_scratch_vec();
        let mut win = [0.0f32; N_FFT];
        for (i, w) in win.iter_mut().enumerate() {
            *w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N_FFT as f32).cos();
        }
        let mut time = [0.0f32; N_FFT];
        let mut spec_out = [Complex32::new(0.0, 0.0); NB_FFT];
        let mut band_pow = [0.0f64; 8];
        let mut ref_pow = 0.0f64;
        let hz_per_bin = 48000.0 / N_FFT as f32;
        let edges = crate::voice_match::EDGES;
        let r_edges = crate::voice_match::REF;
        let target_db = crate::voice_match::TARGET_DB;

        for w in processed.windows(N_FFT).step_by(480) {
            let energy: f32 = w.iter().map(|&x| x * x).sum::<f32>() / N_FFT as f32;
            if energy < 1e-4 {
                continue;
            }
            for i in 0..N_FFT {
                time[i] = w[i] * win[i];
            }
            let _ = fft.process_with_scratch(&mut time, &mut spec_out, &mut scratch);
            for k in 0..8 {
                let (lo, hi) = edges[k];
                let b0 = (lo / hz_per_bin) as usize;
                let b1 = ((hi / hz_per_bin) as usize).min(NB_FFT - 1);
                let s: f64 = spec_out[b0..b1].iter().map(|c| c.norm_sqr() as f64).sum();
                band_pow[k] += s / (b1 - b0).max(1) as f64;
            }
            let b0 = (r_edges.0 / hz_per_bin) as usize;
            let b1 = (r_edges.1 / hz_per_bin) as usize;
            let s: f64 = spec_out[b0..b1].iter().map(|c| c.norm_sqr() as f64).sum();
            ref_pow += s / (b1 - b0).max(1) as f64;
        }
        let mut sum_sq = 0.0f64;
        for k in 0..8 {
            let measured_db = 10.0 * (band_pow[k] / ref_pow).max(1e-12).log10();
            let delta = measured_db - target_db[k] as f64;
            sum_sq += delta * delta;
        }
        let rms_dev = (sum_sq / 8.0).sqrt() as f32;
        println!(
            "[sibilance_regression] Bos Natural RMS deviation: {:.2} dB (threshold <= 3.0 dB)",
            rms_dev
        );
        assert!(
            rms_dev <= 3.0,
            "RMS tonal deviation must be <= 3.0 dB, got {:.2} dB",
            rms_dev
        );
    }
}
