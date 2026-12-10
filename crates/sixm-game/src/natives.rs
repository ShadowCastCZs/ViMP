//! Native ids of the Xbox Series build 1.0.2.1 (PE timestamp 1794606036).
//!
//! Ids and argument shapes from the ViceHook native table
//! (github.com/0x000NULL/vicehook, `data/`, CC BY 4.0, Ethan Aldrich);
//! see `NOTICE.md`. Only ids read verbatim from that table are listed; a
//! native is used only after `nativeExists`-style binding succeeded.
//!
//! Argument cells are 8 bytes; an entity is 2 cells, a vector 2 cells.

/// Build these ids were taken from.
pub const KNOWN_BUILD: u32 = 1_794_606_036;

/// `PLAYER_PED_ID() -> e`. Called by the game's scripts every frame; its
/// handler is where the adapter ticks.
pub const PLAYER_PED_ID: u64 = 0x6471_F11F_F69D_8A77;
/// `GET_FRAME_COUNT() -> i`.
pub const GET_FRAME_COUNT: u64 = 0x030E_FF3E_8820_56A7;
/// `GET_GAME_TIMER() -> i` (milliseconds).
pub const GET_GAME_TIMER: u64 = 0x582C_0998_B098_1713;
/// `GET_ID_OF_THIS_THREAD() -> i` (script thread id).
pub const GET_ID_OF_THIS_THREAD: u64 = 0x9410_969F_AAAD_A3CB;
/// `DOES_ENTITY_EXIST(e) -> b`.
pub const DOES_ENTITY_EXIST: u64 = 0xD1F0_E988_2BD4_2914;
/// `GET_ENTITY_COORDS(e, alive: b) -> v`.
pub const GET_ENTITY_COORDS: u64 = 0x6C66_0BB2_5792_A0F9;
/// `GET_ENTITY_HEADING(e) -> f`.
pub const GET_ENTITY_HEADING: u64 = 0x91D0_AAF8_3DCF_226A;
/// `GET_ENTITY_HEALTH(e) -> i`.
pub const GET_ENTITY_HEALTH: u64 = 0x158C_3F08_7DC9_7878;

/// `SET_ENTITY_COORDS(e, v, b, b, b, b, f)` ("verified-medium" in the
/// table).
pub const SET_ENTITY_COORDS: u64 = 0xF9F5_FD94_F97B_C258;
/// `SET_ENTITY_HEADING(e, f)` (radians, like `GET_ENTITY_HEADING`).
pub const SET_ENTITY_HEADING: u64 = 0xBA3B_9AE4_30D4_63F9;
/// `SET_ENTITY_HEALTH(e, i, e, b, b)` ("verified-medium").
pub const SET_ENTITY_HEALTH: u64 = 0x7420_54EA_53D8_9812;

/// Everything the probe binds; all must be found for it to run.
pub const PROBE: [(&str, u64); 11] = [
    ("PLAYER_PED_ID", PLAYER_PED_ID),
    ("GET_FRAME_COUNT", GET_FRAME_COUNT),
    ("GET_GAME_TIMER", GET_GAME_TIMER),
    ("GET_ID_OF_THIS_THREAD", GET_ID_OF_THIS_THREAD),
    ("DOES_ENTITY_EXIST", DOES_ENTITY_EXIST),
    ("GET_ENTITY_COORDS", GET_ENTITY_COORDS),
    ("GET_ENTITY_HEADING", GET_ENTITY_HEADING),
    ("GET_ENTITY_HEALTH", GET_ENTITY_HEALTH),
    ("SET_ENTITY_COORDS", SET_ENTITY_COORDS),
    ("SET_ENTITY_HEADING", SET_ENTITY_HEADING),
    ("SET_ENTITY_HEALTH", SET_ENTITY_HEALTH),
];
