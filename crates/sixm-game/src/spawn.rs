//! Own characters (Úloha 5, krok 4 – time-boxed research probe).
//!
//! The game has no synchronous `CREATE_PED`; `VI_CREATE_*_ASYNC` natives
//! return a task object of the script runtime that is only weakly held: it
//! must be pinned (a strong handle, engine-internal helper) the same frame,
//! then polled until it finished and gives the new entity. Facts from
//! ViceHook's research notes (MIT, see `NOTICE.md`), for one game build
//! only ([`SPAWN_BUILD`]); any other build keeps the probe off.
//!
//! Everything here reads memory through [`Memory`] and calls the engine
//! through [`Engine`], so the logic is tested with fakes; `ffi` implements
//! both. The probe is off unless `sixm-spawn.cfg` names a stage.

use std::ops::Range;

use crate::natives::DOES_ENTITY_EXIST;
use crate::probe::{Game, pack_vector};

/// The only build whose engine addresses below are known.
pub const SPAWN_BUILD: u32 = 1_794_606_036;
/// Engine helper that pins an object: `fn(holder: *mut [u64; 4], object)`.
pub const PIN_RVA: u32 = 0x381_A110;
/// Engine helper that releases a pin: `fn(holder: *mut [u64; 4], null)`.
pub const UNPIN_RVA: u32 = 0x205_D410;

/// `VI_CREATE_OBJECT_ASYNC` (11 cells) → task.
pub const VI_CREATE_OBJECT_ASYNC: u64 = 0xB5D9_3148_0F97_5EE7;
/// `VI_CREATE_PED_ASYNC` (14 cells) → task.
pub const VI_CREATE_PED_ASYNC: u64 = 0x84FA_C91E_D5FE_7B56;

/// Model keys: low 64 bits of MurmurHash3 x64-128 (seed 0) of the
/// lowercase name.
pub const MODEL_GURNEY: u64 = 0x69A9_0EE1_8852_48A2; // prop_am_gurney_01a
pub const MODEL_PLAYER_STORY: u64 = 0x6B13_B6B4_3F95_9856; // player_story000_00

/// Script block in the thread's TLS array → script context / heap context.
const BLOCK_SCRIPT_CONTEXT: u64 = 0x1478;
const BLOCK_HEAP_CONTEXT: u64 = 0x1470;
/// Script context vtable entry 4: `fn(ctx) -> program`.
const VTABLE_PROGRAM: u64 = 0x20;
/// Program: number of type ranges (u32) and pointer to them.
const PROGRAM_RANGE_COUNT: u64 = 0x144;
const PROGRAM_RANGES: u64 = 0x148;
/// Range entry `{module u64, _ u64, base u32, end u32}`.
const RANGE_SIZE: u64 = 24;
const MAX_RANGES: u32 = 64;
/// Module: pointer to its type records (136 bytes, type hash at +0x10).
const MODULE_RECORDS: u64 = 0x30;
const RECORD_SIZE: u64 = 136;
const RECORD_HASH: u64 = 0x10;
/// Upper bound of records scanned in one range (no bound in the notes).
const MAX_RECORDS: u32 = 1 << 16;
/// Heap context: strong-handle slot array and its stride.
const HEAP_SLOTS: u64 = 0x1610;
const HEAP_STRIDE: u64 = 0x161C;
const SLOT_ADDRESS_MASK: u64 = 0x00FF_FFFF_FFFF_FFFF;
/// Task: status byte, error flag, 16-byte entity reference.
const TASK_STATUS: u64 = 0x12;
const TASK_ERROR: u64 = 0x20;
const TASK_ENTITY: u64 = 0x28;
const TASK_BYTES: u64 = 0x40;
pub const STATUS_RUNNING: u8 = 3;
pub const STATUS_DONE: u8 = 5;
/// TLS slots tried for the script block.
const TLS_SLOTS: u64 = 128;
/// Frames a task may run before the probe gives up (it stays pinned:
/// releasing a running task corrupts the script heap).
pub const MAX_WAIT_FRAMES: u32 = 300;
/// Game time before the probe starts (the world settled).
pub const START_AFTER_MS: i32 = 20_000;

/// Task types the probe looks up (type hash of the task record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskType {
    Object,
    Vehicle,
    Ped,
}

impl TaskType {
    pub const ALL: [Self; 3] = [Self::Object, Self::Vehicle, Self::Ped];

    pub fn hash(self) -> u64 {
        match self {
            Self::Object => 0x5A67_CA80_1EB4_3EC7,
            Self::Vehicle => 0xB160_382E_3F59_FF92,
            Self::Ped => 0x50C4_00F3_3D4A_0D55,
        }
    }
}

/// How far the probe goes (`sixm-spawn.cfg`: `stage = read|object|ped`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// Only read: script block, program, type tokens, heap context.
    Read,
    /// Read, then create one object next to the player.
    Object,
    /// Read, then create one character next to the player.
    Ped,
}

/// Parses `sixm-spawn.cfg` (one `stage = …` line, `#` comments).
pub fn parse_stage(text: &str) -> Result<Stage, String> {
    if text.len() > 1024 {
        return Err("file too large".into());
    }
    let mut stage = None;
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let value = match line.split_once('=') {
            Some((key, v)) if key.trim() == "stage" => v.trim().trim_matches('"'),
            _ => return Err(format!("unknown line {line:?}")),
        };
        if stage.is_some() {
            return Err("repeated stage".into());
        }
        stage = Some(match value {
            "read" => Stage::Read,
            "object" => Stage::Object,
            "ped" => Stage::Ped,
            _ => return Err("stage is read, object or ped".into()),
        });
    }
    stage.ok_or_else(|| "missing stage".into())
}

/// Guarded reads of the game's memory (`false` = not readable).
pub trait Memory {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool;

    fn u64_at(&self, addr: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b).then(|| u64::from_le_bytes(b))
    }

    fn u32_at(&self, addr: u64) -> Option<u32> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b).then(|| u32::from_le_bytes(b))
    }

    fn u8_at(&self, addr: u64) -> Option<u8> {
        let mut b = [0u8; 1];
        self.read(addr, &mut b).then_some(b[0])
    }
}

/// Engine-internal calls (only after every pointer was checked).
pub trait Engine: Memory {
    /// Calls the script context's `fn(ctx) -> program`.
    fn program(&mut self, function: u64, ctx: u64) -> Option<u64>;
    /// Pins `object`; the handle is the low 32 bits of `holder[0]`.
    fn pin(&mut self, holder: &mut [u64; 4], object: u64) -> bool;
    fn unpin(&mut self, holder: &mut [u64; 4]);
    /// The thread's TLS array (`gs:[0x58]`).
    fn tls(&self) -> u64;
    /// Address range of the game image.
    fn image(&self) -> Range<u64>;
}

/// The calling program of this script thread, found through `slot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program {
    pub slot: u64,
    pub block: u64,
    pub program: u64,
    pub ranges: u32,
}

/// Finds the script block (first TLS slot that leads to a plausible
/// program); `known` is tried first.
pub fn find_program(engine: &mut impl Engine, known: Option<u64>) -> Option<Program> {
    let tls = engine.tls();
    let slots = known
        .into_iter()
        .chain((0..TLS_SLOTS).filter(|s| Some(*s) != known));
    for slot in slots {
        if let Some(p) = program_at(engine, tls, slot) {
            return Some(p);
        }
    }
    None
}

fn program_at(engine: &mut impl Engine, tls: u64, slot: u64) -> Option<Program> {
    let image = engine.image();
    let block = engine.u64_at(tls.checked_add(slot * 8)?)?;
    let ctx = engine.u64_at(block.checked_add(BLOCK_SCRIPT_CONTEXT)?)?;
    let vtable = engine.u64_at(ctx)?;
    if !image.contains(&vtable) {
        return None;
    }
    let function = engine.u64_at(vtable.checked_add(VTABLE_PROGRAM)?)?;
    if !image.contains(&function) {
        return None;
    }
    let program = engine.program(function, ctx)?;
    let ranges = engine.u32_at(program.checked_add(PROGRAM_RANGE_COUNT)?)?;
    let table = engine.u64_at(program.checked_add(PROGRAM_RANGES)?)?;
    let mut first = [0u8; RANGE_SIZE as usize];
    (ranges > 0 && engine.read(table, &mut first)).then_some(Program {
        slot,
        block,
        program,
        ranges,
    })
}

/// The calling program's token for a task type, if it has that type.
pub fn token_for(mem: &impl Memory, program: u64, hash: u64) -> Option<u32> {
    let count = mem.u32_at(program.checked_add(PROGRAM_RANGE_COUNT)?)?;
    let table = mem.u64_at(program.checked_add(PROGRAM_RANGES)?)?;
    for i in 0..count.min(MAX_RANGES) {
        let entry = table.checked_add(u64::from(i) * RANGE_SIZE)?;
        let (Some(module), Some(base), Some(end)) = (
            mem.u64_at(entry),
            mem.u32_at(entry + 16),
            mem.u32_at(entry + 20),
        ) else {
            continue;
        };
        let Some(records) = mem.u64_at(module.checked_add(MODULE_RECORDS)?) else {
            continue;
        };
        let n = end.saturating_sub(base).min(MAX_RECORDS);
        for k in 0..n {
            let at = records
                .checked_add(u64::from(k) * RECORD_SIZE)
                .and_then(|r| r.checked_add(RECORD_HASH));
            match at.and_then(|a| mem.u64_at(a)) {
                Some(h) if h == hash => return base.checked_add(k),
                Some(_) => {}
                None => break,
            }
        }
    }
    None
}

/// Strong-handle slots of the script heap: (slot array, stride).
pub fn heap_slots(mem: &impl Memory, block: u64) -> Option<(u64, u32)> {
    let heap = mem.u64_at(block.checked_add(BLOCK_HEAP_CONTEXT)?)?;
    let slots = mem.u64_at(heap.checked_add(HEAP_SLOTS)?)?;
    let stride = mem.u32_at(heap.checked_add(HEAP_STRIDE)?)?;
    (slots != 0 && stride != 0).then_some((slots, stride))
}

/// Current address of a pinned object (the collector moves objects).
pub fn resolve(mem: &impl Memory, (slots, stride): (u64, u32), handle: u32) -> Option<u64> {
    let index = u64::from((handle >> 4) & 0x00FF_FFFF);
    let slot = slots.checked_add(index.checked_mul(u64::from(stride))?)?;
    let object = mem.u64_at(slot)? & SLOT_ADDRESS_MASK;
    (object != 0).then_some(object)
}

/// What a task reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskState {
    pub status: u8,
    pub error: u64,
    pub entity: [u64; 2],
}

pub fn task_state(mem: &impl Memory, task: u64) -> Option<TaskState> {
    Some(TaskState {
        status: mem.u8_at(task.checked_add(TASK_STATUS)?)?,
        error: mem.u64_at(task.checked_add(TASK_ERROR)?)?,
        entity: [
            mem.u64_at(task.checked_add(TASK_ENTITY)?)?,
            mem.u64_at(task.checked_add(TASK_ENTITY + 8)?)?,
        ],
    })
}

/// Argument cells of the create native.
pub fn create_cells(
    stage: Stage,
    at: [f32; 3],
    heading: f32,
    token: u32,
) -> Option<(u64, Vec<u64>)> {
    let [v0, v1] = pack_vector(at);
    let token = u64::from(token);
    match stage {
        Stage::Read => None,
        Stage::Object => Some((
            VI_CREATE_OBJECT_ASYNC,
            vec![MODEL_GURNEY, v0, v1, 0, 1, 0, 0, 0, 0, 0, token],
        )),
        Stage::Ped => {
            #[allow(clippy::cast_sign_loss)] // the notes' constant, as u32
            let magic = u64::from((-15_793_149_i32) as u32);
            Some((
                VI_CREATE_PED_ASYNC,
                vec![
                    MODEL_PLAYER_STORY,
                    v0,
                    v1,
                    u64::from(heading.to_bits()),
                    1,
                    0,
                    1,
                    0,
                    0,
                    magic,
                    1,
                    0,
                    0,
                    token,
                ],
            ))
        }
    }
}

#[derive(Debug)]
enum Phase {
    Waiting,
    Running {
        holder: [u64; 4],
        heap: (u64, u32),
        frames: u32,
        last_status: Option<u8>,
    },
    Done,
}

/// The probe: one read pass and at most one create attempt per game run.
#[derive(Debug)]
pub struct SpawnProbe {
    stage: Stage,
    phase: Phase,
    slot: Option<u64>,
}

impl SpawnProbe {
    pub fn new(stage: Stage) -> Self {
        Self {
            stage,
            phase: Phase::Waiting,
            slot: None,
        }
    }

    pub fn done(&self) -> bool {
        matches!(self.phase, Phase::Done)
    }

    /// One tick on the script thread; returns lines for the log.
    pub fn step(
        &mut self,
        engine: &mut impl Engine,
        game: &mut impl Game,
        timer_ms: i32,
        player: [f32; 3],
        heading: f32,
    ) -> Vec<String> {
        let mut log = Vec::new();
        match &mut self.phase {
            Phase::Done => {}
            Phase::Waiting if timer_ms < START_AFTER_MS => {}
            Phase::Waiting => {
                self.phase = Phase::Done;
                self.start(engine, game, player, heading, &mut log);
            }
            Phase::Running {
                holder,
                heap,
                frames,
                last_status,
            } => {
                *frames += 1;
                let handle = holder[0] as u32;
                let state = resolve(engine, *heap, handle).and_then(|t| task_state(engine, t));
                let Some(state) = state else {
                    log.push(format!(
                        "spawn: task handle {handle:#x} unreadable at frame {frames}; left pinned"
                    ));
                    self.phase = Phase::Done;
                    return log;
                };
                if *last_status != Some(state.status) {
                    log.push(format!("spawn: frame {frames}: {state:x?}"));
                    *last_status = Some(state.status);
                }
                if state.status == STATUS_DONE {
                    let exists = game
                        .call(DOES_ENTITY_EXIST, &state.entity)
                        .is_some_and(|c| c[0] & 0xff != 0);
                    log.push(format!(
                        "spawn: done after {frames} frames, error {:#x}, entity {:#x}:{:#x} exists {exists}",
                        state.error, state.entity[0], state.entity[1]
                    ));
                    engine.unpin(holder);
                    log.push("spawn: pin released".into());
                    self.phase = Phase::Done;
                } else if state.error != 0 || state.status != STATUS_RUNNING {
                    log.push(format!(
                        "spawn: task refused or unknown status at frame {frames}; left pinned"
                    ));
                    self.phase = Phase::Done;
                } else if *frames >= MAX_WAIT_FRAMES {
                    log.push(format!(
                        "spawn: still running after {frames} frames; left pinned"
                    ));
                    self.phase = Phase::Done;
                }
            }
        }
        log
    }

    fn start(
        &mut self,
        engine: &mut impl Engine,
        game: &mut impl Game,
        player: [f32; 3],
        heading: f32,
        log: &mut Vec<String>,
    ) {
        let Some(p) = find_program(engine, self.slot) else {
            log.push("spawn: no script block in TLS slots 0..128".into());
            return;
        };
        self.slot = Some(p.slot);
        log.push(format!(
            "spawn: TLS slot {} (offset {:#x}), block {:#x}, program {:#x}, {} type ranges",
            p.slot,
            p.slot * 8,
            p.block,
            p.program,
            p.ranges
        ));
        for t in TaskType::ALL {
            log.push(format!(
                "spawn: token {t:?} = {:?}",
                token_for(engine, p.program, t.hash()).map(|v| format!("{v:#x}"))
            ));
        }
        let heap = heap_slots(engine, p.block);
        log.push(format!("spawn: heap slots {heap:x?}"));
        let task_type = match self.stage {
            Stage::Read => return,
            Stage::Object => TaskType::Object,
            Stage::Ped => TaskType::Ped,
        };
        let (Some(token), Some(heap)) = (token_for(engine, p.program, task_type.hash()), heap)
        else {
            log.push("spawn: no token or heap: nothing created".into());
            return;
        };
        let at = [player[0] + 2.0, player[1] + 2.0, player[2]];
        let Some((native, cells)) = create_cells(self.stage, at, heading, token) else {
            return;
        };
        let Some(ret) = game.call(native, &cells) else {
            log.push("spawn: create native not bound".into());
            return;
        };
        let task = ret[0];
        let mut probe = [0u8; TASK_BYTES as usize];
        if task == 0 || !engine.read(task, &mut probe) {
            log.push(format!("spawn: no readable task ({task:#x})"));
            return;
        }
        log.push(format!(
            "spawn: {task_type:?} task {task:#x} with token {token:#x}: {:x?}",
            task_state(engine, task)
        ));
        let mut holder = [0u64; 4];
        if !engine.pin(&mut holder, task) || holder[0] as u32 == 0 {
            log.push("spawn: pin failed".into());
            return;
        }
        log.push(format!("spawn: pinned, handle {:#x}", holder[0] as u32));
        self.phase = Phase::Running {
            holder,
            heap,
            frames: 0,
            last_status: None,
        };
    }
}
