//! The only module with `unsafe` (ROADMAP › Rozhodnutí: unsafe v
//! sixm-game): entry point, reading the game image, calling native
//! handlers and the tick hook. Nothing here parses network data; it only
//! moves bytes between the game and the safe modules.
#![allow(unsafe_code)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::System::LibraryLoader::{DisableThreadLibraryCalls, GetModuleFileNameW};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
};
use windows_sys::Win32::System::ProcessStatus::{
    EnumProcessModules, GetModuleBaseNameW, GetModuleInformation, MODULEINFO,
};
use windows_sys::Win32::System::SystemServices::DLL_PROCESS_ATTACH;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};

use crate::config;
use crate::natives::{self, GET_FRAME_COUNT, GET_ID_OF_THIS_THREAD, TICK_SOURCES};
use crate::net::{self, LocalState, SharedState};
use crate::pe::{self, HEADER_BYTES, Headers};
use crate::probe::{self, Cells, Game, Probe, WriteTest};
use crate::puppets::{Motion, Puppets};
use crate::scan::{is_function_start, scan_natives};
use crate::spawn::{self, Engine, Memory, SpawnProbe};

/// Context the game passes to every native handler: argument cells, result
/// cells and their counts (8-byte cells).
#[repr(C)]
#[derive(Debug)]
struct NativeContext {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

type Handler = unsafe extern "C" fn(*mut NativeContext);

const MAX_ARGS: usize = 32;
const MAX_RET: usize = 16;
/// The game image is large; smaller modules are never it.
const MIN_IMAGE: usize = 64 << 20;
const IMAGE_PREFIXES: [&str; 3] = ["larp-image-", "victory-image-", "darner-image-"];
const GAME_PDB: &str = "game_scarlett_master.pdb";
/// When the one-shot write test runs (after the game settled).
const WRITE_TEST_AFTER: Duration = Duration::from_secs(15);

static OUR_MODULE: AtomicUsize = AtomicUsize::new(0);
static LOG: Mutex<Option<File>> = Mutex::new(None);
/// Native id → handler address.
static HANDLERS: OnceLock<HashMap<u64, usize>> = OnceLock::new();
/// Number of hooked tick sources ([`TICK_SOURCES`]).
const SOURCES: usize = TICK_SOURCES.len();
/// The original handler of each tick source (detour trampoline).
static ORIGINALS: [AtomicUsize; SOURCES] = [const { AtomicUsize::new(0) }; SOURCES];
/// Calls of each tick source since the last report (hook overhead).
static CALLS: [AtomicU32; SOURCES] = [const { AtomicU32::new(0) }; SOURCES];
/// Frame of the last tick: skips the lock on the other calls of a frame.
static LAST_FRAME: AtomicI32 = AtomicI32::new(i32::MIN);
static IN_TICK: AtomicBool = AtomicBool::new(false);

struct TickState {
    /// Own-character research probe (`sixm-spawn.cfg`), if enabled.
    spawn: Option<SpawnProbe>,
    /// Game image: base address and size.
    image: (usize, usize),
    started: Instant,
    /// Ticks per OS thread (which script threads deliver the tick).
    threads: HashMap<u32, u32>,
    /// Ticks per tick source since the last report.
    by_source: [u32; SOURCES],
    last_frame: Option<i32>,
    probe: Probe,
    write_test: WriteTest,
    /// Multiplayer: network thread state (if configured) and puppets.
    net: Option<SharedState>,
    sync_natives: bool,
    puppets: Puppets,
    /// Previous position and game time, for the reported velocity.
    last_pos: Option<([f32; 3], i32)>,
    corrections: u32,
    /// Set when the once-a-second probe line was logged.
    report_due: bool,
}

static STATE: Mutex<Option<TickState>> = Mutex::new(None);

fn log(line: &str) {
    let mut guard = LOG.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(file) = guard.as_mut() {
        let _ = writeln!(file, "{line}");
        let _ = file.flush();
    }
}

/// Path of this DLL, to put the log next to it.
fn our_path() -> Option<PathBuf> {
    let module = OUR_MODULE.load(Ordering::Relaxed) as HMODULE;
    let mut buf = [0u16; 1024];
    // SAFETY: `buf` is a valid writable buffer of the given length; the
    // module handle came from DllMain and stays valid while we are loaded.
    let len = unsafe { GetModuleFileNameW(module, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    let path = String::from_utf16_lossy(buf.get(..len)?);
    Some(PathBuf::from(path))
}

/// DLL entry point: only starts the setup thread (no work under the loader
/// lock).
#[unsafe(no_mangle)]
extern "system" fn DllMain(module: HMODULE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        OUR_MODULE.store(module as usize, Ordering::Relaxed);
        // SAFETY: valid module handle passed by the loader.
        unsafe { DisableThreadLibraryCalls(module) };
        let _ = std::thread::Builder::new()
            .name("sixm-game-setup".into())
            .spawn(|| {
                let _ = catch_unwind(setup);
            });
    }
    1
}

fn setup() {
    if let Some(dir) = our_path().and_then(|p| p.parent().map(PathBuf::from)) {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("sixm-game.log"));
        *LOG.lock().unwrap_or_else(PoisonError::into_inner) = file.ok();
    }
    log(&format!(
        "sixm-game {} starting (tick per frame; probe write test at 15 s without network)",
        env!("CARGO_PKG_VERSION")
    ));
    let deadline = Instant::now() + Duration::from_secs(600);
    let image = loop {
        if let Some(found) = find_image() {
            break found;
        }
        if Instant::now() > deadline {
            log("game image not found within 10 min; giving up");
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let (name, base, size) = image;
    let Some(headers) = read_headers(base) else {
        log(&format!("{name}: unreadable PE headers"));
        return;
    };
    log(&format!(
        "game image {name} at {base:#x}, {} MB, build {} (ids from {})",
        size >> 20,
        headers.time_date_stamp,
        natives::KNOWN_BUILD
    ));
    let (Some(text), Some(_)) = (headers.section(".text"), headers.section(".pdata")) else {
        log("no .text or .pdata section");
        return;
    };
    let text_bytes = section_bytes(base, text.virtual_address, text.virtual_size);
    let pdata = section_bytes(base, headers.exception.rva, headers.exception.size);
    let scan = scan_natives(text_bytes, text.virtual_address, pdata);
    log(&format!(
        "natives: {} bound, {} matched, {} ambiguous",
        scan.natives.len(),
        scan.matched,
        scan.ambiguous
    ));
    let mut missing = Vec::new();
    for (name, id) in natives::PROBE {
        if !scan.natives.contains_key(&id) {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        log(&format!("missing natives {missing:?}; probe not started"));
        return;
    }
    let handlers: HashMap<u64, usize> = scan
        .natives
        .iter()
        .map(|(id, rva)| (*id, base + *rva as usize))
        .collect();
    if !handlers.contains_key(&GET_FRAME_COUNT) {
        log("GET_FRAME_COUNT not found: no tick");
        return;
    }
    let sync_missing: Vec<&str> = natives::SYNC
        .iter()
        .filter(|(_, id)| !handlers.contains_key(id))
        .map(|(name, _)| *name)
        .collect();
    if !sync_missing.is_empty() {
        log(&format!(
            "missing natives {sync_missing:?}; other players will not be shown"
        ));
    }
    let _ = HANDLERS.set(handlers);
    let (net, motion) = match start_network() {
        Some((net, motion)) => (Some(net), motion),
        None => (None, Motion::default()),
    };
    let spawn = spawn_probe(headers.time_date_stamp, pdata);
    *STATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(TickState {
        spawn,
        image: (base, size),
        started: Instant::now(),
        threads: HashMap::new(),
        by_source: [0; SOURCES],
        last_frame: None,
        probe: Probe::default(),
        write_test: WriteTest::default(),
        net,
        sync_natives: sync_missing.is_empty(),
        puppets: Puppets::new(motion),
        last_pos: None,
        corrections: 0,
        report_due: false,
    });
    let hooks: [unsafe extern "C" fn(*mut NativeContext); SOURCES] = [
        hook::<0>, hook::<1>, hook::<2>, hook::<3>, hook::<4>, hook::<5>,
    ];
    let mut installed = Vec::new();
    for ((i, (name, id)), hook_fn) in TICK_SOURCES.iter().enumerate().zip(hooks) {
        let Some(target) = HANDLERS.get().and_then(|h| h.get(id)).copied() else {
            log(&format!("tick source {name} not found"));
            continue;
        };
        if install_hook(target, hook_fn, i) {
            installed.push(*name);
        }
    }
    log(&format!("tick hooks installed on {installed:?}"));
}

/// Detours the handler at `target` to `hook_fn` (tick source `i`).
fn install_hook(target: usize, hook_fn: Handler, i: usize) -> bool {
    let Some(original) = ORIGINALS.get(i) else {
        return false;
    };
    // SAFETY: `target` is the start of a function found by the scan (a
    // `.pdata` entry inside `.text`), `hook_fn` has the same signature. The
    // detour is never dropped (forgotten), so the trampoline stays valid.
    match unsafe { retour::RawDetour::new(target as *const (), hook_fn as *const ()) } {
        Ok(detour) => {
            original.store(detour.trampoline() as *const () as usize, Ordering::Release);
            // SAFETY: as above; enabling patches the handler's first bytes.
            match unsafe { detour.enable() } {
                Ok(()) => {
                    std::mem::forget(detour);
                    true
                }
                Err(err) => {
                    log(&format!("enabling tick hook {i} failed: {err}"));
                    false
                }
            }
        }
        Err(err) => {
            log(&format!("creating tick hook {i} failed: {err}"));
            false
        }
    }
}

/// (name, base, size) of the largest module that is the game image.
fn find_image() -> Option<(String, usize, usize)> {
    let mut modules = vec![std::ptr::null_mut::<c_void>(); 1024];
    let mut needed = 0u32;
    // SAFETY: valid buffer and its byte length; pseudo-handle of this process.
    let ok = unsafe {
        EnumProcessModules(
            GetCurrentProcess(),
            modules.as_mut_ptr(),
            (modules.len() * size_of::<HMODULE>()) as u32,
            &mut needed,
        )
    };
    if ok == 0 {
        return None;
    }
    let count = (needed as usize / size_of::<HMODULE>()).min(modules.len());
    let mut best: Option<(String, usize, usize)> = None;
    for module in modules.into_iter().take(count) {
        let mut info = MODULEINFO {
            lpBaseOfDll: std::ptr::null_mut(),
            SizeOfImage: 0,
            EntryPoint: std::ptr::null_mut(),
        };
        // SAFETY: module handle from EnumProcessModules, valid out pointer.
        let ok = unsafe {
            GetModuleInformation(
                GetCurrentProcess(),
                module,
                &mut info,
                size_of::<MODULEINFO>() as u32,
            )
        };
        if ok == 0 || (info.SizeOfImage as usize) < MIN_IMAGE {
            continue;
        }
        let mut buf = [0u16; 260];
        // SAFETY: valid buffer and length.
        let len = unsafe {
            GetModuleBaseNameW(
                GetCurrentProcess(),
                module,
                buf.as_mut_ptr(),
                buf.len() as u32,
            )
        } as usize;
        let name = String::from_utf16_lossy(buf.get(..len).unwrap_or(&[]));
        let lower = name.to_ascii_lowercase();
        let base = info.lpBaseOfDll as usize;
        let is_game = IMAGE_PREFIXES.iter().any(|p| lower.starts_with(p))
            || read_headers(base).is_some_and(|h| names_game_pdb(base, &h));
        let size = info.SizeOfImage as usize;
        if is_game && best.as_ref().is_none_or(|b| size > b.2) {
            best = Some((name, base, size));
        }
    }
    best
}

fn names_game_pdb(base: usize, h: &Headers) -> bool {
    if h.debug.size == 0 || h.debug.size > 28 * 16 {
        return false;
    }
    let dir = section_bytes(base, h.debug.rva, h.debug.size);
    pe::codeview_pdb(dir, |rva, len| {
        Some(section_bytes(base, rva, len as u32).to_vec())
    })
    .is_some_and(|p| p.to_ascii_lowercase().ends_with(GAME_PDB))
}

fn read_headers(base: usize) -> Option<Headers> {
    pe::parse_headers(section_bytes(base, 0, HEADER_BYTES as u32))
}

/// Bytes of a loaded module at `rva`.
fn section_bytes(base: usize, rva: u32, len: u32) -> &'static [u8] {
    // SAFETY: only called for a module that stays loaded for the life of
    // the process (the game image), with ranges from its own headers
    // (headers page, sections, data directories), which the loader maps
    // readable.
    unsafe { std::slice::from_raw_parts((base + rva as usize) as *const u8, len as usize) }
}

/// Calls a bound native handler with `args`.
fn call_native(id: u64, args: &[u64]) -> Option<Cells> {
    let addr = *HANDLERS.get()?.get(&id)?;
    call_handler(addr, args)
}

fn call_handler(addr: usize, args: &[u64]) -> Option<Cells> {
    let mut arg_cells = [0u64; MAX_ARGS];
    arg_cells.get_mut(..args.len())?.copy_from_slice(args);
    let mut ret = [0u64; MAX_RET];
    let mut ctx = NativeContext {
        args: arg_cells.as_mut_ptr(),
        ret: ret.as_mut_ptr(),
        argc: i32::try_from(args.len()).ok()?,
        retc: 4,
    };
    // SAFETY: `addr` is a native handler found by the scan (or the
    // trampoline of one); the context points at buffers large enough for
    // any native (32 arguments, 16 results) that live across the call. Only
    // called on the elected game script thread.
    unsafe {
        let handler: Handler = std::mem::transmute::<usize, Handler>(addr);
        handler(&mut ctx);
    }
    let [a, b, c, d, ..] = ret;
    Some([a, b, c, d])
}

/// Multiplayer if `sixm-game.cfg` is next to the DLL and `SIXM_DEV_TOKEN`
/// is set (dev builds of the server only); otherwise probe only.
fn start_network() -> Option<(SharedState, Motion)> {
    let dir = our_path()?.parent()?.to_path_buf();
    let path = dir.join("sixm-game.cfg");
    let Ok(text) = std::fs::read_to_string(&path) else {
        log("no sixm-game.cfg: probe only, no network");
        return None;
    };
    let cfg = match config::parse(&text, &dir) {
        Ok(cfg) => cfg,
        Err(err) => {
            log(&format!("sixm-game.cfg: {err}"));
            return None;
        }
    };
    let Ok(token) = std::env::var("SIXM_DEV_TOKEN") else {
        log("SIXM_DEV_TOKEN not set: no network");
        return None;
    };
    log(&format!(
        "network: server {}, puppets {:?}",
        cfg.server, cfg.motion
    ));
    let motion = cfg.motion;
    Some((
        net::start(cfg, token, |line| log(&format!("net: {line}"))),
        motion,
    ))
}

/// Own-character probe if `sixm-spawn.cfg` names a stage and the build
/// and engine addresses check out.
fn spawn_probe(build: u32, pdata: &[u8]) -> Option<SpawnProbe> {
    let path = our_path()?.parent()?.join("sixm-spawn.cfg");
    let text = std::fs::read_to_string(path).ok()?;
    let stage = match spawn::parse_stage(&text) {
        Ok(stage) => stage,
        Err(err) => {
            log(&format!("sixm-spawn.cfg: {err}"));
            return None;
        }
    };
    if build != spawn::SPAWN_BUILD {
        log(&format!("spawn probe: build {build} unknown; off"));
        return None;
    }
    let pin = is_function_start(pdata, spawn::PIN_RVA);
    let unpin = is_function_start(pdata, spawn::UNPIN_RVA);
    log(&format!(
        "spawn probe {stage:?}: pin helper is a function {pin}, release helper {unpin}"
    ));
    (pin && unpin).then(|| SpawnProbe::new(stage))
}

/// Guarded access to the game's memory and engine helpers.
struct GameEngine {
    base: u64,
    size: u64,
}

impl Memory for GameEngine {
    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let Some(end) = addr.checked_add(buf.len() as u64) else {
            return false;
        };
        if addr < 0x10000 {
            return false;
        }
        let mut info = MEMORY_BASIC_INFORMATION {
            BaseAddress: std::ptr::null_mut(),
            AllocationBase: std::ptr::null_mut(),
            AllocationProtect: 0,
            PartitionId: 0,
            RegionSize: 0,
            State: 0,
            Protect: 0,
            Type: 0,
        };
        // SAFETY: VirtualQuery only fills `info`; any address is allowed.
        let n = unsafe {
            VirtualQuery(
                addr as *const c_void,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let region_end = (info.BaseAddress as u64).saturating_add(info.RegionSize as u64);
        let readable = n != 0
            && info.State == MEM_COMMIT
            && info.Protect & (PAGE_GUARD | PAGE_NOACCESS) == 0
            && info.Protect & 0xEE != 0
            && end <= region_end;
        if !readable {
            return false;
        }
        // SAFETY: the whole range lies in one committed, readable region.
        unsafe {
            std::ptr::copy_nonoverlapping(addr as *const u8, buf.as_mut_ptr(), buf.len());
        }
        true
    }
}

impl Engine for GameEngine {
    fn program(&mut self, function: u64, ctx: u64) -> Option<u64> {
        // SAFETY: `function` is the script context's vtable entry, both
        // checked to lie in the game image; it takes the context and
        // returns the program pointer (ViceHook notes). Script thread only.
        let f =
            unsafe { std::mem::transmute::<usize, extern "C" fn(u64) -> u64>(function as usize) };
        let program = f(ctx);
        (program != 0).then_some(program)
    }

    fn pin(&mut self, holder: &mut [u64; 4], object: u64) -> bool {
        let addr = self.base + u64::from(spawn::PIN_RVA);
        // SAFETY: a `.pdata` function entry of the known build (checked at
        // start); `fn(holder, object)`; `object` is a readable task.
        let f =
            unsafe { std::mem::transmute::<usize, extern "C" fn(*mut u64, u64)>(addr as usize) };
        f(holder.as_mut_ptr(), object);
        true
    }

    fn unpin(&mut self, holder: &mut [u64; 4]) {
        let addr = self.base + u64::from(spawn::UNPIN_RVA);
        // SAFETY: as `pin`; called only after the task finished (status 5).
        let f =
            unsafe { std::mem::transmute::<usize, extern "C" fn(*mut u64, u64)>(addr as usize) };
        f(holder.as_mut_ptr(), 0);
    }

    fn tls(&self) -> u64 {
        let tls: u64;
        // SAFETY: reads the TEB's ThreadLocalStoragePointer (gs:[0x58]).
        unsafe {
            std::arch::asm!("mov {}, gs:[0x58]", out(reg) tls, options(nostack, readonly, preserves_flags));
        }
        tls
    }

    fn image(&self) -> std::ops::Range<u64> {
        self.base..self.base.saturating_add(self.size)
    }
}

struct GameThread;

impl Game for GameThread {
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells> {
        call_native(id, args)
    }

    fn player_ped(&mut self) -> Option<[u64; 2]> {
        // Hooked: inside the tick the hook goes straight to the original.
        let [a, b, ..] = call_native(natives::PLAYER_PED_ID, &[])?;
        Some([a, b])
    }

    fn call_out(
        &mut self,
        id: u64,
        args: &[u64],
        out_at: usize,
        inout: [u64; 2],
    ) -> Option<(Cells, [u64; 2])> {
        let addr = *HANDLERS.get()?.get(&id)?;
        let mut entity = inout;
        let mut cells = [0u64; MAX_ARGS];
        cells.get_mut(..args.len())?.copy_from_slice(args);
        // The native gets the address of `entity` (16 bytes, live for the
        // whole call) in place of that argument.
        *cells.get_mut(out_at)? = entity.as_mut_ptr() as u64;
        let ret = call_handler(addr, cells.get(..args.len())?)?;
        Some((ret, entity))
    }
}

/// Replaces the handler of tick source `N`: runs the adapter tick (once per
/// frame, on the first script thread that calls any source), then the
/// original.
unsafe extern "C" fn hook<const N: usize>(ctx: *mut NativeContext) {
    if let Some(calls) = CALLS.get(N) {
        calls.fetch_add(1, Ordering::Relaxed);
    }
    // SAFETY: the game passes a valid context pointer to every handler.
    let real_call = !ctx.is_null() && unsafe { (*ctx).argc } >= 0;
    if real_call && !IN_TICK.swap(true, Ordering::Acquire) {
        let _ = catch_unwind(AssertUnwindSafe(|| on_hook(N)));
        IN_TICK.store(false, Ordering::Release);
    }
    let original = ORIGINALS.get(N).map_or(0, |o| o.load(Ordering::Acquire));
    if original != 0 {
        // SAFETY: the trampoline runs the original handler with the game's
        // own context.
        unsafe { std::mem::transmute::<usize, Handler>(original)(ctx) };
    }
}

fn on_hook(source: usize) {
    let Some(frame) = call_native(GET_FRAME_COUNT, &[]).map(|c| c[0] as i32) else {
        return;
    };
    if LAST_FRAME.load(Ordering::Relaxed) == frame {
        return;
    }
    // SAFETY: plain Win32 call without arguments.
    let thread = unsafe { GetCurrentThreadId() };
    let mut guard = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let Some(state) = guard.as_mut() else {
        return;
    };
    // Tick once per frame, on whichever script thread asks first (one
    // fixed thread missed about half of the frames in the first probe).
    if state.last_frame == Some(frame) {
        return;
    }
    state.last_frame = Some(frame);
    LAST_FRAME.store(frame, Ordering::Relaxed);
    *state.threads.entry(thread).or_default() += 1;
    if let Some(n) = state.by_source.get_mut(source) {
        *n += 1;
    }
    let start = Instant::now();
    let sample = probe::sample(&mut GameThread);
    let work = start.elapsed();
    let now = state.started.elapsed();
    if let Some(line) = state.probe.record(now, sample, work) {
        let mut by_thread: Vec<_> = state.threads.drain().collect();
        by_thread.sort_unstable_by_key(|t| std::cmp::Reverse(t.1));
        let script = call_native(GET_ID_OF_THIS_THREAD, &[]).map(|c| c[0] as i32);
        let sources: Vec<(&str, u32, u32)> = TICK_SOURCES
            .iter()
            .zip(std::mem::take(&mut state.by_source))
            .zip(&CALLS)
            .map(|(((name, _), ticks), calls)| (*name, ticks, calls.swap(0, Ordering::Relaxed)))
            .collect();
        log(&format!(
            "{line}; ticks by os thread {by_thread:?}, script thread now {script:?}; ticks/calls by source {sources:?}"
        ));
        state.report_due = true;
    }
    let Some(sample) = sample else {
        return;
    };
    if let Some(probe) = state.spawn.as_mut() {
        let mut engine = GameEngine {
            base: state.image.0 as u64,
            size: state.image.1 as u64,
        };
        let position = probe::vector_xy_z(sample.coords_raw);
        for line in probe.step(
            &mut engine,
            &mut GameThread,
            sample.timer_ms,
            position,
            sample.heading,
        ) {
            log(&line);
        }
        if probe.done() {
            state.spawn = None;
        }
    }
    match state.net.clone() {
        Some(net) => sync_tick(state, &net, sample),
        None => {
            if now >= WRITE_TEST_AFTER {
                for line in state.write_test.step(&mut GameThread, sample) {
                    log(&line);
                }
            }
        }
    }
}

/// Multiplayer part of the tick: publish the own state, show the others,
/// follow the server's corrections.
fn sync_tick(state: &mut TickState, net: &SharedState, sample: probe::Sample) {
    let game = &mut GameThread;
    let position = probe::vector_xy_z(sample.coords_raw);
    let velocity = match state.last_pos {
        Some((prev, t)) if sample.timer_ms > t => {
            #[allow(clippy::cast_precision_loss)] // small ms gaps
            let dt = (sample.timer_ms - t) as f32 / 1000.0;
            let [x0, y0, z0] = prev;
            let [x1, y1, z1] = position;
            [(x1 - x0) / dt, (y1 - y0) / dt, (z1 - z0) / dt]
        }
        _ => [0.0; 3],
    };
    state.last_pos = Some((position, sample.timer_ms));
    let in_vehicle = game
        .call(
            natives::IS_PED_IN_ANY_VEHICLE,
            &[sample.ped[0], sample.ped[1], 0, 0, 0],
        )
        .is_some_and(|c| c[0] & 0xff != 0);
    let (remote, own_server, status, sent, snapshots) = {
        let mut s = net::lock(net);
        s.local = Some(LocalState {
            position,
            velocity,
            heading: sample.heading,
            in_vehicle,
        });
        (
            s.remote.clone(),
            s.own_server,
            s.status.clone(),
            s.sent,
            s.snapshots,
        )
    };
    if !state.sync_natives {
        return;
    }
    let update = state
        .puppets
        .update(game, sample.ped, position, &remote, sample.timer_ms);
    if update.acquired + update.released + update.lost > 0 {
        log(&format!("puppets: {update:?}, now {}", state.puppets.len()));
    }
    if state
        .puppets
        .correct_own(game, sample.ped, position, own_server)
    {
        state.corrections += 1;
        log(&format!(
            "own character put back to the server position {own_server:.2?}"
        ));
    }
    if std::mem::take(&mut state.report_due) {
        let stats = state.puppets.take_stats();
        if let Some((p50, p99, max)) = stats.percentiles() {
            log(&format!(
                "puppet motion {:?} {:?}: walked {:.2} m, error p50 {p50:.2} m, p99 {p99:.2} m, max {max:.2} m over {} samples; tasks {}, snaps {}; last puppet/goal {:.1?}",
                state.puppets.motion(),
                stats.kind,
                stats.walked,
                stats.errors.len(),
                stats.tasks,
                stats.snaps,
                stats.last
            ));
        }
        log(&format!(
            "net {status:?}: sent {sent}, snapshots {snapshots}, others {}, puppets {}, corrections {}",
            remote.len(),
            state.puppets.len(),
            state.corrections
        ));
    }
}
