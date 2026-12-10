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
    ];

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            2 => Some(Self::Welcome),
            3 => Some(Self::Disconnect),
            4 => Some(Self::Snapshot),
            5 => Some(Self::SnapshotAck),
            6 => Some(Self::PlayerInput),
            _ => None,
        }
    }

    pub const fn channel(self) -> Channel {
        match self {
            Self::Hello | Self::Welcome | Self::Disconnect => Channel::Stream,
            Self::Snapshot | Self::SnapshotAck | Self::PlayerInput => Channel::Datagram,
        }
    }

    pub const fn direction(self) -> Direction {
        match self {
            Self::Hello | Self::SnapshotAck | Self::PlayerInput => Direction::ClientToServer,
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
}

impl QuantEntity {
    /// u32 (5) + u32 (5) + 3 × i32 zigzag varint (5).
    pub const MAX_ENCODED: usize = 5 + 5 + 3 * 5;
}

/// Server → client, unreliable datagram: authoritative state at one tick.
///
/// A tick's snapshot may be split into `part_count` datagrams so each stays
/// within [`crate::frame::MAX_DATAGRAM_FRAME`]; any part may be lost.
///
/// The receiver's own entity travels exactly (`own`, in part 0) because the
/// client reconciles its prediction from it bit for bit; all other entities
/// are quantized relative to `origin` (protocol v6). Full state for now;
/// deltas against acks follow (Úloha 4, krok 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub server_tick: u64,
    pub part: u8,
    pub part_count: u8,
    /// Newest [`PlayerInput`] sequence number the server has applied for the
    /// receiving session (in every part, since any part may be lost); the
    /// client reconciles its prediction from here. `None` before the first.
    pub last_processed_input: Option<u32>,
    /// Quantized reference point (the receiver's position) for `entities`.
    pub origin: [i32; 3],
    /// The receiver's own entity, exact; only in part 0.
    pub own: Option<EntityState>,
    pub entities: BoundedVec<QuantEntity, { Snapshot::MAX_ENTITIES }>,
}

impl Snapshot {
    /// Upper bound of entities per datagram (allocation bound); the real
    /// number is limited by the datagram size. 🧪
    pub const MAX_ENTITIES: usize = 128;
    /// Datagrams per tick. 🧪
    pub const MAX_PARTS: u8 = 32;
    /// Whatever fits one datagram; every field is bounded on its own.
    pub const MAX_PAYLOAD: usize = crate::frame::MAX_DATAGRAM_FRAME - crate::frame::TYPE_BYTE;
    /// Fixed part of the encoding: u64 (10) + u8 (1) + u8 (1) + Option<u32>
    /// (6) + origin 3 × i32 (15) + Option<EntityState> (1 + 22) + length (2).
    pub const MAX_HEADER: usize = 10 + 1 + 1 + 6 + 15 + 1 + EntityState::MAX_ENCODED + 2;

    /// Absolute quantized position of an entity; `None` if out of range.
    /// Integer only (cheap enough for validation of every entity).
    pub fn quantized_of(&self, e: &QuantEntity) -> Option<[i32; 3]> {
        let [ox, oy, oz] = self.origin;
        let [dx, dy, dz] = e.offset;
        let abs = |o: i32, d: i32| {
            let q = o.checked_add(d)?;
            (q.checked_abs()? <= MAX_QUANT).then_some(q)
        };
        Some([abs(ox, dx)?, abs(oy, dy)?, abs(oz, dz)?])
    }

    /// Absolute position of a quantized entity; `None` if out of range.
    pub fn position_of(&self, e: &QuantEntity) -> Option<[f32; 3]> {
        self.quantized_of(e).map(|q| q.map(dequantize))
    }

    /// Every entity of this part with its position: `own` first (exact),
    /// then the quantized ones. Invalid entries never decode (see
    /// `validate`), so nothing is skipped silently.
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

impl Message for Snapshot {
    const TYPE: MessageType = MessageType::Snapshot;

    fn validate(&self) -> Result<(), ProtoError> {
        if self.part_count == 0 || self.part_count > Self::MAX_PARTS {
            return Err(ProtoError::InvalidField("part_count"));
        }
        if self.part >= self.part_count {
            return Err(ProtoError::InvalidField("part"));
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
