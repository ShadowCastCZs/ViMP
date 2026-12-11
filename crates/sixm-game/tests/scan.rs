//! Safe parts of the game adapter on synthetic bytes: PE headers, the
//! native handler scan and the probe (no game needed).
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::time::Duration;

use sixm_game::natives;
use sixm_game::pe::parse_headers;
use sixm_game::probe::{Cells, Game, Probe, sample, vector_xy_z};
use sixm_game::scan::scan_natives;

const TEXT_RVA: u32 = 0x1000;

/// A handler: argc check, `js` (short or near) to a cold block loading `id`.
fn handler(text: &mut Vec<u8>, id: u64, near: bool, rex: u8, reg: u8) -> (u32, u32) {
    let begin = text.len();
    text.extend([0x48, 0x89, 0x5c, 0x24, 0x08]); // mov [rsp+8], rbx
    text.extend([0x83, 0x79, 0x10, 0x00]); // cmp dword [rcx+10h], 0
    let jump_at = text.len();
    if near {
        text.extend([0x0f, 0x88, 0, 0, 0, 0]);
    } else {
        text.extend([0x78, 0]);
    }
    text.extend([0x90; 12]); // body
    text.push(0xc3);
    let cold = text.len();
    text.extend([0x90, 0x90, rex, reg]);
    text.extend(id.to_le_bytes());
    text.extend([0x90; 14]);
    text.push(0xc3);
    if near {
        let rel = (cold - (jump_at + 6)) as i32;
        text[jump_at + 2..jump_at + 6].copy_from_slice(&rel.to_le_bytes());
    } else {
        text[jump_at + 1] = (cold - (jump_at + 2)) as u8;
    }
    (TEXT_RVA + begin as u32, TEXT_RVA + text.len() as u32)
}

fn pdata(entries: &[(u32, u32)]) -> Vec<u8> {
    entries
        .iter()
        .flat_map(|(b, e)| [b.to_le_bytes(), e.to_le_bytes(), [0; 4]].concat())
        .collect()
}

#[test]
fn finds_handlers_by_shape() {
    let mut text = Vec::new();
    let a = handler(&mut text, 0x1111_2222_3333_4444, false, 0x48, 0xb8);
    let b = handler(&mut text, natives::PLAYER_PED_ID, true, 0x49, 0xba);
    // Not a handler: no argc check.
    let plain_begin = TEXT_RVA + text.len() as u32;
    text.extend([0x90; 0x30]);
    let plain = (plain_begin, TEXT_RVA + text.len() as u32);
    let scan = scan_natives(&text, TEXT_RVA, &pdata(&[a, b, plain]));
    assert_eq!(scan.matched, 2);
    assert_eq!(scan.natives.get(&0x1111_2222_3333_4444), Some(&a.0));
    assert_eq!(scan.natives.get(&natives::PLAYER_PED_ID), Some(&b.0));
}

#[test]
fn ambiguous_ids_are_never_bound() {
    let mut text = Vec::new();
    let a = handler(&mut text, 7, false, 0x48, 0xb8);
    let b = handler(&mut text, 7, true, 0x48, 0xb9);
    let c = handler(&mut text, 8, false, 0x48, 0xb8);
    let scan = scan_natives(&text, TEXT_RVA, &pdata(&[a, b, c]));
    assert_eq!((scan.matched, scan.ambiguous), (3, 1));
    assert!(!scan.natives.contains_key(&7));
    assert!(scan.natives.contains_key(&8));
}

#[test]
fn hostile_bytes_never_panic_or_bind_out_of_bounds() {
    let mut text = Vec::new();
    let good = handler(&mut text, 9, true, 0x48, 0xb8);
    // A js whose target runs past the end of .text.
    let begin = TEXT_RVA + text.len() as u32;
    text.extend([0x83, 0x79, 0x10, 0x00, 0x0f, 0x88, 0xff, 0xff, 0xff, 0x7f]);
    text.extend([0x90; 8]);
    let past = (begin, TEXT_RVA + text.len() as u32);
    // Entries outside .text, reversed, empty or truncated.
    let bogus = [
        (0, 0x10),
        (TEXT_RVA + 0x10_0000, TEXT_RVA + 0x10_0040),
        (TEXT_RVA + 0x20, TEXT_RVA + 0x10),
        (u32::MAX - 4, u32::MAX),
    ];
    let mut table = pdata(&[good, past]);
    table.extend(pdata(&bogus));
    table.extend([1, 2, 3]); // trailing partial entry
    let scan = scan_natives(&text, TEXT_RVA, &table);
    assert_eq!(scan.natives.len(), 1);
    assert_eq!(scan.natives.get(&9), Some(&good.0));
    // Random bytes everywhere: no panic.
    let mut x = 0x9e37_79b9u32;
    let noise: Vec<u8> = (0..4096)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect();
    let _ = scan_natives(&noise, TEXT_RVA, &noise);
}

/// A minimal PE32+ header: two sections and the exception directory.
fn pe_header() -> Vec<u8> {
    let mut b = vec![0u8; 0x400];
    b[0..2].copy_from_slice(b"MZ");
    b[0x3c..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    b[0x80..0x84].copy_from_slice(b"PE\0\0");
    let file = 0x84;
    b[file + 2..file + 4].copy_from_slice(&2u16.to_le_bytes());
    b[file + 4..file + 8].copy_from_slice(&natives::KNOWN_BUILD.to_le_bytes());
    b[file + 16..file + 18].copy_from_slice(&240u16.to_le_bytes());
    let opt = file + 20;
    b[opt..opt + 2].copy_from_slice(&0x20bu16.to_le_bytes());
    b[opt + 56..opt + 60].copy_from_slice(&0x0400_0000u32.to_le_bytes());
    let exc = opt + 112 + 3 * 8;
    b[exc..exc + 4].copy_from_slice(&0x3000u32.to_le_bytes());
    b[exc + 4..exc + 8].copy_from_slice(&0x60u32.to_le_bytes());
    let sec = opt + 240;
    for (i, (name, va, size)) in [
        (b".text\0\0\0", 0x1000u32, 0x2000u32),
        (b".pdata\0\0", 0x3000, 0x100),
    ]
    .into_iter()
    .enumerate()
    {
        let at = sec + i * 40;
        b[at..at + 8].copy_from_slice(name);
        b[at + 8..at + 12].copy_from_slice(&size.to_le_bytes());
        b[at + 12..at + 16].copy_from_slice(&va.to_le_bytes());
    }
    b
}

#[test]
fn parses_pe_headers_and_rejects_garbage() {
    let h = parse_headers(&pe_header()).unwrap();
    assert_eq!(h.time_date_stamp, natives::KNOWN_BUILD);
    assert_eq!(h.size_of_image, 0x0400_0000);
    assert_eq!((h.exception.rva, h.exception.size), (0x3000, 0x60));
    let text = h.section(".text").unwrap();
    assert!(text.contains_rva(0x1fff) && !text.contains_rva(0x3000));
    assert!(h.section(".pdat").is_none(), "names match exactly");
    for len in 0..0x200 {
        let _ = parse_headers(&pe_header()[..len]);
    }
    assert!(parse_headers(b"MZ").is_none());
    let mut bad = pe_header();
    bad[0x3c..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(parse_headers(&bad).is_none());
}

/// Fake game: a ped at a fixed position, frames and timer advancing.
struct FakeGame {
    frame: u64,
    pos: [f32; 3],
}

impl Game for FakeGame {
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells> {
        let cell = |lo: f32, hi: f32| u64::from(lo.to_bits()) | (u64::from(hi.to_bits()) << 32);
        Some(match id {
            natives::GET_FRAME_COUNT => [self.frame, 0, 0, 0],
            natives::GET_GAME_TIMER => [self.frame * 33, 0, 0, 0],
            natives::DOES_ENTITY_EXIST => [u64::from(args == [5, 6]), 0, 0, 0],
            natives::GET_ENTITY_COORDS => {
                assert_eq!(args, [5, 6, 1]);
                [cell(self.pos[0], self.pos[1]), cell(self.pos[2], 0.0), 0, 0]
            }
            natives::GET_ENTITY_HEADING => [u64::from(90.0f32.to_bits()), 0, 0, 0],
            natives::GET_ENTITY_HEALTH => [200, 0, 0, 0],
            _ => return None,
        })
    }

    fn player_ped(&mut self) -> Option<[u64; 2]> {
        Some([5, 6])
    }
}

#[test]
fn probe_reads_and_reports_once_a_second() {
    let mut game = FakeGame {
        frame: 100,
        pos: [10.0, -20.5, 3.25],
    };
    let s = sample(&mut game).unwrap();
    assert!(s.exists);
    assert_eq!(vector_xy_z(s.coords_raw), [10.0, -20.5, 3.25]);
    assert_eq!((s.heading, s.health, s.frame), (90.0, 200, 100));

    let mut probe = Probe::default();
    let mut lines = Vec::new();
    for tick in 0..61u64 {
        game.frame = 100 + tick;
        game.pos[0] = 10.0 + tick as f32 * 0.1;
        let now = Duration::from_millis(tick * 1000 / 30);
        if let Some(line) = probe.record(now, sample(&mut game), Duration::from_micros(40)) {
            lines.push(line);
        }
    }
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains("ticks 31.0/s"), "{}", lines[0]);
    assert!(lines[0].contains("frames 30"), "{}", lines[0]);
    assert!(lines[0].contains("moved 3.00 m"), "{}", lines[0]);
    assert!(
        lines[0].contains("frame coverage 100.0 % (missed 0)"),
        "{}",
        lines[0]
    );

    // Unbound natives: counted, never a panic.
    let mut empty = Probe::default();
    let line = empty.record(Duration::from_secs(2), None, Duration::ZERO);
    assert!(line.is_none());
    let line = empty
        .record(Duration::from_secs(3), None, Duration::ZERO)
        .unwrap();
    assert!(line.contains("failed 2"), "{line}");
}

/// Fake game that applies the setters, to check the write test's argument
/// cells and its restore step.
struct WritableGame {
    pos: [f32; 3],
    heading: f32,
    health: i32,
    log: Vec<(u64, Vec<u64>)>,
}

impl Game for WritableGame {
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells> {
        self.log.push((id, args.to_vec()));
        let cell = |lo: f32, hi: f32| u64::from(lo.to_bits()) | (u64::from(hi.to_bits()) << 32);
        Some(match id {
            natives::GET_FRAME_COUNT | natives::GET_GAME_TIMER => [1, 0, 0, 0],
            natives::DOES_ENTITY_EXIST => [1, 0, 0, 0],
            natives::GET_ENTITY_COORDS => {
                [cell(self.pos[0], self.pos[1]), cell(self.pos[2], 0.0), 0, 0]
            }
            natives::GET_ENTITY_HEADING => [u64::from(self.heading.to_bits()), 0, 0, 0],
            natives::GET_ENTITY_HEALTH => [self.health as u32 as u64, 0, 0, 0],
            natives::SET_ENTITY_COORDS => {
                assert_eq!(args.len(), 9, "e(2) v(2) b b b b f");
                self.pos = vector_xy_z([args[2], args[3]]);
                [0; 4]
            }
            natives::SET_ENTITY_HEADING => {
                assert_eq!(args.len(), 3, "e(2) f");
                self.heading = f32::from_bits(args[2] as u32);
                [0; 4]
            }
            natives::SET_ENTITY_HEALTH => {
                assert_eq!(args.len(), 7, "e(2) i e(2) b b");
                self.health = args[2] as u32 as i32;
                [0; 4]
            }
            _ => return None,
        })
    }

    fn player_ped(&mut self) -> Option<[u64; 2]> {
        Some([5, 6])
    }
}

#[test]
fn write_test_sets_reads_back_and_restores() {
    use sixm_game::probe::{WriteTest, pack_vector};
    assert_eq!(
        vector_xy_z(pack_vector([1.5, -2.0, 300.25])),
        [1.5, -2.0, 300.25]
    );
    let mut game = WritableGame {
        pos: [100.0, 200.0, 5.0],
        heading: 6.0,
        health: 120,
        log: Vec::new(),
    };
    let mut test = WriteTest::default();
    let now = sample(&mut game).unwrap();
    let first = test.step(&mut game, now);
    assert_eq!(first.len(), 1, "{first:?}");
    assert_eq!(game.pos, [100.0, 200.0, 6.0]);
    assert!((game.heading - (7.0 % std::f32::consts::TAU)).abs() < 1e-5);
    assert_eq!(game.health, 110);
    let now = sample(&mut game).unwrap();
    let second = test.step(&mut game, now);
    assert!(second[0].contains("z +1.00 m"), "{second:?}");
    assert_eq!((game.heading, game.health), (6.0, 120), "restored");
    let now = sample(&mut game).unwrap();
    assert!(test.step(&mut game, now).is_empty(), "runs once");
}

#[test]
fn probe_counts_frames_without_a_tick() {
    let mut game = FakeGame {
        frame: 0,
        pos: [0.0; 3],
    };
    let mut probe = Probe::default();
    let mut lines = Vec::new();
    // 1 s of ticks on every other frame, then a reload (frame counter jumps).
    for tick in 0..=40u64 {
        game.frame = if tick < 30 { tick * 2 } else { 100_000 + tick };
        let now = Duration::from_millis(tick * 1000 / 30);
        if let Some(line) = probe.record(now, sample(&mut game), Duration::ZERO) {
            lines.push(line);
        }
    }
    assert!(
        lines[0].contains("frame coverage 51.7 % (missed 29)"),
        "{}",
        lines[0]
    );
    // The same frame twice is not a tick of its own.
    let mut again = Probe::default();
    let s = sample(&mut game);
    again.record(Duration::ZERO, s, Duration::ZERO);
    let line = again
        .record(Duration::from_secs(1), s, Duration::ZERO)
        .unwrap();
    assert!(line.contains("frame coverage 100.0 % (missed 0)"), "{line}");
}
