//! Clock drift compensation and buffer fill monitor.
//!
//! Because input (physical mic) and output (virtual mic/VB-Cable) run on separate hardware clocks,
//! their sample rates will inevitably drift slightly over time (typically 5 to 50 ppm).
//! This module provides a PI (Proportional-Integral) controller to adjust the resampling ratio
//! or smoothly nudge sample alignment at zero-crossings without audible artifacts.

/// PI Controller for audio clock drift compensation.
#[derive(Debug, Clone)]
pub struct DriftController {
    target_fill_samples: usize,
    integral: f32,
    kp: f32,
    ki: f32,
    max_adjustment: f32,
    last_error: f32,
}

impl DriftController {
    /// Creates a new drift controller with target fill level in samples.
    ///
    /// For a 48 kHz stream with 480-sample frames, 2 frames = 960 samples target buffer.
    pub fn new(target_fill_samples: usize) -> Self {
        Self {
            target_fill_samples,
            integral: 0.0,
            kp: 0.000002,          // Proportional gain (subtle adjustment)
            ki: 0.0000001,         // Integral gain (prevents steady-state error)
            max_adjustment: 0.001, // Limit ratio change to +/- 0.1% (transparent to human ear)
            last_error: 0.0,
        }
    }

    /// Updates the controller with current buffer fill level and returns resample ratio delta.
    ///
    /// - Positive return value means buffer is over-filling: speed up consumption / downsample slightly.
    /// - Negative return value means buffer is emptying: slow down consumption / upsample slightly.
    pub fn update(&mut self, current_fill_samples: usize) -> f32 {
        let error = (current_fill_samples as f32) - (self.target_fill_samples as f32);
        self.integral = (self.integral + error).clamp(-10000.0, 10000.0);
        self.last_error = error;

        let correction = self.kp * error + self.ki * self.integral;
        correction.clamp(-self.max_adjustment, self.max_adjustment)
    }

    /// v20: true when the PI output is pinned at its limit (for Diagnostics only).
    /// Behaviour of the controller itself is the proven v17 one (kp 2e-6, ki 1e-7, +/-0.1%).
    pub fn is_saturated(&self) -> bool {
        let c = self.kp * self.last_error + self.ki * self.integral;
        c.abs() >= self.max_adjustment * 0.98
    }

    /// Returns the target fill in samples.
    pub fn target_fill(&self) -> usize {
        self.target_fill_samples
    }

    /// Resets the integral accumulator.
    pub fn reset(&mut self) {
        self.integral = 0.0;
        self.last_error = 0.0;
    }

    /// Returns the latest buffer error (current - target).
    pub fn last_error(&self) -> f32 {
        self.last_error
    }
}

/// Nudge sample buffer at a zero-crossing to prevent pop/click when dropping or duplicating a sample.
pub fn nudge_at_zero_crossing(buffer: &mut Vec<f32>, duplicate: bool) -> bool {
    if buffer.len() < 2 {
        return false;
    }

    // Find the best zero-crossing (lowest combined amplitude)
    let mut best_idx = None;
    let mut best_amp = f32::MAX;

    for i in 0..(buffer.len() - 1) {
        let s0 = buffer[i];
        let s1 = buffer[i + 1];

        if s0 * s1 <= 0.0 {
            let amp = s0.abs() + s1.abs();
            if amp < best_amp {
                best_amp = amp;
                best_idx = Some(i);
            }
        }
    }

    if let Some(i) = best_idx {
        if duplicate {
            let mid = (buffer[i] + buffer[i + 1]) * 0.5;
            buffer.insert(i + 1, mid);
        } else {
            buffer.remove(i);
        }
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_drift_controller_converges() {
        let mut ctrl = DriftController::new(960);

        // Buffer over-filling (1200 samples) -> positive correction
        let corr = ctrl.update(1200);
        assert!(corr > 0.0);
        assert!(corr <= 0.001);

        // Buffer under-filling (700 samples) -> negative correction
        let corr_under = ctrl.update(700);
        assert!(corr_under < corr);
    }

    #[test]
    fn test_zero_crossing_nudge() {
        let mut buf = vec![0.5, 0.2, -0.01, 0.02, 0.4, 0.8, -0.01, 0.03, 0.5];
        let len_orig = buf.len();

        let dup_ok = nudge_at_zero_crossing(&mut buf, true);
        assert!(dup_ok);
        assert_eq!(buf.len(), len_orig + 1);

        let del_ok = nudge_at_zero_crossing(&mut buf, false);
        assert!(del_ok);
        assert_eq!(buf.len(), len_orig);
    }

    /// Simulates clock drift over 10 minutes (60,000 frames @ 10ms/frame).
    /// Returns (final_fill, min_fill, max_fill, underruns, overruns).
    fn run_clock_drift_simulation(
        ppm_offset: f64,
        correct_sign: bool,
    ) -> (f64, f64, f64, usize, usize) {
        let target_fill = 960.0f64;
        let ring_capacity = 16384.0f64;
        let mut ctrl = DriftController::new(target_fill as usize);
        let mut current_fill = target_fill;
        let mut min_fill = current_fill;
        let mut max_fill = current_fill;
        let mut underruns = 0;
        let mut overruns = 0;
        let mut resample_ratio = 1.0f64;

        // 60,000 frames = 600 seconds = 10 minutes
        for frame in 0..60_000 {
            // DAC consumption rate with ppm_offset
            let consumed = 480.0 * (1.0 + ppm_offset * 1e-6);

            // Resampler production rate into output ring
            let produced = 480.0 * resample_ratio;

            current_fill = current_fill + produced - consumed;

            if current_fill < 0.0 {
                underruns += 1;
                current_fill = 0.0;
            } else if current_fill > ring_capacity {
                overruns += 1;
                current_fill = ring_capacity;
            }

            if current_fill < min_fill {
                min_fill = current_fill;
            }
            if current_fill > max_fill {
                max_fill = current_fill;
            }

            // Update PI controller every 5 frames (~50 ms)
            if frame % 5 == 0 {
                let corr = ctrl.update(current_fill.round() as usize);
                if correct_sign {
                    // N1 FIX: (1.0 - corr)
                    resample_ratio = 1.0 - corr as f64;
                } else {
                    // Old buggy sign: (1.0 + corr)
                    resample_ratio = 1.0 + corr as f64;
                }
            }
        }

        (current_fill, min_fill, max_fill, underruns, overruns)
    }

    #[test]
    fn test_drift_two_clocks_simulation_n1_fix() {
        // Test +50 ppm (DAC consumes faster, buffer drains without compensation)
        let (final_fill_pos, min_pos, max_pos, under_pos, over_pos) =
            run_clock_drift_simulation(50.0, true);
        assert_eq!(under_pos, 0, "Expected 0 underruns with N1 fix (+50 ppm)");
        assert_eq!(over_pos, 0, "Expected 0 overruns with N1 fix (+50 ppm)");
        assert!(
            (final_fill_pos - 960.0).abs() < 480.0,
            "Buffer fill drifted too far: {}",
            final_fill_pos
        );
        let _ = (min_pos, max_pos);

        // Test -50 ppm (DAC consumes slower, buffer fills without compensation)
        let (final_fill_neg, min_neg, max_neg, under_neg, over_neg) =
            run_clock_drift_simulation(-50.0, true);
        assert_eq!(under_neg, 0, "Expected 0 underruns with N1 fix (-50 ppm)");
        assert_eq!(over_neg, 0, "Expected 0 overruns with N1 fix (-50 ppm)");
        assert!(
            (final_fill_neg - 960.0).abs() < 480.0,
            "Buffer fill drifted too far: {}",
            final_fill_neg
        );
        let _ = (min_neg, max_neg);
    }

    #[test]
    fn test_drift_old_sign_diverges_proving_bug_n1() {
        // Proves that with old buggy sign (1.0 + corr), the controller diverges!
        // At +50 ppm, buffer completely drains to 0 (underrun)
        let (final_fill, _min, _max, underruns, _overruns) =
            run_clock_drift_simulation(50.0, false);
        assert!(
            underruns > 0 || final_fill < 10.0,
            "Old sign should have caused buffer starvation / underrun"
        );

        // At -50 ppm, buffer completely overfills to max capacity (overrun)
        let (_final_fill_neg, _min_neg, _max_neg, _under_neg, overruns) =
            run_clock_drift_simulation(-50.0, false);
        assert!(
            overruns > 0,
            "Old sign should have caused buffer overflow / overrun"
        );
    }

    #[test]
    fn test_v20_saturation_flag_only_reports() {
        let mut c = DriftController::new(960);
        for _ in 0..100 {
            c.update(16000);
        }
        assert!(c.is_saturated());
        c.reset();
        c.update(960);
        assert!(!c.is_saturated());
    }
}
