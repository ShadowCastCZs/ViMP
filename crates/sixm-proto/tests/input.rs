//! `PlayerInput` (protocol v5): limits, field ranges and sequence numbers.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::frame::MAX_DATAGRAM_FRAME;
use sixm_proto::{
    BoundedVec, Channel, Direction, InputCmd, MessageType, PlayerInput, ProtoError, decode_frame,
    encode_frame,
};

fn cmd(x: i8, y: i8, flags: u8) -> InputCmd {
    InputCmd { x, y, flags }
}

fn input(newest_seq: u32, cmds: Vec<InputCmd>) -> PlayerInput {
    PlayerInput {
        newest_seq,
        inputs: BoundedVec::try_from(cmds).unwrap(),
    }
}

fn roundtrip(msg: &PlayerInput) -> Result<PlayerInput, ProtoError> {
    let mut buf = [0u8; 64];
    let n = encode_frame(msg, &mut buf)?;
    decode_frame(&buf[..n], Channel::Datagram, Direction::ClientToServer)?.decode::<PlayerInput>()
}

/// Raw frame without the encoder's validation, as an attacker sends it.
fn raw(newest_seq: u32, cmds: &[[u8; 3]]) -> Vec<u8> {
    let mut bytes = vec![MessageType::PlayerInput as u8];
    let mut seq = [0u8; 5];
    bytes.extend_from_slice(postcard::to_slice(&newest_seq, &mut seq).unwrap());
    bytes.push(u8::try_from(cmds.len()).unwrap());
    for c in cmds {
        bytes.extend_from_slice(c);
    }
    bytes
}

fn decode_raw(bytes: &[u8]) -> Result<PlayerInput, ProtoError> {
    decode_frame(bytes, Channel::Datagram, Direction::ClientToServer)?.decode::<PlayerInput>()
}

#[test]
fn maximal_input_roundtrips_within_limits() {
    let msg = input(
        u32::MAX,
        vec![cmd(127, -127, InputCmd::FLAG_SPRINT); PlayerInput::MAX_INPUTS],
    );
    assert_eq!(roundtrip(&msg).unwrap(), msg);
    let mut buf = [0u8; 64];
    let n = encode_frame(&msg, &mut buf).unwrap();
    assert!(n <= 1 + PlayerInput::MAX_PAYLOAD, "{n} B");
    const { assert!(PlayerInput::MAX_PAYLOAD < MAX_DATAGRAM_FRAME) };
}

#[test]
fn sequence_numbers_are_newest_first() {
    let msg = input(10, vec![cmd(1, 0, 0), cmd(2, 0, 0), cmd(3, 0, 0)]);
    let seqs: Vec<_> = msg.sequenced().map(|(s, c)| (s, c.x)).collect();
    assert_eq!(seqs, vec![(10, 1), (9, 2), (8, 3)]);
}

#[test]
fn rejects_out_of_range_fields() {
    for bad in [
        raw(0, &[[0x80, 0, 0]]),            // x = -128
        raw(0, &[[0, 0x80, 0]]),            // y = -128
        raw(0, &[[0, 0, 0b10]]),            // unknown flag
        raw(0, &[[0, 0, 0xff]]),            // all flags
        raw(5, &[[1, 1, 0], [0x80, 0, 0]]), // bad older entry
    ] {
        assert!(
            matches!(decode_raw(&bad), Err(ProtoError::InvalidField(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn rejects_empty_and_negative_sequence() {
    assert_eq!(
        decode_raw(&raw(7, &[])),
        Err(ProtoError::InvalidField("inputs"))
    );
    // Three inputs need newest_seq >= 2 (no input before sequence 0).
    assert_eq!(
        decode_raw(&raw(1, &[[0, 0, 0]; 3])),
        Err(ProtoError::InvalidField("newest_seq"))
    );
    assert!(decode_raw(&raw(2, &[[0, 0, 0]; 3])).is_ok());
}

#[test]
fn rejects_too_many_inputs_without_allocating() {
    let five = raw(10, &[[0, 0, 0]; PlayerInput::MAX_INPUTS + 1]);
    assert!(decode_raw(&five).is_err());
    // A length prefix that lies about thousands of entries.
    let mut lying = vec![MessageType::PlayerInput as u8, 0, 0xff, 0xff, 0x03];
    lying.extend_from_slice(&[0; 8]);
    assert!(decode_raw(&lying).is_err());
}

#[test]
fn rejects_wrong_direction_channel_and_trailing_bytes() {
    let ok = raw(0, &[[0, 0, 0]]);
    assert!(decode_frame(&ok, Channel::Stream, Direction::ClientToServer).is_err());
    assert!(decode_frame(&ok, Channel::Datagram, Direction::ServerToClient).is_err());
    let mut trailing = ok.clone();
    trailing.push(0);
    assert!(decode_raw(&trailing).is_err());
    for len in 0..ok.len() {
        assert!(decode_raw(&ok[..len]).is_err(), "truncated to {len}");
    }
}

#[test]
fn encoder_refuses_invalid_input() {
    let mut buf = [0u8; 64];
    for bad in [
        input(0, vec![]),
        input(0, vec![cmd(i8::MIN, 0, 0)]),
        input(0, vec![cmd(0, 0, 0x40)]),
        input(0, vec![cmd(0, 0, 0), cmd(0, 0, 0)]),
    ] {
        assert!(encode_frame(&bad, &mut buf).is_err(), "{bad:?}");
    }
}
