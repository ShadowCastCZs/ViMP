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
}

impl MessageType {
    /// All message types, for registry-wide tests.
    pub const ALL: &'static [Self] = &[Self::Hello];

    pub const fn from_u8(value: u8) -> Option<Self> {
        match value {
            1 => Some(Self::Hello),
            _ => None,
        }
    }

    pub const fn channel(self) -> Channel {
        match self {
            Self::Hello => Channel::Stream,
        }
    }

    pub const fn direction(self) -> Direction {
        match self {
            Self::Hello => Direction::ClientToServer,
        }
    }

    /// Maximum payload size in bytes (excluding the type byte).
    pub const fn max_payload(self) -> usize {
        match self {
            Self::Hello => Hello::MAX_PAYLOAD,
        }
    }
}

/// Client → server, reliable stream, first message on a connection.
/// Carries the wire protocol version; the server rejects a mismatch.
/// Authentication token is added in Úloha 1, krok 3 (behind `dev-insecure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Must equal [`crate::PROTOCOL_VERSION`] to be accepted by the server.
    pub protocol_version: u16,
    /// Client build label for diagnostics: printable ASCII, 1..=32 bytes.
    pub client_build: BoundedString<{ Hello::MAX_BUILD_LEN }>,
}

impl Hello {
    pub const MAX_BUILD_LEN: usize = 32;
    /// u16 varint (≤ 3) + string length varint (1) + string bytes.
    pub const MAX_PAYLOAD: usize = 3 + 1 + Self::MAX_BUILD_LEN;
}

impl Message for Hello {
    const TYPE: MessageType = MessageType::Hello;

    fn validate(&self) -> Result<(), ProtoError> {
        let build = self.client_build.as_str();
        if build.is_empty() || !build.bytes().all(|b| b.is_ascii_graphic() || b == b' ') {
            return Err(ProtoError::InvalidField("client_build"));
        }
        Ok(())
    }
}
