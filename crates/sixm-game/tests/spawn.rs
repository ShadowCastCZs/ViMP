//! Own-character probe against a fake game memory and engine.

use std::collections::BTreeMap;
use std::ops::Range;

use sixm_game::natives;
use sixm_game::probe::{Cells, Game};
use sixm_game::scan::is_function_start;
use sixm_game::spawn::{
    Engine, Memory, START_AFTER_MS, STATUS_DONE, STATUS_RUNNING, SpawnProbe, Stage, TaskType,
    VI_CREATE_OBJECT_ASYNC, VI_CREATE_PED_ASYNC, find_program, parse_stage, token_for,
};

const IMAGE: Range<u64> = 0x1000_0000..0x2000_0000;
const TLS: u64 = 0x5000;
const BLOCK: u64 = 0x6000;
const PROGRAM: u64 = 0x8000;
const TASK: u64 = 0xF000;
const HANDLE: u64 = 0x30; // slot index 3
const SLOTS: u64 = 0xE000;

#[derive(Default)]
struct Fake {
    bytes: BTreeMap<u64, u8>,
    created: Vec<(u64, Vec<u64>)>,
    pinned: Vec<u64>,
    unpinned: u32,
    program_calls: u32,
}

impl Fake {
    fn put64(&mut self, addr: u64, v: u64) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.bytes.insert(addr + i as u64, b);
        }
    }

    fn put32(&mut self, addr: u64, v: u32) {
        for (i, b) in v.to_le_bytes().into_iter().enumerate() {
            self.bytes.insert(addr + i as u64, b);
        }
    }

    fn zero(&mut self, addr: u64, len: u64) {
        for a in addr..addr + len {
            self.bytes.entry(a).or_insert(0);
        }
    }

    /// Script block in TLS slot 16, a decoy in slot 0 whose vtable lies
    /// outside the image, two type ranges, heap slots and a task.
    fn world() -> Self {
        let mut f = Self::default();
        f.put64(TLS, 0x6800); // slot 0: decoy block
        f.put64(0x6800 + 0x1478, 0x7800);
        f.put64(0x7800, 0x4000); // vtable outside the image
        f.put64(TLS + 16 * 8, BLOCK);
        f.put64(BLOCK + 0x1478, 0x7000);
        f.put64(0x7000, 0x1000_1000);
        f.put64(0x1000_1000 + 0x20, 0x1000_2000);
        f.put32(PROGRAM + 0x144, 2);
        f.put64(PROGRAM + 0x148, 0x9000);
        // Range 0: module 0xA000, tokens 0x10..0x12 (object at 0x11).
        f.put64(0x9000, 0xA000);
        f.zero(0x9008, 8);
        f.put32(0x9010, 0x10);
        f.put32(0x9014, 0x12);
        f.put64(0xA000 + 0x30, 0xB000);
        f.put64(0xB000 + 0x10, 0x1111);
        f.put64(0xB000 + 136 + 0x10, TaskType::Object.hash());
        // Range 1: module 0xC000, tokens 0x8000_0020.. (ped at index 1).
        f.put64(0x9018, 0xC000);
        f.zero(0x9020, 8);
        f.put32(0x9028, 0x8000_0020);
        f.put32(0x902C, 0x8000_0023);
        f.put64(0xC000 + 0x30, 0xD800);
        f.put64(0xD800 + 0x10, 0x2222);
        f.put64(0xD800 + 136 + 0x10, TaskType::Ped.hash());
        f.put64(0xD800 + 2 * 136 + 0x10, 0x3333);
        // Heap: slots at SLOTS, stride 16; slot 3 points at the task.
        f.put64(BLOCK + 0x1470, 0xD000);
        f.put64(0xD000 + 0x1610, SLOTS);
        f.put32(0xD000 + 0x161C, 16);
        f.put64(SLOTS + 3 * 16, TASK | (1 << 56));
        f.zero(TASK, 0x40);
        f.bytes.insert(TASK + 0x12, STATUS_RUNNING);
        f
    }
}

impl Memory for Fake {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        for (i, b) in buf.iter_mut().enumerate() {
            match self.bytes.get(&(addr + i as u64)) {
                Some(v) => *b = *v,
                None => return false,
            }
        }
        true
    }
}

impl Engine for Fake {
    fn program(&mut self, function: u64, ctx: u64) -> Option<u64> {
        self.program_calls += 1;
        assert_eq!((function, ctx), (0x1000_2000, 0x7000), "only checked calls");
        Some(PROGRAM)
    }

    fn pin(&mut self, holder: &mut [u64; 4], object: u64) -> bool {
        self.pinned.push(object);
        holder[0] = HANDLE;
        true
    }

    fn unpin(&mut self, holder: &mut [u64; 4]) {
        assert_eq!(holder[0], HANDLE);
        self.unpinned += 1;
    }

    fn tls(&self) -> u64 {
        TLS
    }

    fn image(&self) -> Range<u64> {
        IMAGE
    }
}

/// Natives side of the fake: the create natives return the task.
struct Natives<'a>(&'a mut Fake);

impl Game for Natives<'_> {
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells> {
        match id {
            VI_CREATE_OBJECT_ASYNC | VI_CREATE_PED_ASYNC => {
                self.0.created.push((id, args.to_vec()));
                Some([TASK, 0, 0, 0])
            }
            natives::DOES_ENTITY_EXIST => Some([u64::from(args == [0xAB, 0xCD]), 0, 0, 0]),
            _ => None,
        }
    }

    fn player_ped(&mut self) -> Option<[u64; 2]> {
        Some([1, 0])
    }
}

fn step(probe: &mut SpawnProbe, fake: &mut Fake, timer_ms: i32) -> Vec<String> {
    // Engine and natives are the same fake; split the borrow by moving.
    let mut engine = std::mem::take(fake);
    let mut game_side = Fake::default();
    std::mem::swap(&mut game_side.created, &mut engine.created);
    let lines = probe.step(
        &mut engine,
        &mut Natives(&mut game_side),
        timer_ms,
        [10.0, 20.0, 3.0],
        1.5,
    );
    std::mem::swap(&mut game_side.created, &mut engine.created);
    *fake = engine;
    lines
}

#[test]
fn the_script_block_and_type_tokens_are_found() {
    let mut f = Fake::world();
    let p = find_program(&mut f, None).expect("program");
    assert_eq!(
        (p.slot, p.block, p.program, p.ranges),
        (16, BLOCK, PROGRAM, 2)
    );
    assert_eq!(f.program_calls, 1, "the decoy slot is never called");
    assert_eq!(token_for(&f, PROGRAM, TaskType::Object.hash()), Some(0x11));
    assert_eq!(
        token_for(&f, PROGRAM, TaskType::Ped.hash()),
        Some(0x8000_0021)
    );
    assert_eq!(token_for(&f, PROGRAM, TaskType::Vehicle.hash()), None);
    // A known slot is tried first.
    assert_eq!(find_program(&mut f, Some(16)).map(|p| p.slot), Some(16));
}

#[test]
fn unreadable_or_foreign_memory_finds_nothing() {
    let mut empty = Fake::default();
    assert!(find_program(&mut empty, None).is_none());
    let mut f = Fake::world();
    f.put64(0x1000_1000 + 0x20, 0x4000); // program function outside the image
    assert!(find_program(&mut f, None).is_none());
    assert_eq!(f.program_calls, 0);
}

#[test]
fn read_stage_only_reads() {
    let mut f = Fake::world();
    let mut probe = SpawnProbe::new(Stage::Read);
    assert!(
        step(&mut probe, &mut f, START_AFTER_MS - 1).is_empty(),
        "waits"
    );
    let lines = step(&mut probe, &mut f, START_AFTER_MS);
    assert!(lines.iter().any(|l| l.contains("TLS slot 16")), "{lines:?}");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("Ped = Some(\"0x80000021\")")),
        "{lines:?}"
    );
    assert!(probe.done());
    assert!(f.created.is_empty() && f.pinned.is_empty());
}

#[test]
fn a_character_is_created_pinned_and_released_when_done() {
    let mut f = Fake::world();
    let mut probe = SpawnProbe::new(Stage::Ped);
    let lines = step(&mut probe, &mut f, START_AFTER_MS);
    assert!(lines.iter().any(|l| l.contains("pinned")), "{lines:?}");
    let (id, cells) = f.created.first().expect("created");
    assert_eq!((*id, cells.len()), (VI_CREATE_PED_ASYNC, 14));
    assert_eq!(cells.last(), Some(&0x8000_0021), "the program's own token");
    assert_eq!(f.pinned, vec![TASK]);
    // Running: nothing released.
    step(&mut probe, &mut f, START_AFTER_MS + 40);
    assert_eq!(f.unpinned, 0);
    // Done: entity read, pin released once.
    f.bytes.insert(TASK + 0x12, STATUS_DONE);
    f.put64(TASK + 0x28, 0xAB);
    f.put64(TASK + 0x30, 0xCD);
    let lines = step(&mut probe, &mut f, START_AFTER_MS + 80);
    assert!(
        lines
            .iter()
            .any(|l| l.contains("entity 0xab:0xcd exists true")),
        "{lines:?}"
    );
    assert_eq!(f.unpinned, 1);
    assert!(probe.done());
    step(&mut probe, &mut f, START_AFTER_MS + 120);
    assert_eq!((f.created.len(), f.unpinned), (1, 1), "one attempt per run");
}

#[test]
fn a_refused_task_stays_pinned() {
    let mut f = Fake::world();
    let mut probe = SpawnProbe::new(Stage::Object);
    step(&mut probe, &mut f, START_AFTER_MS);
    let (id, cells) = f.created.first().expect("created");
    assert_eq!(
        (*id, cells.len(), cells.last()),
        (VI_CREATE_OBJECT_ASYNC, 11, Some(&0x11))
    );
    f.put64(TASK + 0x20, 1);
    let lines = step(&mut probe, &mut f, START_AFTER_MS + 40);
    assert!(lines.iter().any(|l| l.contains("left pinned")), "{lines:?}");
    assert_eq!(f.unpinned, 0, "never release a task that did not finish");
}

#[test]
fn without_a_token_nothing_is_created() {
    let mut f = Fake::world();
    f.put64(0xD800 + 136 + 0x10, 0x4444); // the program has no ped type
    let mut probe = SpawnProbe::new(Stage::Ped);
    let lines = step(&mut probe, &mut f, START_AFTER_MS);
    assert!(
        lines.iter().any(|l| l.contains("nothing created")),
        "{lines:?}"
    );
    assert!(f.created.is_empty() && f.pinned.is_empty());
}

#[test]
fn stage_settings_are_strict() {
    assert_eq!(parse_stage("stage = read"), Ok(Stage::Read));
    assert_eq!(parse_stage("# c\nstage = \"ped\"\n"), Ok(Stage::Ped));
    assert_eq!(parse_stage("stage=object"), Ok(Stage::Object));
    assert!(parse_stage("").is_err());
    assert!(parse_stage("stage = vehicle").is_err());
    assert!(parse_stage("stage = read\nstage = ped").is_err());
    assert!(parse_stage("server = x").is_err());
    assert!(parse_stage(&"#".repeat(2000)).is_err());
}

#[test]
fn engine_addresses_must_be_function_starts() {
    let mut pdata = Vec::new();
    for (begin, end) in [(0x1000u32, 0x1100u32), (0x381_A110, 0x381_A200)] {
        pdata.extend(begin.to_le_bytes());
        pdata.extend(end.to_le_bytes());
        pdata.extend(0u32.to_le_bytes());
    }
    assert!(is_function_start(&pdata, 0x381_A110));
    assert!(!is_function_start(&pdata, 0x381_A111));
    assert!(!is_function_start(&pdata, 0x1100), "an end is not a start");
}
