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

use sixm_proto::{Snapshot, SnapshotAck, apply_offset, dequantize, dequantize_heading};

/// Entity handle as replicated: (index, generation).
pub type EntityKey = (u32, u32);

/// Absolute quantized position and facing (1/256 turn) of another entity.
type Pose = ([i32; 3], u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertOutcome {
    Inserted,
    /// Part already received for this tick, or inconsistent with the parts
    /// received before (`part_count`, `base_tick`).
    Duplicate,
    /// Older than everything kept in a full buffer.
    Stale,
}

/// Delta parts of one tick waiting for the remaining parts (protocol v7).
/// Bounded by the parts' own bounds (`MAX_PARTS` × `MAX_ENTITIES` per list).
#[derive(Debug, Clone, Default)]
struct PendingDelta {
    /// New entities, absolute (origin already applied).
    added: Vec<(EntityKey, Pose)>,
    /// Offsets from the base position.
    moved: Vec<(EntityKey, Pose)>,
    removed: Vec<EntityKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolution {
    /// Full snapshot (parts usable as they come) or a delta still waiting.
    Open,
    /// Delta applied to its base: the state is complete.
    Resolved,
    /// Delta that cannot be applied (base missing, inconsistent changes);
    /// never shown and never acknowledged.
    Failed,
}

#[derive(Debug, Clone)]
struct Entry {
    tick: u64,
    /// One bit per part (`Snapshot::MAX_PARTS` <= 32).
    parts_seen: u32,
    /// From the first part received; parts that disagree are ignored.
    part_count: u8,
    base_tick: Option<u64>,
    resolution: Resolution,
    /// The receiver's own entity (exact).
    own: Option<(EntityKey, [f32; 3])>,
    /// Other entities, absolute quantized positions.
    others: BTreeMap<EntityKey, Pose>,
    pending: PendingDelta,
}

/// Bounded, tick-ordered buffer of received snapshots (parts are merged,
/// deltas applied to their base).
///
/// Deltas refer to ticks up to `Snapshot::MAX_BASE_AGE` back, so the
/// capacity should be larger than that (see [`SnapshotBuffer::DELTA_CAPACITY`]);
/// a delta whose base is gone is dropped and the server falls back to full
/// snapshots once acks stop.
#[derive(Debug, Clone)]
pub struct SnapshotBuffer {
    entries: VecDeque<Entry>,
    capacity: usize,
}

impl SnapshotBuffer {
    /// Most other entities one tick may hold: what a full snapshot can carry.
    /// A chain of deltas that grows past it fails, so a hostile server
    /// cannot grow the client's memory without bound.
    pub const MAX_STATE_ENTITIES: usize = Snapshot::MAX_PARTS as usize * Snapshot::MAX_ENTITIES;

    /// Smallest capacity that keeps every base a server may use.
    #[allow(clippy::cast_possible_truncation)] // small constant
    pub const DELTA_CAPACITY: usize = Snapshot::MAX_BASE_AGE as usize + 2;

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
                        base_tick: snap.base_tick,
                        resolution: Resolution::Open,
                        own: None,
                        others: BTreeMap::new(),
                        pending: PendingDelta::default(),
                    },
                );
                match self.entries.get_mut(pos) {
                    Some(e) => e,
                    None => return InsertOutcome::Stale,
                }
            }
        };
        if entry.parts_seen & bit != 0
            || snap.part_count != entry.part_count
            || snap.base_tick != entry.base_tick
        {
            return InsertOutcome::Duplicate;
        }
        entry.parts_seen |= bit;
        if let Some(own) = snap.own {
            entry.own = Some(((own.entity_index, own.entity_generation), own.position));
        }
        let added = snap.entities.as_slice().iter().filter_map(|e| {
            Some((
                (e.entity_index, e.entity_generation),
                (snap.quantized_of(e)?, e.heading),
            ))
        });
        if entry.base_tick.is_none() {
            entry.others.extend(added);
        } else if entry.resolution == Resolution::Open {
            let p = &mut entry.pending;
            p.added.extend(added);
            p.moved.extend(
                snap.moved
                    .as_slice()
                    .iter()
                    .map(|e| ((e.entity_index, e.entity_generation), (e.offset, e.heading))),
            );
            p.removed.extend(
                snap.removed
                    .as_slice()
                    .iter()
                    .map(|r| (r.entity_index, r.entity_generation)),
            );
        }
        if entry.base_tick.is_some() && entry.all_parts() {
            self.resolve(pos);
        }
        while self.entries.len() > self.capacity {
            self.entries.pop_front();
        }
        InsertOutcome::Inserted
    }

    /// Applies the complete delta at `pos` to its base. Any inconsistency
    /// (base missing or itself incomplete, removing or moving an entity the
    /// base lacks, adding one it has, a position out of range, more than
    /// [`Self::MAX_STATE_ENTITIES`]) fails the tick: fail closed, the client
    /// never shows or acks a guess.
    fn resolve(&mut self, pos: usize) {
        let Some(base_tick) = self.entries.get(pos).and_then(|e| e.base_tick) else {
            return;
        };
        let base = self
            .entries
            .iter()
            .find(|e| e.tick == base_tick && e.complete())
            .map(|e| e.others.clone());
        let Some(entry) = self.entries.get_mut(pos) else {
            return;
        };
        let pending = std::mem::take(&mut entry.pending);
        let resolved = base.and_then(|mut others| {
            for key in pending.removed {
                others.remove(&key)?;
            }
            for (key, (offset, heading)) in pending.moved {
                let (q, h) = others.get_mut(&key)?;
                *q = apply_offset(*q, offset)?;
                *h = heading;
            }
            for (key, q) in pending.added {
                if others.insert(key, q).is_some() {
                    return None;
                }
            }
            (others.len() <= Self::MAX_STATE_ENTITIES).then_some(others)
        });
        match resolved {
            Some(others) => {
                entry.others = others;
                entry.resolution = Resolution::Resolved;
            }
            None => {
                entry.others.clear();
                entry.resolution = Resolution::Failed;
            }
        }
    }

    /// Whether every part of `tick` arrived (and, for a delta, it was
    /// applied to its base).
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

    /// Positions at fractional server tick `t`, from the ticks that can be
    /// shown (full snapshots, even partial, and applied deltas).
    pub fn sample(&self, t: f64) -> BTreeMap<EntityKey, [f32; 3]> {
        self.sample_poses(t)
            .into_iter()
            .map(|(key, (position, _))| (key, position))
            .collect()
    }

    /// Positions and facings (radians, `0..TAU`; the own entity has 0) at
    /// fractional server tick `t`; facings turn the short way.
    pub fn sample_poses(&self, t: f64) -> BTreeMap<EntityKey, ([f32; 3], f32)> {
        let mut shown = self.entries.iter().filter(|e| e.showable());
        let Some(first) = shown.next() else {
            return BTreeMap::new();
        };
        if t <= tick_f64(first.tick) {
            return first.poses();
        }
        // Last shown tick at or before `t`, and the next one after it.
        let mut a = first;
        let mut b = None;
        for e in shown {
            if tick_f64(e.tick) <= t {
                a = e;
            } else {
                b = Some(e);
                break;
            }
        }
        let Some(b) = b else {
            return a.poses();
        };
        let span = tick_f64(b.tick) - tick_f64(a.tick);
        let alpha = if span > 0.0 {
            ((t - tick_f64(a.tick)) / span).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let (pa, pb) = (a.poses(), b.poses());
        pa.into_iter()
            .map(|(key, (pa, ha))| {
                let pose = match pb.get(&key) {
                    Some((pb, hb)) => (lerp(pa, *pb, alpha), lerp_angle(ha, *hb, alpha)),
                    // Missing in the later snapshot (lost part or despawn):
                    // hold, do not guess.
                    None => (pa, ha),
                };
                (key, pose)
            })
            .collect()
    }
}

impl Entry {
    fn all_parts(&self) -> bool {
        let all = 1u32
            .checked_shl(u32::from(self.part_count))
            .map_or(u32::MAX, |b| b.wrapping_sub(1));
        self.part_count > 0 && self.parts_seen & all == all
    }

    /// The whole state of this tick is known.
    fn complete(&self) -> bool {
        match self.base_tick {
            None => self.all_parts(),
            Some(_) => self.resolution == Resolution::Resolved,
        }
    }

    /// Usable for interpolation: a full snapshot (also partial: entities of
    /// lost parts just hold) or an applied delta.
    fn showable(&self) -> bool {
        self.base_tick.is_none() || self.resolution == Resolution::Resolved
    }

    fn poses(&self) -> BTreeMap<EntityKey, ([f32; 3], f32)> {
        self.others
            .iter()
            .map(|(key, (q, h))| (*key, (q.map(dequantize), dequantize_heading(*h))))
            .chain(self.own.map(|(key, position)| (key, (position, 0.0))))
            .collect()
    }
}

#[allow(clippy::cast_precision_loss)] // ticks stay far below 2^52
fn tick_f64(tick: u64) -> f64 {
    tick as f64
}

/// Angle from `a` towards `b` (radians) the short way round, in `0..TAU`.
#[allow(clippy::cast_possible_truncation)] // headings are f32
fn lerp_angle(a: f32, b: f32, alpha: f64) -> f32 {
    use std::f64::consts::{PI, TAU};
    let d = (f64::from(b) - f64::from(a) + PI).rem_euclid(TAU) - PI;
    (f64::from(a) + d * alpha).rem_euclid(TAU) as f32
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

    /// Interpolated positions and facings at local time `now`.
    pub fn sample_poses(&self, now: Duration) -> BTreeMap<EntityKey, ([f32; 3], f32)> {
        match self.render_tick(now) {
            Some(t) => self.buffer.sample_poses(t),
            None => BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_proto::{BoundedVec, MAX_QUANT, QuantEntity, quantize};

    fn snap(tick: u64, part: u8, parts: u8, ents: &[(u32, f32)]) -> Snapshot {
        let entities: Vec<QuantEntity> = ents
            .iter()
            .map(|&(i, x)| QuantEntity {
                entity_index: i,
                entity_generation: 0,
                offset: [quantize(x).unwrap(), 0, 0],
                heading: 0,
            })
            .collect();
        Snapshot {
            server_tick: tick,
            part,
            part_count: parts,
            base_tick: None,
            last_processed_input: None,
            origin: [0; 3],
            own: None,
            entities: BoundedVec::try_from(entities).unwrap(),
            moved: BoundedVec::default(),
            removed: BoundedVec::default(),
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

    /// Delta part: `added` (index, x metres), `moved` (index, x offset in
    /// quantization units), `removed` indices; generation 0, y = z = 0.
    fn delta(
        tick: u64,
        base: u64,
        (part, parts): (u8, u8),
        added: &[(u32, f32)],
        moved: &[(u32, i32)],
        removed: &[u32],
    ) -> Snapshot {
        let q = |i: u32, x: i32| QuantEntity {
            entity_index: i,
            entity_generation: 0,
            offset: [x, 0, 0],
            heading: 0,
        };
        Snapshot {
            base_tick: Some(base),
            entities: BoundedVec::try_from(
                added
                    .iter()
                    .map(|&(i, x)| q(i, quantize(x).unwrap()))
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
            moved: BoundedVec::try_from(moved.iter().map(|&(i, d)| q(i, d)).collect::<Vec<_>>())
                .unwrap(),
            removed: BoundedVec::try_from(
                removed
                    .iter()
                    .map(|&i| sixm_proto::EntityRef {
                        entity_index: i,
                        entity_generation: 0,
                    })
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
            ..snap(tick, part, parts, &[])
        }
    }

    fn xs(m: &BTreeMap<EntityKey, [f32; 3]>) -> Vec<(u32, f32)> {
        m.iter().map(|(k, p)| (k.0, p[0])).collect()
    }

    #[test]
    fn deltas_apply_to_their_base_and_chain() {
        let mut b = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        b.insert(&snap(10, 0, 1, &[(1, 1.0), (2, 2.0), (3, 3.0)]));
        // 1 moves +0.5 m (64 units), 2 leaves, 3 unchanged, 4 appears.
        b.insert(&delta(11, 10, (0, 1), &[(4, 4.0)], &[(1, 64)], &[2]));
        assert!(b.is_complete(11));
        assert_eq!(xs(&b.sample(11.0)), vec![(1, 1.5), (3, 3.0), (4, 4.0)]);
        // A delta against the delta.
        b.insert(&delta(12, 11, (0, 1), &[], &[(4, -128)], &[1]));
        assert_eq!(xs(&b.sample(12.0)), vec![(3, 3.0), (4, 3.0)]);
        assert_eq!(b.ack().map(|a| (a.last_tick, a.history)), Some((12, 0b11)));
    }

    #[test]
    fn delta_without_its_base_is_never_shown_or_acked() {
        let mut b = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        b.insert(&snap(10, 0, 1, &[(1, 1.0)]));
        // Base 9 never arrived; base 10 exists but is incomplete for 12.
        b.insert(&delta(11, 9, (0, 1), &[(2, 2.0)], &[], &[]));
        b.insert(&snap(13, 0, 2, &[(1, 5.0)]));
        b.insert(&delta(14, 13, (0, 1), &[], &[], &[]));
        for tick in [11, 13, 14] {
            assert!(!b.is_complete(tick), "{tick}");
        }
        assert_eq!(b.ack().map(|a| a.last_tick), Some(10));
        // Failed deltas are skipped (entity 2 never shows): 11 lies between
        // 10 and the partial full snapshot 13.
        let at11 = b.sample(11.0);
        assert_eq!(at11.keys().copied().collect::<Vec<_>>(), vec![(1, 0)]);
        assert!((at11[&(1, 0)][0] - (1.0 + 4.0 / 3.0)).abs() < 1e-5);
        assert_eq!(xs(&b.sample(14.0)), vec![(1, 5.0)]);
    }

    /// Changes that contradict the base fail the whole tick (fail closed).
    #[test]
    fn inconsistent_delta_fails_closed() {
        let edge = MAX_QUANT;
        type Case<'a> = (&'a [(u32, f32)], &'a [(u32, i32)], &'a [u32]);
        let cases: [Case; 5] = [
            (&[], &[], &[9]),         // removes an unknown entity
            (&[], &[(9, 1)], &[]),    // moves an unknown entity
            (&[(1, 0.0)], &[], &[]),  // adds one the base has
            (&[], &[(1, edge)], &[]), // moves out of the world
            (&[], &[(1, 1)], &[1]),   // removed first, then moved
        ];
        for (added, moved, removed) in cases {
            let mut b = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
            b.insert(&snap(10, 0, 1, &[(1, 1.0)]));
            assert_eq!(
                b.insert(&delta(11, 10, (0, 1), added, moved, removed)),
                InsertOutcome::Inserted
            );
            assert!(!b.is_complete(11), "{added:?} {moved:?} {removed:?}");
            assert_eq!(b.ack().map(|a| a.last_tick), Some(10));
            assert_eq!(xs(&b.sample(11.0)), vec![(1, 1.0)]);
        }
    }

    #[test]
    fn delta_waits_for_all_parts_of_one_base() {
        let mut b = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        b.insert(&snap(10, 0, 1, &[(1, 1.0), (2, 2.0)]));
        b.insert(&delta(11, 10, (1, 2), &[], &[(2, 128)], &[]));
        assert!(!b.is_complete(11));
        // Not shown while incomplete: tick 10 holds.
        assert_eq!(xs(&b.sample(11.0)), vec![(1, 1.0), (2, 2.0)]);
        // A part claiming another base or part count is ignored.
        assert_eq!(
            b.insert(&delta(11, 9, (0, 2), &[], &[], &[1])),
            InsertOutcome::Duplicate
        );
        assert_eq!(
            b.insert(&delta(11, 10, (0, 3), &[], &[], &[1])),
            InsertOutcome::Duplicate
        );
        assert!(!b.is_complete(11));
        b.insert(&delta(11, 10, (0, 2), &[], &[], &[1]));
        assert!(b.is_complete(11));
        assert_eq!(xs(&b.sample(11.0)), vec![(2, 3.0)]);
        // Replayed part after completion changes nothing.
        assert_eq!(
            b.insert(&delta(11, 10, (1, 2), &[], &[(2, 128)], &[])),
            InsertOutcome::Duplicate
        );
        assert_eq!(xs(&b.sample(11.0)), vec![(2, 3.0)]);
    }

    /// Deltas that keep adding entities cannot grow the state past what a
    /// full snapshot could carry (hostile server).
    #[test]
    fn delta_chain_cannot_grow_state_without_bound() {
        let mut b = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        b.insert(&snap(1, 0, 1, &[]));
        let per_tick = Snapshot::MAX_ENTITIES;
        let mut next = 0u32;
        let mut tick = 1u64;
        let mut failed_at = None;
        while failed_at.is_none() && tick < 40 {
            tick += 1;
            for part in 0..Snapshot::MAX_PARTS {
                let added: Vec<(u32, f32)> = (0..per_tick)
                    .map(|_| {
                        next += 1;
                        (next, 0.0)
                    })
                    .collect();
                b.insert(&delta(
                    tick,
                    tick - 1,
                    (part, Snapshot::MAX_PARTS),
                    &added,
                    &[],
                    &[],
                ));
            }
            if !b.is_complete(tick) {
                failed_at = Some(tick);
            }
        }
        // The first delta reaches the limit exactly; the second exceeds it.
        assert_eq!(failed_at, Some(3));
        assert_eq!(b.sample(2.0).len(), SnapshotBuffer::MAX_STATE_ENTITIES);
    }

    /// Protocol v9: facings interpolate the short way round.
    #[test]
    fn facings_turn_the_short_way() {
        let facing = |tick: u64, heading: u8| Snapshot {
            entities: BoundedVec::try_from(vec![QuantEntity {
                entity_index: 1,
                entity_generation: 0,
                offset: [0; 3],
                heading,
            }])
            .unwrap(),
            ..snap(tick, 0, 1, &[])
        };
        let mut b = SnapshotBuffer::new(8);
        b.insert(&facing(10, 250));
        b.insert(&facing(12, 6));
        let (_, h) = b.sample_poses(11.0)[&(1, 0)];
        let tau = std::f32::consts::TAU;
        assert!(h.min(tau - h) < 0.01, "250 -> 6 goes through 0, got {h}");
        let (_, h) = b.sample_poses(12.0)[&(1, 0)];
        assert!((h - 6.0 * tau / 256.0).abs() < 1e-5);
        assert_eq!(b.sample(11.0)[&(1, 0)], [0.0; 3], "positions unchanged");
    }
}
