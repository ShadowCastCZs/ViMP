//! Central validation layer (SECURITY.md §5). The **only** path from client
//! bytes to a [`Command`]. Order of checks, cheapest first:
//!
//! 1. rate limit **by the type byte** (before any parsing): per-tick
//!    datagrams (`SnapshotAck`, `PlayerInput`) have their own budgets,
//!    everything else (unknown bytes included) shares the session budget, so
//!    normal per-tick traffic never starves the rest,
//! 2. frame header: size, known type, channel, direction (`sixm-proto`),
//! 3. message type allowed in the current session state,
//! 4. protocol version (read before the full decode, so an older client is
//!    rejected gracefully),
//! 5. payload decode with bounded types and field range checks,
//! 6. authentication and other consistency checks with server state
//!    (an ack only for ticks this session was sent; inputs only in sequence
//!    order and without huge jumps).
//!
//! Every failure is a [`Rejection`]; nothing is applied (fail closed).

use std::time::Instant;

use sixm_movement::MoveInput;
use sixm_proto::{
    Channel, Direction, Hello, MessageType, PROTOCOL_VERSION, PlayerInput, PlayerState, ProtoError,
    SnapshotAck, decode_frame, peek_hello_version,
};

use crate::auth::AuthPolicy;
use crate::session::{Command, DisconnectReason, InputBatch, Session, SessionState};

/// Why a client message was rejected. Carries no payload bytes or secrets.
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
    AuthFailed,
    /// Over the separate `SnapshotAck` budget.
    AckRateLimited,
    /// `SnapshotAck` for a tick this session has not been sent.
    AckForUnsentTick,
    /// Over the separate `PlayerInput` budget.
    InputRateLimited,
    /// `PlayerInput` with only inputs the server already has (normal with
    /// redundancy and reordering; dropped, not punished).
    InputStale,
    /// `PlayerInput` sequence jumped further than any lost datagrams explain.
    InputSeqJump,
    /// `PlayerState` not newer than the last one (reordering; dropped, not
    /// punished).
    StateStale,
    /// `PlayerState` sequence jumped further than lost datagrams explain.
    StateSeqJump,
    /// `PlayerState` movement impossible since the last accepted state
    /// (speed, jump, teleport); the character stays where it was.
    StateMovement,
    InboxFull,
    SessionClosing,
}

impl Rejection {
    /// Rejections that end the session immediately instead of counting.
    pub fn fatal_reason(&self) -> Option<DisconnectReason> {
        match self {
            Self::ProtocolVersionMismatch { .. } => Some(DisconnectReason::ProtocolVersionMismatch),
            Self::AuthFailed => Some(DisconnectReason::AuthFailed),
            Self::InboxFull => Some(DisconnectReason::InboxOverflow),
            _ => None,
        }
    }
}

/// Validates one received frame for `session`. On success the session state
/// may advance (e.g. `AwaitingHello` → `Joining`).
pub fn validate(
    session: &mut Session,
    auth: &AuthPolicy,
    channel: Channel,
    bytes: &[u8],
    now: Instant,
) -> Result<Command, Rejection> {
    if session.pending_disconnect.is_some() {
        return Err(Rejection::SessionClosing);
    }
    // Budget chosen from the type byte alone, before any parsing; unknown
    // or wrong-channel bytes fall under the shared session budget.
    let claimed = bytes.first().copied().and_then(MessageType::from_u8);
    let (limiter, over_budget) = match (channel, claimed) {
        (Channel::Datagram, Some(MessageType::SnapshotAck)) => {
            (&mut session.ack_limiter, Rejection::AckRateLimited)
        }
        (Channel::Datagram, Some(MessageType::PlayerInput | MessageType::PlayerState)) => {
            (&mut session.input_limiter, Rejection::InputRateLimited)
        }
        _ => (&mut session.limiter, Rejection::RateLimited),
    };
    if !limiter.try_take(now) {
        return Err(over_budget);
    }
    let frame =
        decode_frame(bytes, channel, Direction::ClientToServer).map_err(Rejection::Proto)?;
    let allowed = match (session.state, frame.msg_type) {
        (SessionState::AwaitingHello, MessageType::Hello) => true,
        (SessionState::Joining | SessionState::Active, MessageType::Hello) => false,
        (SessionState::Active, MessageType::SnapshotAck) => true,
        (SessionState::AwaitingHello | SessionState::Joining, MessageType::SnapshotAck) => false,
        // Movement authority is the server's policy: each mode accepts one
        // of the two movement messages.
        (SessionState::Active, MessageType::PlayerInput) => !session.client_movement,
        (SessionState::Active, MessageType::PlayerState) => session.client_movement,
        (
            SessionState::AwaitingHello | SessionState::Joining,
            MessageType::PlayerInput | MessageType::PlayerState,
        ) => false,
        // Server→client types never pass `decode_frame` from a client.
        (_, MessageType::Welcome | MessageType::Disconnect | MessageType::Snapshot) => false,
    };
    if !allowed {
        return Err(Rejection::NotAllowedInState {
            msg: frame.msg_type,
            state: session.state,
        });
    }
    match frame.msg_type {
        MessageType::Hello => {
            let version = peek_hello_version(frame.payload).map_err(Rejection::Proto)?;
            if version != PROTOCOL_VERSION {
                return Err(Rejection::ProtocolVersionMismatch { client: version });
            }
            let hello = frame.decode::<Hello>().map_err(Rejection::Proto)?;
            if !auth.check(hello.auth_token.as_str()) {
                return Err(Rejection::AuthFailed);
            }
            session.state = SessionState::Joining;
            Ok(Command::Join)
        }
        MessageType::SnapshotAck => {
            let ack = frame.decode::<SnapshotAck>().map_err(Rejection::Proto)?;
            // A client can only acknowledge what this session was sent.
            match session.last_sent_tick {
                Some(sent) if ack.last_tick <= sent => Ok(Command::Ack(ack)),
                _ => Err(Rejection::AckForUnsentTick),
            }
        }
        MessageType::PlayerInput => {
            let input = frame.decode::<PlayerInput>().map_err(Rejection::Proto)?;
            validate_input(session, &input)
        }
        MessageType::PlayerState => {
            let state = frame.decode::<PlayerState>().map_err(Rejection::Proto)?;
            validate_state(session, state)
        }
        MessageType::Welcome | MessageType::Disconnect | MessageType::Snapshot => {
            Err(Rejection::NotAllowedInState {
                msg: frame.msg_type,
                state: session.state,
            })
        }
    }
}

/// Order checks for a decoded (range-checked) `PlayerState`; the movement
/// itself is checked by the tick against the world.
fn validate_state(session: &mut Session, state: PlayerState) -> Result<Command, Rejection> {
    if let Some(last) = session.last_state_seq {
        let Some(ahead) = state.seq.checked_sub(last).filter(|a| *a > 0) else {
            return Err(Rejection::StateStale);
        };
        if ahead >= session.max_input_seq_gap() {
            return Err(Rejection::StateSeqJump);
        }
    }
    session.last_state_seq = Some(state.seq);
    Ok(Command::State(state))
}

/// Sequence checks for a decoded (range-checked) `PlayerInput`.
fn validate_input(session: &mut Session, input: &PlayerInput) -> Result<Command, Rejection> {
    let newest = input.newest_seq;
    // Sequence numbers start at 0 in every session.
    let next = match session.last_input_seq {
        Some(last) => last.checked_add(1).ok_or(Rejection::InputStale)?,
        None => 0,
    };
    let Some(ahead) = newest.checked_sub(next) else {
        return Err(Rejection::InputStale);
    };
    if ahead >= session.max_input_seq_gap() {
        return Err(Rejection::InputSeqJump);
    }
    let cmds = input.inputs.as_slice();
    let fresh = usize::try_from(ahead)
        .unwrap_or(usize::MAX)
        .saturating_add(1)
        .min(cmds.len());
    let mut inputs = [MoveInput::idle(); PlayerInput::MAX_INPUTS];
    for (slot, cmd) in inputs.iter_mut().zip(cmds) {
        *slot = MoveInput::from_wire(*cmd)
            .ok_or(Rejection::Proto(ProtoError::InvalidField("input")))?;
    }
    session.last_input_seq = Some(newest);
    Ok(Command::Input(InputBatch {
        newest_seq: newest,
        fresh,
        inputs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionId, SessionLimits};
    use sixm_proto::{BoundedString, encode_frame};
    use std::time::Duration;

    const TOKEN: &str = "0123456789abcdef";

    fn session(now: Instant) -> Session {
        Session::new(SessionId(1), &SessionLimits::default(), now)
    }

    fn hello_bytes(version: u16, token: &str) -> Vec<u8> {
        let msg = Hello {
            protocol_version: version,
            client_build: BoundedString::try_from("test").unwrap(),
            auth_token: BoundedString::try_from(token).unwrap(),
        };
        let mut buf = [0u8; 160];
        let n = encode_frame(&msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    #[test]
    fn deny_all_rejects_valid_hello() {
        let now = Instant::now();
        let mut s = session(now);
        let r = validate(
            &mut s,
            &AuthPolicy::DenyAll,
            Channel::Stream,
            &hello_bytes(PROTOCOL_VERSION, TOKEN),
            now,
        );
        assert_eq!(r, Err(Rejection::AuthFailed));
        assert_eq!(
            r.unwrap_err().fatal_reason(),
            Some(DisconnectReason::AuthFailed)
        );
        assert_eq!(s.state, SessionState::AwaitingHello);
    }

    #[test]
    fn version_mismatch_is_fatal_and_checked_before_decode() {
        let now = Instant::now();
        let mut s = session(now);
        let auth = AuthPolicy::DenyAll;
        let newer = hello_bytes(PROTOCOL_VERSION + 1, TOKEN);
        let r = validate(&mut s, &auth, Channel::Stream, &newer, now);
        assert_eq!(
            r,
            Err(Rejection::ProtocolVersionMismatch {
                client: PROTOCOL_VERSION + 1
            })
        );
        // A v1 Hello (no token field) is reported as a version mismatch too.
        let mut v1 = vec![MessageType::Hello as u8];
        v1.extend(postcard::to_allocvec(&(1u16, "old")).unwrap());
        let mut s = session(now);
        assert_eq!(
            validate(&mut s, &auth, Channel::Stream, &v1, now),
            Err(Rejection::ProtocolVersionMismatch { client: 1 })
        );
    }

    #[test]
    fn unknown_malformed_and_wrong_channel_rejected() {
        let now = Instant::now();
        let mut s = session(now);
        let auth = AuthPolicy::DenyAll;
        let hello = hello_bytes(PROTOCOL_VERSION, TOKEN);
        let cases: [(&[u8], Channel); 5] = [
            (&[0x7F, 1, 2], Channel::Stream),
            (&[], Channel::Stream),
            (&[MessageType::Hello as u8, 0xFF], Channel::Stream),
            (&[MessageType::Welcome as u8, 0], Channel::Stream),
            (&hello, Channel::Datagram),
        ];
        for (bytes, ch) in cases {
            assert!(matches!(
                validate(&mut s, &auth, ch, bytes, now),
                Err(Rejection::Proto(_))
            ));
        }
        assert_eq!(s.state, SessionState::AwaitingHello);
    }

    #[test]
    fn rate_limit_applies_before_parsing() {
        let now = Instant::now();
        let mut s = session(now);
        let auth = AuthPolicy::DenyAll;
        for _ in 0..SessionLimits::default().rate_burst {
            let _ = validate(&mut s, &auth, Channel::Stream, &[0x7F], now);
        }
        assert_eq!(
            validate(&mut s, &auth, Channel::Stream, &[0x7F], now),
            Err(Rejection::RateLimited)
        );
        let later = now + Duration::from_secs(1);
        assert!(matches!(
            validate(&mut s, &auth, Channel::Stream, &[0x7F], later),
            Err(Rejection::Proto(_))
        ));
    }

    #[test]
    fn closing_session_accepts_nothing() {
        let now = Instant::now();
        let mut s = session(now);
        s.disconnect(DisconnectReason::ClientClosed);
        assert_eq!(
            validate(
                &mut s,
                &AuthPolicy::DenyAll,
                Channel::Stream,
                &hello_bytes(PROTOCOL_VERSION, TOKEN),
                now
            ),
            Err(Rejection::SessionClosing)
        );
    }

    #[cfg(feature = "dev-insecure")]
    mod dev {
        use super::*;

        fn auth() -> AuthPolicy {
            AuthPolicy::dev_token(TOKEN).unwrap()
        }

        #[test]
        fn valid_hello_joins() {
            let now = Instant::now();
            let mut s = session(now);
            let bytes = hello_bytes(PROTOCOL_VERSION, TOKEN);
            assert_eq!(
                validate(&mut s, &auth(), Channel::Stream, &bytes, now),
                Ok(Command::Join)
            );
            assert_eq!(s.state, SessionState::Joining);
        }

        #[test]
        fn wrong_token_is_fatal() {
            let now = Instant::now();
            let mut s = session(now);
            let bytes = hello_bytes(PROTOCOL_VERSION, "0123456789abcdeX");
            assert_eq!(
                validate(&mut s, &auth(), Channel::Stream, &bytes, now),
                Err(Rejection::AuthFailed)
            );
        }

        #[test]
        fn duplicate_hello_rejected() {
            let now = Instant::now();
            let mut s = session(now);
            let bytes = hello_bytes(PROTOCOL_VERSION, TOKEN);
            validate(&mut s, &auth(), Channel::Stream, &bytes, now).unwrap();
            assert!(matches!(
                validate(&mut s, &auth(), Channel::Stream, &bytes, now),
                Err(Rejection::NotAllowedInState { .. })
            ));
        }
    }
}
