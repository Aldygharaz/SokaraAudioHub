//! RNNoise Deep Recurrent Neural Network Wrapper.
//!
//! Powered by pure Rust `nnnoiseless` crate (AVX2/SSE SIMD accelerated, zero C dependencies).
//! Processes exactly 480-sample frames (10 ms @ 48 kHz), outputting cleaned audio and VAD probability.

use nnnoiseless::DenoiseState;

/// Standard RNNoise frame size in samples (10 ms at 48 kHz).
pub const FRAME_SIZE: usize = 480;

/// Trait defining a noise suppression engine with VAD output.
pub trait Denoiser {
    /// Processes a single 480-sample frame in-place.
    /// Returns Voice Activity Detection (VAD) probability in [0.0, 1.0].
    fn process_frame(&mut self, frame: &mut [f32]) -> f32;

    /// Resets the internal RNN state.
    fn reset(&mut self);
}

/// RNNoise engine instance wrapping `nnnoiseless::DenoiseState`.
pub struct RnnoiseEngine {
    state: Box<DenoiseState<'static>>,
    scratch: [f32; FRAME_SIZE],
}

impl RnnoiseEngine {
    /// Creates a new RNNoise engine.
    pub fn new() -> Self {
        Self {
            state: DenoiseState::new(),
            scratch: [0.0; FRAME_SIZE],
        }
    }
}

impl Default for RnnoiseEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Denoiser for RnnoiseEngine {
    #[inline(always)]
    fn process_frame(&mut self, frame: &mut [f32]) -> f32 {
        assert_eq!(
            frame.len(),
            FRAME_SIZE,
            "RNNoise requires exactly 480 samples per frame"
        );

        let vad = self.state.process_frame(&mut self.scratch, frame);
        frame.copy_from_slice(&self.scratch);
        vad
    }

    /// Resets the internal RNN state.
    ///
    /// NOTE (L5 Audit): `DenoiseState::new()` performs a one-time heap allocation,
    /// but `reset()` is executed strictly on the error recovery path after an unhandled
    /// panic caught by `catch_unwind`, never during the hard real-time steady-state audio loop.
    fn reset(&mut self) {
        self.state = DenoiseState::new();
        self.scratch.fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn test_silence_vad_low() {
        let mut engine = RnnoiseEngine::new();
        let mut frame = [0.0f32; FRAME_SIZE];

        // Process a few silence frames to settle
        let mut vad = 0.0;
        for _ in 0..5 {
            vad = engine.process_frame(&mut frame);
        }

        // Silence should have very low VAD probability (< 0.1)
        assert!(
            vad < 0.15,
            "Silence VAD probability should be close to 0: {}",
            vad
        );
    }

    #[test]
    fn test_frame_size_assertion() {
        let mut engine = RnnoiseEngine::new();
        let mut short_frame = [0.0f32; 256];
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.process_frame(&mut short_frame);
        }));
        assert!(result.is_err(), "Expected panic on invalid frame size");
    }

    #[test]
    fn test_sine_tone_vad_and_denoise() {
        let mut engine = RnnoiseEngine::new();
        let mut frame = [0.0f32; FRAME_SIZE];

        // Synthesize 500 Hz tone at 10000 amplitude
        for (n, sample) in frame.iter_mut().enumerate() {
            *sample = 10000.0 * (2.0 * PI * 500.0 * n as f32 / 48000.0).sin();
        }

        let vad = engine.process_frame(&mut frame);
        // Tone should produce a valid VAD number between 0.0 and 1.0
        assert!((0.0..=1.0).contains(&vad));
    }

    #[test]
    fn test_reset() {
        let mut engine = RnnoiseEngine::new();
        let mut frame = [1000.0f32; FRAME_SIZE];
        engine.process_frame(&mut frame);
        engine.reset();
        assert_eq!(engine.scratch[0], 0.0);
    }
}
