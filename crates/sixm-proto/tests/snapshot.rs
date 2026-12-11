//! Snapshot message (protocol v7): exact own entity, quantized others,
//! deltas against a base tick, size limit, field validation, direction.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_proto::frame::MAX_DATAGRAM_FRAME;
use sixm_proto::{
    BoundedVec, Channel, Direction, EntityRef, EntityState, MAX_COORD, MAX_QUANT, MessageType,
    ProtoError, QUANT_PER_M, QuantEntity, Snapshot, decode_frame, dequantize, encode_frame,
    quantize,
};

fn own(pos: [f32; 3]) -> EntityState {
    EntityState {
        entity_index: 7,
        entity_generation: 3,
        position: pos,
    }
}

fn quant(i: u32, offset: [i32; 3]) -> QuantEntity {
    QuantEntity {
        entity_index: i,
        entity_generation: i,
        offset,
        heading: 0,
    }
}

fn snapshot(entities: Vec<QuantEntity>) -> Snapshot {
    Snapshot {
        server_tick: u64::MAX,
        part: 0,
        part_count: 1,
        last_processed_input: Some(u32::MAX),
        base_tick: None,
        moved: BoundedVec::default(),
        removed: BoundedVec::default(),
        origin: [0; 3],
        own: Some(own([-MAX_COORD, MAX_COORD, 0.5])),
        entities: BoundedVec::try_from(entities).unwrap(),
    }
}

const NO_REFS: Vec<(u32, u32)> = Vec::new();

fn roundtrip(msg: &Snapshot) -> Result<Snapshot, ProtoError> {
    let mut buf = [0u8; 4096];
    let n = encode_frame(msg, &mut buf)?;
    decode_frame(&buf[..n], Channel::Datagram, Direction::ServerToClient)?.decode::<Snapshot>()
}

/// Raw payload as a hostile server could send it (no encoder checks).
fn raw(fields: &impl serde::Serialize) -> Vec<u8> {
    let mut bytes = vec![MessageType::Snapshot as u8];
    bytes.extend(postcard::to_allocvec(fields).unwrap());
    bytes
}

fn decode_raw(bytes: &[u8]) -> Result<Snapshot, ProtoError> {
    decode_frame(bytes, Channel::Datagram, Direction::ServerToClient)?.decode::<Snapshot>()
}

#[test]
fn quantization_is_bounded_and_precise() {
    let step = 1.0 / QUANT_PER_M as f32;
    for v in [0.0f32, 0.001, -0.004, 1.5, -149.99, 12_345.678, -999_999.9] {
        let q = quantize(v).unwrap();
        assert!(
            (dequantize(q) - v).abs() <= step / 2.0 + v.abs() * f32::EPSILON,
            "{v}"
        );
    }
    assert_eq!(quantize(MAX_COORD), Some(MAX_QUANT));
    assert_eq!(quantize(-MAX_COORD), Some(-MAX_QUANT));
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        MAX_COORD * 1.01,
        f32::MAX,
    ] {
        assert_eq!(quantize(bad), None, "{bad}");
    }
}

#[test]
fn states_give_exact_own_and_dequantized_others() {
    let mut msg = snapshot(vec![quant(1, [128, -256, 64])]);
    msg.origin = [quantize(100.0).unwrap(), 0, 0];
    msg.own = Some(own([100.123_45, 0.0, 0.0]));
    let states: Vec<_> = roundtrip(&msg).unwrap().states().collect();
    assert_eq!(states[0], own([100.123_45, 0.0, 0.0]), "own bit-exact");
    assert_eq!(states[1].position, [101.0, -2.0, 0.5]);
    assert_eq!(states.len(), 2);
}

#[test]
fn a_full_part_fits_one_datagram() {
    // Worst-case varints for every entity, as many as the header leaves room.
    let room = (Snapshot::MAX_PAYLOAD - Snapshot::MAX_HEADER) / QuantEntity::MAX_ENCODED;
    let worst: Vec<_> = (0..room)
        .map(|i| QuantEntity {
            entity_index: u32::MAX - i as u32,
            entity_generation: u32::MAX,
            // 5-byte zigzag varints that still land exactly on -MAX_COORD.
            offset: [-2 * MAX_QUANT; 3],
            heading: 0,
        })
        .collect();
    let mut msg = snapshot(worst);
    msg.origin = [MAX_QUANT; 3];
    let msg = roundtrip(&msg).unwrap();
    let mut buf = [0u8; 4096];
    let n = encode_frame(&msg, &mut buf).unwrap();
    assert!(n <= MAX_DATAGRAM_FRAME, "{n} B");
    // Typical nearby entities are far smaller than the old 22 B.
    let near = snapshot(vec![quant(300, [5000, -7000, 100]); 48]);
    let n48 = encode_frame(&near, &mut buf).unwrap();
    assert!(n48 < 48 * 12, "{n48} B for 48 nearby entities");
}

#[test]
fn oversized_part_is_refused_by_the_encoder() {
    let worst = vec![
        QuantEntity {
            entity_index: u32::MAX,
            entity_generation: u32::MAX,
            offset: [-1_000_000; 3],
            heading: 0,
        };
        Snapshot::MAX_ENTITIES
    ];
    let mut buf = [0u8; 8192];
    assert!(encode_frame(&snapshot(worst), &mut buf).is_err());
}

#[test]
fn snapshot_only_on_datagram_from_server() {
    let mut buf = [0u8; 2048];
    let n = encode_frame(&snapshot(vec![quant(1, [0; 3])]), &mut buf).unwrap();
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
fn rejects_bad_own_entity() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, MAX_COORD * 2.0] {
        let mut msg = snapshot(vec![]);
        msg.own = Some(own([0.0, bad, 0.0]));
        assert_eq!(roundtrip(&msg), Err(ProtoError::InvalidField("position")));
        // The same bytes from a hostile server fail on decode.
        let bytes = raw(&(
            1u64,
            0u8,
            1u8,
            None::<u64>,
            None::<u32>,
            [0i32; 3],
            Some((1u32, 1u32, [0.0f32, bad, 0.0])),
            Vec::<(u32, u32, [i32; 3], u8)>::new(),
            Vec::<(u32, u32, [i32; 3], u8)>::new(),
            Vec::<(u32, u32)>::new(),
        ));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField("position"))
        );
    }
    // Own entity only in part 0.
    let mut msg = snapshot(vec![]);
    msg.part = 1;
    msg.part_count = 2;
    assert_eq!(roundtrip(&msg), Err(ProtoError::InvalidField("own")));
}

#[test]
fn rejects_out_of_range_origin_and_offsets() {
    let none: Vec<(u32, u32, [i32; 3], u8)> = Vec::new();
    for origin in [[MAX_QUANT + 1, 0, 0], [0, i32::MIN, 0], [0, 0, i32::MAX]] {
        let bytes = raw(&(
            1u64,
            0u8,
            1u8,
            None::<u64>,
            None::<u32>,
            origin,
            None::<()>,
            &none,
            &none,
            &NO_REFS,
        ));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField("origin")),
            "{origin:?}"
        );
    }
    for (origin, offset) in [
        ([MAX_QUANT, 0, 0], [1, 0, 0]),        // just past the world
        ([MAX_QUANT, 0, 0], [i32::MAX, 0, 0]), // i32 overflow
        ([-MAX_QUANT, 0, 0], [i32::MIN, 0, 0]),
        ([0, 0, 0], [0, 0, MAX_QUANT + 1]),
    ] {
        let bytes = raw(&(
            1u64,
            0u8,
            1u8,
            None::<u64>,
            None::<u32>,
            origin,
            None::<()>,
            vec![(1u32, 1u32, offset, 0u8)],
            &none,
            &NO_REFS,
        ));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField("offset")),
            "{origin:?} + {offset:?}"
        );
    }
}

#[test]
fn rejects_bad_parts() {
    for (part, count) in [(0u8, 0u8), (1, 1), (5, 3), (0, Snapshot::MAX_PARTS + 1)] {
        let msg = Snapshot {
            part,
            part_count: count,
            own: None,
            ..snapshot(vec![])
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
    // Tiny entities fit the byte limit, so the element bound must catch it.
    let many = vec![(1u32, 1u32, [0i32; 3], 0u8); Snapshot::MAX_ENTITIES + 1];
    let none: Vec<(u32, u32, [i32; 3], u8)> = Vec::new();
    let bytes = raw(&(
        1u64,
        0u8,
        1u8,
        None::<u64>,
        None::<u32>,
        [0i32; 3],
        None::<()>,
        &many,
        &none,
        &NO_REFS,
    ));
    assert!(bytes.len() <= MAX_DATAGRAM_FRAME);
    assert_eq!(decode_raw(&bytes), Err(ProtoError::Malformed));
    // A short payload that *declares* many entities fails without allocating.
    let mut lying = raw(&(
        1u64,
        0u8,
        1u8,
        None::<u64>,
        None::<u32>,
        [0i32; 3],
        None::<()>,
    ));
    lying.extend_from_slice(&[0xC8, 0x01]); // declares 200 entities, none follow
    assert_eq!(decode_raw(&lying), Err(ProtoError::Malformed));
}

/// Protocol v7: a delta (base, moved, removed) survives the round trip and
/// a full snapshot cannot carry delta lists.
#[test]
fn delta_roundtrip_and_lists_need_a_base() {
    let mut msg = snapshot(vec![quant(3, [5, -5, 0])]);
    msg.server_tick = 100;
    msg.base_tick = Some(100 - Snapshot::MAX_BASE_AGE);
    msg.moved =
        BoundedVec::try_from(vec![quant(1, [Snapshot::MAX_MOVE, -Snapshot::MAX_MOVE, 1])]).unwrap();
    msg.removed = BoundedVec::try_from(vec![EntityRef {
        entity_index: 2,
        entity_generation: u32::MAX,
    }])
    .unwrap();
    assert_eq!(roundtrip(&msg), Ok(msg.clone()));
    assert!(msg.is_delta());

    for full in [
        Snapshot {
            base_tick: None,
            removed: BoundedVec::default(),
            ..msg.clone()
        },
        Snapshot {
            base_tick: None,
            moved: BoundedVec::default(),
            ..msg.clone()
        },
    ] {
        assert_eq!(roundtrip(&full), Err(ProtoError::InvalidField("base_tick")));
    }
}

#[test]
fn rejects_bad_base_tick() {
    // Same tick, future tick, too old, and underflow below tick 0.
    for (tick, base) in [
        (100u64, 100u64),
        (100, 101),
        (100, 100 - Snapshot::MAX_BASE_AGE - 1),
        (0, u64::MAX),
    ] {
        let msg = Snapshot {
            server_tick: tick,
            base_tick: Some(base),
            ..snapshot(vec![])
        };
        assert_eq!(
            roundtrip(&msg),
            Err(ProtoError::InvalidField("base_tick")),
            "{tick} vs {base}"
        );
        // The same bytes from a hostile server fail on decode too.
        let none: Vec<(u32, u32, [i32; 3], u8)> = Vec::new();
        let bytes = raw(&(
            tick,
            0u8,
            1u8,
            Some(base),
            None::<u32>,
            [0i32; 3],
            None::<()>,
            &none,
            &none,
            &NO_REFS,
        ));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField("base_tick"))
        );
    }
}

#[test]
fn rejects_out_of_range_moves() {
    for offset in [
        [Snapshot::MAX_MOVE + 1, 0, 0],
        [0, i32::MIN, 0],
        [0, 0, i32::MAX],
    ] {
        let none: Vec<(u32, u32, [i32; 3], u8)> = Vec::new();
        let bytes = raw(&(
            10u64,
            0u8,
            1u8,
            Some(9u64),
            None::<u32>,
            [0i32; 3],
            None::<()>,
            &none,
            vec![(1u32, 1u32, offset, 0u8)],
            &NO_REFS,
        ));
        assert_eq!(
            decode_raw(&bytes),
            Err(ProtoError::InvalidField("moved")),
            "{offset:?}"
        );
    }
}

#[test]
fn rejects_too_many_delta_entries() {
    let none: Vec<(u32, u32, [i32; 3], u8)> = Vec::new();
    let many_moved = vec![(1u32, 1u32, [0i32; 3], 0u8); Snapshot::MAX_ENTITIES + 1];
    let many_removed = vec![(1u32, 1u32); Snapshot::MAX_ENTITIES + 1];
    let moved = raw(&(
        10u64,
        0u8,
        1u8,
        Some(9u64),
        None::<u32>,
        [0i32; 3],
        None::<()>,
        &none,
        &many_moved,
        &NO_REFS,
    ));
    let removed = raw(&(
        10u64,
        0u8,
        1u8,
        Some(9u64),
        None::<u32>,
        [0i32; 3],
        None::<()>,
        &none,
        &none,
        &many_removed,
    ));
    for bytes in [moved, removed] {
        assert!(bytes.len() <= MAX_DATAGRAM_FRAME);
        assert_eq!(decode_raw(&bytes), Err(ProtoError::Malformed));
    }
    // A removed list that declares 200 entries but carries none.
    let mut lying = raw(&(
        10u64,
        0u8,
        1u8,
        Some(9u64),
        None::<u32>,
        [0i32; 3],
        None::<()>,
        &none,
        &none,
    ));
    lying.extend_from_slice(&[0xC8, 0x01]);
    assert_eq!(decode_raw(&lying), Err(ProtoError::Malformed));
    // Trailing bytes after a complete snapshot are rejected.
    let mut trailing = raw(&(
        10u64,
        0u8,
        1u8,
        None::<u64>,
        None::<u32>,
        [0i32; 3],
        None::<()>,
        &none,
        &none,
        &NO_REFS,
    ));
    assert!(decode_raw(&trailing).is_ok());
    trailing.push(0);
    assert!(decode_raw(&trailing).is_err());
}

/// Protocol v9: facing as 1/256 turn.
#[test]
fn heading_quantization_wraps_and_rounds() {
    use sixm_proto::{dequantize_heading, quantize_heading};
    use std::f32::consts::{PI, TAU};
    assert_eq!(quantize_heading(0.0), 0);
    assert_eq!(quantize_heading(PI), 128);
    assert_eq!(quantize_heading(TAU), 0, "a full turn is 0");
    assert_eq!(quantize_heading(-PI / 2.0), 192, "negative wraps");
    assert_eq!(quantize_heading(5.0 * TAU + 0.01), 0);
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(quantize_heading(bad), 0);
    }
    let step = TAU / 256.0;
    for i in 0..1000 {
        let h = i as f32 * 0.0063;
        let back = dequantize_heading(quantize_heading(h));
        let d = (back - h).rem_euclid(TAU);
        assert!(d.min(TAU - d) <= step / 2.0 + 1e-5, "{h} -> {back}");
        assert!((0.0..TAU).contains(&back));
    }
}
