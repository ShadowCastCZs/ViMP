//! Shared movement (ARCHITECTURE.md §4, ROADMAP › Úloha 3).
//!
//! The server simulates player movement from inputs with [`step`]; the client
//! predicts its own player with the very same function. Both must reach
//! bit-identical results, otherwise every prediction ends in a correction.
//!
//! Determinism rules for this crate:
//! - only `+`, `-`, `*`, `/`, `sqrt`, comparisons and clamping on `f32`
//!   (IEEE 754 requires these to be correctly rounded, so every platform gets
//!   the same bits); no `sin`/`cos`/`powf` or other library maths, no fused
//!   multiply-add, no parallel reductions;
//! - inputs are small integers, never floats from the network;
//! - speed, tick length and world bounds come from [`MoveParams`], which the
//!   server owns; a client cannot move faster by sending larger numbers.
//!
//! Axes: `x`/`y` are the horizontal plane, `z` is up and is not changed by
//! walking (no gravity or terrain until a game adapter provides them).
#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

use sixm_proto::{InputCmd, MAX_COORD};

/// One tick of player intent. Built only through [`MoveInput::new`], so the
/// fields are always in range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct MoveInput {
    x: i8,
    y: i8,
    flags: u8,
}

impl MoveInput {
    /// Largest axis magnitude; `-128` is refused so both directions are
    /// symmetric.
    pub const AXIS_MAX: i8 = 127;
    /// Run instead of walk (wire definition: [`InputCmd`]).
    pub const FLAG_SPRINT: u8 = InputCmd::FLAG_SPRINT;
    /// Every flag this version understands; others are refused.
    pub const KNOWN_FLAGS: u8 = InputCmd::KNOWN_FLAGS;

    /// Stick axes in `-127..=127` (right, forward) and flags. `None` for
    /// `-128` or unknown flags (fail closed).
    pub const fn new(x: i8, y: i8, flags: u8) -> Option<Self> {
        if x == i8::MIN || y == i8::MIN || flags & !Self::KNOWN_FLAGS != 0 {
            return None;
        }
        Some(Self { x, y, flags })
    }

    /// From the wire format (same checks as the decoder).
    pub const fn from_wire(cmd: InputCmd) -> Option<Self> {
        Self::new(cmd.x, cmd.y, cmd.flags)
    }

    /// To the wire format.
    pub const fn to_wire(self) -> InputCmd {
        InputCmd {
            x: self.x,
            y: self.y,
            flags: self.flags,
        }
    }

    pub const fn x(self) -> i8 {
        self.x
    }

    pub const fn y(self) -> i8 {
        self.y
    }

    pub const fn flags(self) -> u8 {
        self.flags
    }

    pub const fn sprint(self) -> bool {
        self.flags & Self::FLAG_SPRINT != 0
    }

    /// No movement.
    pub const fn idle() -> Self {
        Self {
            x: 0,
            y: 0,
            flags: 0,
        }
    }
}

/// Simulated state of one player.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MoveState {
    /// World position in metres.
    pub position: [f32; 3],
}

/// Server-owned movement rules. 🧪 until a game adapter supplies real ones.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MoveParams {
    pub walk_speed_mps: f32,
    pub sprint_speed_mps: f32,
    /// Length of one tick in seconds.
    pub dt: f32,
    /// Positions are clamped to `±world_limit` on every axis.
    pub world_limit: f32,
}

impl MoveParams {
    pub const MAX_SPEED_MPS: f32 = 100.0;

    /// Default speeds at the given tick rate; `None` for a zero rate.
    pub fn for_tick_rate(tick_rate_hz: u16) -> Option<Self> {
        (tick_rate_hz > 0).then(|| Self {
            walk_speed_mps: 5.0,
            sprint_speed_mps: 8.0,
            dt: 1.0 / f32::from(tick_rate_hz),
            world_limit: MAX_COORD,
        })
    }

    /// Finite, positive and bounded parameters only.
    pub fn is_valid(&self) -> bool {
        let speed = |v: f32| (0.0..=Self::MAX_SPEED_MPS).contains(&v);
        speed(self.walk_speed_mps)
            && speed(self.sprint_speed_mps)
            && self.dt.is_finite()
            && self.dt > 0.0
            && self.dt <= 1.0
            && self.world_limit.is_finite()
            && self.world_limit > 0.0
            && self.world_limit <= MAX_COORD
    }

    /// Farthest one step can move (diagonals included).
    pub fn max_step(&self) -> f32 {
        self.walk_speed_mps.max(self.sprint_speed_mps) * self.dt
    }
}

/// Advances `state` by one tick of `input`. Pure and deterministic.
///
/// The stick vector is scaled to at most length 1, so a diagonal is not
/// faster than a straight line. A non-finite position (never produced here)
/// is reset to the origin rather than propagated.
pub fn step(state: MoveState, input: MoveInput, params: &MoveParams) -> MoveState {
    let axis = f32::from(MoveInput::AXIS_MAX);
    let mut dx = f32::from(input.x) / axis;
    let mut dy = f32::from(input.y) / axis;
    let len_sq = dx * dx + dy * dy;
    if len_sq > 1.0 {
        let inv = 1.0 / len_sq.sqrt();
        dx *= inv;
        dy *= inv;
    }
    let speed = if input.sprint() {
        params.sprint_speed_mps
    } else {
        params.walk_speed_mps
    };
    let dist = speed * params.dt;
    let limit = params.world_limit;
    // `max`/`min` instead of `f32::clamp`, which panics on bad bounds.
    let clamp = |v: f32| {
        if v.is_finite() {
            v.max(-limit).min(limit)
        } else {
            0.0
        }
    };
    let [x, y, z] = state.position;
    MoveState {
        position: [clamp(x + dx * dist), clamp(y + dy * dist), clamp(z)],
    }
}
