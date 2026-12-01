//! # sokara-audio
//!
//! Real-time hardware audio I/O, WASAPI stream management, SPSC lock-free ring buffer,
//! clock drift compensation, and Windows MMCSS/FTZ/DAZ optimizations.

pub mod chime;
pub mod devices;
pub mod drift;
pub mod engine;
pub mod format;
pub mod monitor;
pub mod pull;
pub mod recorder;
pub mod spectrum;
pub mod win_rt;

pub use chime::{make_two_tone, play_mute_chime};
pub use devices::{AudioDeviceInfo, DeviceManager, DevicePairError};
pub use drift::DriftController;
pub use engine::{AudioEngine, EngineState, EngineTelemetry, Telemetry};
pub use format::{
    downmix_to_mono, mono_f32_to_pcm_i16, pcm_i16_to_mono_f32, AudioRateConverter, FrameAccumulator,
};
pub use monitor::{MonitorConfig, MonitorController, MonitorSource, MonitorStatus};
pub use pull::{pop_aligned, push_all_or_nothing, PullResampler};
pub use recorder::{
    compute_lufs, compute_peak_db, compute_snr_improvement, compute_tone_metrics,
    compute_waveform_peaks, count_clips, create_lufs_matched, create_lufs_matched_with_status,
    encode_wav_pcm16, get_recordings_dir, write_wav_pcm16, LiveRecorder, RecorderLease,
};
pub use spectrum::SpectrumAnalyzer;
pub use win_rt::{
    set_audio_thread_priority, set_background_thread, set_ftz_daz, MmcssGuard, TimerResolutionGuard,
};

pub use cpal;
pub use rtrb;
