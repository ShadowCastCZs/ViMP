//! Central validation layer (SECURITY.md §5). The **only** path from client
//! bytes to a [`Command`]. Order of checks, cheapest first:
//!
//! 1. session rate limit (before any parsing),
//! 2. frame header: size, known type, channel, direction (`sixm-proto`),
//! 3. message type allowed in the current session state,
//! 4. payload decode with bounded types and field range checks,
//! 5. consistency with server state (e.g. protocol version).
//!
//! Every failure is a [`Rejection`]; nothing is applied (fail closed).

use std::time::Instant;

use sixm_proto::{
    Channel, Direction, Hello, MessageType, PROTOCOL_VERSION, ProtoError, decode_frame,
};

use crate::session::{Command, DisconnectReason, Session, SessionState};

/// Why a client message was rejected. Carries no payload bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    RateLimited,
    Proto(ProtoError),
    NotAllowedInState {
        msg: MessageType,
        state: SessionState,
    },
    ProtocolVersionMismatch {
        client: u16,
    },
    InboxFull,
    SessionClosing,
}

impl Rejection {
    /// Rejections that end the session immediately instead of counting.
    pub fn fatal_reason(&self) -> Option<DisconnectReason> {
        match self {
            Self::ProtocolVersionMismatch { .. } => Some(DisconnectReason::ProtocolVersionMismatch),
            Self::InboxFull => Some(DisconnectReason::InboxOverflow),
            _ => None,
        }
    }
}

/// Validates one received frame for `session`. On success the session state
/// may advance (e.g. `AwaitingHello` → `Joining`).
pub fn validate(
    session: &mut Session,
    channel: Channel,
    bytes: &[u8],
    now: Instant,
) -> Result<Command, Rejection> {
    if session.pending_disconnect.is_some() {
        return Err(Rejection::SessionClosing);
    }
    if !session.limiter.try_take(now) {
        return Err(Rejection::RateLimited);
    }
    let frame =
        decode_frame(bytes, channel, Direction::ClientToServer).map_err(Rejection::Proto)?;
    let allowed = match (session.state, frame.msg_type) {
        (SessionState::AwaitingHello, MessageType::Hello) => true,
        (SessionState::Joining | SessionState::Active, MessageType::Hello) => false,
    };
    if !allowed {
        return Err(Rejection::NotAllowedInState {
            msg: frame.msg_type,
            state: session.state,
        });
    }
    match frame.msg_type {
        MessageType::Hello => {
            let hello = frame.decode::<Hello>().map_err(Rejection::Proto)?;
            if hello.protocol_version != PROTOCOL_VERSION {
                return Err(Rejection::ProtocolVersionMismatch {
                    client: hello.protocol_version,
                });
            }
            session.state = SessionState::Joining;
            Ok(Command::Join)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionId, SessionLimits};
    use sixm_proto::{BoundedString, encode_frame};
    use std::time::Duration;

    fn session(now: Instant) -> Session {
        Session::new(SessionId(1), &SessionLimits::default(), now)
    }

    fn hello_bytes(version: u16) -> Vec<u8> {
        let msg = Hello {
            protocol_version: version,
            client_build: BoundedString::try_from("test").unwrap(),
        };
        let mut buf = [0u8; 64];
        let n = encode_frame(&msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    #[test]
    fn valid_hello_joins() {
        let now = Instant::now();
        let mut s = session(now);
        let cmd = validate(&mut s, Channel::Stream, &hello_bytes(PROTOCOL_VERSION), now);
        assert_eq!(cmd, Ok(Command::Join));
        assert_eq!(s.state, SessionState::Joining);
    }

    #[test]
    fn duplicate_hello_rejected() {
        let now = Instant::now();
        let mut s = session(now);
        let bytes = hello_bytes(PROTOCOL_VERSION);
        validate(&mut s, Channel::Stream, &bytes, now).unwrap();
        assert!(matches!(
            validate(&mut s, Channel::Stream, &bytes, now),
            Err(Rejection::NotAllowedInState { .. })
        ));
        s.state = SessionState::Active;
        assert!(matches!(
            validate(&mut s, Channel::Stream, &bytes, now),
            Err(Rejection::NotAllowedInState { .. })
        ));
    }

    #[test]
    fn version_mismatch_is_fatal() {
        let now = Instant::now();
        let mut s = session(now);
        let r = validate(
            &mut s,
            Channel::Stream,
            &hello_bytes(PROTOCOL_VERSION + 1),
            now,
        );
        assert_eq!(
            r,
            Err(Rejection::ProtocolVersionMismatch {
                client: PROTOCOL_VERSION + 1
            })
        );
        assert_eq!(
            r.unwrap_err().fatal_reason(),
            Some(DisconnectReason::ProtocolVersionMismatch)
        );
        assert_eq!(s.state, SessionState::AwaitingHello);
    }

    #[test]
    fn unknown_malformed_and_wrong_channel_rejected() {
        let now = Instant::now();
        let mut s = session(now);
        let cases: [(&[u8], Channel); 4] = [
            (&[0x7F, 1, 2], Channel::Stream),
            (&[], Channel::Stream),
            (&[MessageType::Hello as u8, 0xFF], Channel::Stream),
            (&hello_bytes(PROTOCOL_VERSION), Channel::Datagram),
        ];
        for (bytes, ch) in cases {
            assert!(matches!(
                validate(&mut s, ch, bytes, now),
                Err(Rejection::Proto(_))
            ));
        }
        assert_eq!(s.state, SessionState::AwaitingHello);
    }

    #[test]
    fn rate_limit_applies_before_parsing() {
        let now = Instant::now();
        let mut s = session(now);
        let burst = SessionLimits::default().rate_burst;
        for _ in 0..burst {
            let _ = validate(&mut s, Channel::Stream, &[0x7F], now);
        }
        assert_eq!(
            validate(&mut s, Channel::Stream, &hello_bytes(PROTOCOL_VERSION), now),
            Err(Rejection::RateLimited)
        );
        let later = now + Duration::from_secs(1);
        assert_eq!(
            validate(
                &mut s,
                Channel::Stream,
                &hello_bytes(PROTOCOL_VERSION),
                later
            ),
            Ok(Command::Join)
        );
    }

    #[test]
    fn closing_session_accepts_nothing() {
        let now = Instant::now();
        let mut s = session(now);
        s.disconnect(DisconnectReason::ClientClosed);
        assert_eq!(
            validate(&mut s, Channel::Stream, &hello_bytes(PROTOCOL_VERSION), now),
            Err(Rejection::SessionClosing)
        );
    }
}
