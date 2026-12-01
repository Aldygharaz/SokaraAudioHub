//! ITU-R BS.1770 K-Weighted VAD-Gated Auto Leveler (Leveler).
//!
//! Solves:
//! - K1 & §2.3-C: Automatic Gain Control to normalize speech loudness to target LUFS
//!   (Standard -18 LUFS, Loud -14 LUFS, Quiet -23 LUFS, or Off).
//! - Anti-pumping: Gain frozen when VAD < 0.4 (speech absent), preventing noise lift.
//! - Slew-rate limited: Moves up at +3 dB/sec, moves down at -8 dB/sec.
//! - Per-sample linear ramp across frames to eliminate zipper noise.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputLoudness {
    Quiet,
    #[default]
    Standard,
    Loud,
    Off,
}

impl OutputLoudness {
    pub fn target_lufs(&self) -> Option<f32> {
        match self {
            OutputLoudness::Quiet => Some(-23.0),
            OutputLoudness::Standard => Some(-18.0),
            OutputLoudness::Loud => Some(-14.0),
            OutputLoudness::Off => None,
        }
    }

    pub fn from_str_loose(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "quiet" => OutputLoudness::Quiet,
            "standard" => OutputLoudness::Standard,
            "loud" => OutputLoudness::Loud,
            "off" => OutputLoudness::Off,
            _ => OutputLoudness::Standard,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            OutputLoudness::Quiet => "Quiet",
            OutputLoudness::Standard => "Standard",
            OutputLoudness::Loud => "Loud",
            OutputLoudness::Off => "Off",
        }
    }
}

/// Biquad filter for BS.1770 K-weighting pre-filter.
#[derive(Debug, Clone)]
struct KWeightBiquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    d1: f32,
    d2: f32,
}

impl KWeightBiquad {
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

    #[inline(always)]
    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.d1;
        self.d1 = self.b1 * x - self.a1 * y + self.d2;
        self.d2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.d1 = 0.0;
        self.d2 = 0.0;
    }
}

/// Auto Level loudness normalizer.
#[derive(Debug, Clone)]
pub struct Leveler {
    kw1: KWeightBiquad, // Stage 1: High shelf filter (~1.5 kHz boost)
    kw2: KWeightBiquad, // Stage 2: RLB high-pass filter (~38 Hz cut)
    ms_acc: f32,
    ms_n: usize,
    blocks: [f32; 4], // 4 x 100 ms blocks for 400 ms sliding window
    bi: usize,
    gain_db: f32,
    target_lufs: f32,
    max_up_db: f32,
    max_down_db: f32,
    up_db_per_s: f32,
    down_db_per_s: f32,
    enabled: bool,
    current_lufs: f32,
}

impl Leveler {
    /// Creates a Leveler targeting standard -18 LUFS at 48 kHz.
    #[allow(clippy::excessive_precision)]
    pub fn new() -> Self {
        // ITU-R BS.1770-4 coefficients at 48 kHz
        let kw1 = KWeightBiquad::new(
            1.53512485958697,
            -2.69169618940638,
            1.19839281085285,
            -1.69065929318241,
            0.73248077421585,
        );
        let kw2 = KWeightBiquad::new(1.0, -2.0, 1.0, -1.99004745483398, 0.99007225036621);

        Self {
            kw1,
            kw2,
            ms_acc: 0.0,
            ms_n: 0,
            blocks: [0.0; 4],
            bi: 0,
            gain_db: 0.0,
            target_lufs: -18.0,
            max_up_db: 14.0,
            max_down_db: 10.0,
            up_db_per_s: 3.0,
            down_db_per_s: 8.0,
            enabled: true,
            current_lufs: -70.0,
        }
    }

    pub fn set_target_lufs(&mut self, target: Option<f32>) {
        match target {
            Some(t) => {
                self.target_lufs = t;
                self.enabled = true;
            }
            None => {
                self.enabled = false;
                self.gain_db = 0.0;
            }
        }
    }

    pub fn set_mode(&mut self, loudness: OutputLoudness) {
        self.set_target_lufs(loudness.target_lufs());
    }

    pub fn current_gain_db(&self) -> f32 {
        self.gain_db
    }

    pub fn measured_lufs(&self) -> f32 {
        self.current_lufs
    }

    pub fn reset(&mut self) {
        self.kw1.reset();
        self.kw2.reset();
        self.ms_acc = 0.0;
        self.ms_n = 0;
        self.blocks = [0.0; 4];
        self.bi = 0;
        self.gain_db = 0.0;
        self.current_lufs = -70.0;
    }

    /// Processes exactly 480 samples in internal scale `[-32768.0, 32768.0]`.
    /// Zero allocation in audio loop.
    pub fn process(&mut self, frame: &mut [f32; 480], vad: f32) {
        // 1. Measure K-weighted loudness on normalized samples [-1.0, 1.0]
        const INV_32768: f32 = 1.0 / 32768.0;
        let mut s = 0.0f32;
        for &x in frame.iter() {
            let x_norm = x * INV_32768;
            let y = self.kw2.process(self.kw1.process(x_norm));
            s += y * y;
        }

        self.ms_acc += s;
        self.ms_n += 480;

        // 100 ms block = 4800 samples at 48 kHz
        if self.ms_n >= 4800 {
            self.blocks[self.bi] = self.ms_acc / self.ms_n as f32;
            self.bi = (self.bi + 1) % 4;
            self.ms_acc = 0.0;
            self.ms_n = 0;
        }

        let ms = (self.blocks[0] + self.blocks[1] + self.blocks[2] + self.blocks[3]) * 0.25;
        let lufs = if ms > 1e-12 {
            -0.691 + 10.0 * ms.log10()
        } else {
            -70.0
        };
        self.current_lufs = lufs;

        if !self.enabled {
            return;
        }

        let prev_gain_db = self.gain_db;

        // 2. Adjust target gain only during confident speech (vad >= 0.6) and valid speech signal
        if vad >= 0.6 && lufs > -70.0 {
            let want = (self.target_lufs - lufs).clamp(-self.max_down_db, self.max_up_db);
            let dt = 480.0 / 48000.0; // 0.01s (10 ms)
            let step = if want > self.gain_db {
                self.up_db_per_s * dt
            } else {
                -self.down_db_per_s * dt
            };

            self.gain_db = if (want - self.gain_db).abs() <= step.abs() {
                want
            } else {
                self.gain_db + step
            };
        }
        // Silence (vad < 0.4): gain_db remains frozen (anti-pumping)

        // 3. Apply smooth linear gain ramp across the 480 samples
        let g_start = 10.0f32.powf(prev_gain_db / 20.0);
        let g_end = 10.0f32.powf(self.gain_db / 20.0);
        let g_step = (g_end - g_start) / 480.0;

        let mut g = g_start;
        for x in frame.iter_mut() {
            *x *= g;
            g += g_step;
        }
    }
}

impl Default for Leveler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_leveler_boosts_quiet_speech() {
        let mut leveler = Leveler::new();
        leveler.set_target_lufs(Some(-18.0));

        // Create a quiet sine wave (~ -30 LUFS)
        let mut frame = [0.0f32; 480];
        for (i, sample) in frame.iter_mut().enumerate() {
            let phase = 2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48000.0;
            *sample = phase.sin() * 1000.0; // peak 1000 out of 32768 (~ -30 dBFS)
        }

        // Run for 3 seconds of active speech (300 frames)
        for _ in 0..300 {
            let mut f = frame;
            leveler.process(&mut f, 0.9); // confident speech VAD
        }

        // Gain should have increased to boost level towards -18 LUFS
        assert!(
            leveler.current_gain_db() > 5.0,
            "Gain should increase for quiet speech"
        );
    }

    #[test]
    fn test_leveler_freezes_during_silence() {
        let mut leveler = Leveler::new();
        leveler.set_target_lufs(Some(-18.0));
        leveler.gain_db = 4.0;

        let mut silence = [0.0f32; 480];

        // Process 100 frames (1 second) of complete silence with VAD = 0.0
        for _ in 0..100 {
            leveler.process(&mut silence, 0.0);
        }

        // Gain must remain completely frozen at 4.0 dB (anti-pumping)
        assert!((leveler.current_gain_db() - 4.0).abs() < 1e-4);

        // Also test with VAD = 0.35 (< 0.4)
        for _ in 0..100 {
            leveler.process(&mut silence, 0.35);
        }
        assert!((leveler.current_gain_db() - 4.0).abs() < 1e-4);
    }
}
