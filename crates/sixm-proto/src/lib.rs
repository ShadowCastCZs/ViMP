//! 6M wire protocol (ADR-0002).
//!
//! Every message travels as a *frame*: one `msg_type` byte followed by a
//! `postcard` payload. On a QUIC datagram the datagram length delimits the
//! frame; on a reliable stream the frame is prefixed with a big-endian `u16`
//! length (see [`frame::StreamBuffer`]).
//!
//! Security invariants (SECURITY.md §7, §12):
//! - every frame and every message type has a maximum size checked *before*
//!   decoding,
//! - collections are only [`BoundedVec`] / [`BoundedString`], which reject
//!   oversized input before allocating,
//! - decoding never panics and returns [`ProtoError`] instead,
//! - unknown message types, trailing bytes and wrong direction or channel are
//!   rejected (fail closed).
#![forbid(unsafe_code)]
#![deny(clippy::arithmetic_side_effects)]

pub mod bounded;
pub mod error;
pub mod frame;
pub mod messages;

pub use bounded::{BoundedString, BoundedVec};
pub use error::ProtoError;
pub use frame::{Channel, Direction, Frame, Message, decode_frame, encode_frame};
pub use messages::{
    Disconnect, DisconnectCode, EntityRef, EntityState, Hello, InputCmd, MAX_COORD, MAX_QUANT,
    MessageType, PlayerInput, PlayerState, QUANT_PER_M, QuantEntity, Snapshot, SnapshotAck,
    Welcome, apply_offset, dequantize, dequantize_heading, peek_hello_version, quantize,
    quantize_heading,
};

/// Wire protocol version, exchanged in [`Hello`]. Bump on any change of the
/// wire format (field order, types, message types) until the protocol freeze.
/// v1: `Hello`. v2: `Hello.auth_token`, `Welcome`, `Disconnect`.
/// v3: `Snapshot` (datagram). v4: `SnapshotAck` (datagram).
/// v5: `PlayerInput` (datagram), `Snapshot.last_processed_input`.
/// v6: `Snapshot.origin`, `Snapshot.own`, quantized `QuantEntity`.
/// v7: delta snapshots (`base_tick`, `moved`, `removed`, `EntityRef`).
/// v8: `PlayerState` (datagram, client-reported character state).
/// v9: `QuantEntity.heading` (facing of other entities, 1/256 turn).
pub const PROTOCOL_VERSION: u16 = 9;
