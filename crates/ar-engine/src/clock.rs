//! High-resolution QPC clock and incremental device clock rate estimator.

use std::sync::OnceLock;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

static QPC_FREQ: OnceLock<f64> = OnceLock::new();

/// Returns monotonic QueryPerformanceCounter time in seconds.
pub fn qpc_seconds() -> f64 {
    let freq = *QPC_FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: `f` is a valid aligned pointer to `i64`.
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1) as f64
    });

    let mut counter = 0i64;
    // SAFETY: `counter` is a valid aligned pointer to `i64`.
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
    }
    counter as f64 / freq
}

/// Incremental least-squares estimator of device clock offset in ppm relative to a reference clock.
pub struct RateEstimator {
    warmup_s: f64,
    first_ref_s: Option<f64>,
    origin: Option<(f64, f64)>,
    min_x: f64,
    max_x: f64,
    n: u64,
    sum_x: f64,
    sum_d: f64,
    sum_xx: f64,
    sum_xd: f64,
}

impl RateEstimator {
    /// Creates an estimator that ignores points whose reference time is `< warmup_s` after the first point.
    pub fn new(warmup_s: f64) -> Self {
        Self {
            warmup_s: warmup_s.max(0.0),
            first_ref_s: None,
            origin: None,
            min_x: 0.0,
            max_x: 0.0,
            n: 0,
            sum_x: 0.0,
            sum_d: 0.0,
            sum_xx: 0.0,
            sum_xd: 0.0,
        }
    }

    /// Adds a `(reference_seconds, device_seconds)` observation.
    pub fn add(&mut self, ref_s: f64, dev_s: f64) {
        let first_ref = *self.first_ref_s.get_or_insert(ref_s);
        if ref_s - first_ref < self.warmup_s {
            return;
        }

        let (ref0, dev0) = *self.origin.get_or_insert((ref_s, dev_s));
        let x = ref_s - ref0;
        let y = dev_s - dev0;
        // Regress drift `d = y - x` against `x` so `slope(y vs x) - 1 == slope(d vs x)`,
        // avoiding catastrophic cancellation when `slope ≈ 1`.
        let d = y - x;

        if self.n == 0 {
            self.min_x = x;
            self.max_x = x;
        } else {
            self.min_x = self.min_x.min(x);
            self.max_x = self.max_x.max(x);
        }

        self.n += 1;
        self.sum_x += x;
        self.sum_d += d;
        self.sum_xx += x * x;
        self.sum_xd += x * d;
    }

    /// Returns the usable reference time span in seconds.
    pub fn span_s(&self) -> f64 {
        if self.n < 2 {
            0.0
        } else {
            (self.max_x - self.min_x).max(0.0)
        }
    }

    /// Returns `(slope - 1) * 1e6` in parts per million, or `None` if `< 2` usable points or span `< 1 s`.
    pub fn ppm(&self) -> Option<f64> {
        if self.n < 2 || self.span_s() < 1.0 {
            return None;
        }
        let nf = self.n as f64;
        let denom = nf * self.sum_xx - self.sum_x * self.sum_x;
        if denom.abs() <= 1e-18 {
            return None;
        }
        let num = nf * self.sum_xd - self.sum_x * self.sum_d;
        Some((num / denom) * 1e6)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_synthetic(ppm_true: f64) -> f64 {
        let mut est = RateEstimator::new(2.0);
        let slope = 1.0 + ppm_true * 1e-6;
        // Deterministic pseudo-noise in [-0.5 ms, +0.5 ms]
        for i in 0..=6000 {
            let t = i as f64 * 0.1;
            let jitter = (((i * 73 + 19) % 1001) as f64 / 500.0 - 1.0) * 0.0005;
            est.add(100_000.0 + t, 5_000.0 + t * slope + jitter);
        }
        est.ppm().expect("expected valid ppm estimate")
    }

    #[test]
    fn estimates_plus_50_ppm_within_1_ppm() {
        let ppm = run_synthetic(50.0);
        assert!((ppm - 50.0).abs() <= 1.0, "got {ppm}");
    }

    #[test]
    fn estimates_minus_120_ppm_within_1_ppm() {
        let ppm = run_synthetic(-120.0);
        assert!((ppm - (-120.0)).abs() <= 1.0, "got {ppm}");
    }

    #[test]
    fn returns_none_with_fewer_than_two_points() {
        let mut est = RateEstimator::new(0.0);
        assert_eq!(est.ppm(), None);
        est.add(1.0, 1.0);
        assert_eq!(est.ppm(), None);
        est.add(1.5, 1.5);
        assert_eq!(est.ppm(), None); // span < 1 s
    }

    #[test]
    fn warmup_points_are_ignored() {
        let mut est = RateEstimator::new(5.0);
        // Wild garbage during warm-up (< 5 s after t=10)
        est.add(10.0, 0.0);
        est.add(12.0, 999.0);
        est.add(14.9, -500.0);
        assert_eq!(est.ppm(), None);

        // Clean points after warm-up with +100 ppm
        for i in 0..=10 {
            let t = 15.0 + i as f64;
            est.add(t, (t - 15.0) * (1.0 + 100e-6));
        }
        let ppm = est.ppm().expect("expected valid ppm after warmup");
        assert!((ppm - 100.0).abs() <= 1e-3, "got {ppm}");
    }
}
