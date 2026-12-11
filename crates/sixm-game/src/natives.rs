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

// Puppets (other players shown on game characters) and own correction.
// Shapes from the same table; "corroborated" unless noted.

/// `GET_CLOSEST_PED(v, radius: f, b, b, out: a, b, b, b, b) -> b`; `a` is a
/// pointer to a 2-cell entity the native writes.
pub const GET_CLOSEST_PED: u64 = 0x5880_7E9B_3CC5_4789;
/// `SET_ENTITY_AS_MISSION_ENTITY(e, b, b)`: the game keeps the entity.
pub const SET_ENTITY_AS_MISSION_ENTITY: u64 = 0xF7D1_A791_23E6_3D77;
/// `SET_ENTITY_COORDS_NO_OFFSET(e, v, b, b, b, f)`.
pub const SET_ENTITY_COORDS_NO_OFFSET: u64 = 0x53E2_5C7A_DC65_CCAE;
/// `CLEAR_PED_TASKS_IMMEDIATELY(e, b, b)`.
pub const CLEAR_PED_TASKS_IMMEDIATELY: u64 = 0x834C_DF67_555C_B075;
/// `SET_BLOCKING_OF_NON_TEMPORARY_EVENTS(e, b)`: no reactions to the world.
pub const SET_BLOCKING_OF_NON_TEMPORARY_EVENTS: u64 = 0x9268_240B_6075_56B2;
/// `SET_ENTITY_INVINCIBLE(e, b)` ("verified-medium").
pub const SET_ENTITY_INVINCIBLE: u64 = 0x3BD9_0347_5A3C_78C9;
/// `SET_PED_CAN_RAGDOLL(e, b)`.
pub const SET_PED_CAN_RAGDOLL: u64 = 0xA95A_B1D5_4ED7_C88F;
/// `SET_PED_AS_NO_LONGER_NEEDED(a)`: pointer to the entity; gives it back.
pub const SET_PED_AS_NO_LONGER_NEEDED: u64 = 0xC9AB_631C_DA6A_22BD;
/// `IS_ENTITY_DEAD(e) -> b`.
pub const IS_ENTITY_DEAD: u64 = 0x18AF_B445_82A4_E077;
/// `IS_PED_IN_ANY_VEHICLE(e, b, b, b) -> b`.
pub const IS_PED_IN_ANY_VEHICLE: u64 = 0xE2DA_35F4_6685_4298;

/// `TASK_GO_STRAIGHT_TO_COORD(e, f x, f y, f z, f move_blend, a, i timeout,
/// a, f heading, f slide, i)`; argument meanings beyond the shape are
/// assumed from the PC game of the series and checked in game (Úloha 5,
/// krok 2).
pub const TASK_GO_STRAIGHT_TO_COORD: u64 = 0xB0E1_9074_2894_A84B;

/// `TASK_GO_TO_COORD_ANY_MEANS(e, v, f speed, e, b, h, f)`.
pub const TASK_GO_TO_COORD_ANY_MEANS: u64 = 0x8705_C177_A43B_B734;
/// `TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY(e, e, v, f, i, i)`.
pub const TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY: u64 = 0x1FBF_2ED1_9E1C_9F48;

/// Needed for multiplayer (puppets, own correction); without them the
/// adapter stays a probe.
pub const SYNC: [(&str, u64); 13] = [
    ("GET_CLOSEST_PED", GET_CLOSEST_PED),
    ("SET_ENTITY_AS_MISSION_ENTITY", SET_ENTITY_AS_MISSION_ENTITY),
    ("SET_ENTITY_COORDS_NO_OFFSET", SET_ENTITY_COORDS_NO_OFFSET),
    ("CLEAR_PED_TASKS_IMMEDIATELY", CLEAR_PED_TASKS_IMMEDIATELY),
    (
        "SET_BLOCKING_OF_NON_TEMPORARY_EVENTS",
        SET_BLOCKING_OF_NON_TEMPORARY_EVENTS,
    ),
    ("SET_ENTITY_INVINCIBLE", SET_ENTITY_INVINCIBLE),
    ("SET_PED_CAN_RAGDOLL", SET_PED_CAN_RAGDOLL),
    ("SET_PED_AS_NO_LONGER_NEEDED", SET_PED_AS_NO_LONGER_NEEDED),
    ("IS_ENTITY_DEAD", IS_ENTITY_DEAD),
    ("IS_PED_IN_ANY_VEHICLE", IS_PED_IN_ANY_VEHICLE),
    ("TASK_GO_STRAIGHT_TO_COORD", TASK_GO_STRAIGHT_TO_COORD),
    ("TASK_GO_TO_COORD_ANY_MEANS", TASK_GO_TO_COORD_ANY_MEANS),
    (
        "TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY",
        TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY,
    ),
];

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

/// Natives hooked for the adapter tick: the first one the game calls in a
/// frame runs the tick. `PLAYER_PED_ID` alone missed 10-35 % of the frames
/// while driving (checked in game, 2026-12-11); the others are what the
/// game's scripts ask about every frame too.
pub const TICK_SOURCES: [(&str, u64); 6] = [
    ("PLAYER_PED_ID", PLAYER_PED_ID),
    ("GET_GAME_TIMER", GET_GAME_TIMER),
    ("GET_FRAME_COUNT", GET_FRAME_COUNT),
    ("IS_PED_IN_ANY_VEHICLE", IS_PED_IN_ANY_VEHICLE),
    ("DOES_ENTITY_EXIST", DOES_ENTITY_EXIST),
    ("GET_ENTITY_COORDS", GET_ENTITY_COORDS),
];
