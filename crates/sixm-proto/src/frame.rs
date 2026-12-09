//! Frame encoding and bounded decoding.

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::ProtoError;
use crate::messages::MessageType;

/// Largest frame (type byte + payload) in one QUIC datagram. Kept below the
/// 1200 B path MTU to leave room for QUIC header and AEAD tag (ADR-0001). 🧪
pub const MAX_DATAGRAM_FRAME: usize = 1100;
/// Largest frame (type byte + payload) on the reliable stream. 🧪
pub const MAX_STREAM_FRAME: usize = 4096;
/// Size of the big-endian `u16` length prefix on the reliable stream.
pub const STREAM_LEN_PREFIX: usize = 2;
/// Size of the `msg_type` byte.
pub const TYPE_BYTE: usize = 1;

/// Transport channel a frame travels on (ADR-0001).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Unreliable QUIC datagram: movement, inputs, snapshots.
    Datagram,
    /// Reliable ordered QUIC stream: handshake and events.
    Stream,
}

impl Channel {
    /// Maximum frame size (type byte + payload) on this channel.
    pub const fn max_frame(self) -> usize {
        match self {
            Self::Datagram => MAX_DATAGRAM_FRAME,
            Self::Stream => MAX_STREAM_FRAME,
        }
    }
}

/// Who is allowed to send a message type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ClientToServer,
    ServerToClient,
}

/// A wire message. Implemented once per message type in [`crate::messages`].
pub trait Message: Serialize + DeserializeOwned {
    const TYPE: MessageType;

    /// Structural range checks that do not need game state. Game-state checks
    /// belong to the server's central validation layer.
    fn validate(&self) -> Result<(), ProtoError> {
        Ok(())
    }
}

/// Encodes `msg` as a frame into `out`; returns the number of bytes written.
/// Fails if the message is invalid or exceeds its own size limit.
pub fn encode_frame<M: Message>(msg: &M, out: &mut [u8]) -> Result<usize, ProtoError> {
    msg.validate()?;
    let (tag, rest) = out.split_first_mut().ok_or(ProtoError::BufferTooSmall)?;
    *tag = M::TYPE as u8;
    let max = M::TYPE.max_payload();
    let limit = rest.len().min(max);
    let window = rest.get_mut(..limit).ok_or(ProtoError::BufferTooSmall)?;
    let written = match postcard::to_slice(msg, window) {
        Ok(used) => used.len(),
        Err(postcard::Error::SerializeBufferFull) if limit == max => {
            return Err(ProtoError::PayloadTooLarge {
                msg: M::TYPE,
                len: max.saturating_add(1),
                max,
            });
        }
        Err(postcard::Error::SerializeBufferFull) => return Err(ProtoError::BufferTooSmall),
        Err(_) => return Err(ProtoError::Malformed),
    };
    written
        .checked_add(TYPE_BYTE)
        .ok_or(ProtoError::BufferTooSmall)
}

/// A frame whose header passed all checks; the payload is not decoded yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    pub msg_type: MessageType,
    pub payload: &'a [u8],
}

impl Frame<'_> {
    /// Decodes the payload as `M`, rejecting trailing bytes and invalid fields.
    pub fn decode<M: Message>(&self) -> Result<M, ProtoError> {
        if self.msg_type != M::TYPE {
            return Err(ProtoError::TypeMismatch {
                frame: self.msg_type,
                requested: M::TYPE,
            });
        }
        let (msg, rest) =
            postcard::take_from_bytes::<M>(self.payload).map_err(|_| ProtoError::Malformed)?;
        if !rest.is_empty() {
            return Err(ProtoError::TrailingBytes {
                remaining: rest.len(),
            });
        }
        msg.validate()?;
        Ok(msg)
    }
}

/// Checks a received frame header: size, known type, channel and direction.
/// `from` is the direction the frame arrived in (a server passes
/// [`Direction::ClientToServer`]).
pub fn decode_frame(
    bytes: &[u8],
    channel: Channel,
    from: Direction,
) -> Result<Frame<'_>, ProtoError> {
    let max = channel.max_frame();
    if bytes.len() > max {
        return Err(ProtoError::FrameTooLarge {
            len: bytes.len(),
            max,
        });
    }
    let (&tag, payload) = bytes.split_first().ok_or(ProtoError::Empty)?;
    let msg_type = MessageType::from_u8(tag).ok_or(ProtoError::UnknownMessageType(tag))?;
    if msg_type.channel() != channel {
        return Err(ProtoError::WrongChannel {
            msg: msg_type,
            expected: msg_type.channel(),
        });
    }
    if msg_type.direction() != from {
        return Err(ProtoError::WrongDirection {
            msg: msg_type,
            expected: msg_type.direction(),
        });
    }
    let max_payload = msg_type.max_payload();
    if payload.len() > max_payload {
        return Err(ProtoError::PayloadTooLarge {
            msg: msg_type,
            len: payload.len(),
            max: max_payload,
        });
    }
    Ok(Frame { msg_type, payload })
}

/// Encodes `msg` with the stream length prefix. Returns bytes written.
pub fn encode_stream_frame<M: Message>(msg: &M, out: &mut [u8]) -> Result<usize, ProtoError> {
    let (prefix, rest) = out
        .split_at_mut_checked(STREAM_LEN_PREFIX)
        .ok_or(ProtoError::BufferTooSmall)?;
    let len = encode_frame(msg, rest)?;
    let len16 = u16::try_from(len).map_err(|_| ProtoError::FrameTooLarge {
        len,
        max: MAX_STREAM_FRAME,
    })?;
    prefix.copy_from_slice(&len16.to_be_bytes());
    len.checked_add(STREAM_LEN_PREFIX)
        .ok_or(ProtoError::BufferTooSmall)
}

/// Fixed-capacity reassembly buffer for the reliable stream.
///
/// Holds at most one maximum-size frame plus its prefix. The network task
/// reads at most [`StreamBuffer::free`] bytes, pushes them, then pops frames.
/// A declared length above [`MAX_STREAM_FRAME`] is a protocol violation and
/// the connection should be closed.
#[derive(Debug, Default)]
pub struct StreamBuffer {
    buf: Vec<u8>,
}

impl StreamBuffer {
    /// Fixed capacity in bytes.
    pub const CAPACITY: usize = STREAM_LEN_PREFIX + MAX_STREAM_FRAME;

    pub fn new() -> Self {
        Self {
            buf: Vec::with_capacity(Self::CAPACITY),
        }
    }

    /// Bytes that can still be pushed.
    pub fn free(&self) -> usize {
        Self::CAPACITY.saturating_sub(self.buf.len())
    }

    /// Appends received bytes; fails without changing state if they do not fit.
    pub fn push(&mut self, data: &[u8]) -> Result<(), ProtoError> {
        if data.len() > self.free() {
            return Err(ProtoError::StreamBufferFull);
        }
        self.buf.extend_from_slice(data);
        Ok(())
    }

    /// Removes and returns the next complete frame (without prefix), if any.
    pub fn pop_frame(&mut self) -> Result<Option<Vec<u8>>, ProtoError> {
        let Some(prefix) = self.buf.first_chunk::<STREAM_LEN_PREFIX>() else {
            return Ok(None);
        };
        let len = usize::from(u16::from_be_bytes(*prefix));
        if len == 0 {
            return Err(ProtoError::Empty);
        }
        if len > MAX_STREAM_FRAME {
            return Err(ProtoError::FrameTooLarge {
                len,
                max: MAX_STREAM_FRAME,
            });
        }
        let end = STREAM_LEN_PREFIX
            .checked_add(len)
            .ok_or(ProtoError::StreamBufferFull)?;
        let Some(frame) = self.buf.get(STREAM_LEN_PREFIX..end) else {
            return Ok(None);
        };
        let frame = frame.to_vec();
        self.buf.drain(..end);
        Ok(Some(frame))
    }
}
