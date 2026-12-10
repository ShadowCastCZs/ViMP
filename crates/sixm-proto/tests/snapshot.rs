//! Snapshot message (protocol v3): size limit, field validation, direction.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::frame::MAX_DATAGRAM_FRAME;
use sixm_proto::{
    BoundedVec, Channel, Direction, EntityState, MAX_COORD, MessageType, ProtoError, Snapshot,
    decode_frame, encode_frame,
};

fn state(i: u32, pos: [f32; 3]) -> EntityState {
    EntityState {
        entity_index: i,
        entity_generation: i,
        position: pos,
    }
}

fn snapshot(n: usize) -> Snapshot {
    let entities = (0..n)
        .map(|i| state(u32::MAX - i as u32, [-MAX_COORD, MAX_COORD, 0.5]))
        .collect::<Vec<_>>();
    Snapshot {
        server_tick: u64::MAX,
        part: 0,
        part_count: 1,
        last_processed_input: Some(u32::MAX),
        entities: BoundedVec::try_from(entities).unwrap(),
    }
}

#[test]
fn full_snapshot_fits_one_datagram() {
    let msg = snapshot(Snapshot::MAX_ENTITIES);
    let mut buf = [0u8; 2048];
    let n = encode_frame(&msg, &mut buf).unwrap();
    assert!(n <= MAX_DATAGRAM_FRAME, "{n} B");
    assert!(n - 1 <= Snapshot::MAX_PAYLOAD);
    let frame = decode_frame(&buf[..n], Channel::Datagram, Direction::ServerToClient).unwrap();
    assert_eq!(frame.decode::<Snapshot>().unwrap(), msg);
}

#[test]
fn snapshot_only_on_datagram_from_server() {
    let mut buf = [0u8; 2048];
    let n = encode_frame(&snapshot(1), &mut buf).unwrap();
    assert!(matches!(
        decode_frame(&buf[..n], Channel::Stream, Direction::ServerToClient),
        Err(ProtoError::WrongChannel { .. })
    ));
    assert!(matches!(
        decode_frame(&buf[..n], Channel::Datagram, Direction::ClientToServer),
        Err(ProtoError::WrongDirection { .. })
    ));
}

#[test]
fn rejects_non_finite_and_out_of_range_positions() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, MAX_COORD * 2.0] {
        let mut msg = snapshot(1);
        msg.entities = BoundedVec::try_from(vec![state(1, [0.0, bad, 0.0])]).unwrap();
        let mut buf = [0u8; 256];
        assert_eq!(
            encode_frame(&msg, &mut buf),
            Err(ProtoError::InvalidField("position"))
        );
        // Same bytes from a hostile server are rejected on decode.
        let mut bytes = vec![MessageType::Snapshot as u8];
        bytes.extend(
            postcard::to_allocvec(&(
                1u64,
                0u8,
                1u8,
                None::<u32>,
                vec![(1u32, 1u32, [0.0f32, bad, 0.0])],
            ))
            .unwrap(),
        );
        let frame = decode_frame(&bytes, Channel::Datagram, Direction::ServerToClient).unwrap();
        assert_eq!(
            frame.decode::<Snapshot>(),
            Err(ProtoError::InvalidField("position"))
        );
    }
}

#[test]
fn rejects_bad_parts() {
    for (part, count) in [(0u8, 0u8), (1, 1), (5, 3), (0, Snapshot::MAX_PARTS + 1)] {
        let msg = Snapshot {
            part,
            part_count: count,
            ..snapshot(0)
        };
        let mut buf = [0u8; 64];
        assert!(matches!(
            encode_frame(&msg, &mut buf),
            Err(ProtoError::InvalidField(_))
        ));
    }
}

#[test]
fn rejects_too_many_entities() {
    let mut bytes = vec![MessageType::Snapshot as u8];
    let many = vec![(1u32, 1u32, [0.0f32; 3]); Snapshot::MAX_ENTITIES + 1];
    bytes.extend(postcard::to_allocvec(&(1u64, 0u8, 1u8, None::<u32>, many)).unwrap());
    // Small entities fit the byte limit, so the element bound must catch it.
    let frame = decode_frame(&bytes, Channel::Datagram, Direction::ServerToClient).unwrap();
    assert_eq!(frame.decode::<Snapshot>(), Err(ProtoError::Malformed));
    // A short payload that *declares* many entities fails without allocating.
    let mut lying = vec![MessageType::Snapshot as u8];
    lying.extend(postcard::to_allocvec(&(1u64, 0u8, 1u8, None::<u32>)).unwrap());
    lying.push(0x7F); // declares 127 entities, none follow
    let frame = decode_frame(&lying, Channel::Datagram, Direction::ServerToClient).unwrap();
    assert_eq!(frame.decode::<Snapshot>(), Err(ProtoError::Malformed));
}
