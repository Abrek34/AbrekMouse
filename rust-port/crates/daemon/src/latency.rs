//! Per-device processing latency histogram.
//!
//! Mirrors the C++ port's `lat_stats.hpp`: 1000 buckets x 0.5 µs, overflow
//! tail interpolation for percentiles, and a lock-free-to-read snapshot copy.

pub const BUCKETS: usize = 1000;
pub const BUCKET_US: f64 = 0.5;
pub const RANGE_US: f64 = BUCKETS as f64 * BUCKET_US;

#[derive(Debug, Clone)]
#[allow(dead_code)]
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

fn percentile_from(
    count: u64,
    max_us: f64,
    hist: &[u64],
    over: u64,
    pct: f64,
) -> f64 {
    if count == 0 || pct.is_nan() || pct <= 0.0 {
        return 0.0;
    }
    if pct >= 100.0 {
        return max_us;
    }
    let target = (count as f64 * pct / 100.0).ceil() as u64;
    let mut cum = 0u64;
    for (i, c) in hist.iter().enumerate() {
        cum += *c;
        if cum >= target {
            return (i as f64 + 0.5) * BUCKET_US;
        }
    }
    if over > 0 {
        let in_range = count.saturating_sub(over);
        let pos = target.saturating_sub(in_range) as f64;
        let frac = (pos / over as f64).clamp(0.0, 1.0);
        return RANGE_US + frac * (max_us - RANGE_US);
    }
    max_us
}

impl LatencySnapshot {
    // Retained for C++ parity and used by unit tests comparing the scalar
    // `LatencySummary` fast path against the histogram reference.
    #[allow(dead_code)]
    pub fn avg_us(&self) -> f64 {
        if self.count > 0 {
            self.sum_us / self.count as f64
        } else {
            0.0
        }
    }

    #[allow(dead_code)]
    pub fn percentile(&self, pct: f64) -> f64 {
        percentile_from(self.count, self.max_us, &self.hist, self.over, pct)
    }
}

/// Allocation-free summary of the latency histogram for periodic publication.
///
/// The daemon publishes device snapshots at 10 Hz; cloning the 1000-bucket
/// histogram on the motion thread for every publish was pure overhead because
/// JSON status/latency output only needs these scalar percentiles.  `summary`
/// computes p50/p95/p99 in a single pass over the histogram without
/// allocating.
#[derive(Debug, Clone, Copy, Default)]
pub struct LatencySummary {
    pub count: u64,
    pub sum_us: f64,
    pub min_us: f64,
    pub max_us: f64,
    pub p50_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub over: u64,
}

impl LatencySummary {
    pub fn avg_us(&self) -> f64 {
        if self.count > 0 {
            self.sum_us / self.count as f64
        } else {
            0.0
        }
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

    #[allow(dead_code)]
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

    /// Scalar summary without cloning the histogram (hot-path friendly).
    /// Percentiles are accumulated in one pass and match `percentile()`
    /// exactly, including overflow-tail interpolation.
    pub fn summary(&self) -> LatencySummary {
        if self.count == 0 {
            return LatencySummary::default();
        }
        let target = |pct: f64| (self.count as f64 * pct / 100.0).ceil() as u64;
        let t50 = target(50.0);
        let t95 = target(95.0);
        let t99 = target(99.0);
        let (mut p50, mut p95, mut p99) = (None, None, None);
        let mut cum = 0u64;
        for (i, c) in self.hist.iter().enumerate() {
            cum += *c;
            let bucket = (i as f64 + 0.5) * BUCKET_US;
            if p50.is_none() && cum >= t50 {
                p50 = Some(bucket);
            }
            if p95.is_none() && cum >= t95 {
                p95 = Some(bucket);
            }
            if p99.is_none() && cum >= t99 {
                p99 = Some(bucket);
                break;
            }
        }
        let overflow = |t: u64| -> f64 {
            if self.over > 0 {
                let in_range = self.count.saturating_sub(self.over);
                let pos = t.saturating_sub(in_range) as f64;
                let frac = (pos / self.over as f64).clamp(0.0, 1.0);
                RANGE_US + frac * (self.max_us - RANGE_US)
            } else {
                self.max_us
            }
        };
        LatencySummary {
            count: self.count,
            sum_us: self.sum_us,
            min_us: self.min_us,
            max_us: self.max_us,
            p50_us: p50.unwrap_or_else(|| overflow(t50)),
            p95_us: p95.unwrap_or_else(|| overflow(t95)),
            p99_us: p99.unwrap_or_else(|| overflow(t99)),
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

    #[test]
    fn summary_matches_snapshot_percentiles_without_histogram_clone() {
        let empty = LatencyStats::default();
        let es = empty.summary();
        assert_eq!(es.count, 0);
        assert_eq!(es.avg_us(), 0.0);
        assert_eq!((es.p50_us, es.p95_us, es.p99_us, es.min_us, es.max_us), (0.0, 0.0, 0.0, 0.0, 0.0));

        let mut lat = LatencyStats::default();
        for i in 1..=100 {
            lat.record(i as f64 * 1.3);
        }
        lat.record(750.0);
        let snap = lat.snapshot();
        let sum = lat.summary();
        assert_eq!(sum.count, snap.count);
        assert_eq!(sum.sum_us, snap.sum_us);
        assert_eq!(sum.min_us, snap.min_us);
        assert_eq!(sum.max_us, snap.max_us);
        assert_eq!(sum.over, snap.over);
        assert_eq!(sum.avg_us(), snap.avg_us());
        assert_eq!(sum.p50_us, snap.percentile(50.0));
        assert_eq!(sum.p95_us, snap.percentile(95.0));
        assert_eq!(sum.p99_us, snap.percentile(99.0));
        assert!(sum.p50_us <= sum.p95_us && sum.p95_us <= sum.p99_us);

        // Percentiles crossing into the overflow tail still match the
        // per-percentile reference path exactly.
        let mut tail = LatencyStats::default();
        for i in 0..200 {
            tail.record(i as f64 * 2.0 + 0.1);
        }
        for i in 0..20 {
            tail.record(600.0 + i as f64 * 10.0);
        }
        let ts = tail.snapshot();
        let tsum = tail.summary();
        assert_eq!(tsum.p50_us, ts.percentile(50.0));
        assert_eq!(tsum.p95_us, ts.percentile(95.0));
        assert_eq!(tsum.p99_us, ts.percentile(99.0));
        assert!(tsum.p99_us > RANGE_US, "p99 should use overflow tail");
    }
}
