//! Protocol errors. They never carry payload bytes, so they are safe to log.

use core::fmt;

use crate::frame::{Channel, Direction};
use crate::messages::MessageType;

/// Reason a frame or message was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtoError {
    /// Frame has no bytes at all (or a stream frame declared length 0).
    Empty,
    /// Frame is larger than the channel allows.
    FrameTooLarge { len: usize, max: usize },
    /// `msg_type` byte does not name a known message.
    UnknownMessageType(u8),
    /// Message type is not allowed on this channel.
    WrongChannel { msg: MessageType, expected: Channel },
    /// Message type is not allowed in this direction.
    WrongDirection {
        msg: MessageType,
        expected: Direction,
    },
    /// Caller asked to decode a different message type than the frame holds.
    TypeMismatch {
        frame: MessageType,
        requested: MessageType,
    },
    /// Payload exceeds the per-message limit.
    PayloadTooLarge {
        msg: MessageType,
        len: usize,
        max: usize,
    },
    /// Payload is not a valid encoding of the message.
    Malformed,
    /// Payload decoded, but bytes were left over.
    TrailingBytes { remaining: usize },
    /// Collection or string longer than its bound.
    TooLong { max: usize },
    /// Output buffer too small for the encoded message.
    BufferTooSmall,
    /// Stream reassembly buffer would exceed its fixed capacity.
    StreamBufferFull,
    /// Message decoded but a field is out of range.
    InvalidField(&'static str),
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "empty frame"),
            Self::FrameTooLarge { len, max } => write!(f, "frame too large: {len} > {max}"),
            Self::UnknownMessageType(t) => write!(f, "unknown message type {t}"),
            Self::WrongChannel { msg, expected } => {
                write!(f, "{msg:?} not allowed on {expected:?} channel")
            }
            Self::WrongDirection { msg, expected } => {
                write!(f, "{msg:?} not allowed in direction {expected:?}")
            }
            Self::TypeMismatch { frame, requested } => {
                write!(f, "frame holds {frame:?}, requested {requested:?}")
            }
            Self::PayloadTooLarge { msg, len, max } => {
                write!(f, "{msg:?} payload too large: {len} > {max}")
            }
            Self::Malformed => write!(f, "malformed payload"),
            Self::TrailingBytes { remaining } => write!(f, "{remaining} trailing bytes"),
            Self::TooLong { max } => write!(f, "collection longer than {max}"),
            Self::BufferTooSmall => write!(f, "output buffer too small"),
            Self::StreamBufferFull => write!(f, "stream buffer full"),
            Self::InvalidField(name) => write!(f, "invalid field `{name}`"),
        }
    }
}

impl std::error::Error for ProtoError {}
