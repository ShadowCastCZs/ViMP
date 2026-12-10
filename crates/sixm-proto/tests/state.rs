//! `PlayerState` (protocol v8): structure, bounds, channel and direction.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::f32::consts::TAU;

use sixm_proto::frame::MAX_DATAGRAM_FRAME;
use sixm_proto::{
    Channel, Direction, MAX_COORD, Message, MessageType, PlayerState, ProtoError, decode_frame,
    encode_frame,
};

fn state() -> PlayerState {
    PlayerState {
        seq: 7,
        position: [1.5, -2.25, 30.0],
        velocity: [5.0, 0.0, -9.8],
        heading: 1.0,
        flags: 0,
    }
}

fn roundtrip(msg: &PlayerState) -> Result<PlayerState, ProtoError> {
    let mut buf = [0u8; 128];
    let n = encode_frame(msg, &mut buf)?;
    decode_frame(&buf[..n], Channel::Datagram, Direction::ClientToServer)?.decode::<PlayerState>()
}

/// Raw bytes as a hostile client could send them (no encoder checks).
fn raw(fields: &impl serde::Serialize) -> Vec<u8> {
    let mut bytes = vec![MessageType::PlayerState as u8];
    bytes.extend(postcard::to_allocvec(fields).unwrap());
    bytes
}

fn decode_raw(bytes: &[u8]) -> Result<PlayerState, ProtoError> {
    decode_frame(bytes, Channel::Datagram, Direction::ClientToServer)?.decode::<PlayerState>()
}

#[test]
fn roundtrip_and_worst_case_size() {
    assert_eq!(roundtrip(&state()), Ok(state()));
    let worst = PlayerState {
        seq: u32::MAX,
        position: [-MAX_COORD, MAX_COORD, MAX_COORD],
        velocity: [PlayerState::MAX_SPEED; 3],
        heading: TAU,
        flags: PlayerState::KNOWN_FLAGS,
    };
    let mut buf = [0u8; 128];
    let n = encode_frame(&worst, &mut buf).unwrap();
    assert!(n <= 1 + PlayerState::MAX_PAYLOAD);
    const { assert!(PlayerState::MAX_PAYLOAD < MAX_DATAGRAM_FRAME) };
    assert_eq!(roundtrip(&worst), Ok(worst));
}

#[test]
fn rejects_out_of_range_fields_from_a_hostile_client() {
    let cases: [(PlayerState, &str); 9] = [
        (
            PlayerState {
                position: [f32::NAN, 0.0, 0.0],
                ..state()
            },
            "position",
        ),
        (
            PlayerState {
                position: [0.0, f32::INFINITY, 0.0],
                ..state()
            },
            "position",
        ),
        (
            PlayerState {
                position: [0.0, 0.0, MAX_COORD * 2.0],
                ..state()
            },
            "position",
        ),
        (
            PlayerState {
                velocity: [PlayerState::MAX_SPEED + 1.0, 0.0, 0.0],
                ..state()
            },
            "velocity",
        ),
        (
            PlayerState {
                velocity: [0.0, f32::NEG_INFINITY, 0.0],
                ..state()
            },
            "velocity",
        ),
        (
            PlayerState {
                heading: -0.1,
                ..state()
            },
            "heading",
        ),
        (
            PlayerState {
                heading: TAU + 0.01,
                ..state()
            },
            "heading",
        ),
        (
            PlayerState {
                heading: f32::NAN,
                ..state()
            },
            "heading",
        ),
        (
            PlayerState {
                flags: 0b1000_0000,
                ..state()
            },
            "flags",
        ),
    ];
    for (bad, field) in cases {
        assert_eq!(
            bad.validate(),
            Err(ProtoError::InvalidField(field)),
            "{bad:?}"
        );
        let s = bad;
        let bytes = raw(&(s.seq, s.position, s.velocity, s.heading, s.flags));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField(field)),
            "{bad:?}"
        );
    }
}

#[test]
fn rejects_truncated_padded_and_misrouted_frames() {
    let mut buf = [0u8; 128];
    let n = encode_frame(&state(), &mut buf).unwrap();
    let full = &buf[..n];
    for len in 1..n {
        assert!(decode_raw(&full[..len]).is_err(), "truncated to {len}");
    }
    let mut padded = full.to_vec();
    padded.push(0);
    assert!(decode_raw(&padded).is_err(), "trailing byte");
    // Stream channel and server→client direction are refused.
    assert!(decode_frame(full, Channel::Stream, Direction::ClientToServer).is_err());
    assert!(decode_frame(full, Channel::Datagram, Direction::ServerToClient).is_err());
    // Oversized: the frame limit refuses it before decoding.
    let mut huge = full.to_vec();
    huge.resize(1 + PlayerState::MAX_PAYLOAD + 1, 0);
    assert!(decode_raw(&huge).is_err());
}
