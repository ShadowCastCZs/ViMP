//! Authoritative server state and the simulation tick (ARCHITECTURE.md §3).
//!
//! The network layer (krok 3) calls [`Server::connect`], [`Server::receive`]
//! and [`Server::close`]; the tick thread calls [`Server::tick`] at the
//! configured rate. Client bytes reach the world only through
//! [`crate::validation::validate`].

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use sixm_movement::{MoveParams, MoveState, step};
use sixm_proto::frame::{MAX_DATAGRAM_FRAME, MAX_STREAM_FRAME};
use sixm_proto::{
    BoundedVec, Channel, Disconnect, EntityRef, EntityState, MAX_COORD, Message, PROTOCOL_VERSION,
    PlayerState, QUANT_PER_M, QuantEntity, Snapshot, Welcome, encode_frame, quantize,
    quantize_heading,
};

use crate::aoi::SpatialGrid;
use crate::config::ServerConfig;
use crate::entity::{EntityId, EntityRegistry};
use crate::metrics::{LatencySummary, LatencyWindow};
use crate::session::{
    Command, DisconnectReason, SentEntity, SentView, Session, SessionId, SessionLimits,
    SessionState,
};
use crate::validation::{Rejection, validate};

/// Upper bound on live entities. 🧪
pub const DEFAULT_MAX_ENTITIES: u32 = 4096;

/// Entities in one session's snapshot (own included); the nearest are kept
/// when more are in range. Worst-case encoding stays below
/// `Snapshot::MAX_PARTS` datagrams. 🧪
pub const MAX_VISIBLE: usize = 768;
/// Tick-time samples kept for percentiles (≈ 10 s at 30 Hz).
pub const TICK_WINDOW: usize = 300;

/// Server-owned entity state.
#[derive(Debug, Clone, PartialEq)]
pub struct Entity {
    pub owner: Option<SessionId>,
    pub position: [f32; 3],
    /// Facing in radians (game convention: 0 faces +y, counter-clockwise),
    /// from `PlayerState` or the direction of simulated movement.
    pub heading: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectError {
    ServerFull,
    TooManyPendingHandshakes,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiveOutcome {
    Accepted,
    Rejected(Rejection),
    UnknownSession,
}

/// A frame the network layer must send to a session: on the reliable stream
/// (without the length prefix) or as a datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outbound {
    pub session: SessionId,
    pub channel: Channel,
    pub frame: Vec<u8>,
}

/// Result of one tick, for the network layer and metrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TickReport {
    pub tick: u64,
    pub duration: Duration,
    pub over_budget: bool,
    pub disconnected: Vec<(SessionId, DisconnectReason)>,
}

#[derive(Debug)]
pub struct Server {
    cfg: ServerConfig,
    limits: SessionLimits,
    world: EntityRegistry<Entity>,
    sessions: BTreeMap<SessionId, Session>,
    next_session: u64,
    tick: u64,
    tick_times: LatencyWindow,
    overruns: u64,
    rejections: u64,
    outgoing: Vec<Outbound>,
    snapshot_truncations: u64,
    /// Snapshots sent as a delta against an acked base (protocol v7).
    delta_snapshots: u64,
    /// Entity changes deferred by the byte budget, since start.
    deferred_changes: u64,
    /// `PlayerState`s refused while their session was already diverged
    /// (one violation per incident).
    state_drops: u64,
    /// Longest a deferred change had been outdated, in ticks, since the
    /// last [`Server::take_max_deferred_age`].
    max_deferred_age: u64,
    datagram_drops: u64,
    /// Inputs dropped because a client sent faster than the tick.
    input_overflows: u64,
    /// Movement rules for player inputs (`None` only for an invalid tick
    /// rate, which config validation already refuses).
    move_params: Option<MoveParams>,
    #[cfg(feature = "dev-insecure")]
    bench: Option<crate::bench_world::BenchWorld>,
}

impl Server {
    pub fn new(cfg: ServerConfig, limits: SessionLimits, max_entities: u32) -> Self {
        #[cfg(feature = "dev-insecure")]
        let bench = cfg
            .bench_area_m
            .map(|area| crate::bench_world::BenchWorld::new(area, cfg.tick_rate_hz));
        let move_params = MoveParams::for_tick_rate(cfg.tick_rate_hz).filter(MoveParams::is_valid);
        Self {
            cfg,
            limits,
            world: EntityRegistry::with_capacity(max_entities),
            sessions: BTreeMap::new(),
            next_session: 1,
            tick: 0,
            tick_times: LatencyWindow::new(TICK_WINDOW),
            overruns: 0,
            rejections: 0,
            outgoing: Vec::new(),
            snapshot_truncations: 0,
            delta_snapshots: 0,
            deferred_changes: 0,
            state_drops: 0,
            max_deferred_age: 0,
            datagram_drops: 0,
            input_overflows: 0,
            move_params,
            #[cfg(feature = "dev-insecure")]
            bench,
        }
    }

    /// Tick period derived from the configured rate.
    pub fn tick_period(&self) -> Duration {
        let hz = u64::from(self.cfg.tick_rate_hz.max(1));
        Duration::from_nanos(1_000_000_000 / hz)
    }

    /// Registers a new connection. Fails when `max_clients` are connected or
    /// `max_pending_handshakes` sessions have not completed the handshake.
    pub fn connect(&mut self, now: Instant) -> Result<SessionId, ConnectError> {
        if self.sessions.len() >= usize::from(self.cfg.max_clients) {
            return Err(ConnectError::ServerFull);
        }
        let pending = self
            .sessions
            .values()
            .filter(|s| s.state != SessionState::Active)
            .count();
        if pending >= self.limits.max_pending_handshakes {
            return Err(ConnectError::TooManyPendingHandshakes);
        }
        let id = SessionId(self.next_session);
        // Ids are never reused; refuse rather than wrap or saturate.
        self.next_session = self
            .next_session
            .checked_add(1)
            .ok_or(ConnectError::ServerFull)?;
        let mut session = Session::new(id, &self.limits, now);
        session.client_movement = self.cfg.client_movement;
        self.sessions.insert(id, session);
        Ok(id)
    }

    /// Passes received bytes through the validation layer into the session
    /// inbox. Never blocks and never touches the world directly.
    pub fn receive(
        &mut self,
        id: SessionId,
        channel: Channel,
        bytes: &[u8],
        now: Instant,
    ) -> ReceiveOutcome {
        let Some(session) = self.sessions.get_mut(&id) else {
            return ReceiveOutcome::UnknownSession;
        };
        let result = validate(session, &self.cfg.auth, channel, bytes, now)
            .and_then(|cmd| session.inbox.push(cmd).map_err(|_| Rejection::InboxFull));
        match result {
            Ok(()) => ReceiveOutcome::Accepted,
            Err(rejection) => {
                // Datagrams are unreliable by design and arrive in bursts
                // after QUIC loss recovery: over budget they are dropped and
                // counted, not punished. Stream messages over budget are.
                let datagram_over_budget = channel == Channel::Datagram
                    && matches!(
                        rejection,
                        Rejection::RateLimited
                            | Rejection::AckRateLimited
                            | Rejection::InputRateLimited
                            | Rejection::InputStale
                            | Rejection::StateStale
                    );
                if datagram_over_budget {
                    self.datagram_drops = self.datagram_drops.saturating_add(1);
                } else if rejection != Rejection::SessionClosing {
                    self.rejections = self.rejections.saturating_add(1);
                    let score = session.add_violation(now);
                    tracing::debug!(session = %id, ?rejection, "message rejected");
                    if let Some(reason) = rejection.fatal_reason() {
                        session.disconnect(reason);
                    } else if score > self.limits.max_violations {
                        session.disconnect(DisconnectReason::TooManyViolations);
                    }
                }
                ReceiveOutcome::Rejected(rejection)
            }
        }
    }

    /// The client closed the connection.
    pub fn close(&mut self, id: SessionId) {
        self.disconnect(id, DisconnectReason::ClientClosed);
    }

    /// Ends a session at the next tick (e.g. network overload, shutdown).
    pub fn disconnect(&mut self, id: SessionId, reason: DisconnectReason) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.disconnect(reason);
        }
    }

    /// Ends every session at the next tick.
    pub fn disconnect_all(&mut self, reason: DisconnectReason) {
        for session in self.sessions.values_mut() {
            session.disconnect(reason);
        }
    }

    /// Frames produced since the last call, in order. The network layer sends
    /// them before acting on [`TickReport::disconnected`].
    pub fn take_outgoing(&mut self) -> Vec<Outbound> {
        std::mem::take(&mut self.outgoing)
    }

    /// Runs one simulation step at the current time.
    pub fn tick(&mut self) -> TickReport {
        self.tick_at(Instant::now())
    }

    /// Runs one simulation step with `now` as the simulation clock (handshake
    /// timeouts) and records its real duration.
    pub fn tick_at(&mut self, now: Instant) -> TickReport {
        let start = Instant::now();
        self.tick = self.tick.saturating_add(1);

        let per_tick = self.limits.commands_per_tick;
        let ctx = ApplyCtx {
            tick: self.tick,
            tick_rate_hz: self.cfg.tick_rate_hz,
        };
        for session in self.sessions.values_mut() {
            for _ in 0..per_tick {
                let Some(cmd) = session.inbox.pop() else {
                    break;
                };
                if let Command::State(state) = &cmd {
                    if accept_state(&mut self.world, session, state, ctx, &self.limits) {
                        session.state_diverged = false;
                    } else if session.state_diverged {
                        // Same incident: the client has not corrected yet.
                        self.state_drops = self.state_drops.saturating_add(1);
                    } else {
                        session.state_diverged = true;
                        self.rejections = self.rejections.saturating_add(1);
                        let score = session.add_violation(now);
                        tracing::debug!(session = %session.id, "player state rejected: impossible movement");
                        if score > self.limits.max_violations {
                            session.disconnect(DisconnectReason::TooManyViolations);
                        }
                    }
                    continue;
                }
                if let Command::Input(batch) = &cmd {
                    let dropped = session.queue_inputs(batch);
                    self.input_overflows = self
                        .input_overflows
                        .saturating_add(u64::try_from(dropped).unwrap_or(u64::MAX));
                    continue;
                }
                if let Some(welcome) = apply(&mut self.world, session, cmd, ctx) {
                    push_frame(&mut self.outgoing, session.id, Channel::Stream, &welcome);
                }
            }
        }

        self.simulate_inputs();

        let timeout = self.limits.handshake_timeout;
        for session in self.sessions.values_mut() {
            if session.state != SessionState::Active && session.age(now) > timeout {
                session.disconnect(DisconnectReason::HandshakeTimeout);
            }
        }

        let disconnected = self.reap_sessions();
        #[cfg(feature = "dev-insecure")]
        self.move_bench_entities();
        self.push_snapshots();

        let duration = start.elapsed();
        let over_budget = duration > self.tick_period();
        if over_budget {
            self.overruns = self.overruns.saturating_add(1);
        }
        self.tick_times.record(duration);
        TickReport {
            tick: self.tick,
            duration,
            over_budget,
            disconnected,
        }
    }

    fn reap_sessions(&mut self) -> Vec<(SessionId, DisconnectReason)> {
        let closing: Vec<(SessionId, DisconnectReason)> = self
            .sessions
            .values()
            .filter_map(|s| s.pending_disconnect.map(|r| (s.id, r)))
            .collect();
        for &(id, reason) in &closing {
            if let Some(session) = self.sessions.remove(&id) {
                if let Some(code) = reason.wire_code() {
                    let msg = Disconnect {
                        code,
                        server_protocol_version: PROTOCOL_VERSION,
                    };
                    push_frame(&mut self.outgoing, id, Channel::Stream, &msg);
                }
                if let Some(entity) = session.entity {
                    self.world.remove(entity);
                }
                if matches!(
                    reason,
                    DisconnectReason::ClientClosed | DisconnectReason::ServerShutdown
                ) {
                    tracing::debug!(session = %id, "session closed");
                } else {
                    tracing::warn!(session = %id, ?reason, violations = session.violations, "session disconnected");
                }
            }
        }
        closing
    }

    /// Queues a snapshot for every active session with the entities within
    /// `aoi_radius_m` of its own entity (own entity first, then by distance
    /// when the snapshot would exceed `MAX_PARTS` datagrams). O(sessions ×
    /// entities); a spatial grid replaces the scan in M5.
    fn push_snapshots(&mut self) {
        let receivers: Vec<(SessionId, EntityId)> = self
            .sessions
            .values()
            .filter(|s| s.state == SessionState::Active)
            .filter_map(|s| s.entity.map(|e| (s.id, e)))
            .collect();
        if receivers.is_empty() {
            return;
        }
        let all: Vec<EntityState> = self
            .world
            .iter()
            .map(|(id, e)| EntityState {
                entity_index: id.index,
                entity_generation: id.generation,
                position: e.position,
            })
            .collect();
        // Quantized once per tick, not once per viewer (protocol v6).
        let all_q: Vec<Option<[i32; 3]>> = all.iter().map(|s| quantize_point(s.position)).collect();
        let all_h: Vec<u8> = self
            .world
            .iter()
            .map(|(_, e)| quantize_heading(e.heading))
            .collect();
        let radius = self.cfg.aoi_radius_m;
        let grid = SpatialGrid::build(all.iter().map(|s| s.position), radius);
        let mut candidates = Vec::new();
        let mut spare: Vec<SentEntity> = Vec::new();
        let mut current: Vec<SentEntity> = Vec::new();
        let mut scratch = PlanScratch::default();
        let tick = self.tick;
        let rate = u64::from(self.cfg.tick_rate_hz.max(1));
        let stale_ms = u64::try_from(self.limits.max_stale.as_millis()).unwrap_or(u64::MAX);
        let budget = Budget {
            tick,
            bytes: usize::try_from(u64::from(self.limits.snapshot_budget_bps) / rate)
                .unwrap_or(usize::MAX),
            stale_ticks: (stale_ms.saturating_mul(rate) / 1000).max(1),
            radius_q: f64::from(radius) * QUANT_PER_M,
            near_q: NEAR_M * QUANT_PER_M,
        };
        for (session, own) in receivers {
            let Some(center) = self.world.get(own).map(|e| e.position) else {
                continue;
            };
            grid.candidates(center, &mut candidates);
            let (view, truncated) =
                select_visible(&all, candidates.iter().copied(), center, own, radius);
            if truncated {
                self.snapshot_truncations = self.snapshot_truncations.saturating_add(1);
            }
            let is_own = |i: &usize| {
                all.get(*i).is_some_and(|s| {
                    s.entity_index == own.index && s.entity_generation == own.generation
                })
            };
            let (own_state, others) = match view.split_first() {
                Some((first, rest)) if is_own(first) => (all.get(*first).copied(), rest),
                _ => (None, view.as_slice()),
            };
            let Some(origin) = quantize_point(center) else {
                continue;
            };
            current.clear();
            current.extend(others.iter().filter_map(|i| {
                let s = all.get(*i)?;
                let q = (*all_q.get(*i)?)?;
                Some(SentEntity {
                    key: SentEntity::key_of(s.entity_index, s.entity_generation),
                    q,
                    heading: all_h.get(*i).copied().unwrap_or(0),
                    sent_tick: tick,
                })
            }));
            current.sort_unstable_by_key(|e| e.key);
            let Some(s) = self.sessions.get_mut(&session) else {
                continue;
            };
            s.last_sent_tick = Some(self.tick);
            let header = SnapshotHeader {
                tick: self.tick,
                last_processed_input: s.last_processed_input,
                origin,
                own: own_state,
            };
            let base = s.delta_base().filter(|b| {
                tick.checked_sub(b.tick)
                    .is_some_and(|age| (1..=Snapshot::MAX_BASE_AGE).contains(&age))
            });
            let mut view = std::mem::take(&mut spare);
            let stats = plan_changes(
                &current,
                base,
                s.last_view(),
                origin,
                &budget,
                &mut scratch,
                &mut view,
            );
            let base_tick = base.map(|b| b.tick);
            let (frames, exact) = encode_snapshot(&header, &scratch.changes, base_tick);
            if base_tick.is_some() {
                self.delta_snapshots = self.delta_snapshots.saturating_add(1);
            }
            self.deferred_changes = self.deferred_changes.saturating_add(stats.deferred);
            self.max_deferred_age = self.max_deferred_age.max(stats.max_deferred_age);
            if exact {
                spare = s
                    .record_sent(SentView { tick, others: view })
                    .unwrap_or_default();
            } else {
                // The client may hold something else than the planned view.
                s.clear_sent();
                spare = view;
            }
            for frame in frames {
                self.outgoing.push(Outbound {
                    session,
                    channel: Channel::Datagram,
                    frame,
                });
            }
        }
    }

    #[cfg(feature = "dev-insecure")]
    fn move_bench_entities(&mut self) {
        let Some(bench) = self.bench else {
            return;
        };
        // Players that send inputs move by them; the bench world only moves
        // entities whose owner has not sent any input yet.
        let ids: Vec<EntityId> = self
            .world
            .iter()
            .filter(|(_, e)| {
                e.owner
                    .and_then(|owner| self.sessions.get(&owner))
                    .is_none_or(|s| s.last_processed_input.is_none() && s.last_state_seq.is_none())
            })
            .map(|(id, _)| id)
            .collect();
        for id in ids {
            let pos = bench.position(id.index, self.tick);
            self.set_entity_position(id, pos);
        }
    }

    /// Applies at most one queued input per active session and tick with the
    /// shared movement step (`sixm-movement`), so a client that sends inputs
    /// faster than the tick does not move faster. No input = no movement.
    fn simulate_inputs(&mut self) {
        let Some(params) = self.move_params else {
            return;
        };
        for session in self.sessions.values_mut() {
            if session.state != SessionState::Active || session.pending_disconnect.is_some() {
                continue;
            }
            let Some(entity) = session.entity else {
                continue;
            };
            let Some((seq, input)) = session.pending_inputs.pop_front() else {
                continue;
            };
            session.last_processed_input = Some(seq);
            if let Some(e) = self.world.get_mut(entity) {
                // `step` clamps to the world limit, so the position stays
                // encodable.
                let next = step(
                    MoveState {
                        position: e.position,
                    },
                    input,
                    &params,
                )
                .position;
                let (dx, dy) = (next[0] - e.position[0], next[1] - e.position[1]);
                if dx != 0.0 || dy != 0.0 {
                    e.heading = (-dx).atan2(dy).rem_euclid(std::f32::consts::TAU);
                }
                e.position = next;
            }
        }
    }

    /// Server-side simulation only (no client path leads here; clients send
    /// inputs through the validation layer). Rejects positions the protocol
    /// would refuse to encode. Returns `false` for an unknown entity or an
    /// invalid position.
    pub fn set_entity_position(&mut self, id: EntityId, position: [f32; 3]) -> bool {
        if !position
            .iter()
            .all(|c| c.is_finite() && c.abs() <= MAX_COORD)
        {
            return false;
        }
        match self.world.get_mut(id) {
            Some(e) => {
                e.position = position;
                true
            }
            None => false,
        }
    }

    /// Ticks between the newest snapshot sent to a session and the newest
    /// one it acknowledged (`None` before the first ack).
    pub fn ack_lag(&self, id: SessionId) -> Option<u64> {
        let s = self.sessions.get(&id)?;
        Some(s.last_sent_tick?.saturating_sub(s.acked?.last_tick))
    }

    /// Ack lag over sessions that acknowledged at least once:
    /// (mean, max) in ticks.
    pub fn ack_lag_summary(&self) -> Option<(f64, u64)> {
        let lags: Vec<u64> = self
            .sessions
            .keys()
            .filter_map(|id| self.ack_lag(*id))
            .collect();
        let max = lags.iter().copied().max()?;
        #[allow(clippy::cast_precision_loss)] // metric value
        let mean = lags.iter().sum::<u64>() as f64 / lags.len() as f64;
        Some((mean, max))
    }

    /// Client datagrams dropped over the rate budget (not violations).
    pub fn datagram_drops(&self) -> u64 {
        self.datagram_drops
    }

    /// Inputs dropped because a client sent them faster than the tick.
    pub fn input_overflows(&self) -> u64 {
        self.input_overflows
    }

    /// Ticks whose snapshot did not fit `MAX_PARTS` datagrams (M5 budget).
    pub fn snapshot_truncations(&self) -> u64 {
        self.snapshot_truncations
    }

    /// Session snapshots sent as deltas (the rest were full).
    pub fn delta_snapshots(&self) -> u64 {
        self.delta_snapshots
    }

    /// `PlayerState`s refused while their session was already diverged.
    pub fn state_drops(&self) -> u64 {
        self.state_drops
    }

    /// Entity changes deferred by the byte budget since start.
    pub fn deferred_changes(&self) -> u64 {
        self.deferred_changes
    }

    /// Longest (in ticks) a deferred change had been outdated on its client
    /// since the previous call; resets the window.
    pub fn take_max_deferred_age(&mut self) -> u64 {
        std::mem::take(&mut self.max_deferred_age)
    }

    pub fn tick_count(&self) -> u64 {
        self.tick
    }

    pub fn tick_summary(&self) -> Option<LatencySummary> {
        self.tick_times.summary()
    }

    pub fn overruns(&self) -> u64 {
        self.overruns
    }

    pub fn rejections(&self) -> u64 {
        self.rejections
    }

    pub fn session_count(&self) -> usize {
        self.sessions.len()
    }

    pub fn session(&self, id: SessionId) -> Option<&Session> {
        self.sessions.get(&id)
    }

    pub fn entity(&self, id: EntityId) -> Option<&Entity> {
        self.world.get(id)
    }

    pub fn entity_count(&self) -> usize {
        self.world.len()
    }
}

#[derive(Debug, Clone, Copy)]
struct ApplyCtx {
    tick: u64,
    tick_rate_hz: u16,
}

/// Encodes a server message into the outgoing queue. Encoding our own
/// message can only fail on a bug; it is logged and the frame dropped.
fn push_frame<M: Message>(out: &mut Vec<Outbound>, session: SessionId, channel: Channel, msg: &M) {
    let mut buf = vec![0u8; MAX_STREAM_FRAME];
    match encode_frame(msg, &mut buf) {
        Ok(len) => {
            buf.truncate(len);
            out.push(Outbound {
                session,
                channel,
                frame: buf,
            });
        }
        Err(err) => tracing::error!(%session, %err, "failed to encode server message"),
    }
}

/// A session's view as indices into `all`: the own entity first, then
/// candidates (indices, any order) within `radius` of `center`. If more than
/// one snapshot can carry, the nearest are kept (ties at the cut-off in any
/// order) and the own entity always stays. Order after the first entry is
/// unspecified. Returns whether entities were cut off.
fn select_visible(
    all: &[EntityState],
    candidates: impl Iterator<Item = usize>,
    center: [f32; 3],
    own: EntityId,
    radius: f32,
) -> (Vec<usize>, bool) {
    let radius_sq = f64::from(radius).powi(2);
    let is_own =
        |s: &EntityState| s.entity_index == own.index && s.entity_generation == own.generation;
    let mut own_index = None;
    let mut others: Vec<(f64, usize)> = Vec::new();
    for i in candidates {
        let Some(s) = all.get(i) else {
            continue;
        };
        if is_own(s) {
            own_index = Some(i);
            continue;
        }
        let d = distance_sq(center, s.position);
        if d <= radius_sq {
            others.push((d, i));
        }
    }
    let room = MAX_VISIBLE.saturating_sub(usize::from(own_index.is_some()));
    let truncated = others.len() > room;
    if truncated {
        // O(n) partition instead of a full sort.
        others.select_nth_unstable_by(room, |a, b| a.0.total_cmp(&b.0));
        others.truncate(room);
    }
    let mut view = Vec::with_capacity(others.len().saturating_add(1));
    view.extend(own_index);
    view.extend(others.into_iter().map(|(_, i)| i));
    (view, truncated)
}

fn distance_sq(a: [f32; 3], b: [f32; 3]) -> f64 {
    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2))
        .sum()
}

/// Per-session fields of every snapshot part.
#[derive(Debug, Clone, Copy)]
struct SnapshotHeader {
    tick: u64,
    last_processed_input: Option<u32>,
    origin: [i32; 3],
    own: Option<EntityState>,
}

/// One change of the view against the base (protocol v7).
#[derive(Debug, Clone, Copy)]
enum Change {
    /// Not in the base (or no base): offset from `origin`.
    Added(QuantEntity),
    /// In the base at another position: offset from the base position.
    Moved(QuantEntity),
    Removed(EntityRef),
}

impl Change {
    /// Smallest encoded `Added`/`Moved` (five one-byte varints).
    const MIN_ENTITY_SIZE: usize = 5;

    fn size(&self) -> usize {
        match self {
            Self::Added(e) | Self::Moved(e) => quant_entity_size(e),
            Self::Removed(r) => {
                varint_len(u64::from(r.entity_index)) + varint_len(u64::from(r.entity_generation))
            }
        }
    }
}

#[derive(Default)]
struct Part {
    entities: Vec<QuantEntity>,
    moved: Vec<QuantEntity>,
    removed: Vec<EntityRef>,
}

impl Part {
    /// Whether the list `change` goes to has room for one more entry.
    fn has_room(&self, change: &Change) -> bool {
        let len = match change {
            Change::Added(_) => self.entities.len(),
            Change::Moved(_) => self.moved.len(),
            Change::Removed(_) => self.removed.len(),
        };
        len < Snapshot::MAX_ENTITIES
    }

    fn push(&mut self, change: Change) {
        match change {
            Change::Added(e) => self.entities.push(e),
            Change::Moved(e) => self.moved.push(e),
            Change::Removed(r) => self.removed.push(r),
        }
    }

    fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.moved.is_empty() && self.removed.is_empty()
    }
}

/// Entities closer than this weigh the same in the priority. 🧪
const NEAR_M: f64 = 10.0;
/// Puts outdated changes before all fresher ones (normal scores stay far
/// below: age < `stale_ticks` times a weight of at most radius / near).
/// Among outdated ones only the age counts.
const STALE_BOOST: f64 = 1e12;

/// Replication policy of one tick: byte budget and priorities (Úloha 4,
/// krok 4).
#[derive(Debug, Clone, Copy)]
struct Budget {
    tick: u64,
    /// Snapshot payload for prioritized changes.
    bytes: usize,
    /// Changes outdated this many ticks go before all fresher ones.
    stale_ticks: u64,
    /// AOI radius and [`NEAR_M`] in quantization units.
    radius_q: f64,
    near_q: f64,
}

impl Budget {
    /// Priority of a change: how long the client's copy may be outdated,
    /// weighted by closeness (near entities update up to radius / near
    /// times as often). Anything outdated `stale_ticks` comes first, oldest
    /// first whatever the distance, so no entity waits longer than
    /// `stale_ticks` plus one round over the stale ones.
    #[allow(clippy::cast_precision_loss)] // ticks and distances stay small
    fn priority(&self, age: u64, q: [i32; 3], origin: [i32; 3]) -> f64 {
        let d_sq: f64 = q
            .iter()
            .zip(origin)
            .map(|(a, b)| (f64::from(*a) - f64::from(b)).powi(2))
            .sum();
        if age >= self.stale_ticks {
            return STALE_BOOST + age as f64;
        }
        let weight = self.radius_q / d_sq.sqrt().max(self.near_q);
        (age as f64 + 1.0) * weight
    }
}

/// What a plan left for later.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PlanStats {
    /// Changes not sent this tick (over the budget).
    deferred: u64,
    /// Ticks the oldest of them has been outdated on the client.
    max_deferred_age: u64,
}

/// A change the budget may defer.
#[derive(Debug, Clone, Copy)]
struct Candidate {
    /// Index into `current`.
    cur: usize,
    /// The current value.
    change: Change,
    /// Bytes on top of what is already counted (a refresh of a repeat:
    /// only its size beyond the repeat's, often 0).
    size: usize,
    score: f64,
    age: u64,
    /// Sent after the base: if not refreshed, this value is repeated.
    repeat: Option<(Change, SentEntity)>,
}

/// Buffers reused by every session of a tick.
#[derive(Default)]
struct PlanScratch {
    changes: Vec<Change>,
    candidates: Vec<Candidate>,
    /// Per `current` index: the view entry if this snapshot carries it.
    carried: Vec<Option<SentEntity>>,
}

/// Chooses this tick's changes of `current` against `base` (both sorted by
/// key) and writes the view the client will hold after it (= base + chosen
/// changes) to `view`.
///
/// - Removals always go (cheap; otherwise the client shows ghosts).
/// - A value sent after the base (in `last`, the newest view, with a newer
///   `sent_tick`) always goes again, so the client never falls back to an
///   older state than it may already show. It is repeated as it was (same
///   `sent_tick`), so once the base catches up it is no longer repeated.
/// - Every other change, and refreshing a repeated one, is a candidate,
///   taken by [`Budget::priority`] while it fits the bytes the first two
///   left; the rest is deferred (the client keeps its value).
///
/// With acks `L` ticks behind, a change is repeated ~`L` times, so the
/// budget refreshes ~budget / (L + 1) entities a tick.
fn plan_changes(
    current: &[SentEntity],
    base: Option<&SentView>,
    last: Option<&SentView>,
    origin: [i32; 3],
    budget: &Budget,
    scratch: &mut PlanScratch,
    view: &mut Vec<SentEntity>,
) -> PlanStats {
    let PlanScratch {
        changes,
        candidates,
        carried,
    } = scratch;
    changes.clear();
    candidates.clear();
    carried.clear();
    carried.resize(current.len(), None);
    view.clear();
    let base_tick = base.map(|b| b.tick);
    let base_es = base.map_or(&[][..], |b| b.others.as_slice());
    let last_es = last.map_or(&[][..], |l| l.others.as_slice());
    let mut used = 0usize;
    let push = |changes: &mut Vec<Change>, used: &mut usize, change: Change| {
        *used = used.saturating_add(change.size());
        changes.push(change);
    };
    // Positions are within ±MAX_QUANT, so offsets always fit; a failure
    // would only leave the client at its previous value.
    let change_to = |e: &SentEntity, in_base: Option<&SentEntity>| match in_base {
        Some(b) => quant(e, b.q).map(Change::Moved),
        None => quant(e, origin).map(Change::Added),
    };
    let mut old = base_es.iter().peekable();
    let mut prev = last_es.iter().peekable();
    for (i, e) in current.iter().enumerate() {
        while let Some(b) = old.next_if(|b| b.key < e.key) {
            push(changes, &mut used, removed(b));
        }
        while prev.next_if(|p| p.key < e.key).is_some() {}
        let in_base = old.next_if(|b| b.key == e.key);
        let in_last = prev
            .next_if(|p| p.key == e.key)
            .filter(|p| base_tick.is_none_or(|t| p.sent_tick > t));
        let repeat = match in_last {
            Some(p) if in_base.is_none_or(|b| !b.same_state(p)) => {
                let Some(change) = change_to(p, in_base) else {
                    continue;
                };
                if let Some(slot) = carried.get_mut(i) {
                    *slot = Some(*p);
                }
                if p.same_state(e) {
                    push(changes, &mut used, change); // the repeat is the current value
                    continue;
                }
                // Counted now, pushed unless refreshed (below).
                used = used.saturating_add(change.size());
                Some((change, *p))
            }
            _ => None,
        };
        if repeat.is_none() && in_base.is_some_and(|b| b.same_state(e)) {
            continue;
        }
        let Some(change) = change_to(e, in_base) else {
            continue;
        };
        let (size, sent_tick) = match repeat {
            Some((r, p)) => (change.size().saturating_sub(r.size()), Some(p.sent_tick)),
            None => (change.size(), in_base.map(|b| b.sent_tick)),
        };
        let age = sent_tick.map_or(budget.stale_ticks, |t| budget.tick.saturating_sub(t));
        candidates.push(Candidate {
            cur: i,
            change,
            size,
            score: budget.priority(age, e.q, origin),
            age,
            repeat,
        });
    }
    for b in old {
        push(changes, &mut used, removed(b));
    }

    // Everything fits: all go (= plain v7). Otherwise strictly by priority
    // until the first that does not fit; the rest waits. A refresh of a
    // repeat costs little, but in this order it only goes when it matters
    // more than older changes: otherwise the same entities would be
    // refreshed (and so repeated) forever and the others starve.
    let mut room = budget.bytes.saturating_sub(used);
    let wanted: usize = candidates.iter().map(|c| c.size).sum();
    let mut limit = candidates.len();
    if wanted > room {
        // At most `room / MIN` sized ones fit, plus every free one.
        let free = candidates.iter().filter(|c| c.size == 0).count();
        limit = (room / Change::MIN_ENTITY_SIZE)
            .saturating_add(free)
            .saturating_add(1)
            .min(candidates.len());
        let by_score = |a: &Candidate, b: &Candidate| b.score.total_cmp(&a.score);
        if limit > 0 && limit < candidates.len() {
            candidates.select_nth_unstable_by(limit - 1, by_score);
        }
        if let Some(best) = candidates.get_mut(..limit) {
            best.sort_unstable_by(by_score);
        }
    }
    let mut stats = PlanStats::default();
    let mut open = true;
    for (n, c) in candidates.iter().enumerate() {
        open = open && n < limit && c.size <= room;
        if open {
            room -= c.size;
            changes.push(c.change);
            if let (Some(slot), Some(e)) = (carried.get_mut(c.cur), current.get(c.cur)) {
                *slot = Some(SentEntity {
                    sent_tick: budget.tick,
                    ..*e
                });
            }
        } else {
            if let Some((r, _)) = c.repeat {
                changes.push(r);
            }
            stats.deferred = stats.deferred.saturating_add(1);
            stats.max_deferred_age = stats.max_deferred_age.max(c.age);
        }
    }

    // The client's view after this snapshot.
    let mut old = base_es.iter().peekable();
    for (e, carried) in current.iter().zip(carried.iter()) {
        while old.next_if(|b| b.key < e.key).is_some() {}
        let in_base = old.next_if(|b| b.key == e.key);
        if let Some(entry) = carried {
            view.push(*entry);
        } else if let Some(b) = in_base {
            view.push(*b);
        }
    }
    stats
}

fn removed(e: &SentEntity) -> Change {
    Change::Removed(EntityRef {
        entity_index: e.index(),
        entity_generation: e.generation(),
    })
}

/// `e` relative to `from`, `None` if an offset does not fit `i32`.
fn quant(e: &SentEntity, from: [i32; 3]) -> Option<QuantEntity> {
    let [Some(dx), Some(dy), Some(dz)] = [
        e.q[0].checked_sub(from[0]),
        e.q[1].checked_sub(from[1]),
        e.q[2].checked_sub(from[2]),
    ] else {
        return None;
    };
    Some(QuantEntity {
        entity_index: e.index(),
        entity_generation: e.generation(),
        offset: [dx, dy, dz],
        heading: e.heading,
    })
}

/// Splits one session's snapshot into datagram-sized parts (at least one,
/// so an empty view still advances the client's clock). The own entity
/// travels exactly in part 0; `changes` (from [`plan_changes`]) go relative
/// to `base_tick`, or as a full snapshot without one, packed by their real
/// encoded size. Returns the frames and whether they carry every change
/// (otherwise the planned view must not become a delta base).
fn encode_snapshot(
    header: &SnapshotHeader,
    changes: &[Change],
    base_tick: Option<u64>,
) -> (Vec<Vec<u8>>, bool) {
    // Pack greedily by encoded size.
    let budget = Snapshot::MAX_PAYLOAD.saturating_sub(Snapshot::MAX_HEADER);
    let mut parts: Vec<Part> = vec![Part::default()];
    let mut used = 0usize;
    let mut exact = true;
    for change in changes.iter().copied() {
        let size = change.size();
        let full = parts
            .last()
            .is_none_or(|p| !p.has_room(&change) || used.saturating_add(size) > budget);
        if full {
            parts.push(Part::default());
            used = 0;
        }
        if let Some(part) = parts.last_mut() {
            part.push(change);
            used = used.saturating_add(size);
        }
    }
    // The first part may be empty only when there are no changes at all.
    if parts.len() > 1 && parts.first().is_some_and(Part::is_empty) {
        parts.remove(0);
    }
    if parts.len() > usize::from(Snapshot::MAX_PARTS) {
        // Unreachable with MAX_VISIBLE worst-case entities; drop the rest.
        parts.truncate(usize::from(Snapshot::MAX_PARTS));
        exact = false;
    }
    let Ok(part_count) = u8::try_from(parts.len()) else {
        return (Vec::new(), false);
    };
    let mut frames = Vec::with_capacity(parts.len());
    for (part, content) in (0u8..).zip(parts) {
        let (Ok(entities), Ok(moved), Ok(removed)) = (
            BoundedVec::try_from(content.entities),
            BoundedVec::try_from(content.moved),
            BoundedVec::try_from(content.removed),
        ) else {
            exact = false;
            continue;
        };
        let msg = Snapshot {
            server_tick: header.tick,
            part,
            part_count,
            base_tick,
            last_processed_input: header.last_processed_input,
            origin: header.origin,
            own: if part == 0 { header.own } else { None },
            entities,
            moved,
            removed,
        };
        let mut buf = vec![0u8; MAX_DATAGRAM_FRAME];
        match encode_frame(&msg, &mut buf) {
            Ok(len) => {
                buf.truncate(len);
                frames.push(buf);
            }
            Err(err) => {
                exact = false;
                tracing::error!(%err, "failed to encode snapshot");
            }
        }
    }
    (frames, exact)
}

fn quantize_point(p: [f32; 3]) -> Option<[i32; 3]> {
    let [x, y, z] = p;
    Some([quantize(x)?, quantize(y)?, quantize(z)?])
}

/// Postcard varint length: 1 byte per started 7 bits (at least one).
fn varint_len(v: u64) -> usize {
    let bits = 64u32.saturating_sub(v.leading_zeros()).max(1);
    bits.div_ceil(7) as usize
}

/// Exact postcard size of a `QuantEntity` (varints; zigzag for offsets;
/// heading u8).
fn quant_entity_size(e: &QuantEntity) -> usize {
    let zigzag = |v: i32| u64::from((v.cast_unsigned() << 1) ^ (v >> 31).cast_unsigned());
    varint_len(u64::from(e.entity_index))
        + varint_len(u64::from(e.entity_generation))
        + e.offset
            .iter()
            .map(|v| varint_len(zigzag(*v)))
            .sum::<usize>()
        + 1 // heading: one raw byte (u8)
}

/// Applies a client-reported state if the movement since the last accepted
/// one is possible (ROADMAP › Rozhodnutí: autorita nad pohybem); otherwise
/// the character stays and `false` is returned (a violation). The first
/// state after joining places the character freely (the game decides where
/// the story character is; server-chosen spawn comes with M8).
fn accept_state(
    world: &mut EntityRegistry<Entity>,
    session: &mut Session,
    state: &PlayerState,
    ctx: ApplyCtx,
    limits: &SessionLimits,
) -> bool {
    let Some(entity) = session.entity.and_then(|id| world.get_mut(id)) else {
        return true; // nothing to move (left the world): not the client's fault
    };
    if let Some(since) = session.last_state_tick {
        let ticks = ctx.tick.saturating_sub(since).max(1);
        #[allow(clippy::cast_precision_loss)] // tick gaps stay small
        let dt = ticks as f32 / f32::from(ctx.tick_rate_hz.max(1));
        let in_vehicle = state.flags & PlayerState::FLAG_IN_VEHICLE != 0;
        let horizontal = if in_vehicle {
            limits.max_vehicle_speed
        } else {
            limits.max_foot_speed
        };
        let [x0, y0, z0] = entity.position;
        let [x1, y1, z1] = state.position;
        let moved_h = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
        let moved_v = (z1 - z0).abs();
        let slack = limits.movement_slack_m;
        if moved_h > horizontal * dt + slack || moved_v > limits.max_vertical_speed * dt + slack {
            return false;
        }
    }
    entity.position = state.position;
    entity.heading = state.heading;
    session.last_state_tick = Some(ctx.tick);
    true
}

/// Applies one validated command. The only place commands change the world.
/// Returns the `Welcome` to send when a client joined.
fn apply(
    world: &mut EntityRegistry<Entity>,
    session: &mut Session,
    cmd: Command,
    ctx: ApplyCtx,
) -> Option<Welcome> {
    match cmd {
        Command::Ack(ack) => {
            session.record_ack(ack);
            None
        }
        // Handled in the tick loop (overflow counts, movement violations).
        Command::Input(_) | Command::State(_) => None,
        Command::Join => {
            if session.state != SessionState::Joining {
                return None;
            }
            let entity = Entity {
                heading: 0.0,
                owner: Some(session.id),
                position: [0.0; 3],
            };
            match world.insert(entity) {
                Ok(id) => {
                    session.entity = Some(id);
                    session.state = SessionState::Active;
                    Some(Welcome {
                        protocol_version: PROTOCOL_VERSION,
                        session_id: session.id.0,
                        entity_index: id.index,
                        entity_generation: id.generation,
                        tick_rate_hz: ctx.tick_rate_hz,
                        server_tick: ctx.tick,
                    })
                }
                Err(_) => {
                    session.disconnect(DisconnectReason::WorldFull);
                    None
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sixm_proto::dequantize;

    fn xorshift(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    #[allow(clippy::cast_precision_loss)]
    fn world(n: u32, spread: f32, seed: u64) -> Vec<EntityState> {
        let mut st = seed;
        let mut unit = || (xorshift(&mut st) % 1_000_001) as f32 / 1_000_000.0 - 0.5;
        (0..n)
            .map(|i| EntityState {
                entity_index: i,
                entity_generation: 1,
                position: [unit() * spread, unit() * spread, unit() * 20.0],
            })
            .collect()
    }

    fn sorted(v: &[EntityState]) -> Vec<(u32, u32)> {
        let mut keys: Vec<_> = v
            .iter()
            .map(|s| (s.entity_index, s.entity_generation))
            .collect();
        keys.sort_unstable();
        keys
    }

    #[test]
    fn quant_entity_size_matches_postcard() {
        for v in [
            0,
            1,
            -1,
            63,
            -64,
            64,
            8191,
            -8192,
            8192,
            1 << 20,
            i32::MAX,
            i32::MIN,
        ] {
            for idx in [0u32, 127, 128, u32::MAX] {
                let e = QuantEntity {
                    entity_index: idx,
                    entity_generation: idx / 3,
                    offset: [v, v / -2, v / 7],
                    heading: (idx % 256) as u8,
                };
                let encoded = postcard::to_allocvec(&e).unwrap();
                assert_eq!(quant_entity_size(&e), encoded.len(), "{e:?}");
            }
        }
    }

    /// A sorted view of `states` as the server records it.
    fn view(states: &[EntityState]) -> Vec<SentEntity> {
        let mut v: Vec<SentEntity> = states
            .iter()
            .map(|s| SentEntity {
                key: SentEntity::key_of(s.entity_index, s.entity_generation),
                q: quantize_point(s.position).unwrap(),
                heading: 0,
                sent_tick: 0,
            })
            .collect();
        v.sort_unstable_by_key(|e| e.key);
        v
    }

    fn unlimited(tick: u64) -> Budget {
        Budget {
            tick,
            bytes: usize::MAX,
            stale_ticks: 30,
            radius_q: 150.0 * QUANT_PER_M,
            near_q: NEAR_M * QUANT_PER_M,
        }
    }

    /// Plans every change (no budget, nothing sent after the base) and
    /// encodes it, as v7 did before the byte budget.
    fn encode_all(
        header: &SnapshotHeader,
        current: &[SentEntity],
        base: Option<&SentView>,
    ) -> (Vec<Vec<u8>>, bool) {
        let mut scratch = PlanScratch::default();
        let mut view = Vec::new();
        let stats = plan_changes(
            current,
            base,
            None,
            header.origin,
            &unlimited(header.tick),
            &mut scratch,
            &mut view,
        );
        assert_eq!(stats, PlanStats::default());
        let kept: Vec<_> = view.iter().map(|e| (e.key, e.q)).collect();
        let want: Vec<_> = current.iter().map(|e| (e.key, e.q)).collect();
        assert_eq!(kept, want, "without a budget the view is the current one");
        encode_snapshot(header, &scratch.changes, base.map(|b| b.tick))
    }

    fn header(tick: u64, own: &EntityState) -> SnapshotHeader {
        SnapshotHeader {
            tick,
            last_processed_input: Some(5),
            origin: quantize_point(own.position).unwrap(),
            own: Some(*own),
        }
    }

    /// Decodes and checks the part structure every snapshot must have.
    fn decode_parts(frames: &[Vec<u8>]) -> Vec<Snapshot> {
        use sixm_proto::{Channel, Direction, decode_frame};
        assert!(!frames.is_empty());
        assert!(
            frames.len() <= usize::from(Snapshot::MAX_PARTS),
            "{}",
            frames.len()
        );
        frames
            .iter()
            .enumerate()
            .map(|(i, f)| {
                assert!(f.len() <= MAX_DATAGRAM_FRAME);
                let snap = decode_frame(f, Channel::Datagram, Direction::ServerToClient)
                    .unwrap()
                    .decode::<Snapshot>()
                    .unwrap();
                assert_eq!(usize::from(snap.part), i);
                assert_eq!(usize::from(snap.part_count), frames.len());
                assert_eq!(snap.own.is_some(), i == 0);
                snap
            })
            .collect()
    }

    /// Parts never exceed the datagram, stay within MAX_PARTS for the
    /// largest view, and carry every entity once with the own entity exact.
    #[test]
    fn snapshot_parts_carry_everything_within_limits() {
        for (n, spread) in [(0u32, 0.0f32), (1, 10.0), (300, 300.0), (767, 2_000_000.0)] {
            let all = world(n + 1, spread, 9);
            let (own, others) = all.split_first().unwrap();
            let current = view(others);
            let (frames, exact) = encode_all(&header(42, own), &current, None);
            assert!(exact);
            let mut seen = Vec::new();
            for snap in decode_parts(&frames) {
                assert_eq!(snap.base_tick, None);
                seen.extend(snap.states());
            }
            assert_eq!(seen.first(), Some(own), "own entity exact and first");
            assert_eq!(seen.len(), all.len());
            let mut rest: Vec<_> = seen.iter().skip(1).copied().collect();
            rest.sort_unstable_by_key(|s| (s.entity_index, s.entity_generation));
            let mut want = others.to_vec();
            want.sort_unstable_by_key(|s| (s.entity_index, s.entity_generation));
            for (got, want) in rest.iter().zip(&want) {
                assert_eq!(got.entity_index, want.entity_index);
                for (g, w) in got.position.iter().zip(want.position) {
                    // Half a quantization step, plus f32 rounding far out.
                    assert!((g - w).abs() <= 0.004 + w.abs() * 1e-7, "{g} vs {w}");
                }
            }
        }
    }

    /// Worst deltas still fit: the whole largest view replaced (every base
    /// entity removed, as many new ones far away) or moved across the map.
    #[test]
    fn delta_parts_stay_within_limits_in_the_worst_case() {
        let n = u32::try_from(MAX_VISIBLE).unwrap() - 1;
        let all = world(n + 1, 2_000_000.0, 3);
        let (own, others) = all.split_first().unwrap();
        let base = SentView {
            tick: 10,
            others: view(others),
        };
        let replaced: Vec<EntityState> = world(n + 1, 2_000_000.0, 4)
            .iter()
            .skip(1)
            .map(|s| EntityState {
                entity_generation: 9,
                ..*s
            })
            .collect();
        let moved: Vec<EntityState> = others
            .iter()
            .map(|s| EntityState {
                position: s.position.map(|c| -c),
                ..*s
            })
            .collect();
        for current in [view(&replaced), view(&moved)] {
            let (frames, exact) = encode_all(&header(42, own), &current, Some(&base));
            assert!(exact);
            let parts = decode_parts(&frames);
            assert!(parts.iter().all(|p| p.base_tick == Some(10)));
        }
    }

    /// The client rebuilds exactly the server's view from base + delta:
    /// unchanged entities are omitted, moved/new/removed ones applied.
    #[test]
    fn client_rebuilds_delta_exactly() {
        use sixm_client::interp::SnapshotBuffer;
        let all = world(401, 300.0, 5);
        let (own, others) = all.split_first().unwrap();
        let base_view = view(others);
        let mut client = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        let (frames, _) = encode_all(&header(41, own), &base_view, None);
        for snap in decode_parts(&frames) {
            client.insert(&snap);
        }
        assert!(client.is_complete(41));

        // 100 gone, 100 moved, 100 unchanged, 100 kept but slot reused
        // (new generation), plus 50 new.
        let mut next: Vec<EntityState> = Vec::new();
        for (i, s) in others.iter().enumerate() {
            match i / 100 {
                0 => {}
                1 => next.push(EntityState {
                    position: [s.position[0] + 0.17, s.position[1] - 3.0, s.position[2]],
                    ..*s
                }),
                2 => next.push(*s),
                _ => next.push(EntityState {
                    entity_generation: s.entity_generation + 1,
                    ..*s
                }),
            }
        }
        next.extend(world(51, 300.0, 6).iter().skip(1).map(|s| EntityState {
            entity_index: s.entity_index + 10_000,
            ..*s
        }));
        let current = view(&next);
        let base = SentView {
            tick: 41,
            others: base_view.clone(),
        };
        let (frames, exact) = encode_all(&header(42, own), &current, Some(&base));
        assert!(exact);
        let parts = decode_parts(&frames);
        let moved: usize = parts.iter().map(|p| p.moved.len()).sum();
        let removed: usize = parts.iter().map(|p| p.removed.len()).sum();
        let added: usize = parts.iter().map(|p| p.entities.len()).sum();
        assert_eq!((moved, removed, added), (100, 200, 150));
        // Delivered out of order.
        for snap in parts.iter().rev() {
            client.insert(snap);
        }
        assert!(client.is_complete(42));
        let got = client.sample(42.0);
        let mut want: BTreeMap<(u32, u32), [f32; 3]> = current
            .iter()
            .map(|e| ((e.index(), e.generation()), e.q.map(dequantize)))
            .collect();
        want.insert((own.entity_index, own.entity_generation), own.position);
        assert_eq!(got, want);
        assert_eq!(client.ack().map(|a| a.last_tick), Some(42));
    }

    /// Entity `i` at `x` metres east of the origin, generation 1.
    fn at(i: u32, x: f32, sent_tick: u64) -> SentEntity {
        SentEntity {
            key: SentEntity::key_of(i, 1),
            q: quantize_point([x, 0.0, 0.0]).unwrap(),
            heading: 0,
            sent_tick,
        }
    }

    fn budget(tick: u64, bytes: usize) -> Budget {
        Budget {
            bytes,
            ..unlimited(tick)
        }
    }

    fn keys(changes: &[Change]) -> Vec<(char, u32)> {
        changes
            .iter()
            .map(|c| match c {
                Change::Added(e) => ('a', e.entity_index),
                Change::Moved(e) => ('m', e.entity_index),
                Change::Removed(r) => ('r', r.entity_index),
            })
            .collect()
    }

    /// Over the budget the nearest changes go first, but a change outdated
    /// for `stale_ticks` beats them all; the bytes stay within the budget.
    #[test]
    fn budget_takes_nearest_and_outdated_first() {
        // 40 entities at 1..=40 × 3 m, all moved by 1 m since tick 95;
        // entity 40 (farthest) was last sent at tick 50 (outdated).
        let base = SentView {
            tick: 99,
            others: (1..=40)
                .map(|i| at(i, i as f32 * 3.0, if i == 40 { 50 } else { 95 }))
                .collect(),
        };
        let current: Vec<_> = (1..=40).map(|i| at(i, i as f32 * 3.0 + 1.0, 100)).collect();
        let mut scratch = PlanScratch::default();
        let mut view = Vec::new();
        let b = budget(100, 30);
        let stats = plan_changes(
            &current,
            Some(&base),
            Some(&base),
            [0; 3],
            &b,
            &mut scratch,
            &mut view,
        );
        let chosen = keys(&scratch.changes);
        assert_eq!(
            chosen.first(),
            Some(&('m', 40)),
            "outdated first: {chosen:?}"
        );
        // Then the nearest (all within NEAR_M weigh the same: 1, 2, 3).
        let mut rest: Vec<u32> = chosen.iter().skip(1).map(|c| c.1).collect();
        rest.sort_unstable();
        assert_eq!(rest, (1..=rest.len() as u32).collect::<Vec<_>>());
        let bytes: usize = scratch.changes.iter().map(Change::size).sum();
        assert!(bytes <= 30, "{bytes}");
        assert_eq!(stats.deferred, 40 - chosen.len() as u64);
        assert_eq!(stats.max_deferred_age, 5);
    }

    /// Removals and changes sent after the base go even with no budget, and
    /// deferred changes leave the client's base value in the view.
    #[test]
    fn removals_and_resends_ignore_the_budget() {
        let base = SentView {
            tick: 10,
            others: vec![at(1, 1.0, 5), at(2, 2.0, 5), at(3, 3.0, 5), at(4, 4.0, 5)],
        };
        // Tick 11 (built on base 10) already sent 2's move and 6's arrival.
        let last = SentView {
            tick: 11,
            others: vec![
                at(1, 1.0, 5),
                at(2, 2.5, 11),
                at(3, 3.0, 5),
                at(4, 4.0, 5),
                at(6, 6.0, 11),
            ],
        };
        // Now: 1 gone, 2 moved on, 3 moved (deferred), 4 unchanged, 5 new
        // (deferred), 6 still there.
        let current = vec![
            at(2, 2.75, 12),
            at(3, 3.5, 12),
            at(4, 4.0, 12),
            at(5, 5.0, 12),
            at(6, 6.0, 12),
        ];
        let mut scratch = PlanScratch::default();
        let mut view = Vec::new();
        let stats = plan_changes(
            &current,
            Some(&base),
            Some(&last),
            [0; 3],
            &budget(12, 0),
            &mut scratch,
            &mut view,
        );
        let mut sent = keys(&scratch.changes);
        sent.sort_unstable();
        assert_eq!(sent, vec![('a', 6), ('m', 2), ('r', 1)]);
        // 2 is repeated at the value the client may show (not refreshed).
        let two = scratch.changes.iter().find_map(|c| match c {
            Change::Moved(e) if e.entity_index == 2 => Some(e.offset),
            _ => None,
        });
        assert_eq!(two, Some([64, 0, 0]), "2.5 m - 2.0 m");
        assert_eq!(stats.deferred, 3, "refresh of 2, move of 3, arrival of 5");
        assert_eq!(
            view,
            vec![at(2, 2.5, 11), at(3, 3.0, 5), at(4, 4.0, 5), at(6, 6.0, 11)]
        );
        // With room, 2 is refreshed instead of repeated.
        plan_changes(
            &current,
            Some(&base),
            Some(&last),
            [0; 3],
            &budget(12, 1000),
            &mut scratch,
            &mut view,
        );
        assert_eq!(scratch.changes.len(), 5);
        assert_eq!(view.first(), Some(&at(2, 2.75, 12)));
        // Without any base everything sent before goes again.
        plan_changes(
            &current,
            None,
            Some(&last),
            [0; 3],
            &budget(12, 0),
            &mut scratch,
            &mut view,
        );
        let mut sent = keys(&scratch.changes);
        sent.sort_unstable();
        assert_eq!(sent, vec![('a', 2), ('a', 3), ('a', 4), ('a', 6)]);
    }

    /// With every tick acked at once, a budget for ~10 of 200 moving
    /// entities still refreshes each of them within a bounded time.
    #[test]
    fn every_entity_is_refreshed_within_a_bound() {
        let n = 200u32;
        let mut view: Vec<SentEntity> = (0..n).map(|i| at(i, (i % 150) as f32, 0)).collect();
        let mut scratch = PlanScratch::default();
        let mut next = Vec::new();
        let mut worst = 0u64;
        for tick in 1..400u64 {
            let current: Vec<_> = (0..n)
                .map(|i| at(i, (i % 150) as f32 + tick as f32 * 0.1, tick))
                .collect();
            let base = SentView {
                tick: tick - 1,
                others: view.clone(),
            };
            plan_changes(
                &current,
                Some(&base),
                Some(&base),
                [0; 3],
                &budget(tick, 60),
                &mut scratch,
                &mut next,
            );
            std::mem::swap(&mut view, &mut next);
            if tick > 100 {
                for e in &view {
                    worst = worst.max(tick - e.sent_tick);
                }
            }
        }
        // stale_ticks (30) plus one round over the entities at ~10 a tick.
        assert!(worst <= 30 + 25, "worst age {worst}");
    }

    /// Acks 4 ticks behind: changes are repeated until acked, yet nothing
    /// starves (the repeats do not refresh themselves forever).
    #[test]
    fn late_acks_do_not_starve_entities() {
        const LAG: usize = 4;
        let n = 200u32;
        let mut views: Vec<Vec<SentEntity>> =
            vec![(0..n).map(|i| at(i, (i % 150) as f32, 0)).collect()];
        let mut scratch = PlanScratch::default();
        let mut worst = 0u64;
        let mut refreshed = 0usize;
        for tick in 1..600u64 {
            let current: Vec<_> = (0..n)
                .map(|i| at(i, (i % 150) as f32 + tick as f32 * 0.1, tick))
                .collect();
            let t = views.len() - 1;
            let base = SentView {
                tick: t.saturating_sub(LAG) as u64,
                others: views[t.saturating_sub(LAG)].clone(),
            };
            let last = SentView {
                tick: t as u64,
                others: views[t].clone(),
            };
            let mut next = Vec::new();
            plan_changes(
                &current,
                Some(&base),
                Some(&last),
                [0; 3],
                &budget(tick, 60),
                &mut scratch,
                &mut next,
            );
            let bytes: usize = scratch.changes.iter().map(Change::size).sum();
            assert!(bytes <= 60 + 20, "repeats stay near the budget: {bytes}");
            refreshed += next.iter().filter(|e| e.sent_tick == tick).count();
            if tick > 300 {
                for e in &next {
                    worst = worst.max(tick - e.sent_tick);
                }
            }
            views.push(next);
        }
        assert!(refreshed > 500, "{refreshed}");
        // ~10 a tick shared by LAG + 1 sends: a round of 200 in ~100 ticks.
        assert!(worst <= 30 + 120, "worst age {worst}");
    }

    /// Protocol v9: turning on the spot is a change (offset 0, new facing);
    /// the same facing and position is not.
    #[test]
    fn turning_in_place_is_a_change() {
        let mut turned = at(1, 5.0, 3);
        turned.heading = 64;
        let base = SentView {
            tick: 9,
            others: vec![at(1, 5.0, 3), at(2, 6.0, 3)],
        };
        let current = vec![turned, at(2, 6.0, 10)];
        let mut scratch = PlanScratch::default();
        let mut view = Vec::new();
        plan_changes(
            &current,
            Some(&base),
            Some(&base),
            [0; 3],
            &unlimited(10),
            &mut scratch,
            &mut view,
        );
        let changes: Vec<_> = scratch
            .changes
            .iter()
            .map(|c| match c {
                Change::Moved(e) => (e.entity_index, e.offset, e.heading),
                other => panic!("unexpected {other:?}"),
            })
            .collect();
        assert_eq!(changes, vec![(1, [0, 0, 0], 64)]);
        assert_eq!(view.first().map(|e| e.heading), Some(64));
    }

    /// The grid must give the same view as the full scan: same entities,
    /// own entity first, same truncation, independent of candidate order.
    #[test]
    fn grid_view_equals_full_scan() {
        let cases = [
            (300u32, 1000.0f32, 150.0f32),
            (300, 300.0, 150.0),
            (900, 50.0, 150.0), // > 768 visible: truncation path
            (400, 2000.0, 37.5),
            (200, 10.0, 1.0),
            (100, 0.0, 150.0), // all in one point
        ];
        let mut candidates = Vec::new();
        for (seed, (n, spread, radius)) in (1u64..).zip(cases) {
            let mut all = world(n, spread, seed);
            // Entities exactly on cell boundaries and at negative multiples.
            if let Some(e) = all.get_mut(0) {
                e.position = [radius, -radius, 0.0];
            }
            if let Some(e) = all.get_mut(1) {
                e.position = [-2.0 * radius, 2.0 * radius, 0.0];
            }
            let grid = SpatialGrid::build(all.iter().map(|s| s.position), radius);
            for own_state in &all {
                let own = EntityId {
                    index: own_state.entity_index,
                    generation: own_state.entity_generation,
                };
                let center = own_state.position;
                grid.candidates(center, &mut candidates);
                let states = |(view, cut): (Vec<usize>, bool)| {
                    (view.iter().map(|i| all[*i]).collect::<Vec<_>>(), cut)
                };
                let fast = states(select_visible(
                    &all,
                    candidates.iter().copied(),
                    center,
                    own,
                    radius,
                ));
                let full = states(select_visible(&all, 0..all.len(), center, own, radius));
                let reversed = states(select_visible(
                    &all,
                    (0..all.len()).rev(),
                    center,
                    own,
                    radius,
                ));
                for (name, view) in [("grid", &fast), ("reversed", &reversed)] {
                    assert_eq!(view.1, full.1, "{name}: truncation");
                    assert_eq!(view.0.first(), full.0.first(), "{name}: own first");
                    assert_eq!(view.0.len(), full.0.len(), "{name}: size");
                    if !full.1 {
                        assert_eq!(
                            sorted(&view.0),
                            sorted(&full.0),
                            "{name}: n {n}, radius {radius}"
                        );
                    }
                }
                if full.1 {
                    // Truncated: every kept entity is at least as near as
                    // every dropped one.
                    let kept: std::collections::HashSet<_> = sorted(&full.0).into_iter().collect();
                    let d = |s: &EntityState| distance_sq(center, s.position);
                    let farthest_kept = full.0.iter().skip(1).map(d).fold(0.0, f64::max);
                    let nearest_dropped = all
                        .iter()
                        .filter(|s| !kept.contains(&(s.entity_index, s.entity_generation)))
                        .map(d)
                        .fold(f64::INFINITY, f64::min);
                    assert!(farthest_kept <= nearest_dropped);
                }
                assert_eq!(full.0.first(), Some(own_state));
            }
        }
    }

    /// AOI selection cost: grid vs full scan for 1024 viewers over growing
    /// worlds (5 km square). Run with `--profile perf -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore = "benchmark"]
    fn grid_scaling_benchmark() {
        for n in [1024u32, 4096, 16_384] {
            let all = world(n, 5000.0, 7);
            let viewers: Vec<_> = all.iter().take(1024).copied().collect();
            let radius = 150.0;
            let mut candidates = Vec::new();
            let mut kept = 0usize;
            let t = std::time::Instant::now();
            let grid = SpatialGrid::build(all.iter().map(|s| s.position), radius);
            for v in &viewers {
                let own = EntityId {
                    index: v.entity_index,
                    generation: v.entity_generation,
                };
                grid.candidates(v.position, &mut candidates);
                kept += select_visible(&all, candidates.iter().copied(), v.position, own, radius)
                    .0
                    .len();
            }
            let with_grid = t.elapsed();
            let t = std::time::Instant::now();
            for v in &viewers {
                let own = EntityId {
                    index: v.entity_index,
                    generation: v.entity_generation,
                };
                kept += select_visible(&all, 0..all.len(), v.position, own, radius)
                    .0
                    .len();
            }
            let full = t.elapsed();
            println!(
                "GRID {n:>6} entities, 1024 viewers: grid {with_grid:?}, full scan {full:?} ({kept})"
            );
        }
    }
}
