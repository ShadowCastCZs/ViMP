//! Client-side prediction and reconciliation of the local player
//! (ARCHITECTURE.md §4, ROADMAP › Úloha 3).
//!
//! Every client tick the local input is applied at once with the shared
//! [`sixm_movement::step`] (no wait for the round trip) and kept until the
//! server confirms it. A snapshot carries the authoritative position after
//! the input `last_processed_input`; the predictor restarts from there and
//! replays the inputs the server has not applied yet. Server and client run
//! bit-identical code, so without loss the result equals the prediction and
//! nothing visible happens.
//!
//! When it differs (an input was lost beyond redundancy, the server corrected
//! the player), the rendered position does not jump: the difference becomes a
//! visual offset that shrinks every tick. Differences larger than
//! [`Smoothing::snap_distance_m`] (teleport, respawn) are applied at once.
//!
//! The server never trusts any of this: the client only sends inputs.
//! Pure logic without I/O or clocks, so tests drive it tick by tick.

use std::collections::VecDeque;

use sixm_movement::{MoveInput, MoveParams, MoveState, step};
use sixm_proto::{BoundedVec, PlayerInput, Snapshot};

use crate::interp::EntityKey;

/// How corrections are shown. 🧪 until measured in Úloha 3, krok 5.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Smoothing {
    /// Share of the visual offset kept per tick (0 = snap, 0.7 ≈ 3 ticks or
    /// 100 ms at 30 Hz to fall below a third).
    pub keep_per_tick: f32,
    /// Corrections at least this large are applied at once.
    pub snap_distance_m: f32,
    /// Offsets below this are dropped.
    pub settle_m: f32,
}

impl Default for Smoothing {
    fn default() -> Self {
        Self {
            keep_per_tick: 0.7,
            snap_distance_m: 2.0,
            settle_m: 0.001,
        }
    }
}

/// Result of one [`Predictor::reconcile`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Reconciled {
    /// Prediction confirmed, or corrected by `error_m` metres (0.0 = exact).
    Applied { error_m: f32, snapped: bool },
    /// Older than a snapshot already used; ignored.
    Stale,
}

/// Counters for measurement (`sixm-sim`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PredictionStats {
    pub reconciles: u64,
    /// Reconciles whose result differed from the prediction.
    pub corrections: u64,
    pub snaps: u64,
    pub max_error_m: f32,
    /// Inputs dropped from a full history (server far behind).
    pub history_overflows: u64,
}

/// Prediction state of the local player.
#[derive(Debug, Clone)]
pub struct Predictor {
    params: MoveParams,
    smoothing: Smoothing,
    /// Sequence number of the next input.
    next_seq: u32,
    /// Inputs not yet confirmed by the server, oldest first.
    history: VecDeque<(u32, MoveInput)>,
    /// Predicted authoritative state; `None` until the first snapshot.
    predicted: Option<MoveState>,
    /// Visual offset added to `predicted` when rendering.
    offset: [f32; 3],
    /// Newest snapshot tick used.
    last_tick: Option<u64>,
    stats: PredictionStats,
}

impl Predictor {
    /// Unconfirmed inputs kept (≈ 4 s at 30 Hz). 🧪
    pub const MAX_HISTORY: usize = 128;

    /// `params` must be the server's rules (same tick rate).
    pub fn new(params: MoveParams, smoothing: Smoothing) -> Self {
        Self {
            params,
            smoothing,
            next_seq: 0,
            history: VecDeque::with_capacity(Self::MAX_HISTORY),
            predicted: None,
            offset: [0.0; 3],
            last_tick: None,
            stats: PredictionStats::default(),
        }
    }

    /// One client tick: predicts `input` locally and returns the datagram to
    /// send (newest input plus up to three unconfirmed older ones). `None`
    /// once sequence numbers are exhausted (after ~4.5 years at 30 Hz).
    pub fn tick(&mut self, input: MoveInput) -> Option<PlayerInput> {
        let seq = self.next_seq;
        self.next_seq = seq.checked_add(1)?;
        if self.history.len() >= Self::MAX_HISTORY {
            self.history.pop_front();
            self.stats.history_overflows = self.stats.history_overflows.saturating_add(1);
        }
        self.history.push_back((seq, input));
        if let Some(state) = self.predicted.as_mut() {
            *state = step(*state, input, &self.params);
        }
        self.decay_offset();

        let recent: Vec<_> = self
            .history
            .iter()
            .rev()
            .take(PlayerInput::MAX_INPUTS)
            .map(|(_, i)| i.to_wire())
            .collect();
        let inputs = BoundedVec::try_from(recent).ok()?;
        Some(PlayerInput {
            newest_seq: seq,
            inputs,
        })
    }

    /// Applies a snapshot of the own entity: authoritative `position` after
    /// input `last_processed` (`None` = none applied yet) at `server_tick`.
    pub fn reconcile(
        &mut self,
        server_tick: u64,
        position: [f32; 3],
        last_processed: Option<u32>,
    ) -> Reconciled {
        if self.last_tick.is_some_and(|t| server_tick <= t) {
            return Reconciled::Stale;
        }
        self.last_tick = Some(server_tick);
        if let Some(done) = last_processed {
            while self.history.front().is_some_and(|(seq, _)| *seq <= done) {
                self.history.pop_front();
            }
        }
        let mut rebuilt = MoveState { position };
        for (_, input) in &self.history {
            rebuilt = step(rebuilt, *input, &self.params);
        }

        self.stats.reconciles = self.stats.reconciles.saturating_add(1);
        let Some(previous) = self.predicted.replace(rebuilt) else {
            return Reconciled::Applied {
                error_m: 0.0,
                snapped: false,
            };
        };
        let error = sub(previous.position, rebuilt.position);
        let error_m = length(error);
        if error_m == 0.0 {
            return Reconciled::Applied {
                error_m,
                snapped: false,
            };
        }
        self.stats.corrections = self.stats.corrections.saturating_add(1);
        self.stats.max_error_m = self.stats.max_error_m.max(error_m);
        // Keep the rendered position where it was; the offset then shrinks.
        let offset = add(self.offset, error);
        let distance = length(offset);
        // NaN (never expected) snaps rather than lingering.
        let snapped = distance.is_nan() || distance >= self.smoothing.snap_distance_m;
        if snapped {
            self.stats.snaps = self.stats.snaps.saturating_add(1);
            self.offset = [0.0; 3];
        } else {
            self.offset = offset;
        }
        Reconciled::Applied { error_m, snapped }
    }

    /// [`Self::reconcile`] from a received snapshot part, if it carries the
    /// exact own entity (`Snapshot::own`, part 0 only). Quantized entries are
    /// never used here: reconciliation needs the server's exact position.
    /// `None` = not in this part.
    pub fn reconcile_snapshot(&mut self, snap: &Snapshot, own: EntityKey) -> Option<Reconciled> {
        let state = snap
            .own
            .filter(|e| (e.entity_index, e.entity_generation) == own)?;
        Some(self.reconcile(snap.server_tick, state.position, snap.last_processed_input))
    }

    /// Where to draw the local player: prediction plus the shrinking
    /// correction offset. `None` before the first snapshot.
    pub fn render_position(&self) -> Option<[f32; 3]> {
        self.predicted.map(|s| add(s.position, self.offset))
    }

    /// Predicted authoritative position (without visual smoothing).
    pub fn predicted_position(&self) -> Option<[f32; 3]> {
        self.predicted.map(|s| s.position)
    }

    /// Inputs waiting for confirmation.
    pub fn unconfirmed(&self) -> usize {
        self.history.len()
    }

    pub fn stats(&self) -> PredictionStats {
        self.stats
    }

    fn decay_offset(&mut self) {
        let keep = self.smoothing.keep_per_tick.clamp(0.0, 1.0);
        let keep = if keep.is_finite() { keep } else { 0.0 };
        self.offset = self.offset.map(|c| c * keep);
        let distance = length(self.offset);
        if distance.is_nan() || distance < self.smoothing.settle_m {
            self.offset = [0.0; 3];
        }
    }
}

fn add(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax + bx, ay + by, az + bz]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    let [ax, ay, az] = a;
    let [bx, by, bz] = b;
    [ax - bx, ay - by, az - bz]
}

fn length(v: [f32; 3]) -> f32 {
    let [x, y, z] = v;
    (x * x + y * y + z * z).sqrt()
}
