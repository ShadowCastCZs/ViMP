//! Message registry. Adding a message: follow the `new-message` skill.

use serde::{Deserialize, Serialize};

use crate::bounded::BoundedString;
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
}

impl MessageType {
    /// All message types, for registry-wide tests.
    pub const ALL: &'static [Self] = &[Self::Hello, Self::Welcome, Self::Disconnect];

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            2 => Some(Self::Welcome),
            3 => Some(Self::Disconnect),
            _ => None,
        }
    }

    pub const fn channel(self) -> Channel {
        match self {
            Self::Hello | Self::Welcome | Self::Disconnect => Channel::Stream,
        }
    }

    pub const fn direction(self) -> Direction {
        match self {
            Self::Hello => Direction::ClientToServer,
            Self::Welcome | Self::Disconnect => Direction::ServerToClient,
        }
    }

    /// Maximum payload size in bytes (excluding the type byte).
    pub const fn max_payload(self) -> usize {
        match self {
            Self::Hello => Hello::MAX_PAYLOAD,
            Self::Welcome => Welcome::MAX_PAYLOAD,
            Self::Disconnect => Disconnect::MAX_PAYLOAD,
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
