//! Voice Activity Detection (VAD) Driven Noise Gate and Expander.
//!
//! Features:
//! - Schmitt Trigger Hysteresis: Opens when VAD >= 0.35, closes when VAD < 0.22.
//! - Hold Time: Holds open for 20 frames (200 ms) after speech stops to avoid cutting word endings.
//! - Slew Rate Limiting: Opens smoothly in 5 ms (attack), closes gently in 120 ms (release).
//! - Operating Modes: Hard Gate (floor -30 dB) or Smooth Expander (range -10 to -25 dB per preset), plus Off.

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum GateMode {
    Off,
    Gate,
    #[default]
    Expander,
}

#[derive(Debug, Clone)]
pub struct VadGate {
    mode: GateMode,
    gain: f32,
    target: f32,
    floor: f32,
    expander_range_db: f32,
    hold_frames: usize,
    hold: usize,
    up: f32,
    down: f32,
    sample_rate: f32,
}

impl VadGate {
    /// Creates a new VadGate with specified mode at 48 kHz.
    pub fn new(mode: GateMode) -> Self {
        Self::with_sample_rate(mode, 48000.0)
    }

    /// Creates a new VadGate with specified mode and sample rate.
    pub fn with_sample_rate(mode: GateMode, sample_rate: f32) -> Self {
        let expander_range_db = -15.0; // Standard default -15 dB
        let floor = match mode {
            GateMode::Gate => 0.0316, // ~ -30 dB
            GateMode::Expander => 10.0f32.powf(expander_range_db / 20.0),
            GateMode::Off => 1.0, // 0 dB
        };

        let rel_s = match mode {
            GateMode::Expander => 0.080,
            _ => 0.120,
        };

        Self {
            mode,
            gain: floor,
            target: floor,
            floor,
            expander_range_db,
            hold_frames: 20, // 200 ms at 10 ms/frame
            hold: 0,
            up: 1.0 / (0.005 * sample_rate), // open in 5 ms
            down: (1.0 - floor).max(0.01) / (rel_s * sample_rate), // close in 80 ms for expander
            sample_rate,
        }
    }

    /// Sets operating mode and updates gain target/floor.
    pub fn set_mode(&mut self, mode: GateMode) {
        self.mode = mode;
        self.recompute_floor();
    }

    /// Sets the attenuation floor for Expander mode in dB (e.g., -10.0 to -25.0 dB).
    pub fn set_expander_range_db(&mut self, range_db: f32) {
        self.expander_range_db = range_db.min(0.0);
        if self.mode == GateMode::Expander {
            self.recompute_floor();
        }
    }

    fn recompute_floor(&mut self) {
        self.floor = match self.mode {
            GateMode::Gate => 0.0316,
            GateMode::Expander => 10.0f32.powf(self.expander_range_db / 20.0),
            GateMode::Off => 1.0,
        };
        let rel_s = match self.mode {
            GateMode::Expander => 0.080,
            _ => 0.120,
        };
        self.down = (1.0 - self.floor).max(0.01) / (rel_s * self.sample_rate);
        if self.mode == GateMode::Off {
            self.target = 1.0;
            self.gain = 1.0;
        } else if self.gain < self.floor {
            self.gain = self.floor;
            self.target = self.floor;
        }
    }

    /// Returns the current GateMode.
    pub fn mode(&self) -> GateMode {
        self.mode
    }

    /// Returns current linear gain.
    pub fn current_gain(&self) -> f32 {
        self.gain
    }

    /// Resets gate state to default closed floor.
    pub fn reset(&mut self) {
        self.gain = self.floor;
        self.target = self.floor;
        self.hold = 0;
    }

    /// Updates gate open/close target based on VAD probability for this frame.
    pub fn update_vad(&mut self, vad: f32) {
        if self.mode == GateMode::Off {
            return;
        }

        if vad >= 0.35 {
            // Speech detected: open gate and reset hold counter
            self.target = 1.0;
            self.hold = self.hold_frames;
        } else if vad < 0.22 {
            // Silence / noise: count down hold frames before closing
            if self.hold > 0 {
                self.hold -= 1;
            } else {
                self.target = self.floor;
            }
        }
        // In hysteresis zone [0.22, 0.35), retain previous target and hold
    }

    /// Processes an audio buffer in-place with slew rate smoothing.
    pub fn process(&mut self, b: &mut [f32]) {
        if self.mode == GateMode::Off {
            return;
        }

        for s in b.iter_mut() {
            if self.gain < self.target {
                self.gain = (self.gain + self.up).min(self.target);
            } else if self.gain > self.target {
                self.gain = (self.gain - self.down).max(self.target);
            }
            *s *= self.gain;
        }
    }
}

impl Default for VadGate {
    fn default() -> Self {
        Self::new(GateMode::Expander)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gate_mode_off_passthrough() {
        let mut gate = VadGate::new(GateMode::Off);
        let mut buf = vec![1000.0, -2000.0, 500.0];
        gate.update_vad(0.0);
        gate.process(&mut buf);
        assert_eq!(buf[0], 1000.0);
        assert_eq!(buf[1], -2000.0);
        assert_eq!(buf[2], 500.0);
    }

    #[test]
    fn test_schmitt_trigger_hysteresis_and_hold() {
        let mut gate = VadGate::new(GateMode::Expander);
        gate.set_expander_range_db(-20.0);
        assert!((gate.floor - 0.1).abs() < 1e-4);

        // Frame 1: VAD 0.1 (silence) -> gate target remains floor
        gate.update_vad(0.1);
        assert!((gate.target - 0.1).abs() < 1e-4);

        // Frame 2: VAD 0.4 (speech detected) -> opens target to 1.0, hold = 20
        gate.update_vad(0.4);
        assert_eq!(gate.target, 1.0);
        assert_eq!(gate.hold, 20);

        // Frame 3: VAD in hysteresis deadband (0.28) -> remains open
        gate.update_vad(0.28);
        assert_eq!(gate.target, 1.0);
        assert_eq!(gate.hold, 20);

        // Speech stops (VAD < 0.22). Test hold duration
        for expected_hold in (0..20).rev() {
            gate.update_vad(0.10);
            assert_eq!(gate.hold, expected_hold);
            assert_eq!(gate.target, 1.0, "Should hold open for 20 frames");
        }

        // 21st frame of silence: hold is 0, now target transitions to floor
        gate.update_vad(0.10);
        assert!((gate.target - 0.1).abs() < 1e-4);
    }

    #[test]
    fn test_slew_rate_smoothing() {
        let mut gate = VadGate::new(GateMode::Gate);
        gate.gain = gate.floor;
        gate.target = 1.0;

        // Process 10 samples
        let mut buf = vec![1000.0; 10];
        gate.process(&mut buf);

        // Gain should ramp up smoothly, not jump instantaneously
        assert!(gate.gain > gate.floor);
        assert!(gate.gain < 1.0);
        for i in 1..10 {
            assert!(buf[i] > buf[i - 1], "Gain should increase monotonically");
        }
    }
}
