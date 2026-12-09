//! Protocol v2 messages: Welcome, Disconnect, token field, version peek.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::{
    BoundedString, Channel, Direction, Disconnect, DisconnectCode, Hello, MessageType,
    PROTOCOL_VERSION, ProtoError, Welcome, decode_frame, encode_frame, peek_hello_version,
};

const S2C: Direction = Direction::ServerToClient;
const C2S: Direction = Direction::ClientToServer;

fn encode<M: sixm_proto::Message>(msg: &M) -> Vec<u8> {
    let mut buf = [0u8; 256];
    let n = encode_frame(msg, &mut buf).unwrap();
    buf[..n].to_vec()
}

fn welcome() -> Welcome {
    Welcome {
        protocol_version: PROTOCOL_VERSION,
        session_id: u64::MAX,
        entity_index: u32::MAX,
        entity_generation: u32::MAX,
        tick_rate_hz: 128,
        server_tick: u64::MAX,
    }
}

#[test]
fn welcome_round_trip_at_max_values() {
    let bytes = encode(&welcome());
    assert!(bytes.len() - 1 <= Welcome::MAX_PAYLOAD);
    let frame = decode_frame(&bytes, Channel::Stream, S2C).unwrap();
    assert_eq!(frame.decode::<Welcome>().unwrap(), welcome());
}

#[test]
fn server_messages_rejected_from_client() {
    // A client must not be able to send server→client messages.
    for bytes in [
        encode(&welcome()),
        encode(&Disconnect {
            code: DisconnectCode::ServerShutdown,
            server_protocol_version: PROTOCOL_VERSION,
        }),
    ] {
        assert!(matches!(
            decode_frame(&bytes, Channel::Stream, C2S),
            Err(ProtoError::WrongDirection { .. })
        ));
    }
}

#[test]
fn welcome_rejects_bad_tick_rate() {
    for rate in [0u16, 129, u16::MAX] {
        let msg = Welcome {
            tick_rate_hz: rate,
            ..welcome()
        };
        let mut buf = [0u8; 64];
        assert_eq!(
            encode_frame(&msg, &mut buf),
            Err(ProtoError::InvalidField("tick_rate_hz"))
        );
    }
}

#[test]
fn disconnect_round_trip_and_unknown_code() {
    for code in [
        DisconnectCode::ProtocolVersionMismatch,
        DisconnectCode::AuthFailed,
        DisconnectCode::ProtocolViolation,
        DisconnectCode::ServerFull,
        DisconnectCode::HandshakeTimeout,
        DisconnectCode::Overloaded,
        DisconnectCode::ServerShutdown,
    ] {
        let msg = Disconnect {
            code,
            server_protocol_version: PROTOCOL_VERSION,
        };
        let bytes = encode(&msg);
        let frame = decode_frame(&bytes, Channel::Stream, S2C).unwrap();
        assert_eq!(frame.decode::<Disconnect>().unwrap(), msg);
    }
    let bytes = [MessageType::Disconnect as u8, 99, 2];
    let frame = decode_frame(&bytes, Channel::Stream, S2C).unwrap();
    assert_eq!(frame.decode::<Disconnect>(), Err(ProtoError::Malformed));
}

#[test]
fn token_must_be_printable_and_bounded() {
    for token in ["", "a\nb", "tab\t"] {
        let msg = Hello {
            protocol_version: PROTOCOL_VERSION,
            client_build: BoundedString::try_from("b").unwrap(),
            auth_token: BoundedString::try_from(token).unwrap(),
        };
        let mut buf = [0u8; 160];
        assert_eq!(
            encode_frame(&msg, &mut buf),
            Err(ProtoError::InvalidField("auth_token"))
        );
    }
    let long = "t".repeat(Hello::MAX_TOKEN_LEN + 1);
    let mut bytes = vec![MessageType::Hello as u8];
    bytes.extend(postcard::to_allocvec(&(PROTOCOL_VERSION, "b", long.as_str())).unwrap());
    let frame = decode_frame(&bytes, Channel::Stream, C2S).unwrap();
    assert_eq!(frame.decode::<Hello>(), Err(ProtoError::Malformed));
}

#[test]
fn version_peek_reads_v1_hello() {
    // A v1 Hello (no token) still yields its version for a graceful reject.
    let v1 = postcard::to_allocvec(&(1u16, "old-client")).unwrap();
    assert_eq!(peek_hello_version(&v1), Ok(1));
    assert_eq!(peek_hello_version(&[]), Err(ProtoError::Malformed));
    assert_eq!(
        peek_hello_version(&[0xFF, 0xFF, 0xFF, 0xFF]),
        Err(ProtoError::Malformed)
    );
}
