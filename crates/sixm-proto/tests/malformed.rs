//! SECURITY.md §14 (P0): malformed, incomplete and oversized packets for
//! every message type. Decoding must return `Ok` or `Err`, never panic, and
//! an incomplete message must never decode.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::frame::{MAX_DATAGRAM_FRAME, MAX_STREAM_FRAME, StreamBuffer};
use sixm_proto::{
    BoundedString, BoundedVec, Channel, Direction, Disconnect, DisconnectCode, EntityState, Hello,
    InputCmd, MAX_COORD, MAX_QUANT, Message, MessageType, PlayerInput, PlayerState, ProtoError,
    QuantEntity, Snapshot, SnapshotAck, Welcome, decode_frame, encode_frame,
};

/// Decodes `bytes` as whatever type the header names; mirrors the fuzz target.
fn decode_any(bytes: &[u8], channel: Channel, from: Direction) -> Result<(), ProtoError> {
    let frame = decode_frame(bytes, channel, from)?;
    match frame.msg_type {
        MessageType::Hello => frame.decode::<Hello>().map(drop),
        MessageType::Welcome => frame.decode::<Welcome>().map(drop),
        MessageType::Disconnect => frame.decode::<Disconnect>().map(drop),
        MessageType::Snapshot => frame.decode::<Snapshot>().map(drop),
        MessageType::SnapshotAck => frame.decode::<SnapshotAck>().map(drop),
        MessageType::PlayerInput => frame.decode::<PlayerInput>().map(drop),
        MessageType::PlayerState => frame.decode::<PlayerState>().map(drop),
    }
}

fn encode<M: Message>(msg: &M) -> Vec<u8> {
    let mut buf = vec![0u8; MAX_STREAM_FRAME];
    let n = encode_frame(msg, &mut buf).unwrap();
    buf.truncate(n);
    buf
}

/// One valid, maximal-ish frame of every type with its channel and sender.
fn samples() -> Vec<(Vec<u8>, Channel, Direction)> {
    let hello = Hello {
        protocol_version: u16::MAX,
        client_build: BoundedString::try_from("x".repeat(32).as_str()).unwrap(),
        auth_token: BoundedString::try_from("t".repeat(64).as_str()).unwrap(),
    };
    let welcome = Welcome {
        protocol_version: u16::MAX,
        session_id: u64::MAX,
        entity_index: u32::MAX,
        entity_generation: u32::MAX,
        tick_rate_hz: 128,
        server_tick: u64::MAX,
    };
    let disconnect = Disconnect {
        code: DisconnectCode::ServerShutdown,
        server_protocol_version: u16::MAX,
    };
    let snapshot = Snapshot {
        server_tick: u64::MAX,
        part: 0,
        part_count: 32,
        last_processed_input: Some(u32::MAX),
        base_tick: Some(u64::MAX - Snapshot::MAX_BASE_AGE),
        moved: BoundedVec::default(),
        removed: BoundedVec::default(),
        origin: [MAX_QUANT, -MAX_QUANT, 0],
        own: Some(EntityState {
            entity_index: u32::MAX,
            entity_generation: u32::MAX,
            position: [MAX_COORD, -MAX_COORD, 0.5],
        }),
        entities: BoundedVec::try_from(vec![
            QuantEntity {
                entity_index: u32::MAX,
                entity_generation: u32::MAX,
                offset: [-2 * MAX_QUANT, 2 * MAX_QUANT, -12_345],
                heading: u8::MAX,
            };
            (Snapshot::MAX_PAYLOAD - Snapshot::MAX_HEADER)
                / QuantEntity::MAX_ENCODED
        ])
        .unwrap(),
    };
    vec![
        (encode(&hello), Channel::Stream, Direction::ClientToServer),
        (encode(&welcome), Channel::Stream, Direction::ServerToClient),
        (
            encode(&disconnect),
            Channel::Stream,
            Direction::ServerToClient,
        ),
        (
            encode(&snapshot),
            Channel::Datagram,
            Direction::ServerToClient,
        ),
        (
            encode(&SnapshotAck {
                last_tick: u64::MAX,
                history: u32::MAX,
            }),
            Channel::Datagram,
            Direction::ClientToServer,
        ),
        (
            encode(&PlayerInput {
                newest_seq: u32::MAX,
                inputs: BoundedVec::try_from(vec![
                    InputCmd {
                        x: -127,
                        y: 127,
                        flags: InputCmd::KNOWN_FLAGS,
                    };
                    PlayerInput::MAX_INPUTS
                ])
                .unwrap(),
            }),
            Channel::Datagram,
            Direction::ClientToServer,
        ),
        (
            encode(&PlayerState {
                seq: u32::MAX,
                position: [-MAX_COORD, MAX_COORD, -0.5],
                velocity: [-PlayerState::MAX_SPEED, PlayerState::MAX_SPEED, 0.1],
                heading: std::f32::consts::TAU,
                flags: PlayerState::KNOWN_FLAGS,
            }),
            Channel::Datagram,
            Direction::ClientToServer,
        ),
    ]
}

#[test]
fn every_sample_decodes() {
    for (bytes, channel, from) in samples() {
        assert_eq!(decode_any(&bytes, channel, from), Ok(()), "{:?}", bytes[0]);
    }
}

#[test]
fn every_truncation_of_every_type_is_rejected() {
    for (bytes, channel, from) in samples() {
        for len in 0..bytes.len() {
            assert!(
                decode_any(&bytes[..len], channel, from).is_err(),
                "type {} decoded from {len} of {} bytes",
                bytes[0],
                bytes.len()
            );
        }
    }
}

#[test]
fn trailing_bytes_are_rejected_for_every_type() {
    for (mut bytes, channel, from) in samples() {
        bytes.push(0);
        assert!(decode_any(&bytes, channel, from).is_err());
    }
}

#[test]
fn every_bit_flip_of_every_type_never_panics() {
    for (bytes, channel, from) in samples() {
        for i in 0..bytes.len() {
            for bit in 0..8 {
                let mut m = bytes.clone();
                m[i] ^= 1 << bit;
                let _ = decode_any(&m, channel, from);
            }
        }
    }
}

#[test]
fn oversized_frames_are_rejected_on_both_channels() {
    for (channel, max) in [
        (Channel::Datagram, MAX_DATAGRAM_FRAME),
        (Channel::Stream, MAX_STREAM_FRAME),
    ] {
        for tag in MessageType::ALL {
            let mut big = vec![0u8; max + 1];
            big[0] = *tag as u8;
            for from in [Direction::ClientToServer, Direction::ServerToClient] {
                assert!(decode_any(&big, channel, from).is_err());
            }
        }
    }
}

/// A stream cut at any byte must never yield a frame that was not fully sent.
#[test]
fn stream_cut_at_any_point_yields_only_complete_frames() {
    let (hello, _, _) = samples().swap_remove(0);
    let len = u16::try_from(hello.len()).unwrap().to_be_bytes();
    let mut stream = Vec::new();
    for _ in 0..3 {
        stream.extend_from_slice(&len);
        stream.extend_from_slice(&hello);
    }
    let frame_wire = hello.len() + 2;
    for cut in 0..=stream.len() {
        let mut buf = StreamBuffer::new();
        let mut frames = 0;
        for chunk in stream[..cut].chunks(7) {
            buf.push(chunk).unwrap();
            while let Some(f) = buf.pop_frame().unwrap() {
                assert_eq!(f, hello);
                frames += 1;
            }
        }
        assert_eq!(frames, cut / frame_wire, "cut at {cut}");
    }
}

/// Deterministic mutation fuzz over valid frames (no RNG dependency); the
/// libFuzzer target in `fuzz/` explores the same entry point further.
#[test]
fn mutated_frames_never_panic() {
    let mut rng: u64 = 0xF022;
    let mut next = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };
    let samples = samples();
    for _ in 0..20_000 {
        let (base, channel, from) = &samples[(next() % samples.len() as u64) as usize];
        let mut m = base.clone();
        for _ in 0..=(next() % 4) {
            match next() % 3 {
                0 if !m.is_empty() => {
                    let i = (next() as usize) % m.len();
                    m[i] = next() as u8;
                }
                1 if !m.is_empty() => {
                    let i = (next() as usize) % m.len();
                    m.remove(i);
                }
                _ => {
                    let i = (next() as usize) % (m.len() + 1);
                    m.insert(i, next() as u8);
                }
            }
        }
        let _ = decode_any(&m, *channel, *from);
    }
}
