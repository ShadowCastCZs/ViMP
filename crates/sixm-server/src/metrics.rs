//! Metric primitives: tick-time percentiles, bytes per second per client
//! and budget checks.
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

/// Per-client traffic budgets (ARCHITECTURE.md §1, 🧪 until benchmarked).
/// 1 KB = 1000 B.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrafficBudget {
    pub down_typical_bps: f64,
    pub down_peak_bps: f64,
    pub up_bps: f64,
}

impl TrafficBudget {
    pub const ARCHITECTURE: Self = Self {
        down_typical_bps: 20_000.0,
        down_peak_bps: 50_000.0,
        up_bps: 5_000.0,
    };
}

/// Traffic of one connection during one reporting window (byte and packet
/// deltas, not totals).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrafficSample {
    /// UDP bytes sent to the client (headers of QUIC included, IP/UDP not).
    pub down_wire: u64,
    /// UDP bytes received from the client.
    pub up_wire: u64,
    /// Application frames sent (stream frames incl. length prefix, datagrams).
    pub down_payload: u64,
    /// Application frames received.
    pub up_payload: u64,
    pub sent_packets: u64,
    pub lost_packets: u64,
    pub rtt: Duration,
}

/// Distribution of a per-client value across clients.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Spread {
    pub mean: f64,
    pub p95: f64,
    pub max: f64,
}

impl Spread {
    fn of(mut values: Vec<f64>) -> Self {
        if values.is_empty() {
            return Self::default();
        }
        values.sort_unstable_by(f64::total_cmp);
        #[allow(clippy::cast_precision_loss)] // client counts are small
        let n = values.len() as f64;
        let mean = values.iter().sum::<f64>() / n;
        let rank = values.len().saturating_mul(95).div_ceil(100).max(1);
        Self {
            mean,
            p95: values.get(rank.saturating_sub(1)).copied().unwrap_or(0.0),
            max: values.last().copied().unwrap_or(0.0),
        }
    }
}

/// Per-client bytes per second and connection quality over one window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrafficReport {
    pub clients: usize,
    pub window: Duration,
    pub down_wire_bps: Spread,
    pub up_wire_bps: Spread,
    pub down_payload_bps: Spread,
    pub up_payload_bps: Spread,
    /// RTT spread in milliseconds.
    pub rtt_ms: Spread,
    /// Lost / sent packets over all clients, in percent.
    pub loss_pct: f64,
}

/// A budget the report exceeds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BudgetExceeded {
    /// Mean downstream above the typical budget.
    DownTypical(f64),
    /// Some client above the peak downstream budget.
    DownPeak(f64),
    /// Some client above the upstream budget.
    Up(f64),
}

impl TrafficReport {
    /// `None` for an empty window.
    pub fn from_samples(samples: &[TrafficSample], window: Duration) -> Option<Self> {
        let secs = window.as_secs_f64();
        if secs <= 0.0 {
            return None;
        }
        #[allow(clippy::cast_precision_loss)] // metric values
        let rate = |f: fn(&TrafficSample) -> u64| -> Spread {
            Spread::of(samples.iter().map(|s| f(s) as f64 / secs).collect())
        };
        let sent: u64 = samples
            .iter()
            .map(|s| s.sent_packets)
            .fold(0, u64::saturating_add);
        let lost: u64 = samples
            .iter()
            .map(|s| s.lost_packets)
            .fold(0, u64::saturating_add);
        #[allow(clippy::cast_precision_loss)]
        let loss_pct = if sent == 0 {
            0.0
        } else {
            lost as f64 * 100.0 / sent as f64
        };
        Some(Self {
            clients: samples.len(),
            window,
            down_wire_bps: rate(|s| s.down_wire),
            up_wire_bps: rate(|s| s.up_wire),
            down_payload_bps: rate(|s| s.down_payload),
            up_payload_bps: rate(|s| s.up_payload),
            rtt_ms: Spread::of(
                samples
                    .iter()
                    .map(|s| s.rtt.as_secs_f64() * 1000.0)
                    .collect(),
            ),
            loss_pct,
        })
    }

    /// Budgets exceeded by wire traffic (what the client's link carries).
    pub fn exceeded(&self, budget: &TrafficBudget) -> Vec<BudgetExceeded> {
        let mut out = Vec::new();
        if self.down_wire_bps.mean > budget.down_typical_bps {
            out.push(BudgetExceeded::DownTypical(self.down_wire_bps.mean));
        }
        if self.down_wire_bps.max > budget.down_peak_bps {
            out.push(BudgetExceeded::DownPeak(self.down_wire_bps.max));
        }
        if self.up_wire_bps.max > budget.up_bps {
            out.push(BudgetExceeded::Up(self.up_wire_bps.max));
        }
        out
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

    fn sample(down: u64, up: u64, rtt_ms: u64) -> TrafficSample {
        TrafficSample {
            down_wire: down,
            up_wire: up,
            down_payload: down / 2,
            up_payload: up / 2,
            sent_packets: 100,
            lost_packets: 1,
            rtt: ms(rtt_ms),
        }
    }

    #[test]
    fn traffic_report_rates_and_spread() {
        let samples: Vec<_> = (1..=20).map(|i| sample(i * 1000, 200, i)).collect();
        let r = TrafficReport::from_samples(&samples, Duration::from_secs(2)).unwrap();
        assert_eq!(r.clients, 20);
        assert_eq!(r.down_wire_bps.mean, 5250.0);
        assert_eq!(r.down_wire_bps.p95, 9500.0);
        assert_eq!(r.down_wire_bps.max, 10_000.0);
        assert_eq!(r.up_wire_bps.max, 100.0);
        assert_eq!(r.down_payload_bps.max, 5000.0);
        assert_eq!(r.rtt_ms.max, 20.0);
        assert_eq!(r.loss_pct, 1.0);
        assert!(r.exceeded(&TrafficBudget::ARCHITECTURE).is_empty());
    }

    #[test]
    fn traffic_report_edge_cases() {
        assert_eq!(TrafficReport::from_samples(&[], Duration::ZERO), None);
        let empty = TrafficReport::from_samples(&[], Duration::from_secs(1)).unwrap();
        assert_eq!((empty.clients, empty.loss_pct), (0, 0.0));
        let huge = TrafficSample {
            sent_packets: u64::MAX,
            lost_packets: u64::MAX,
            ..TrafficSample::default()
        };
        let r = TrafficReport::from_samples(&[huge, huge], Duration::from_secs(1)).unwrap();
        assert_eq!(r.loss_pct, 100.0);
    }

    #[test]
    fn budget_violations() {
        let samples = [sample(30_000, 1000, 1), sample(60_000, 12_000, 1)];
        let r = TrafficReport::from_samples(&samples, Duration::from_secs(1)).unwrap();
        assert_eq!(
            r.exceeded(&TrafficBudget::ARCHITECTURE),
            vec![
                BudgetExceeded::DownTypical(45_000.0),
                BudgetExceeded::DownPeak(60_000.0),
                BudgetExceeded::Up(12_000.0),
            ]
        );
    }
}
