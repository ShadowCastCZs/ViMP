//! Properties of the shared movement step and its cross-platform determinism.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use sixm_movement::{MoveInput, MoveParams, MoveState, step};

fn params() -> MoveParams {
    MoveParams::for_tick_rate(30).unwrap()
}

fn input(x: i8, y: i8, flags: u8) -> MoveInput {
    MoveInput::new(x, y, flags).unwrap()
}

fn moved(from: MoveState, to: MoveState) -> f32 {
    let dx = to.position[0] - from.position[0];
    let dy = to.position[1] - from.position[1];
    (dx * dx + dy * dy).sqrt()
}

#[test]
fn invalid_inputs_are_refused() {
    assert!(MoveInput::new(i8::MIN, 0, 0).is_none());
    assert!(MoveInput::new(0, i8::MIN, 0).is_none());
    for flags in [0b10, 0x80, 0xff] {
        assert!(MoveInput::new(0, 0, flags).is_none(), "{flags:#b}");
    }
    assert!(MoveInput::new(127, -127, MoveInput::FLAG_SPRINT).is_some());
}

#[test]
fn idle_input_does_not_move() {
    let s = MoveState {
        position: [3.0, -4.0, 1.5],
    };
    assert_eq!(step(s, MoveInput::idle(), &params()), s);
}

#[test]
fn speed_is_bounded_in_every_direction() {
    let p = params();
    let s = MoveState::default();
    let walk = p.walk_speed_mps * p.dt;
    let sprint = p.sprint_speed_mps * p.dt;
    for x in (-127i8..=127).step_by(7) {
        for y in (-127i8..=127).step_by(7) {
            let d = moved(s, step(s, input(x, y, 0), &p));
            assert!(d <= walk * 1.000_001, "walk {x},{y}: {d}");
            let d = moved(s, step(s, input(x, y, MoveInput::FLAG_SPRINT), &p));
            assert!(d <= sprint * 1.000_001, "sprint {x},{y}: {d}");
            assert!(d <= p.max_step() * 1.000_001);
        }
    }
}

#[test]
fn diagonal_is_not_faster_than_straight() {
    let p = params();
    let s = MoveState::default();
    let straight = moved(s, step(s, input(127, 0, 0), &p));
    let diagonal = moved(s, step(s, input(127, 127, 0), &p));
    assert!((straight - p.walk_speed_mps * p.dt).abs() < 1e-6);
    assert!(
        (diagonal - straight).abs() < 1e-6,
        "{diagonal} vs {straight}"
    );
}

#[test]
fn walking_does_not_change_height() {
    let s = MoveState {
        position: [0.0, 0.0, 12.5],
    };
    let next = step(s, input(50, -90, MoveInput::FLAG_SPRINT), &params());
    assert_eq!(next.position[2], 12.5);
}

#[test]
fn world_bounds_hold() {
    let p = MoveParams {
        world_limit: 10.0,
        ..params()
    };
    let mut s = MoveState {
        position: [9.9, -9.9, 0.0],
    };
    for _ in 0..100 {
        s = step(s, input(127, -127, MoveInput::FLAG_SPRINT), &p);
    }
    assert_eq!(s.position, [10.0, -10.0, 0.0]);
    // A position outside (never produced by `step`) is pulled back in.
    let outside = MoveState {
        position: [1e9, f32::NAN, f32::INFINITY],
    };
    assert_eq!(
        step(outside, MoveInput::idle(), &p).position,
        [10.0, 0.0, 0.0]
    );
}

#[test]
fn bad_params_never_panic() {
    let s = MoveState {
        position: [1.0, 2.0, 3.0],
    };
    for bad in [
        MoveParams {
            world_limit: f32::NAN,
            ..params()
        },
        MoveParams {
            world_limit: -5.0,
            ..params()
        },
        MoveParams {
            dt: f32::INFINITY,
            ..params()
        },
        MoveParams {
            walk_speed_mps: f32::NAN,
            ..params()
        },
    ] {
        assert!(!bad.is_valid(), "{bad:?}");
        let _ = step(s, input(127, 127, 1), &bad);
    }
    assert!(params().is_valid());
    assert!(MoveParams::for_tick_rate(0).is_none());
}

/// xorshift64: a fixed pseudo-random input sequence without dependencies.
fn inputs(n: usize) -> impl Iterator<Item = MoveInput> {
    let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
    (0..n).map(move |_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let [a, b, c, ..] = x.to_le_bytes();
        let axis = |v: u8| i8::from_le_bytes([v]).max(-127);
        MoveInput::new(axis(a), axis(b), c & MoveInput::KNOWN_FLAGS).unwrap()
    })
}

/// FNV-1a over the bits of every intermediate position.
fn trace_hash(start: MoveState, p: &MoveParams, n: usize) -> (u64, [u32; 3]) {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut s = start;
    for i in inputs(n) {
        s = step(s, i, p);
        for v in s.position {
            for byte in v.to_bits().to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
    }
    (hash, s.position.map(f32::to_bits))
}

/// Server and client must agree bit for bit on every platform. The expected
/// values were computed on Windows x86_64; CI checks them on Linux. A change
/// here means prediction would diverge between builds: update only together
/// with a protocol version bump.
#[test]
fn step_is_bit_identical_across_platforms() {
    let p = params();
    let near_origin = trace_hash(MoveState::default(), &p, 10_000);
    let far = trace_hash(
        MoveState {
            position: [123_456.79, -98_765.43, 17.25],
        },
        &p,
        10_000,
    );
    let tick_20 = trace_hash(
        MoveState::default(),
        &MoveParams::for_tick_rate(20).unwrap(),
        10_000,
    );
    assert_eq!(near_origin, GOLDEN_NEAR);
    assert_eq!(far, GOLDEN_FAR);
    assert_eq!(tick_20, GOLDEN_TICK_20);
}

const GOLDEN_NEAR: (u64, [u32; 3]) = (
    18_053_138_193_156_231_796,
    [3_247_090_646, 3_227_838_107, 0],
);
const GOLDEN_FAR: (u64, [u32; 3]) = (
    14_697_490_523_654_611_428,
    [1_206_982_589, 3_351_308_404, 1_099_563_008],
);
const GOLDEN_TICK_20: (u64, [u32; 3]) = (
    13_338_629_004_661_488_393,
    [3_251_634_624, 3_232_476_414, 0],
);
