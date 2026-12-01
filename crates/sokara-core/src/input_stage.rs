//! Input Stage Processing: Smart Channel Selection, Input Trim, and Clip Detection.
//!
//! Solves:
//! - S5: Smart Channel Select for multi-channel inputs. Prevents -6 dB loss on stereo mics
//!   with only one active channel by automatically detecting dead channels.
//! - S18 & K6: Input clip detection (> 20 samples with |x| >= 0.999 in 1 second).
//! - Input Trim: -12.0 dB to +24.0 dB amplification before RNNoise.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ChannelMode {
    #[default]
    Average,
    LeftOnly,
    RightOnly,
}

impl ChannelMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ChannelMode::Average => "Stereo average",
            ChannelMode::LeftOnly => "Left only",
            ChannelMode::RightOnly => "Right only",
        }
    }
}

/// Smart channel selector tracking per-channel energy with EMA.
#[derive(Debug, Clone)]
pub struct SmartChannelSelector {
    rms: [f32; 2],
    mode: ChannelMode,
    hold_samples: usize,
    required_hold: usize,
    carry: [f32; 8],
    carry_len: usize,
}

impl SmartChannelSelector {
    pub fn new() -> Self {
        Self {
            rms: [0.0, 0.0],
            mode: ChannelMode::Average,
            hold_samples: 0,
            required_hold: 96_000, // 2 seconds at 48 kHz
            carry: [0.0; 8],
            carry_len: 0,
        }
    }

    pub fn mode(&self) -> ChannelMode {
        self.mode
    }

    pub fn reset(&mut self) {
        self.rms = [0.0, 0.0];
        self.mode = ChannelMode::Average;
        self.hold_samples = 0;
        self.carry = [0.0; 8];
        self.carry_len = 0;
    }

    /// Downmixes multi-channel interleaved float audio into mono using smart channel selection.
    /// In `LeftOnly` or `RightOnly` mode, the single active channel is used directly at 100% level
    /// (preventing the -6 dB loss of naive stereo downmixing).
    pub fn downmix(
        &mut self,
        interleaved: &[f32],
        channels: usize,
        mono_out: &mut Vec<f32>,
    ) -> usize {
        mono_out.clear();
        if channels <= 1 {
            mono_out.extend_from_slice(interleaved);
            return interleaved.len();
        }

        let ch = channels.min(8);
        debug_assert_eq!((self.carry_len + interleaved.len()) % channels, 0);

        let total_samples = self.carry_len + interleaved.len();
        let total_frames = total_samples / channels;
        mono_out.reserve(total_frames);

        let mut offset = 0;
        // If we have carry samples, fill a temporary frame first
        if self.carry_len > 0 {
            let needed = channels - self.carry_len;
            if interleaved.len() >= needed {
                for (i, &sample) in interleaved.iter().take(needed).enumerate() {
                    if self.carry_len + i < 8 {
                        self.carry[self.carry_len + i] = sample;
                    }
                }
                offset = needed;
                self.carry_len = 0;
                let l = self.carry[0];
                let r = self.carry[1];
                self.rms[0] = 0.9995 * self.rms[0] + 0.0005 * (l * l);
                self.rms[1] = 0.9995 * self.rms[1] + 0.0005 * (r * r);
                let s = match self.mode {
                    ChannelMode::Average => 0.5 * (l + r),
                    ChannelMode::LeftOnly => l,
                    ChannelMode::RightOnly => r,
                };
                mono_out.push(s);
            } else {
                for &s in interleaved {
                    if self.carry_len < 8 {
                        self.carry[self.carry_len] = s;
                        self.carry_len += 1;
                    }
                }
                return 0;
            }
        }

        let remaining = &interleaved[offset..];
        let n = remaining.len() / channels;
        for i in 0..n {
            let l = remaining[i * channels];
            let r = remaining[i * channels + 1];

            // EMA per channel with alpha = 0.0005
            self.rms[0] = 0.9995 * self.rms[0] + 0.0005 * (l * l);
            self.rms[1] = 0.9995 * self.rms[1] + 0.0005 * (r * r);

            let s = match self.mode {
                ChannelMode::Average => 0.5 * (l + r),
                ChannelMode::LeftOnly => l,
                ChannelMode::RightOnly => r,
            };
            mono_out.push(s);
        }

        // Store any remaining samples in carry
        let rem_start = n * channels;
        let rem_samples = &remaining[rem_start..];
        self.carry_len = rem_samples.len().min(ch);
        self.carry[..self.carry_len].copy_from_slice(&rem_samples[..self.carry_len]);

        let dl = 10.0 * self.rms[0].max(1e-12).log10();
        let dr = 10.0 * self.rms[1].max(1e-12).log10();

        let want = if dl - dr > 12.0 {
            ChannelMode::LeftOnly
        } else if dr - dl > 12.0 {
            ChannelMode::RightOnly
        } else {
            ChannelMode::Average
        };

        let frames_produced = mono_out.len();
        if want != self.mode {
            self.hold_samples += frames_produced;
            if self.hold_samples >= self.required_hold {
                self.mode = want;
                self.hold_samples = 0;
            }
        } else {
            self.hold_samples = 0;
        }

        frames_produced
    }
}

impl Default for SmartChannelSelector {
    fn default() -> Self {
        Self::new()
    }
}

/// Rolling 1-second input clip detector.
#[derive(Debug, Clone)]
pub struct ClipDetector {
    clip_count_1s: u32,
    window_samples: usize,
    total_clips: u64,
    is_clipping: bool,
}

impl ClipDetector {
    pub fn new() -> Self {
        Self {
            clip_count_1s: 0,
            window_samples: 0,
            total_clips: 0,
            is_clipping: false,
        }
    }

    pub fn reset(&mut self) {
        self.clip_count_1s = 0;
        self.window_samples = 0;
        self.total_clips = 0;
        self.is_clipping = false;
    }

    pub fn process_samples(&mut self, samples: &[f32]) {
        for &s in samples {
            if s.abs() >= 0.999 {
                self.clip_count_1s += 1;
                self.total_clips += 1;
            }
            self.window_samples += 1;
            if self.window_samples >= 48_000 {
                self.is_clipping = self.clip_count_1s > 20;
                self.clip_count_1s = 0;
                self.window_samples = 0;
            }
        }
    }

    pub fn is_clipping(&self) -> bool {
        self.is_clipping
    }

    pub fn total_clips(&self) -> u64 {
        self.total_clips
    }
}

impl Default for ClipDetector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_smart_channel_selector_dead_channel() {
        let mut selector = SmartChannelSelector::new();
        // Force fast transition for testing
        selector.required_hold = 100;

        // Stereo signal: Left = 0.5, Right = 0.0
        let stereo: Vec<f32> = (0..500).flat_map(|_| vec![0.5, 0.0]).collect();
        let mut mono = Vec::new();

        // Initial chunks: mode is Average -> 0.25 (-6 dB)
        selector.downmix(&stereo[..100], 2, &mut mono);
        assert_eq!(selector.mode(), ChannelMode::Average);

        // Feed enough samples to trigger hold condition
        for chunk in stereo.chunks(100) {
            selector.downmix(chunk, 2, &mut mono);
        }

        // Now mode should be LeftOnly
        assert_eq!(selector.mode(), ChannelMode::LeftOnly);

        // When LeftOnly, mono output should equal Left channel (0.5), NOT 0.25!
        selector.downmix(&[0.5, 0.0], 2, &mut mono);
        assert!((mono[0] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn test_clip_detector_trigger() {
        let mut detector = ClipDetector::new();
        // Feed 25 clipped samples in a 48,000 sample frame
        let mut frame = vec![0.1f32; 48000];
        for sample in frame.iter_mut().take(25) {
            *sample = 1.0;
        }

        detector.process_samples(&frame);
        assert!(detector.is_clipping());
        assert_eq!(detector.total_clips(), 25);
    }
}
