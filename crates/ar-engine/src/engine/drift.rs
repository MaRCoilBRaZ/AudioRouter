//! Adaptive PI drift controller for clock rate matching.

/// Tuning parameters for [`DriftController`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DriftConfig {
    /// Target source ring buffer fill in milliseconds.
    pub target_ms: f64,
    /// Proportional gain in ppm per millisecond of fill error.
    pub kp_ppm_per_ms: f64,
    /// Integral gain in ppm per (millisecond * second) of fill error.
    pub ki_ppm_per_ms_s: f64,
    /// First-order low-pass filter time constant on fill measurement (seconds).
    pub smoothing_tau_s: f64,
    /// Symmetric clamp magnitude on output correction in ppm.
    pub max_ppm: f64,
}

impl Default for DriftConfig {
    fn default() -> Self {
        Self {
            target_ms: 40.0,
            kp_ppm_per_ms: 140.0,
            ki_ppm_per_ms_s: 10.0,
            smoothing_tau_s: 1.0,
            max_ppm: 3000.0,
        }
    }
}

/// Pure PI controller with low-pass fill filtering and integrator anti-windup.
#[derive(Debug, Clone)]
pub struct DriftController {
    cfg: DriftConfig,
    filtered_fill_ms: Option<f64>,
    integral_ppm: f64,
    correction_ppm: f64,
}

impl DriftController {
    /// Creates a new drift controller with the given configuration.
    pub fn new(cfg: DriftConfig) -> Self {
        Self {
            cfg,
            filtered_fill_ms: None,
            integral_ppm: 0.0,
            correction_ppm: 0.0,
        }
    }

    /// Updates the controller with a new fill observation.
    ///
    /// `fill_ms`: current fill of source audio waiting for this output (ms);
    /// `dt_s`: seconds since the previous call.
    ///
    /// Returns the correction in ppm. POSITIVE = the output must consume source frames FASTER (fill above target).
    pub fn update(&mut self, fill_ms: f64, dt_s: f64) -> f64 {
        if !fill_ms.is_finite() {
            return self.correction_ppm;
        }

        let filtered = match self.filtered_fill_ms {
            Some(prev) => {
                if self.cfg.smoothing_tau_s <= 0.0 {
                    fill_ms
                } else if dt_s.is_finite() && dt_s > 0.0 {
                    let alpha = 1.0 - (-dt_s / self.cfg.smoothing_tau_s).exp();
                    prev + alpha * (fill_ms - prev)
                } else {
                    prev
                }
            }
            None => fill_ms,
        };
        self.filtered_fill_ms = Some(filtered);

        let error = filtered - self.cfg.target_ms;
        let max_ppm = self.cfg.max_ppm.abs();
        let p_term = self.cfg.kp_ppm_per_ms * error;

        if dt_s.is_finite() && dt_s > 0.0 && max_ppm > 0.0 {
            let candidate_i = self.integral_ppm + self.cfg.ki_ppm_per_ms_s * error * dt_s;
            let candidate_out = p_term + candidate_i;
            // Conditional integration anti-windup: freeze integrator while pushing deeper into saturation.
            let saturating_same_dir =
                (candidate_out > max_ppm && error > 0.0) || (candidate_out < -max_ppm && error < 0.0);
            if saturating_same_dir {
                self.integral_ppm = self.integral_ppm.clamp(-max_ppm, max_ppm);
            } else {
                self.integral_ppm = candidate_i.clamp(-max_ppm, max_ppm);
            }
        }

        self.correction_ppm = (p_term + self.integral_ppm).clamp(-max_ppm, max_ppm);
        self.correction_ppm
    }

    /// Returns the most recently computed correction in ppm.
    pub fn correction_ppm(&self) -> f64 {
        self.correction_ppm
    }

    /// Returns the current low-pass filtered fill in milliseconds, if initialized.
    pub fn filtered_fill_ms(&self) -> Option<f64> {
        self.filtered_fill_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sign_positive_above_target_negative_below() {
        let mut high = DriftController::new(DriftConfig::default());
        let corr_high = high.update(50.0, 0.01);
        assert!(corr_high > 0.0, "expected positive correction, got {corr_high}");

        let mut low = DriftController::new(DriftConfig::default());
        let corr_low = low.update(30.0, 0.01);
        assert!(corr_low < 0.0, "expected negative correction, got {corr_low}");
    }

    #[test]
    fn clamps_at_max_ppm() {
        let cfg = DriftConfig::default();
        let mut ctrl = DriftController::new(cfg);
        let c_hi = ctrl.update(1000.0, 0.01);
        assert!((c_hi - cfg.max_ppm).abs() < 1e-9, "got {c_hi}");

        let mut ctrl_lo = DriftController::new(cfg);
        let c_lo = ctrl_lo.update(-500.0, 0.01);
        assert!((c_lo + cfg.max_ppm).abs() < 1e-9, "got {c_lo}");
    }

    #[test]
    fn anti_windup_recovers_within_a_few_seconds() {
        let cfg = DriftConfig::default();
        let mut ctrl = DriftController::new(cfg);

        // Saturate at high fill for 60 simulated seconds.
        for _ in 0..6000 {
            let c = ctrl.update(65.0, 0.01);
            assert!((c - cfg.max_ppm).abs() < 1e-9);
        }

        // Flip error below target and ensure correction leaves the clamp within 3 seconds.
        let mut left_clamp_at_s = None;
        for step in 1..=300 {
            let c = ctrl.update(30.0, 0.01);
            if c < cfg.max_ppm - 1e-6 {
                left_clamp_at_s = Some(step as f64 * 0.01);
                break;
            }
        }
        let elapsed = left_clamp_at_s.expect("controller stayed clamped for over 3 seconds");
        assert!(elapsed <= 3.0, "took too long to leave clamp: {elapsed} s");
    }

    #[test]
    fn closed_loop_simulation_tracks_source_drift() {
        let cfg = DriftConfig::default();
        let dt_s = 0.01;
        let total_steps = 180_000; // 1800 s at 10 ms per step
        let eval_start = 150_000; // last 300 s

        for drift_ppm in [-300.0_f64, -50.0, 0.0, 50.0, 300.0] {
            let mut ctrl = DriftController::new(cfg);
            let mut fill_ms = cfg.target_ms;
            let mut corr_ppm = 0.0;

            // Deterministic xorshift64 PRNG for repeatable +/- 1 ms fill measurement noise.
            let mut rng: u64 = 0x9e37_79b9_7f4a_7c15 ^ (drift_ppm.to_bits());
            let mut next_noise = || -> f64 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                let unit = (rng >> 11) as f64 / ((1u64 << 53) as f64); // [0, 1)
                unit * 2.0 - 1.0 // [-1, +1) ms
            };

            let mut min_fill = f64::INFINITY;
            let mut sum_corr = 0.0;
            let mut sum_fill = 0.0;
            let mut count = 0usize;

            for step in 0..total_steps {
                // Plant: source pushes at (1 + drift*1e-6), output consumes at (1 + corr*1e-6).
                fill_ms += (drift_ppm - corr_ppm) * 1e-3 * dt_s;
                min_fill = min_fill.min(fill_ms);

                let measured = fill_ms + next_noise();
                corr_ppm = ctrl.update(measured, dt_s);

                if step >= eval_start {
                    sum_corr += corr_ppm;
                    sum_fill += fill_ms;
                    count += 1;
                }
            }

            let mean_corr = sum_corr / count as f64;
            let mean_fill = sum_fill / count as f64;
            assert!(
                min_fill >= 5.0,
                "drift={drift_ppm}: fill dipped to {min_fill:.3} ms (< 5 ms)"
            );
            assert!(
                (mean_corr - drift_ppm).abs() <= 5.0,
                "drift={drift_ppm}: mean_corr={mean_corr:.3} out of +/-5 ppm"
            );
            assert!(
                (mean_fill - cfg.target_ms).abs() <= 1.0,
                "drift={drift_ppm}: mean_fill={mean_fill:.3} out of target +/-1 ms"
            );
        }
    }
}
