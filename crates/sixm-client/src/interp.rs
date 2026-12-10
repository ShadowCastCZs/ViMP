//! Snapshot buffer and interpolation of remote entities (ARCHITECTURE.md §4).
//!
//! Remote entities are shown `delay_ticks` (≈ 2 snapshot intervals) in the
//! past, interpolated between the two buffered snapshots around that time.
//! Lost or reordered snapshots only widen the interpolation gap; nothing is
//! extrapolated beyond the newest snapshot (the entity holds its position).
//!
//! Pure logic: time is passed in as a `Duration` since an arbitrary start,
//! so tests can simulate loss, jitter and reordering deterministically.

use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use sixm_proto::{Snapshot, SnapshotAck};

/// Entity handle as replicated: (index, generation).
pub type EntityKey = (u32, u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    Inserted,
    /// Part already received for this tick.
    Duplicate,
    /// Older than everything kept in a full buffer.
    Stale,
}

#[derive(Debug, Clone)]
struct Entry {
    tick: u64,
    /// One bit per part (`Snapshot::MAX_PARTS` <= 32).
    parts_seen: u32,
    /// From the first part received; parts that disagree are ignored.
    part_count: u8,
    entities: BTreeMap<EntityKey, [f32; 3]>,
}

/// Bounded, tick-ordered buffer of received snapshots (parts are merged).
#[derive(Debug, Clone)]
pub struct SnapshotBuffer {
    entries: VecDeque<Entry>,
    capacity: usize,
}

impl SnapshotBuffer {
    /// `capacity` is clamped to at least 2 (needed to interpolate).
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(2);
        Self {
            entries: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn latest_tick(&self) -> Option<u64> {
        self.entries.back().map(|e| e.tick)
    }

    /// Adds one (already validated) snapshot part.
    pub fn insert(&mut self, snap: &Snapshot) -> InsertOutcome {
        let full = self.entries.len() >= self.capacity;
        if full
            && self
                .entries
                .front()
                .is_some_and(|e| snap.server_tick < e.tick)
        {
            return InsertOutcome::Stale;
        }
        let bit = 1u32.checked_shl(u32::from(snap.part)).unwrap_or(0);
        let pos = self.entries.partition_point(|e| e.tick < snap.server_tick);
        let entry = match self.entries.get_mut(pos) {
            Some(e) if e.tick == snap.server_tick => e,
            _ => {
                self.entries.insert(
                    pos,
                    Entry {
                        tick: snap.server_tick,
                        parts_seen: 0,
                        part_count: snap.part_count,
                        entities: BTreeMap::new(),
                    },
                );
                match self.entries.get_mut(pos) {
                    Some(e) => e,
                    None => return InsertOutcome::Stale,
                }
            }
        };
        if entry.parts_seen & bit != 0 || snap.part_count != entry.part_count {
            return InsertOutcome::Duplicate;
        }
        entry.parts_seen |= bit;
        for s in snap.states() {
            entry
                .entities
                .insert((s.entity_index, s.entity_generation), s.position);
        }
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
        InsertOutcome::Inserted
    }

    /// Whether every part of `tick` arrived.
    pub fn is_complete(&self, tick: u64) -> bool {
        self.entries
            .iter()
            .find(|e| e.tick == tick)
            .is_some_and(Entry::complete)
    }

    /// Acknowledgement of the complete ticks in the buffer: the newest one
    /// plus a bitmask of complete ticks among the 32 before it.
    pub fn ack(&self) -> Option<SnapshotAck> {
        let last = self.entries.iter().rev().find(|e| e.complete())?.tick;
        let history = self
            .entries
            .iter()
            .filter(|e| e.complete() && e.tick < last)
            .filter_map(|e| {
                let back = last.checked_sub(e.tick)?.checked_sub(1)?;
                1u32.checked_shl(u32::try_from(back).ok()?)
            })
            .fold(0u32, |acc, bit| acc | bit);
        Some(SnapshotAck {
            last_tick: last,
            history,
        })
    }

    /// Positions at fractional server tick `t`.
    pub fn sample(&self, t: f64) -> BTreeMap<EntityKey, [f32; 3]> {
        let (Some(first), Some(last)) = (self.entries.front(), self.entries.back()) else {
            return BTreeMap::new();
        };
        if t <= tick_f64(first.tick) {
            return first.entities.clone();
        }
        if t >= tick_f64(last.tick) {
            return last.entities.clone();
        }
        let after = self.entries.partition_point(|e| tick_f64(e.tick) <= t);
        let (Some(a), Some(b)) = (
            after.checked_sub(1).and_then(|i| self.entries.get(i)),
            self.entries.get(after),
        ) else {
            return last.entities.clone();
        };
        let span = tick_f64(b.tick) - tick_f64(a.tick);
        let alpha = if span > 0.0 {
            ((t - tick_f64(a.tick)) / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        a.entities
            .iter()
            .map(|(key, pa)| {
                let pos = match b.entities.get(key) {
                    Some(pb) => lerp(*pa, *pb, alpha),
                    // Missing in the later snapshot (lost part or despawn):
                    // hold, do not guess.
                    None => *pa,
                };
                (*key, pos)
            })
            .collect()
    }
}

impl Entry {
    fn complete(&self) -> bool {
        let all = 1u32
            .checked_shl(u32::from(self.part_count))
            .map_or(u32::MAX, |b| b.wrapping_sub(1));
        self.part_count > 0 && self.parts_seen & all == all
    }
}

#[allow(clippy::cast_precision_loss)] // ticks stay far below 2^52
fn tick_f64(tick: u64) -> f64 {
    tick as f64
}

#[allow(clippy::cast_possible_truncation)] // positions are f32 on the wire
fn lerp(a: [f32; 3], b: [f32; 3], alpha: f64) -> [f32; 3] {
    let mix = |x: f32, y: f32| (f64::from(x) + (f64::from(y) - f64::from(x)) * alpha) as f32;
    [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
}

/// Server-tick clock estimate plus snapshot buffer.
///
/// The estimate follows the *least delayed* snapshot seen (latency only ever
/// adds delay), decaying slowly so it can follow clock drift.
#[derive(Debug, Clone)]
pub struct Interpolator {
    buffer: SnapshotBuffer,
    tick_rate_hz: f64,
    delay_ticks: f64,
    /// server_tick ≈ now_secs × rate + offset
    offset: Option<f64>,
    last_update: Duration,
}

impl Interpolator {
    /// Ticks of decay per second of the offset estimate.
    const DRIFT_PER_SEC: f64 = 0.5;
    /// Default interpolation delay in ticks, chosen from the loss/jitter
    /// simulation in this module's tests (20 % loss, 50 ms jitter). 🧪
    pub const DEFAULT_DELAY_TICKS: f64 = 4.0;

    pub fn new(tick_rate_hz: u16, delay_ticks: f64, capacity: usize) -> Self {
        Self {
            buffer: SnapshotBuffer::new(capacity),
            tick_rate_hz: f64::from(tick_rate_hz.max(1)),
            delay_ticks: delay_ticks.max(0.0),
            offset: None,
            last_update: Duration::ZERO,
        }
    }

    pub fn buffer(&self) -> &SnapshotBuffer {
        &self.buffer
    }

    /// Feeds a received snapshot part at local time `now`.
    pub fn on_snapshot(&mut self, snap: &Snapshot, now: Duration) -> InsertOutcome {
        let outcome = self.buffer.insert(snap);
        if outcome == InsertOutcome::Inserted {
            let observed = tick_f64(snap.server_tick) - now.as_secs_f64() * self.tick_rate_hz;
            let dt = now.saturating_sub(self.last_update).as_secs_f64();
            self.offset = Some(match self.offset {
                None => observed,
                Some(prev) => observed.max(prev - Self::DRIFT_PER_SEC * dt),
            });
            self.last_update = self.last_update.max(now);
        }
        outcome
    }

    /// Estimated current server tick, if any snapshot arrived.
    pub fn server_tick(&self, now: Duration) -> Option<f64> {
        self.offset
            .map(|offset| now.as_secs_f64() * self.tick_rate_hz + offset)
    }

    /// Tick at which remote entities are shown.
    pub fn render_tick(&self, now: Duration) -> Option<f64> {
        self.server_tick(now).map(|t| t - self.delay_ticks)
    }

    /// Interpolated positions of remote entities at local time `now`.
    pub fn sample(&self, now: Duration) -> BTreeMap<EntityKey, [f32; 3]> {
        match self.render_tick(now) {
            Some(t) => self.buffer.sample(t),
            None => BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_proto::{BoundedVec, QuantEntity, quantize};

    fn snap(tick: u64, part: u8, parts: u8, ents: &[(u32, f32)]) -> Snapshot {
        let entities: Vec<QuantEntity> = ents
            .iter()
            .map(|&(i, x)| QuantEntity {
                entity_index: i,
                entity_generation: 0,
                offset: [quantize(x).unwrap(), 0, 0],
            })
            .collect();
        Snapshot {
            server_tick: tick,
            part,
            part_count: parts,
            last_processed_input: None,
            origin: [0; 3],
            own: None,
            entities: BoundedVec::try_from(entities).unwrap(),
        }
    }

    #[test]
    fn interpolates_between_neighbours() {
        let mut b = SnapshotBuffer::new(8);
        b.insert(&snap(10, 0, 1, &[(1, 0.0)]));
        b.insert(&snap(12, 0, 1, &[(1, 2.0)]));
        assert_eq!(b.sample(11.0)[&(1, 0)], [1.0, 0.0, 0.0]);
        assert_eq!(b.sample(11.5)[&(1, 0)], [1.5, 0.0, 0.0]);
    }

    #[test]
    fn reordered_and_duplicate_parts() {
        let mut b = SnapshotBuffer::new(8);
        assert_eq!(
            b.insert(&snap(12, 0, 1, &[(1, 2.0)])),
            InsertOutcome::Inserted
        );
        assert_eq!(
            b.insert(&snap(10, 0, 1, &[(1, 0.0)])),
            InsertOutcome::Inserted
        );
        assert_eq!(
            b.insert(&snap(10, 0, 1, &[(1, 9.0)])),
            InsertOutcome::Duplicate
        );
        assert_eq!(b.latest_tick(), Some(12));
        assert_eq!(b.sample(11.0)[&(1, 0)], [1.0, 0.0, 0.0]);
    }

    #[test]
    fn parts_are_merged() {
        let mut b = SnapshotBuffer::new(8);
        b.insert(&snap(5, 1, 2, &[(2, 7.0)]));
        b.insert(&snap(5, 0, 2, &[(1, 3.0)]));
        let s = b.sample(5.0);
        assert_eq!((s[&(1, 0)][0], s[&(2, 0)][0]), (3.0, 7.0));
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn holds_outside_range_and_missing_entities() {
        let mut b = SnapshotBuffer::new(8);
        assert!(b.sample(1.0).is_empty());
        b.insert(&snap(10, 0, 1, &[(1, 0.0), (2, 5.0)]));
        b.insert(&snap(12, 0, 1, &[(1, 2.0)]));
        assert_eq!(b.sample(0.0)[&(1, 0)][0], 0.0);
        assert_eq!(b.sample(99.0)[&(1, 0)][0], 2.0, "no extrapolation");
        assert_eq!(b.sample(11.0)[&(2, 0)][0], 5.0, "held, not guessed");
    }

    #[test]
    fn buffer_is_bounded_and_rejects_stale() {
        let mut b = SnapshotBuffer::new(3);
        for t in 10..20 {
            b.insert(&snap(t, 0, 1, &[]));
        }
        assert_eq!(b.len(), 3);
        assert_eq!(b.insert(&snap(5, 0, 1, &[])), InsertOutcome::Stale);
    }

    struct SimResult {
        /// Max error vs. true position while interpolating (not holding).
        max_interp_err: f64,
        /// Share of frames where the render tick was past the newest
        /// snapshot, so the entity held its position.
        hold_fraction: f64,
        /// Largest movement between two consecutive frames.
        max_step: f32,
    }

    const SPEED: f32 = 0.1; // metres per tick

    /// Constant-speed entity at 30 Hz, 120 fps rendering, `loss_pct` loss and
    /// latency 25..=25+`jitter_ms` ms with resulting reordering.
    fn simulate(delay_ticks: f64, loss_pct: u32, jitter_ms: u32) -> SimResult {
        let mut interp = Interpolator::new(30, delay_ticks, 32);
        let mut rng: u64 = 0x5EED;
        let mut next = || {
            rng = rng
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (rng >> 33) as u32
        };
        let mut arrivals: Vec<(Duration, u64)> = Vec::new();
        for tick in 0..900u64 {
            if next() % 100 < loss_pct {
                continue;
            }
            let lat = 25 + u64::from(next() % (jitter_ms + 1));
            arrivals.push((Duration::from_millis(tick * 1000 / 30 + lat), tick));
        }
        arrivals.sort_unstable();

        let (mut frames, mut holds) = (0u32, 0u32);
        let mut max_interp_err = 0.0f64;
        let mut max_step = 0.0f32;
        let mut last_x: Option<f32> = None;
        let mut ai = 0;
        for frame in 0..3500u64 {
            let now = Duration::from_micros(frame * 8_333);
            while let Some(&(at, tick)) = arrivals.get(ai) {
                if at > now {
                    break;
                }
                #[allow(clippy::cast_precision_loss)]
                let x = tick as f32 * SPEED;
                interp.on_snapshot(&snap(tick, 0, 1, &[(1, x)]), now);
                ai += 1;
            }
            if now < Duration::from_secs(1) {
                continue; // warm-up
            }
            let render = interp.render_tick(now).unwrap();
            let x = interp.sample(now)[&(1, 0)][0];
            frames += 1;
            #[allow(clippy::cast_precision_loss)]
            let latest = interp.buffer().latest_tick().unwrap() as f64;
            if render > latest {
                holds += 1;
            } else {
                let truth = render * f64::from(SPEED);
                max_interp_err = max_interp_err.max((f64::from(x) - truth).abs());
            }
            if let Some(prev) = last_x {
                assert!(x >= prev - 1e-4, "moved backwards: {prev} -> {x}");
                max_step = max_step.max(x - prev);
            }
            last_x = Some(x);
        }
        SimResult {
            max_interp_err,
            hold_fraction: f64::from(holds) / f64::from(frames),
            max_step,
        }
    }

    /// M3 acceptance (simulated): an entity moving at constant speed is
    /// shown smoothly under 20 % loss and 50 ms jitter with reordering.
    /// Prints the hold fraction per delay (`-- --nocapture`), which is the
    /// data for choosing `delay_ticks` (ARCHITECTURE.md §4, 🧪 2 intervals).
    #[test]
    fn smooth_under_loss_and_jitter() {
        for delay in [2.0, 3.0, 4.0, 5.0] {
            let r = simulate(delay, 20, 50);
            println!(
                "delay {delay} ticks: hold {:.2} %, max interp err {:.5}, max step {:.4}",
                r.hold_fraction * 100.0,
                r.max_interp_err,
                r.max_step
            );
            // Linear motion is reproduced between received snapshots up to
            // half a quantization step (protocol v6), and it never jumps
            // backwards (asserted inside `simulate`).
            let half_step = 0.5 / sixm_proto::QUANT_PER_M + 1e-5;
            assert!(
                r.max_interp_err < half_step,
                "delay {delay}: err {}",
                r.max_interp_err
            );
        }
        let chosen = simulate(Interpolator::DEFAULT_DELAY_TICKS, 20, 50);
        assert!(
            chosen.hold_fraction < 0.01,
            "hold {:.3}",
            chosen.hold_fraction
        );
        // After a rare hold the entity catches up; the jump stays below two
        // ticks of movement (normal per-frame step is a quarter tick).
        assert!(
            chosen.max_step < SPEED * 2.0,
            "max step {}",
            chosen.max_step
        );
    }

    #[test]
    fn clean_network_needs_no_holds() {
        let r = simulate(2.0, 0, 0);
        assert_eq!(r.hold_fraction, 0.0);
        assert!(r.max_step <= SPEED * 0.3);
    }

    #[test]
    fn ack_covers_complete_ticks_only() {
        let mut b = SnapshotBuffer::new(64);
        assert_eq!(b.ack(), None);
        b.insert(&snap(10, 0, 1, &[]));
        b.insert(&snap(11, 0, 2, &[])); // incomplete
        b.insert(&snap(12, 0, 1, &[]));
        b.insert(&snap(14, 1, 2, &[]));
        b.insert(&snap(14, 0, 2, &[]));
        let ack = b.ack().unwrap();
        assert_eq!(ack.last_tick, 14);
        // 12 is 2 back (bit 1), 10 is 4 back (bit 3); 11 and 13 missing.
        assert_eq!(ack.history, 0b1010);
        assert_eq!(ack.acked_ticks().collect::<Vec<_>>(), vec![14, 12, 10]);
        assert!(b.is_complete(12) && !b.is_complete(11));
    }

    #[test]
    fn ack_history_is_limited_to_32_ticks() {
        let mut b = SnapshotBuffer::new(64);
        for t in 0..50 {
            b.insert(&snap(t, 0, 1, &[]));
        }
        let ack = b.ack().unwrap();
        assert_eq!((ack.last_tick, ack.history), (49, u32::MAX));
    }

    #[test]
    fn inconsistent_part_count_is_ignored() {
        let mut b = SnapshotBuffer::new(8);
        b.insert(&snap(5, 0, 2, &[]));
        assert_eq!(b.insert(&snap(5, 1, 3, &[])), InsertOutcome::Duplicate);
        assert!(!b.is_complete(5));
    }
}
