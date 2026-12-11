//! Client sessions: state, bounded input queue, rate limiter.

use sixm_movement::MoveInput;
use sixm_proto::{PlayerInput, PlayerState, Snapshot, SnapshotAck};
use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

use sixm_proto::DisconnectCode;

use crate::entity::EntityId;

/// Session handle. Never reused within one server run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "s{}", self.0)
    }
}

/// Per-session limits. Values are hypotheses until M7 benchmarks. 🧪
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionLimits {
    /// Validated commands waiting for the tick.
    pub inbox_capacity: usize,
    /// Commands applied per session per tick (rest wait for the next tick).
    pub commands_per_tick: usize,
    /// Messages per second accepted from the client (all types without an
    /// own budget).
    pub rate_per_sec: u32,
    /// Burst size of the rate limiter.
    pub rate_burst: u32,
    /// Violation score above which the session is disconnected. Each
    /// rejected message adds 1 (SECURITY.md §6: scoring over time).
    pub max_violations: u32,
    /// The score drops by 1 per this interval, so rare mistakes of an honest
    /// client are forgiven while a burst still disconnects. 🧪
    pub violation_decay: Duration,
    /// Time a session may stay before `Active` (no valid `Hello` yet).
    pub handshake_timeout: Duration,
    /// Sessions allowed to be in the handshake at once (SECURITY.md §8:
    /// limit of unverified connections), so they cannot fill `max_clients`.
    pub max_pending_handshakes: usize,
    /// `SnapshotAck` messages per second (on top of `rate_per_sec`). Must be
    /// at least the tick rate; burst absorbs network jitter.
    pub ack_rate_per_sec: u32,
    pub ack_burst: u32,
    /// `PlayerInput` datagrams per second (own budget, like acks): one per
    /// client tick plus jitter.
    pub input_rate_per_sec: u32,
    pub input_burst: u32,
    /// Received inputs waiting for the tick; the oldest is dropped when a
    /// client sends faster than the server ticks (no speed advantage).
    pub max_pending_inputs: usize,
    /// Largest jump of `newest_seq` past the last received input. Loss of a
    /// few datagrams makes small gaps; a client never skips hundreds.
    pub max_input_seq_gap: u32,
    /// Snapshots kept per session as delta bases (protocol v7), capped at
    /// `Snapshot::MAX_BASE_AGE`; 0 = always full snapshots. Entries older
    /// than the newest ack are dropped, so normally only ~RTT ticks stay. 🧪
    pub delta_history: usize,
    /// Upper bound of entities over all kept delta bases of one session
    /// (memory: 32 B each, so 4096 ≈ 130 kB). Large views keep fewer ticks;
    /// a client that never acks cannot make the server hold more. 🧪
    pub delta_history_entities: usize,
    /// Snapshot payload per client and second for prioritized entity
    /// changes (byte budget, ROADMAP Úloha 4, krok 4). Changes the client
    /// must get again (sent after its base) and removals come first and may
    /// exceed it. 🧪
    pub snapshot_budget_bps: u32,
    /// A change older than this goes before all fresher ones, whatever the
    /// distance (bound on how long an entity in the AOI stays outdated, as
    /// far as the budget allows). 🧪
    pub max_stale: Duration,
    /// Client movement (`PlayerState`) checks 🧪: horizontal speed on foot
    /// and in a vehicle, vertical speed (falls), and slack for jitter and
    /// rounding, in m/s and metres.
    pub max_foot_speed: f32,
    pub max_vehicle_speed: f32,
    pub max_vertical_speed: f32,
    pub movement_slack_m: f32,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            inbox_capacity: 64,
            commands_per_tick: 8,
            rate_per_sec: 60,
            rate_burst: 30,
            max_violations: 8,
            violation_decay: Duration::from_secs(10),
            handshake_timeout: Duration::from_secs(5),
            max_pending_handshakes: 16,
            ack_rate_per_sec: 40,
            ack_burst: 40,
            input_rate_per_sec: 40,
            input_burst: 40,
            max_pending_inputs: 8,
            max_input_seq_gap: 256,
            delta_history: 32,
            delta_history_entities: 4096,
            snapshot_budget_bps: 12_000,
            max_stale: Duration::from_secs(1),
            max_foot_speed: 12.0,
            max_vehicle_speed: 90.0,
            max_vertical_speed: 60.0,
            movement_slack_m: 1.0,
        }
    }
}

/// Handshake progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// Connected, waiting for `Hello`.
    AwaitingHello,
    /// `Hello` validated and queued; the tick has not applied it yet.
    Joining,
    /// Joined the world.
    Active,
}

/// Why the server ends a session. Safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    ProtocolVersionMismatch,
    AuthFailed,
    TooManyViolations,
    InboxOverflow,
    WorldFull,
    HandshakeTimeout,
    /// The network layer could not keep up with this client (full queue).
    Overloaded,
    ServerShutdown,
    ClientClosed,
}

impl DisconnectReason {
    /// Code sent to the client; `None` when the client itself closed.
    /// Internal detail (which limit was hit) is not revealed.
    pub fn wire_code(self) -> Option<DisconnectCode> {
        Some(match self {
            Self::ProtocolVersionMismatch => DisconnectCode::ProtocolVersionMismatch,
            Self::AuthFailed => DisconnectCode::AuthFailed,
            Self::TooManyViolations | Self::InboxOverflow => DisconnectCode::ProtocolViolation,
            Self::WorldFull => DisconnectCode::ServerFull,
            Self::HandshakeTimeout => DisconnectCode::HandshakeTimeout,
            Self::Overloaded => DisconnectCode::Overloaded,
            Self::ServerShutdown => DisconnectCode::ServerShutdown,
            Self::ClientClosed => return None,
        })
    }
}

/// FIFO with a fixed capacity; pushing into a full queue fails.
#[derive(Debug)]
pub struct BoundedQueue<T> {
    items: VecDeque<T>,
    capacity: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueueFull;

impl<T> BoundedQueue<T> {
    pub fn new(capacity: usize) -> Self {
        Self {
            items: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn push(&mut self, item: T) -> Result<(), QueueFull> {
        if self.items.len() >= self.capacity {
            return Err(QueueFull);
        }
        self.items.push_back(item);
        Ok(())
    }

    pub fn pop(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }
}

/// Token bucket with integer micro-token arithmetic.
#[derive(Debug, Clone)]
pub struct TokenBucket {
    micro_tokens: u64,
    capacity_micro: u64,
    rate_per_sec: u64,
    last: Instant,
}

const MICRO: u64 = 1_000_000;

impl TokenBucket {
    /// Starts full.
    pub fn new(rate_per_sec: u32, burst: u32, now: Instant) -> Self {
        let capacity_micro = u64::from(burst).saturating_mul(MICRO);
        Self {
            micro_tokens: capacity_micro,
            capacity_micro,
            rate_per_sec: u64::from(rate_per_sec),
            last: now,
        }
    }

    /// Takes one token if available. Time going backwards adds nothing.
    pub fn try_take(&mut self, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last);
        self.last = self.last.max(now);
        // micro-tokens gained = elapsed_us * rate (1 token = 1e6 micro-tokens).
        let elapsed_us = u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX);
        let gained = elapsed_us.saturating_mul(self.rate_per_sec);
        self.micro_tokens = self
            .micro_tokens
            .saturating_add(gained)
            .min(self.capacity_micro);
        if self.micro_tokens >= MICRO {
            self.micro_tokens = self.micro_tokens.saturating_sub(MICRO);
            true
        } else {
            false
        }
    }
}

/// A validated request from a client, ready for the tick. Never a result.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Client completed the version check and asks to join the world.
    Join,
    /// Client reports complete snapshots (already checked against the ticks
    /// this session was sent).
    Ack(SnapshotAck),
    /// Inputs not seen before, already range- and sequence-checked.
    Input(InputBatch),
    /// Client-reported character state (structure and order checked;
    /// movement is checked by the tick against the last accepted state).
    State(PlayerState),
}

/// Fresh inputs from one `PlayerInput`, fixed size (no allocation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputBatch {
    /// Sequence number of `inputs[0]`.
    pub newest_seq: u32,
    /// How many of `inputs` (newest first) are new to the server.
    pub fresh: usize,
    pub inputs: [MoveInput; PlayerInput::MAX_INPUTS],
}

impl InputBatch {
    /// New inputs oldest first, with their sequence numbers.
    pub fn oldest_first(&self) -> impl Iterator<Item = (u32, MoveInput)> + '_ {
        let fresh = self.inputs.get(..self.fresh).unwrap_or_default();
        fresh.iter().enumerate().rev().filter_map(|(i, input)| {
            let back = u32::try_from(i).ok()?;
            Some((self.newest_seq.checked_sub(back)?, *input))
        })
    }
}

/// One other entity as the client holds it after a snapshot:
/// `(index << 32) | generation`, the absolute quantized position and the
/// tick that position was sent in (priority: how long it may be outdated).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SentEntity {
    pub key: u64,
    pub q: [i32; 3],
    /// Facing, 1/256 turn (protocol v9).
    pub heading: u8,
    pub sent_tick: u64,
}

impl SentEntity {
    /// Same position and facing (what the client shows).
    pub fn same_state(&self, other: &Self) -> bool {
        self.q == other.q && self.heading == other.heading
    }

    pub fn key_of(index: u32, generation: u32) -> u64 {
        (u64::from(index) << 32) | u64::from(generation)
    }

    pub fn index(&self) -> u32 {
        (self.key >> 32) as u32
    }

    #[allow(clippy::cast_possible_truncation)] // low half by design
    pub fn generation(&self) -> u32 {
        self.key as u32
    }
}

/// The other entities of one sent snapshot, sorted by key: what the client
/// holds for `tick` once it arrived complete (delta base, protocol v7).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SentView {
    pub tick: u64,
    pub others: Vec<SentEntity>,
}

/// Newest acknowledgement accepted from a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AckState {
    pub last_tick: u64,
    pub history: u32,
}

/// One connected client.
#[derive(Debug)]
pub struct Session {
    pub id: SessionId,
    pub state: SessionState,
    pub inbox: BoundedQueue<Command>,
    pub limiter: TokenBucket,
    /// Violation score (see [`Session::add_violation`]); read-only outside.
    pub violations: u32,
    violations_at: Instant,
    violation_decay: Duration,
    pub entity: Option<EntityId>,
    pub pending_disconnect: Option<DisconnectReason>,
    pub connected_at: Instant,
    /// Separate budget for `SnapshotAck` (one per tick is normal traffic).
    pub ack_limiter: TokenBucket,
    /// Newest snapshot tick sent to this session; acks above it are invalid.
    pub last_sent_tick: Option<u64>,
    pub acked: Option<AckState>,
    /// Separate budget for `PlayerInput`.
    pub input_limiter: TokenBucket,
    /// Newest input sequence number received (validation input).
    pub last_input_seq: Option<u32>,
    /// Received inputs, oldest first, waiting for the tick. Bounded by
    /// `max_pending_inputs`.
    pub pending_inputs: VecDeque<(u32, MoveInput)>,
    max_pending_inputs: usize,
    max_input_seq_gap: u32,
    /// Newest input applied by the tick; sent back in snapshots.
    pub last_processed_input: Option<u32>,
    /// Movement authority of this session (server policy, copied at connect).
    pub client_movement: bool,
    /// Newest `PlayerState` sequence number received (validation input).
    pub last_state_seq: Option<u32>,
    /// Tick of the last accepted `PlayerState` (movement check baseline).
    pub last_state_tick: Option<u64>,
    /// The client's character is away from where the server keeps it (a
    /// refused movement); further refused states are the same incident and
    /// count once, until the client is back in line (it corrects itself).
    pub state_diverged: bool,
    /// Sent snapshots usable as delta bases, oldest first; at most
    /// `delta_history` entries, none older than the newest ack.
    sent_views: VecDeque<SentView>,
    delta_history: usize,
    /// Entities in `sent_views` (kept within `delta_history_entities`).
    sent_entities: usize,
    delta_history_entities: usize,
}

impl Session {
    pub fn new(id: SessionId, limits: &SessionLimits, now: Instant) -> Self {
        Self {
            id,
            state: SessionState::AwaitingHello,
            inbox: BoundedQueue::new(limits.inbox_capacity),
            limiter: TokenBucket::new(limits.rate_per_sec, limits.rate_burst, now),
            violations: 0,
            violations_at: now,
            violation_decay: limits.violation_decay,
            entity: None,
            pending_disconnect: None,
            connected_at: now,
            ack_limiter: TokenBucket::new(limits.ack_rate_per_sec, limits.ack_burst, now),
            last_sent_tick: None,
            acked: None,
            input_limiter: TokenBucket::new(limits.input_rate_per_sec, limits.input_burst, now),
            last_input_seq: None,
            pending_inputs: VecDeque::with_capacity(limits.max_pending_inputs),
            max_pending_inputs: limits.max_pending_inputs,
            max_input_seq_gap: limits.max_input_seq_gap,
            client_movement: false,
            last_state_seq: None,
            last_state_tick: None,
            state_diverged: false,
            sent_views: VecDeque::new(),
            delta_history: limits
                .delta_history
                .min(usize::try_from(Snapshot::MAX_BASE_AGE).unwrap_or(usize::MAX)),
            sent_entities: 0,
            delta_history_entities: limits.delta_history_entities,
            last_processed_input: None,
        }
    }

    /// Largest accepted jump of input sequence numbers.
    pub fn max_input_seq_gap(&self) -> u32 {
        self.max_input_seq_gap
    }

    /// Queues fresh inputs; returns how many old ones were dropped to stay
    /// within `max_pending_inputs` (client faster than the tick).
    pub fn queue_inputs(&mut self, batch: &InputBatch) -> usize {
        let mut dropped = 0usize;
        for entry in batch.oldest_first() {
            if self.max_pending_inputs == 0 {
                dropped = dropped.saturating_add(1);
                continue;
            }
            if self.pending_inputs.len() >= self.max_pending_inputs {
                self.pending_inputs.pop_front();
                dropped = dropped.saturating_add(1);
            }
            self.pending_inputs.push_back(entry);
        }
        dropped
    }

    /// Adds one violation after letting the score decay to `now`; returns
    /// the new score. Integer arithmetic only, never overflows.
    pub fn add_violation(&mut self, now: Instant) -> u32 {
        self.decay_violations(now);
        self.violations = self.violations.saturating_add(1);
        self.violations
    }

    /// Current score at `now` (applies the decay).
    pub fn violation_score(&mut self, now: Instant) -> u32 {
        self.decay_violations(now);
        self.violations
    }

    fn decay_violations(&mut self, now: Instant) {
        let interval = self.violation_decay.as_nanos();
        if interval == 0 || self.violations == 0 {
            // Nothing to forgive; restart the clock so a later first
            // violation does not inherit idle time.
            self.violations_at = now;
            return;
        }
        let elapsed = now.saturating_duration_since(self.violations_at).as_nanos();
        let steps = elapsed.checked_div(interval).unwrap_or(0);
        if steps == 0 {
            return;
        }
        let steps_u32 = u32::try_from(steps).unwrap_or(u32::MAX);
        self.violations = self.violations.saturating_sub(steps_u32);
        // Keep the remainder so decay is exact over many calls.
        let used = u64::try_from(steps.saturating_mul(interval)).unwrap_or(u64::MAX);
        self.violations_at = self
            .violations_at
            .checked_add(Duration::from_nanos(used))
            .unwrap_or(now)
            .min(now);
    }

    /// Marks the session for disconnect; the first reason wins.
    pub fn disconnect(&mut self, reason: DisconnectReason) {
        self.pending_disconnect.get_or_insert(reason);
    }

    /// Keeps the newest ack; older (reordered) acks are ignored. Returns
    /// whether the state changed.
    pub fn record_ack(&mut self, ack: SnapshotAck) -> bool {
        if self.acked.is_some_and(|a| ack.last_tick <= a.last_tick) {
            return false;
        }
        self.acked = Some(AckState {
            last_tick: ack.last_tick,
            history: ack.history,
        });
        // Only the newest acked tick is ever a base; older views are useless.
        while self
            .sent_views
            .front()
            .is_some_and(|v| v.tick < ack.last_tick)
        {
            self.pop_sent();
        }
        true
    }

    /// Base for this tick's delta: the view of the newest acked tick, if it
    /// is still kept. The ack only selects among the server's own views
    /// (nothing is allocated or trusted from the client's value).
    pub fn delta_base(&self) -> Option<&SentView> {
        let acked = self.acked?.last_tick;
        self.sent_views.iter().find(|v| v.tick == acked)
    }

    /// The newest kept view (what the last snapshot left the client with,
    /// if it arrived).
    pub fn last_view(&self) -> Option<&SentView> {
        self.sent_views.back()
    }

    /// Remembers what was sent for `view.tick`, dropping the oldest views
    /// beyond `delta_history` ticks or `delta_history_entities` entities.
    /// Returns a recycled buffer (a dropped view's) for the next tick.
    pub fn record_sent(&mut self, view: SentView) -> Option<Vec<SentEntity>> {
        if self.delta_history == 0 || view.others.len() > self.delta_history_entities {
            self.clear_sent();
            return Some(view.others);
        }
        self.sent_entities = self.sent_entities.saturating_add(view.others.len());
        self.sent_views.push_back(view);
        let mut recycled = None;
        while self.sent_views.len() > self.delta_history
            || self.sent_entities > self.delta_history_entities
        {
            recycled = self.pop_sent().or(recycled);
        }
        recycled
    }

    fn pop_sent(&mut self) -> Option<Vec<SentEntity>> {
        let view = self.sent_views.pop_front()?;
        self.sent_entities = self.sent_entities.saturating_sub(view.others.len());
        Some(view.others)
    }

    /// Forgets all bases (the next snapshot is full).
    pub fn clear_sent(&mut self) {
        self.sent_views.clear();
        self.sent_entities = 0;
    }

    /// Number of kept delta bases (memory bound tests).
    pub fn sent_views_len(&self) -> usize {
        self.sent_views.len()
    }

    /// Entities over all kept delta bases (memory bound tests).
    pub fn sent_entities(&self) -> usize {
        self.sent_entities
    }

    pub fn age(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.connected_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_is_bounded() {
        let mut q = BoundedQueue::new(2);
        q.push(1).unwrap();
        q.push(2).unwrap();
        assert_eq!(q.push(3), Err(QueueFull));
        assert_eq!(q.len(), 2);
        assert_eq!(q.pop(), Some(1));
        q.push(3).unwrap();
        assert_eq!((q.pop(), q.pop(), q.pop()), (Some(2), Some(3), None));
    }

    #[test]
    fn zero_capacity_queue_rejects_everything() {
        let mut q = BoundedQueue::new(0);
        assert_eq!(q.push(()), Err(QueueFull));
    }

    #[test]
    fn bucket_allows_burst_then_refills() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(10, 3, t0);
        assert!(b.try_take(t0) && b.try_take(t0) && b.try_take(t0));
        assert!(!b.try_take(t0));
        assert!(!b.try_take(t0 + Duration::from_millis(50)));
        assert!(b.try_take(t0 + Duration::from_millis(100)));
        assert!(!b.try_take(t0 + Duration::from_millis(100)));
    }

    #[test]
    fn bucket_never_exceeds_burst() {
        let t0 = Instant::now();
        let mut b = TokenBucket::new(1000, 2, t0);
        let later = t0 + Duration::from_secs(3600);
        assert!(b.try_take(later) && b.try_take(later));
        assert!(!b.try_take(later));
    }

    #[test]
    fn bucket_ignores_time_going_backwards() {
        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(1);
        let mut b = TokenBucket::new(1, 1, t1);
        assert!(b.try_take(t1));
        assert!(!b.try_take(t0));
        assert!(!b.try_take(t1));
    }

    #[test]
    fn first_disconnect_reason_wins() {
        let limits = SessionLimits::default();
        let mut s = Session::new(SessionId(1), &limits, Instant::now());
        s.disconnect(DisconnectReason::InboxOverflow);
        s.disconnect(DisconnectReason::ClientClosed);
        assert_eq!(s.pending_disconnect, Some(DisconnectReason::InboxOverflow));
    }

    #[test]
    fn violation_score_decays_one_per_interval() {
        let limits = SessionLimits::default();
        let now = Instant::now();
        let decay = limits.violation_decay;
        let mut s = Session::new(SessionId(1), &limits, now);
        for _ in 0..5 {
            s.add_violation(now);
        }
        assert_eq!(s.violation_score(now), 5);
        assert_eq!(s.violation_score(now + decay - Duration::from_millis(1)), 5);
        assert_eq!(s.violation_score(now + decay), 4);
        // The remainder carries over: at 2.5 intervals, one more step.
        assert_eq!(s.violation_score(now + decay * 2 + decay / 2), 3);
        assert_eq!(s.violation_score(now + decay * 100), 0);
        // Time going backwards never adds or removes anything.
        assert_eq!(s.add_violation(now), 1);
    }

    #[test]
    fn idle_time_is_not_banked() {
        let limits = SessionLimits::default();
        let now = Instant::now();
        let mut s = Session::new(SessionId(1), &limits, now);
        // A long clean period does not pre-pay future violations.
        let later = now + limits.violation_decay * 50;
        for _ in 0..3 {
            s.add_violation(later);
        }
        assert_eq!(s.violation_score(later), 3);
    }
    fn view(tick: u64) -> SentView {
        SentView {
            tick,
            others: vec![SentEntity {
                key: SentEntity::key_of(1, 2),
                q: [0; 3],
                heading: 0,
                sent_tick: tick,
            }],
        }
    }

    fn ack(last_tick: u64) -> SnapshotAck {
        SnapshotAck {
            last_tick,
            history: 0,
        }
    }

    /// Delta bases are bounded without acks, pruned by acks, and only the
    /// newest acked tick is ever a base.
    #[test]
    fn sent_views_are_bounded_and_follow_acks() {
        let now = Instant::now();
        let limits = SessionLimits {
            delta_history: 4,
            ..SessionLimits::default()
        };
        let mut s = Session::new(SessionId(1), &limits, now);
        assert!(s.delta_base().is_none());
        for tick in 1..=10 {
            let recycled = s.record_sent(view(tick));
            assert_eq!(recycled.is_some(), tick > 4, "oldest buffer recycled");
        }
        assert_eq!(s.sent_views_len(), 4);
        // Acked tick no longer kept: no base.
        s.record_ack(ack(5));
        assert!(s.delta_base().is_none());
        assert_eq!(s.sent_views_len(), 4);
        s.record_ack(ack(8));
        assert_eq!(s.delta_base().map(|v| v.tick), Some(8));
        assert_eq!(s.sent_views_len(), 3, "views before the ack dropped");
        // Reordered older ack: base unchanged.
        s.record_ack(ack(7));
        assert_eq!(s.delta_base().map(|v| v.tick), Some(8));
        s.clear_sent();
        assert!(s.delta_base().is_none());
    }

    /// A client that never acks, with a large view, cannot make the server
    /// keep more than the entity budget.
    #[test]
    fn sent_views_respect_the_entity_budget() {
        let now = Instant::now();
        let limits = SessionLimits {
            delta_history_entities: 1000,
            ..SessionLimits::default()
        };
        let mut s = Session::new(SessionId(1), &limits, now);
        let big = |tick: u64, n: u64| SentView {
            tick,
            others: (0..n)
                .map(|k| SentEntity {
                    key: k,
                    q: [0; 3],
                    heading: 0,
                    sent_tick: tick,
                })
                .collect(),
        };
        for tick in 0..100 {
            s.record_sent(big(tick, 300));
            assert!(s.sent_entities() <= 1000);
            let kept: usize = s.sent_views.iter().map(|v| v.others.len()).sum();
            assert_eq!(kept, s.sent_entities());
        }
        assert_eq!(s.sent_views_len(), 3);
        // A single view over the budget is not kept at all.
        assert!(s.record_sent(big(100, 1001)).is_some());
        assert_eq!((s.sent_views_len(), s.sent_entities()), (0, 0));
    }

    #[test]
    fn delta_history_is_capped_and_can_be_disabled() {
        let now = Instant::now();
        let off = SessionLimits {
            delta_history: 0,
            ..SessionLimits::default()
        };
        let mut s = Session::new(SessionId(1), &off, now);
        assert!(s.record_sent(view(1)).is_some());
        s.record_ack(ack(1));
        assert!(s.delta_base().is_none());

        let huge = SessionLimits {
            delta_history: usize::MAX,
            ..SessionLimits::default()
        };
        let mut s = Session::new(SessionId(1), &huge, now);
        for tick in 0..100 {
            s.record_sent(view(tick));
        }
        assert_eq!(
            s.sent_views_len(),
            usize::try_from(Snapshot::MAX_BASE_AGE).unwrap()
        );
    }
}
