//! Metric primitives: tick-time percentiles and bytes per second.
//!
//! Both keep a fixed amount of memory regardless of run time.

use std::collections::VecDeque;
use std::time::Duration;

/// Rolling window of the last `capacity` duration samples (e.g. tick times).
#[derive(Debug, Clone)]
pub struct LatencyWindow {
    samples: VecDeque<Duration>,
    capacity: usize,
}

/// Summary of a [`LatencyWindow`]. Percentiles use the nearest-rank method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LatencySummary {
    pub count: usize,
    pub mean: Duration,
    pub p95: Duration,
    pub p99: Duration,
    pub max: Duration,
}

impl LatencyWindow {
    /// `capacity` is clamped to at least 1.
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn record(&mut self, sample: Duration) {
        if self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// `None` when no samples were recorded.
    pub fn summary(&self) -> Option<LatencySummary> {
        let mut sorted: Vec<Duration> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        let count = sorted.len();
        let max = *sorted.last()?;
        let total: Duration = sorted.iter().sum();
        let mean = total.checked_div(u32::try_from(count).ok()?)?;
        Some(LatencySummary {
            count,
            mean,
            p95: nearest_rank(&sorted, 95)?,
            p99: nearest_rank(&sorted, 99)?,
            max,
        })
    }
}

/// Nearest-rank percentile of a sorted, non-empty slice.
fn nearest_rank(sorted: &[Duration], pct: usize) -> Option<Duration> {
    let rank = sorted.len().checked_mul(pct)?.div_ceil(100).max(1);
    sorted.get(rank.checked_sub(1)?).copied()
}

/// Counts bytes and reports a rate over the elapsed window.
#[derive(Debug, Clone, Default)]
pub struct ByteRate {
    bytes: u64,
}

impl ByteRate {
    pub fn record(&mut self, bytes: usize) {
        let add = u64::try_from(bytes).unwrap_or(u64::MAX);
        self.bytes = self.bytes.saturating_add(add);
    }

    pub fn total(&self) -> u64 {
        self.bytes
    }

    /// Bytes per second over `elapsed`, then resets the counter.
    /// Returns `None` for a zero-length window.
    pub fn take_rate(&mut self, elapsed: Duration) -> Option<f64> {
        let secs = elapsed.as_secs_f64();
        if secs <= 0.0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)] // metric value, precision loss acceptable
        let rate = self.bytes as f64 / secs;
        self.bytes = 0;
        Some(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn empty_window_has_no_summary() {
        assert_eq!(LatencyWindow::new(10).summary(), None);
    }

    #[test]
    fn percentiles_on_1_to_100() {
        let mut w = LatencyWindow::new(100);
        for v in 1..=100 {
            w.record(ms(v));
        }
        let s = w.summary().unwrap();
        assert_eq!(s.count, 100);
        assert_eq!(s.p95, ms(95));
        assert_eq!(s.p99, ms(99));
        assert_eq!(s.max, ms(100));
        assert_eq!(s.mean, Duration::from_micros(50_500));
    }

    #[test]
    fn single_sample() {
        let mut w = LatencyWindow::new(4);
        w.record(ms(7));
        let s = w.summary().unwrap();
        assert_eq!((s.p95, s.p99, s.max, s.mean), (ms(7), ms(7), ms(7), ms(7)));
    }

    #[test]
    fn window_is_bounded() {
        let mut w = LatencyWindow::new(3);
        for v in [100, 1, 2, 3] {
            w.record(ms(v));
        }
        assert_eq!(w.len(), 3);
        assert_eq!(w.summary().unwrap().max, ms(3));
        assert_eq!(LatencyWindow::new(0).capacity, 1);
    }

    #[test]
    fn byte_rate() {
        let mut r = ByteRate::default();
        r.record(1000);
        r.record(500);
        assert_eq!(r.take_rate(Duration::from_millis(500)), Some(3000.0));
        assert_eq!(r.total(), 0);
        assert_eq!(r.take_rate(Duration::ZERO), None);
        r.record(usize::MAX);
        r.record(usize::MAX);
        assert_eq!(r.total(), u64::MAX);
    }
}
