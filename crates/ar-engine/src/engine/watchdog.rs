//! Pure QPC stall watchdog for render and capture stream progress checks.

/// Tracks forward audio I/O progress against a fixed timeout in seconds.
#[derive(Debug, Clone, Copy)]
pub struct StallWatchdog {
    timeout_s: f64,
    last_progress_s: f64,
}

impl StallWatchdog {
    /// Creates a watchdog starting at `start_s` that triggers after `timeout_s` without progress.
    pub fn new(timeout_s: f64, start_s: f64) -> Self {
        Self {
            timeout_s: timeout_s.max(0.0),
            last_progress_s: start_s,
        }
    }

    /// Marks forward progress at `now_s`.
    pub fn mark_progress(&mut self, now_s: f64) {
        if now_s.is_finite() && now_s > self.last_progress_s {
            self.last_progress_s = now_s;
        }
    }

    /// Returns `true` once `now_s - last_progress_s >= timeout_s`.
    pub fn is_stalled(&self, now_s: f64) -> bool {
        now_s.is_finite() && (now_s - self.last_progress_s) >= self.timeout_s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_stall_detected_after_three_seconds() {
        let mut wd = StallWatchdog::new(3.0, 100.0);
        assert!(!wd.is_stalled(100.0));
        assert!(!wd.is_stalled(102.999));
        assert!(wd.is_stalled(103.0));

        // Recording progress pushes the 3-second deadline forward.
        wd.mark_progress(102.5);
        assert!(!wd.is_stalled(105.499));
        assert!(wd.is_stalled(105.5));
    }
}
