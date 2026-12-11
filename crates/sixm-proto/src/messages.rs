//! Message registry. Adding a message: follow the `new-message` skill.

use serde::{Deserialize, Serialize};

use crate::bounded::{BoundedString, BoundedVec};
use crate::error::ProtoError;
use crate::frame::{Channel, Direction, Message};

/// Every message type on the wire. The discriminant is the `msg_type` byte.
/// Values are never reused; 0 is reserved as invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum MessageType {
    Hello = 1,
    Welcome = 2,
    Disconnect = 3,
    Snapshot = 4,
    SnapshotAck = 5,
    PlayerInput = 6,
    PlayerState = 7,
}

impl MessageType {
    /// All message types, for registry-wide tests.
    pub const ALL: &'static [Self] = &[
        Self::Hello,
        Self::Welcome,
        Self::Disconnect,
        Self::Snapshot,
        Self::SnapshotAck,
        Self::PlayerInput,
        Self::PlayerState,
    ];

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            2 => Some(Self::Welcome),
            3 => Some(Self::Disconnect),
            4 => Some(Self::Snapshot),
            5 => Some(Self::SnapshotAck),
            6 => Some(Self::PlayerInput),
            7 => Some(Self::PlayerState),
            _ => None,
        }
    }

    pub const fn channel(self) -> Channel {
        match self {
            Self::Hello | Self::Welcome | Self::Disconnect => Channel::Stream,
            Self::Snapshot | Self::SnapshotAck | Self::PlayerInput | Self::PlayerState => {
                Channel::Datagram
            }
        }
    }

    pub const fn direction(self) -> Direction {
        match self {
            Self::Hello | Self::SnapshotAck | Self::PlayerInput | Self::PlayerState => {
                Direction::ClientToServer
            }
            Self::Welcome | Self::Disconnect | Self::Snapshot => Direction::ServerToClient,
        }
    }

    /// Maximum payload size in bytes (excluding the type byte).
    pub const fn max_payload(self) -> usize {
        match self {
            Self::Hello => Hello::MAX_PAYLOAD,
            Self::Welcome => Welcome::MAX_PAYLOAD,
            Self::Disconnect => Disconnect::MAX_PAYLOAD,
            Self::Snapshot => Snapshot::MAX_PAYLOAD,
            Self::SnapshotAck => SnapshotAck::MAX_PAYLOAD,
            Self::PlayerInput => PlayerInput::MAX_PAYLOAD,
            Self::PlayerState => PlayerState::MAX_PAYLOAD,
        }
    }
}

/// Printable ASCII (space allowed), non-empty.
fn is_printable_ascii(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
}

/// Client → server, reliable stream, first message on a connection.
///
/// `protocol_version` must stay the **first field** in every protocol
/// version, so a server can read it from any `Hello` and reject a mismatch
/// gracefully before decoding the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Must equal [`crate::PROTOCOL_VERSION`] to be accepted by the server.
    pub protocol_version: u16,
    /// Client build label for diagnostics: printable ASCII, 1..=32 bytes.
    pub client_build: BoundedString<{ Hello::MAX_BUILD_LEN }>,
    /// Session credential, printable ASCII, 1..=64 bytes. Until M8 the server
    /// accepts only a dev test token, and only when built with `dev-insecure`.
    /// Never logged.
    pub auth_token: BoundedString<{ Hello::MAX_TOKEN_LEN }>,
}

impl Hello {
    pub const MAX_BUILD_LEN: usize = 32;
    pub const MAX_TOKEN_LEN: usize = 64;
    /// u16 varint (≤ 3) + 2 × (length varint (1) + bytes).
    pub const MAX_PAYLOAD: usize = 3 + 1 + Self::MAX_BUILD_LEN + 1 + Self::MAX_TOKEN_LEN;
}

impl Message for Hello {
    const TYPE: MessageType = MessageType::Hello;

    fn validate(&self) -> Result<(), ProtoError> {
        if !is_printable_ascii(self.client_build.as_str()) {
            return Err(ProtoError::InvalidField("client_build"));
        }
        if !is_printable_ascii(self.auth_token.as_str()) {
            return Err(ProtoError::InvalidField("auth_token"));
        }
        Ok(())
    }
}

/// Server → client, reliable stream: handshake accepted, client joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol_version: u16,
    /// Session handle assigned by the server (diagnostics).
    pub session_id: u64,
    /// The client's own entity: index and generation.
    pub entity_index: u32,
    pub entity_generation: u32,
    /// Server simulation rate, 1..=128 Hz.
    pub tick_rate_hz: u16,
    /// Server tick at which the client joined.
    pub server_tick: u64,
}

impl Welcome {
    /// u16 (3) + u64 (10) + u32 (5) + u32 (5) + u16 (3) + u64 (10).
    pub const MAX_PAYLOAD: usize = 3 + 10 + 5 + 5 + 3 + 10;
}

impl Message for Welcome {
    const TYPE: MessageType = MessageType::Welcome;

    fn validate(&self) -> Result<(), ProtoError> {
        if !(1..=128).contains(&self.tick_rate_hz) {
            return Err(ProtoError::InvalidField("tick_rate_hz"));
        }
        Ok(())
    }
}

/// Reason sent to the client before the server closes the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DisconnectCode {
    ProtocolVersionMismatch,
    AuthFailed,
    ProtocolViolation,
    ServerFull,
    HandshakeTimeout,
    Overloaded,
    ServerShutdown,
}

/// Server → client, reliable stream: the session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disconnect {
    pub code: DisconnectCode,
    /// Server's protocol version, so an outdated client can tell the user.
    pub server_protocol_version: u16,
}

impl Disconnect {
    /// Enum variant varint (1) + u16 (3).
    pub const MAX_PAYLOAD: usize = 1 + 3;
}

impl Message for Disconnect {
    const TYPE: MessageType = MessageType::Disconnect;
}

/// Reads only the leading `protocol_version` of a `Hello` payload.
/// Works across protocol versions (see [`Hello`]).
pub fn peek_hello_version(payload: &[u8]) -> Result<u16, ProtoError> {
    postcard::take_from_bytes::<u16>(payload)
        .map(|(version, _)| version)
        .map_err(|_| ProtoError::Malformed)
}

/// Largest absolute coordinate accepted on the wire (metres). 🧪
pub const MAX_COORD: f32 = 1_000_000.0;

/// Replicated state of one entity in a snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EntityState {
    pub entity_index: u32,
    pub entity_generation: u32,
    /// World position in metres; finite and within ±[`MAX_COORD`].
    pub position: [f32; 3],
}

impl EntityState {
    /// u32 (5) + u32 (5) + 3 × f32 (4).
    pub const MAX_ENCODED: usize = 5 + 5 + 3 * 4;

    fn validate(&self) -> Result<(), ProtoError> {
        if self
            .position
            .iter()
            .all(|c| c.is_finite() && c.abs() <= MAX_COORD)
        {
            Ok(())
        } else {
            Err(ProtoError::InvalidField("position"))
        }
    }
}

/// Positions of other entities travel quantized: this many units per metre
/// (7.8 mm steps). 🧪 (ROADMAP › Rozhodnutí: kvantizace).
pub const QUANT_PER_M: f64 = 128.0;
/// Largest absolute quantized coordinate (±[`MAX_COORD`]).
pub const MAX_QUANT: i32 = 128_000_000;

/// Quantizes a world coordinate; `None` if not finite or beyond
/// ±[`MAX_COORD`].
#[allow(clippy::cast_possible_truncation)] // bounded by MAX_QUANT
pub fn quantize(v: f32) -> Option<i32> {
    if !v.is_finite() || v.abs() > MAX_COORD {
        return None;
    }
    let q = (f64::from(v) * QUANT_PER_M).round();
    // |q| <= MAX_QUANT here, so the cast is exact.
    Some(q as i32)
}

/// Inverse of [`quantize`] (to the nearest `f32`).
#[allow(clippy::cast_possible_truncation)] // f64 -> f32 rounding is intended
pub fn dequantize(q: i32) -> f32 {
    (f64::from(q) / QUANT_PER_M) as f32
}

/// Another entity in a snapshot: position quantized relative to the
/// snapshot's `origin` (varints: nearby entities take few bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuantEntity {
    pub entity_index: u32,
    pub entity_generation: u32,
    /// Offset from `Snapshot::origin` in 1/[`QUANT_PER_M`] m.
    pub offset: [i32; 3],
    /// Facing, 1/256 of a turn (see [`quantize_heading`]; protocol v9).
    /// Every value is valid.
    pub heading: u8,
}

impl QuantEntity {
    /// u32 (5) + u32 (5) + 3 × i32 zigzag varint (5) + u8 (1).
    pub const MAX_ENCODED: usize = 5 + 5 + 3 * 5 + 1;
}

/// Heading (radians, any finite value) as 1/256 of a turn, 0 = the game's
/// zero heading. Non-finite headings become 0.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // rem_euclid keeps 0..256
pub fn quantize_heading(radians: f32) -> u8 {
    if !radians.is_finite() {
        return 0;
    }
    let turns = f64::from(radians) / std::f64::consts::TAU;
    let steps = (turns * 256.0).round().rem_euclid(256.0);
    steps as u8
}

/// Inverse of [`quantize_heading`], in `0..TAU`.
pub fn dequantize_heading(q: u8) -> f32 {
    f32::from(q) * (std::f32::consts::TAU / 256.0)
}

/// Reference to an entity that left the receiver's view (delta snapshots).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRef {
    pub entity_index: u32,
    pub entity_generation: u32,
}

impl EntityRef {
    /// u32 (5) + u32 (5).
    pub const MAX_ENCODED: usize = 5 + 5;
}

/// Server → client, unreliable datagram: authoritative state at one tick.
///
/// A tick's snapshot may be split into `part_count` datagrams so each stays
/// within [`crate::frame::MAX_DATAGRAM_FRAME`]; any part may be lost.
///
/// The receiver's own entity travels exactly (`own`, in part 0) because the
/// client reconciles its prediction from it bit for bit; all other entities
/// are quantized (protocol v6).
///
/// Delta snapshots (protocol v7): with `base_tick` set, the other entities
/// are relative to the state of that tick, which the client acknowledged as
/// complete: `entities` are new ones (offset from `origin`), `moved` changed
/// ones (offset from their base position), `removed` left the view, and
/// anything else is unchanged. Only all parts together give the state.
/// Without `base_tick` the snapshot is full: `entities` is the whole view and
/// `moved`/`removed` are empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub server_tick: u64,
    pub part: u8,
    pub part_count: u8,
    /// Tick the other entities are relative to; `None` = full state. At most
    /// [`Snapshot::MAX_BASE_AGE`] ticks before `server_tick`.
    pub base_tick: Option<u64>,
    /// Newest [`PlayerInput`] sequence number the server has applied for the
    /// receiving session (in every part, since any part may be lost); the
    /// client reconciles its prediction from here. `None` before the first.
    pub last_processed_input: Option<u32>,
    /// Quantized reference point (the receiver's position) for `entities`.
    pub origin: [i32; 3],
    /// The receiver's own entity, exact; only in part 0.
    pub own: Option<EntityState>,
    /// Entities with a position relative to `origin`: all of them in a full
    /// snapshot, the ones not in the base in a delta.
    pub entities: BoundedVec<QuantEntity, { Snapshot::MAX_ENTITIES }>,
    /// Delta only: entities of the base at a new position; `offset` is
    /// relative to their position in the base.
    pub moved: BoundedVec<QuantEntity, { Snapshot::MAX_ENTITIES }>,
    /// Delta only: entities of the base no longer in the view.
    pub removed: BoundedVec<EntityRef, { Snapshot::MAX_ENTITIES }>,
}

impl Snapshot {
    /// Upper bound of entries per list and datagram (allocation bound); the
    /// real number is limited by the datagram size. 🧪
    pub const MAX_ENTITIES: usize = 128;
    /// Datagrams per tick. 🧪
    pub const MAX_PARTS: u8 = 32;
    /// Oldest base a delta may refer to, in ticks before `server_tick`
    /// (≈ 1 s at 30 Hz). Clients keep at least this many ticks. 🧪
    pub const MAX_BASE_AGE: u64 = 32;
    /// Largest absolute `moved` offset: between two in-range positions.
    pub const MAX_MOVE: i32 = 2 * MAX_QUANT;
    /// Whatever fits one datagram; every field is bounded on its own.
    pub const MAX_PAYLOAD: usize = crate::frame::MAX_DATAGRAM_FRAME - crate::frame::TYPE_BYTE;
    /// Fixed part of the encoding: u64 (10) + u8 (1) + u8 (1) + Option<u64>
    /// (11) + Option<u32> (6) + origin 3 × i32 (15) + Option<EntityState>
    /// (1 + 22) + 3 list lengths (2 each).
    pub const MAX_HEADER: usize = 10 + 1 + 1 + 11 + 6 + 15 + 1 + EntityState::MAX_ENCODED + 3 * 2;

    /// Absolute quantized position of an entity in `entities`; `None` if out
    /// of range. Integer only (cheap enough for validation of every entity).
    pub fn quantized_of(&self, e: &QuantEntity) -> Option<[i32; 3]> {
        apply_offset(self.origin, e.offset)
    }

    /// Absolute position of an entity in `entities`; `None` if out of range.
    pub fn position_of(&self, e: &QuantEntity) -> Option<[f32; 3]> {
        self.quantized_of(e).map(|q| q.map(dequantize))
    }

    /// Whether the other entities are relative to a base tick.
    pub fn is_delta(&self) -> bool {
        self.base_tick.is_some()
    }

    /// `own` (exact) followed by `entities` with their absolute positions:
    /// in a full snapshot that is the part's whole content, in a delta only
    /// the new entities (`moved` needs the base). Invalid entries never
    /// decode (see `validate`), so nothing is skipped silently.
    pub fn states(&self) -> impl Iterator<Item = EntityState> + '_ {
        self.own
            .into_iter()
            .chain(self.entities.as_slice().iter().filter_map(|e| {
                Some(EntityState {
                    entity_index: e.entity_index,
                    entity_generation: e.entity_generation,
                    position: self.position_of(e)?,
                })
            }))
    }
}

/// `base + offset` per axis, `None` on overflow or outside ±[`MAX_QUANT`].
/// The one rule for resolving quantized positions (origin- or base-relative).
pub fn apply_offset(base: [i32; 3], offset: [i32; 3]) -> Option<[i32; 3]> {
    let [bx, by, bz] = base;
    let [dx, dy, dz] = offset;
    let abs = |b: i32, d: i32| {
        let q = b.checked_add(d)?;
        (q.checked_abs()? <= MAX_QUANT).then_some(q)
    };
    Some([abs(bx, dx)?, abs(by, dy)?, abs(bz, dz)?])
}

impl Message for Snapshot {
    const TYPE: MessageType = MessageType::Snapshot;

    fn validate(&self) -> Result<(), ProtoError> {
        if self.part_count == 0 || self.part_count > Self::MAX_PARTS {
            return Err(ProtoError::InvalidField("part_count"));
        }
        if self.part >= self.part_count {
            return Err(ProtoError::InvalidField("part"));
        }
        match self.base_tick {
            Some(base) => {
                let age = self.server_tick.checked_sub(base);
                if !age.is_some_and(|a| (1..=Self::MAX_BASE_AGE).contains(&a)) {
                    return Err(ProtoError::InvalidField("base_tick"));
                }
            }
            None => {
                if !self.moved.is_empty() || !self.removed.is_empty() {
                    return Err(ProtoError::InvalidField("base_tick"));
                }
            }
        }
        if self.own.is_some() && self.part != 0 {
            return Err(ProtoError::InvalidField("own"));
        }
        if let Some(own) = &self.own {
            own.validate()?;
        }
        if self
            .origin
            .iter()
            .any(|c| c.checked_abs().is_none_or(|a| a > MAX_QUANT))
        {
            return Err(ProtoError::InvalidField("origin"));
        }
        for e in self.entities.as_slice() {
            if self.quantized_of(e).is_none() {
                return Err(ProtoError::InvalidField("offset"));
            }
        }
        // The base position is unknown here; the client checks the result.
        for e in self.moved.as_slice() {
            if e.offset
                .iter()
                .any(|d| d.checked_abs().is_none_or(|a| a > Self::MAX_MOVE))
            {
                return Err(ProtoError::InvalidField("moved"));
            }
        }
        Ok(())
    }
}

/// Client → server, unreliable datagram: which snapshots arrived complete
/// (all parts). Basis for delta snapshots (M5); the server never trusts it
/// beyond "the client claims to have these ticks" and rejects ticks it has
/// not sent yet.
///
/// Acks may arrive out of order or get lost, so each one also carries the
/// 32 ticks before `last_tick`: bit `i` of `history` set = tick
/// `last_tick - 1 - i` arrived complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotAck {
    /// Newest server tick the client received completely.
    pub last_tick: u64,
    pub history: u32,
}

impl SnapshotAck {
    /// u64 varint (10) + u32 varint (5).
    pub const MAX_PAYLOAD: usize = 10 + 5;

    /// Ticks acknowledged by this message, newest first (at most 33).
    pub fn acked_ticks(&self) -> impl Iterator<Item = u64> + '_ {
        let older = (0..32u32).filter_map(move |i| {
            let bit = 1u32.checked_shl(i)?;
            if self.history & bit == 0 {
                return None;
            }
            self.last_tick.checked_sub(u64::from(i))?.checked_sub(1)
        });
        std::iter::once(self.last_tick).chain(older)
    }
}

impl Message for SnapshotAck {
    const TYPE: MessageType = MessageType::SnapshotAck;

    /// Any values are structurally valid; consistency with the server's
    /// tick is checked in the server's validation layer.
    fn validate(&self) -> Result<(), ProtoError> {
        Ok(())
    }
}

/// One tick of player intent on the wire. Only intent: the server decides
/// speed and position (SECURITY.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InputCmd {
    /// Stick right/left, `-127..=127` (`-128` is invalid).
    pub x: i8,
    /// Stick forward/back, `-127..=127`.
    pub y: i8,
    /// Only [`InputCmd::KNOWN_FLAGS`] may be set.
    pub flags: u8,
}

impl InputCmd {
    pub const FLAG_SPRINT: u8 = 0b0000_0001;
    pub const KNOWN_FLAGS: u8 = Self::FLAG_SPRINT;
    /// i8 (1) + i8 (1) + u8 (1); postcard writes 8-bit values as raw bytes.
    pub const MAX_ENCODED: usize = 3;

    fn validate(&self) -> Result<(), ProtoError> {
        if self.x == i8::MIN || self.y == i8::MIN {
            return Err(ProtoError::InvalidField("axis"));
        }
        if self.flags & !Self::KNOWN_FLAGS != 0 {
            return Err(ProtoError::InvalidField("flags"));
        }
        Ok(())
    }
}

/// Client → server, unreliable datagram, one per client tick.
///
/// `inputs[i]` is the input with sequence number `newest_seq - i` (newest
/// first). Repeating the last few inputs in every datagram survives the loss
/// of single datagrams without a reliable channel. Sequence numbers start at
/// 0 per session and grow by one per client tick; the server applies each at
/// most once, in order, one per server tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayerInput {
    pub newest_seq: u32,
    pub inputs: BoundedVec<InputCmd, { PlayerInput::MAX_INPUTS }>,
}

impl PlayerInput {
    /// Inputs per datagram (newest plus up to 3 repeated). 🧪
    pub const MAX_INPUTS: usize = 4;
    /// u32 varint (5) + length varint (1) + inputs.
    pub const MAX_PAYLOAD: usize = 5 + 1 + Self::MAX_INPUTS * InputCmd::MAX_ENCODED;

    /// (sequence number, input), newest first.
    pub fn sequenced(&self) -> impl Iterator<Item = (u32, InputCmd)> + '_ {
        (0u32..)
            .zip(self.inputs.as_slice())
            .filter_map(|(i, cmd)| Some((self.newest_seq.checked_sub(i)?, *cmd)))
    }
}

impl Message for PlayerInput {
    const TYPE: MessageType = MessageType::PlayerInput;

    fn validate(&self) -> Result<(), ProtoError> {
        let count = self.inputs.as_slice().len();
        if count == 0 {
            return Err(ProtoError::InvalidField("inputs"));
        }
        // Every input needs a sequence number >= 0.
        let older = u32::try_from(count.saturating_sub(1))
            .map_err(|_| ProtoError::InvalidField("inputs"))?;
        if self.newest_seq.checked_sub(older).is_none() {
            return Err(ProtoError::InvalidField("newest_seq"));
        }
        self.inputs
            .as_slice()
            .iter()
            .try_for_each(InputCmd::validate)
    }
}

/// Client → server, unreliable datagram (protocol v8): the game's own state
/// of the sender's character, for servers running `client_movement` (the
/// game has the physics and collisions, the server does not; ROADMAP ›
/// Rozhodnutí: autorita nad pohybem). A claim, not a result: the server's
/// validation layer checks order, rate, bounds and speed against the last
/// accepted state and keeps that one if the claim fails.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    /// Increasing per session; older or repeated states are dropped.
    pub seq: u32,
    /// World position in metres; finite, within ±[`MAX_COORD`].
    pub position: [f32; 3],
    /// Metres per second; finite, each axis within ±[`PlayerState::MAX_SPEED`].
    pub velocity: [f32; 3],
    /// Radians, `0..=TAU` (as the game reports it).
    pub heading: f32,
    /// [`PlayerState::KNOWN_FLAGS`] only.
    pub flags: u8,
}

impl PlayerState {
    /// The character drives a vehicle (higher speed limit; a claim the
    /// server cannot verify yet).
    pub const FLAG_IN_VEHICLE: u8 = 0b0000_0001;
    pub const KNOWN_FLAGS: u8 = Self::FLAG_IN_VEHICLE;
    /// Wire bound of a velocity axis (m/s); the server's limits are lower.
    pub const MAX_SPEED: f32 = 200.0;
    /// u32 varint (5) + 3 × f32 (12) + 3 × f32 (12) + f32 (4) + u8 (1).
    pub const MAX_PAYLOAD: usize = 5 + 12 + 12 + 4 + 1;
}

impl Message for PlayerState {
    const TYPE: MessageType = MessageType::PlayerState;

    fn validate(&self) -> Result<(), ProtoError> {
        if !self
            .position
            .iter()
            .all(|c| c.is_finite() && c.abs() <= MAX_COORD)
        {
            return Err(ProtoError::InvalidField("position"));
        }
        if !self
            .velocity
            .iter()
            .all(|c| c.is_finite() && c.abs() <= Self::MAX_SPEED)
        {
            return Err(ProtoError::InvalidField("velocity"));
        }
        if !(self.heading.is_finite() && (0.0..=std::f32::consts::TAU).contains(&self.heading)) {
            return Err(ProtoError::InvalidField("heading"));
        }
        if self.flags & !Self::KNOWN_FLAGS != 0 {
            return Err(ProtoError::InvalidField("flags"));
        }
        Ok(())
    }
}
