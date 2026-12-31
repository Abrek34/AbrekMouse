//! Per-device processing latency histogram.
//!
//! Mirrors the C++ port's `lat_stats.hpp`: 1000 buckets x 0.5 µs, overflow
//! tail interpolation for percentiles, and a lock-free-to-read snapshot copy.

pub const BUCKETS: usize = 1000;
pub const BUCKET_US: f64 = 0.5;
pub const RANGE_US: f64 = BUCKETS as f64 * BUCKET_US;

#[derive(Debug, Clone)]
pub struct LatencySnapshot {
    pub count: u64,
    pub sum_us: f64,
    pub min_us: f64,
    pub max_us: f64,
    pub hist: Vec<u64>,
    pub over: u64,
}

impl Default for LatencySnapshot {
    fn default() -> Self {
        Self {
            count: 0,
            sum_us: 0.0,
            min_us: 0.0,
            max_us: 0.0,
            hist: vec![0; BUCKETS],
            over: 0,
        }
    }
}

impl LatencySnapshot {
    pub fn avg_us(&self) -> f64 {
        if self.count > 0 {
            self.sum_us / self.count as f64
        } else {
            0.0
        }
    }

    pub fn percentile(&self, pct: f64) -> f64 {
        if self.count == 0 || pct.is_nan() || pct <= 0.0 {
            return 0.0;
        }
        if pct >= 100.0 {
            return self.max_us;
        }
        let target = (self.count as f64 * pct / 100.0).ceil() as u64;
        let mut cum = 0u64;
        for (i, c) in self.hist.iter().enumerate() {
            cum += *c;
            if cum >= target {
                return (i as f64 + 0.5) * BUCKET_US;
            }
        }
        if self.over > 0 {
            let in_range = self.count.saturating_sub(self.over);
            let pos = target.saturating_sub(in_range) as f64;
            let frac = (pos / self.over as f64).clamp(0.0, 1.0);
            return RANGE_US + frac * (self.max_us - RANGE_US);
        }
        self.max_us
    }
}

#[derive(Debug, Clone)]
pub struct LatencyStats {
    count: u64,
    sum_us: f64,
    min_us: f64,
    max_us: f64,
    hist: Vec<u64>,
    over: u64,
}

impl Default for LatencyStats {
    fn default() -> Self {
        Self {
            count: 0,
            sum_us: 0.0,
            min_us: f64::INFINITY,
            max_us: 0.0,
            hist: vec![0; BUCKETS],
            over: 0,
        }
    }
}

impl LatencyStats {
    pub fn record(&mut self, lat_us: f64) {
        if !lat_us.is_finite() {
            return;
        }
        let lat_us = lat_us.max(0.0);
        self.count += 1;
        self.sum_us += lat_us;
        if lat_us < self.min_us {
            self.min_us = lat_us;
        }
        if lat_us > self.max_us {
            self.max_us = lat_us;
        }
        if lat_us < RANGE_US {
            let b = (lat_us / BUCKET_US) as usize;
            if let Some(slot) = self.hist.get_mut(b.min(BUCKETS - 1)) {
                *slot += 1;
            }
        } else {
            self.over += 1;
        }
    }

    pub fn reset(&mut self) {
        self.count = 0;
        self.sum_us = 0.0;
        self.min_us = f64::INFINITY;
        self.max_us = 0.0;
        self.hist.fill(0);
        self.over = 0;
    }

    pub fn snapshot(&self) -> LatencySnapshot {
        LatencySnapshot {
            count: self.count,
            sum_us: self.sum_us,
            min_us: if self.count > 0 { self.min_us } else { 0.0 },
            max_us: self.max_us,
            hist: self.hist.clone(),
            over: self.over,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn histogram_percentiles_and_overflow() {
        let mut lat = LatencyStats::default();
        lat.record(1.0);
        lat.record(2.0);
        lat.record(3.0);
        let s = lat.snapshot();
        assert_eq!(s.count, 3);
        assert!((s.avg_us() - 2.0).abs() < 1e-9);
        // Bucket midpoints: 1.0/2.0/3.0 fall into buckets 2/4/6 -> 1.25/2.25/3.25.
        assert!((s.percentile(50.0) - 2.25).abs() < 1e-9);
        assert!((s.percentile(99.0) - 3.25).abs() < 1e-9);
        assert!((s.min_us - 1.0).abs() < 1e-9);

        let mut mixed = LatencyStats::default();
        for _ in 0..100 {
            mixed.record(10.0);
        }
        mixed.record(1000.0);
        mixed.record(1000.0);
        let m = mixed.snapshot();
        assert_eq!(m.over, 2);
        let p99 = m.percentile(99.0);
        assert!(p99 > 400.0 && p99 < 1000.0, "p99={p99}");
        assert!(p99 <= m.max_us);

        // Non-finite samples are dropped; negatives are clamped to zero
        // (same contract as the C++ `lat_stats::record`).
        let mut bad = LatencyStats::default();
        bad.record(f64::NAN);
        bad.record(f64::INFINITY);
        bad.record(-5.0);
        assert_eq!(bad.snapshot().count, 1);
        assert_eq!(bad.snapshot().min_us, 0.0);
    }

    #[test]
    fn snapshot_and_reset_clears_counters() {
        let mut lat = LatencyStats::default();
        lat.record(4.0);
        let s = lat.snapshot();
        lat.reset();
        assert_eq!(s.count, 1);
        assert_eq!(lat.snapshot().count, 0);
        assert_eq!(lat.snapshot().percentile(50.0), 0.0);
    }
}
