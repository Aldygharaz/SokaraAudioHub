//! # Sokara Core DSP Engine
//!
//! Hard real-time, no-allocation DSP engine for Sokara Audio Hub:
//! - RNNoise neural voice isolation (`nnnoiseless`)
//! - Sub-sonic DC blocker
//! - Smart channel selector & clip detector (Input stage)
//! - Preamp gain (-12..+24 dB) & soft-knee tanh saturation guard
//! - 2nd-order Butterworth HPF (60..100 Hz per preset)
//! - VAD-driven Schmitt trigger noise gate / expander
//! - 4-Band Studio Biquad EQ v2 (DF2T)
//! - Feed-forward soft-knee studio compressor
//! - ITU-R BS.1770 K-weighted Auto Leveler
//! - Lookahead brickwall limiter (zero clamp hits)
//! - Lock-free thread-safe parameter synchronization

pub mod compressor;
pub mod convert;
pub mod dc_blocker;
pub mod deesser;
pub mod dehum;
pub mod denoiser;
pub mod dereverb;
pub mod eq;
pub mod gate;
pub mod input_stage;
pub mod leveler;
pub mod limiter;
pub mod params;
pub mod pipeline;
pub mod presets;
pub mod soft_knee;
pub mod voice_match;

// Re-export common public types
pub use compressor::Compressor;
pub use convert::{slice_to_internal, slice_to_public, to_internal, to_public, INV_SCALE, SCALE};
pub use dc_blocker::SubSonicDCBlocker;
pub use deesser::DeEsser;
pub use dehum::{DeHum, HumMode};
pub use denoiser::{Denoiser, RnnoiseEngine, FRAME_SIZE};
pub use dereverb::DeReverb;
pub use eq::{BiquadFilter, FourBandEq};
pub use gate::{GateMode, VadGate};
pub use input_stage::{ChannelMode, ClipDetector, SmartChannelSelector};
pub use leveler::{Leveler, OutputLoudness};
pub use limiter::{Limiter, LOOKAHEAD_SAMPLES};
pub use params::{AtomicF32, DspParamsSnapshot, SharedParams};
pub use pipeline::{DspPipeline, RNN_DELAY};
pub use presets::{CompConfig, PresetConfig, PresetId};
pub use soft_knee::PreampSoftKnee;
pub use voice_match::VoiceMatch;
