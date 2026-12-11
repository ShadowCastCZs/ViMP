//! Showing other players in the game (safe, through [`Game`]): each remote
//! player gets a game character ("puppet") taken over from the nearby
//! world, kept by the game (mission entity), deaf to the world, invincible.
//! Spawning new characters needs engine internals (spike S1), so taking
//! over is the first step. Also corrects the own character when the server
//! keeps it elsewhere (a refused movement).
//!
//! Motion (Úloha 5, krok 2): a moving player's puppet walks, runs or
//! sprints after it by a game movement task (the game animates the legs),
//! re-issued at most twice a second or when the goal moves; a puppet more
//! than [`SNAP_M`] off is put in place; a standing one faces the server's
//! heading. [`Motion::Teleport`] is the S1 behaviour, for comparison.

use std::collections::HashMap;

use crate::natives::{
    CLEAR_PED_TASKS_IMMEDIATELY, DOES_ENTITY_EXIST, GET_CLOSEST_PED, GET_ENTITY_COORDS,
    IS_ENTITY_DEAD, IS_PED_IN_ANY_VEHICLE, SET_BLOCKING_OF_NON_TEMPORARY_EVENTS,
    SET_ENTITY_AS_MISSION_ENTITY, SET_ENTITY_COORDS_NO_OFFSET, SET_ENTITY_HEADING,
    SET_ENTITY_INVINCIBLE, SET_PED_AS_NO_LONGER_NEEDED, SET_PED_CAN_RAGDOLL,
    TASK_GO_STRAIGHT_TO_COORD, TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY,
    TASK_GO_TO_COORD_ANY_MEANS,
};
use crate::net::RemotePlayer;
use crate::probe::{Game, pack_vector, vector_xy_z};

/// Ticks between attempts to find a character for a player.
const ACQUIRE_EVERY: u32 = 30;
/// Search radius around the player (metres).
const SEARCH_RADIUS: f32 = 60.0;
/// A puppet further than this from its player is put in place. 🧪
pub const SNAP_M: f32 = 3.0;
/// Slower than this (m/s) counts as standing.
const STANDING_SPEED: f32 = 0.3;
/// Seconds of the player's velocity added to the task goal (the task should
/// not reach it before the next one).
const LOOKAHEAD_S: f32 = 0.4;
/// A task is re-issued after this long, or earlier when its goal moved
/// more than [`RETASK_M`].
const RETASK_MS: i32 = 500;
const RETASK_M: f32 = 0.75;
/// Behind the player by more than this: run, then sprint. 🧪
const CATCH_UP_RUN_M: f32 = 1.5;
const CATCH_UP_SPRINT_M: f32 = 2.5;
/// Move blend ratios of the series' movement tasks: walk, run, sprint.
const WALK: f32 = 1.0;
const RUN: f32 = 2.0;
const SPRINT: f32 = 3.0;
/// "Any final heading" in the series' movement tasks.
const ANY_HEADING: f32 = 40_000.0;
/// Errors kept per statistics window (memory bound).
const MAX_ERRORS: usize = 4096;

/// Own character further than this from the server's position...
const CORRECT_AFTER_M: f32 = 10.0;
/// ...for this many ticks is put back where the server keeps it.
const CORRECT_AFTER_TICKS: u32 = 30;

fn f32_cell(v: f32) -> u64 {
    u64::from(v.to_bits())
}

/// Which movement task drives a puppet. The argument shapes come from the
/// native table, their meaning is checked in game (Úloha 5, krok 2: the
/// first guess, `TASK_GO_STRAIGHT_TO_COORD` with timeout 0, never moved).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskKind {
    /// `TASK_GO_TO_COORD_ANY_MEANS(e, v, f speed, e, b, h, f)`: the goal as
    /// a packed vector (the layout verified for `SET_ENTITY_COORDS`).
    AnyMeans,
    /// `TASK_GO_STRAIGHT_TO_COORD`, timeout −1 in both int-like cells.
    StraightForever,
    /// `TASK_GO_STRAIGHT_TO_COORD`, timeout 20 s in both cells, slide 0.5.
    StraightTimed,
    /// `TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY(e, e, v, f, i, i)`:
    /// the goal as an offset from the own character.
    RelativeToOwn,
}

impl TaskKind {
    pub const ALL: [Self; 4] = [
        Self::AnyMeans,
        Self::StraightForever,
        Self::StraightTimed,
        Self::RelativeToOwn,
    ];
}

/// How puppets follow their players.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// Movement tasks (animated), placing only when far off.
    Task(TaskKind),
    /// Placed at the position every tick (no animation; spike S1).
    Teleport,
    /// In-game experiment: every [`PROBE_WINDOW_MS`] the next
    /// [`TaskKind`], to see which one makes characters walk.
    Probe,
}

impl Default for Motion {
    fn default() -> Self {
        Self::Task(TaskKind::AnyMeans)
    }
}

/// How long each task kind runs in [`Motion::Probe`].
pub const PROBE_WINDOW_MS: i32 = 4000;

#[derive(Debug, Clone, Copy)]
struct Puppet {
    ped: [u64; 2],
    /// Previous goal and game time (player velocity estimate).
    last: Option<([f32; 3], i32)>,
    velocity: [f32; 3],
    /// Goal and game time of the running movement task.
    task: Option<([f32; 3], i32)>,
    /// Where the character was last tick (walked distance).
    prev_actual: Option<[f32; 3]>,
}

/// Motion quality since the last [`Puppets::take_stats`].
#[derive(Debug, Default, Clone, PartialEq)]
pub struct MotionStats {
    /// Distance puppet → player position, one per puppet and tick.
    pub errors: Vec<f32>,
    pub snaps: u32,
    pub tasks: u32,
    /// Metres the puppets moved by themselves (not placed): proof that a
    /// task makes them walk.
    pub walked: f32,
    /// Task kind of the last tick (probe windows).
    pub kind: Option<TaskKind>,
    /// Last puppet seen: (its position, its player's position) for the log.
    pub last: Option<([f32; 3], [f32; 3])>,
}

impl MotionStats {
    /// (p50, p99, max) of the errors, if any.
    pub fn percentiles(&self) -> Option<(f32, f32, f32)> {
        let mut e = self.errors.clone();
        e.sort_unstable_by(f32::total_cmp);
        let at = |p: usize| e.get((e.len().saturating_sub(1)) * p / 100).copied();
        Some((at(50)?, at(99)?, *e.last()?))
    }
}

/// Puppets of the remote players.
#[derive(Debug, Default)]
pub struct Puppets {
    motion: Motion,
    by_player: HashMap<(u32, u32), Puppet>,
    waiting: HashMap<(u32, u32), u32>,
    tick: u32,
    far_ticks: u32,
    stats: MotionStats,
}

/// What one update did (for the log).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Update {
    pub acquired: u32,
    pub released: u32,
    pub lost: u32,
    pub shown: u32,
    pub corrected: bool,
}

impl Puppets {
    pub fn new(motion: Motion) -> Self {
        Self {
            motion,
            ..Self::default()
        }
    }

    pub fn motion(&self) -> Motion {
        self.motion
    }

    /// Motion statistics since the previous call.
    pub fn take_stats(&mut self) -> MotionStats {
        std::mem::take(&mut self.stats)
    }

    pub fn len(&self) -> usize {
        self.by_player.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_player.is_empty()
    }

    /// One game tick (`now_ms`: game timer): keep a puppet per remote
    /// player following its position.
    pub fn update(
        &mut self,
        game: &mut impl Game,
        player_ped: [u64; 2],
        player_pos: [f32; 3],
        remote: &[RemotePlayer],
        now_ms: i32,
    ) -> Update {
        self.tick = self.tick.wrapping_add(1);
        let mut out = Update::default();
        // Players gone from the view: give their characters back.
        let wanted: Vec<(u32, u32)> = remote.iter().map(|r| r.key).collect();
        let gone: Vec<_> = self
            .by_player
            .keys()
            .filter(|k| !wanted.contains(k))
            .copied()
            .collect();
        for key in gone {
            if let Some(p) = self.by_player.remove(&key) {
                release(game, p.ped);
                out.released += 1;
            }
        }
        self.waiting.retain(|k, _| wanted.contains(k));
        for r in remote {
            let puppet = match self.by_player.get(&r.key) {
                Some(p) if alive(game, p.ped) => *p,
                Some(_) => {
                    self.by_player.remove(&r.key);
                    out.lost += 1;
                    continue;
                }
                None => {
                    let due = self.waiting.entry(r.key).or_insert(0);
                    if *due > self.tick {
                        continue;
                    }
                    *due = self.tick.saturating_add(ACQUIRE_EVERY);
                    let taken: Vec<[u64; 2]> = self.by_player.values().map(|p| p.ped).collect();
                    match acquire(game, player_ped, player_pos, &taken, self.tick) {
                        Some(ped) => {
                            self.waiting.remove(&r.key);
                            out.acquired += 1;
                            Puppet {
                                ped,
                                last: None,
                                velocity: [0.0; 3],
                                task: None,
                                prev_actual: None,
                            }
                        }
                        None => continue,
                    }
                }
            };
            let moved = self.follow(game, puppet, r, now_ms, (player_ped, player_pos));
            self.by_player.insert(r.key, moved);
            out.shown += 1;
        }
        out
    }

    /// Puts the own character back where the server keeps it if they
    /// disagree for a while (the server refused a movement).
    pub fn correct_own(
        &mut self,
        game: &mut impl Game,
        player_ped: [u64; 2],
        player_pos: [f32; 3],
        server_pos: Option<[f32; 3]>,
    ) -> bool {
        let Some(server) = server_pos else {
            self.far_ticks = 0;
            return false;
        };
        let d: f32 = player_pos
            .iter()
            .zip(server)
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            .sqrt();
        if d <= CORRECT_AFTER_M {
            self.far_ticks = 0;
            return false;
        }
        self.far_ticks += 1;
        if self.far_ticks < CORRECT_AFTER_TICKS {
            return false;
        }
        self.far_ticks = 0;
        let [v0, v1] = pack_vector(server);
        game.call(
            SET_ENTITY_COORDS_NO_OFFSET,
            &[player_ped[0], player_ped[1], v0, v1, 0, 0, 0, 0],
        )
        .is_some()
    }

    /// Gives every puppet back (adapter shutting down or disconnected).
    pub fn release_all(&mut self, game: &mut impl Game) -> u32 {
        let mut n = 0;
        for (_, p) in self.by_player.drain() {
            release(game, p.ped);
            n += 1;
        }
        n
    }

    /// Moves one puppet towards its player; returns its new state.
    fn follow(
        &mut self,
        game: &mut impl Game,
        mut p: Puppet,
        r: &RemotePlayer,
        now_ms: i32,
        own: ([u64; 2], [f32; 3]),
    ) -> Puppet {
        let goal = r.position;
        // Player velocity from successive goals (game time).
        if let Some((prev, t)) = p.last
            && now_ms > t
        {
            #[allow(clippy::cast_precision_loss)] // small ms gaps
            let dt = (now_ms - t) as f32 / 1000.0;
            p.velocity = [0, 1, 2].map(|i| (at(goal, i) - at(prev, i)) / dt);
        }
        p.last = Some((goal, now_ms));
        let actual = position(game, p.ped);
        if let (Some(a), Some(b)) = (actual, p.prev_actual) {
            self.stats.walked += distance(a, b);
        }
        p.prev_actual = actual;
        let error = actual.map_or(f32::INFINITY, |a| distance(a, goal));
        if let Some(a) = actual {
            self.stats.last = Some((a, goal));
            if self.stats.errors.len() < MAX_ERRORS {
                self.stats.errors.push(error);
            }
        }
        let kind = match self.motion {
            Motion::Teleport => {
                place(game, p.ped, goal, r.heading);
                p.prev_actual = Some(goal);
                return p;
            }
            Motion::Task(kind) => kind,
            Motion::Probe => {
                let n = TaskKind::ALL.len() as i32;
                let i = (now_ms / PROBE_WINDOW_MS).rem_euclid(n);
                TaskKind::ALL
                    .get(usize::try_from(i).unwrap_or(0))
                    .copied()
                    .unwrap_or(TaskKind::AnyMeans)
            }
        };
        if self.stats.kind != Some(kind) {
            // New probe window: start the new task right away.
            p.task = None;
        }
        self.stats.kind = Some(kind);
        if error > SNAP_M {
            let _ = game.call(CLEAR_PED_TASKS_IMMEDIATELY, &[p.ped[0], p.ped[1], 0, 0]);
            place(game, p.ped, goal, r.heading);
            p.task = None;
            p.prev_actual = Some(goal);
            self.stats.snaps += 1;
            return p;
        }
        let speed = horizontal(p.velocity);
        if speed < STANDING_SPEED && error < 0.6 {
            if p.task.take().is_some() {
                let _ = game.call(CLEAR_PED_TASKS_IMMEDIATELY, &[p.ped[0], p.ped[1], 0, 0]);
            }
            let _ = game.call(
                SET_ENTITY_HEADING,
                &[p.ped[0], p.ped[1], f32_cell(r.heading)],
            );
            return p;
        }
        let ahead = [0, 1, 2].map(|i| at(goal, i) + at(p.velocity, i) * LOOKAHEAD_S);
        let due = p.task.is_none_or(|(target, t)| {
            distance(target, ahead) > RETASK_M || now_ms.wrapping_sub(t) > RETASK_MS
        });
        if due {
            // By the player's speed, faster while catching up (checked in
            // game: walking alone trails a 2 m/s player by ~2 m).
            let by_speed = if speed < 2.2 {
                WALK
            } else if speed < 5.0 {
                RUN
            } else {
                SPRINT
            };
            let catch_up = if error > CATCH_UP_SPRINT_M {
                SPRINT
            } else if error > CATCH_UP_RUN_M {
                RUN
            } else {
                WALK
            };
            let blend = by_speed.max(catch_up);
            if issue_task(game, kind, p.ped, ahead, blend, own).is_some() {
                p.task = Some((ahead, now_ms));
                self.stats.tasks += 1;
            }
        }
        p
    }
}

/// Int cell −1 (32-bit, as the script VM reads ints).
const MINUS_ONE: u64 = 0xFFFF_FFFF;

fn issue_task(
    game: &mut impl Game,
    kind: TaskKind,
    ped: [u64; 2],
    goal: [f32; 3],
    blend: f32,
    (own_ped, own_pos): ([u64; 2], [f32; 3]),
) -> Option<()> {
    let [a, b] = ped;
    let [x, y, z] = goal;
    let args: Vec<u64> = match kind {
        TaskKind::AnyMeans => {
            let [v0, v1] = pack_vector(goal);
            vec![a, b, v0, v1, f32_cell(blend), 0, 0, 0, 0, f32_cell(0.0)]
        }
        TaskKind::StraightForever => vec![
            a,
            b,
            f32_cell(x),
            f32_cell(y),
            f32_cell(z),
            f32_cell(blend),
            MINUS_ONE,
            MINUS_ONE,
            0,
            f32_cell(ANY_HEADING),
            f32_cell(0.0),
            0,
        ],
        TaskKind::StraightTimed => vec![
            a,
            b,
            f32_cell(x),
            f32_cell(y),
            f32_cell(z),
            f32_cell(blend),
            20_000,
            20_000,
            0,
            f32_cell(0.0),
            f32_cell(0.5),
            0,
        ],
        TaskKind::RelativeToOwn => {
            let offset = [x - own_pos[0], y - own_pos[1], z - own_pos[2]];
            let [v0, v1] = pack_vector(offset);
            vec![
                a,
                b,
                own_ped[0],
                own_ped[1],
                v0,
                v1,
                f32_cell(blend),
                MINUS_ONE,
                0,
            ]
        }
    };
    let id = match kind {
        TaskKind::AnyMeans => TASK_GO_TO_COORD_ANY_MEANS,
        TaskKind::StraightForever | TaskKind::StraightTimed => TASK_GO_STRAIGHT_TO_COORD,
        TaskKind::RelativeToOwn => TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY,
    };
    game.call(id, &args).map(|_| ())
}

fn at(v: [f32; 3], i: usize) -> f32 {
    v.get(i).copied().unwrap_or(0.0)
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3)
        .map(|i| (at(a, i) - at(b, i)).powi(2))
        .sum::<f32>()
        .sqrt()
}

fn horizontal(v: [f32; 3]) -> f32 {
    (at(v, 0).powi(2) + at(v, 1).powi(2)).sqrt()
}

/// A character's position (`GET_ENTITY_COORDS`).
fn position(game: &mut impl Game, ped: [u64; 2]) -> Option<[f32; 3]> {
    let c = game.call(GET_ENTITY_COORDS, &[ped[0], ped[1], 1])?;
    Some(vector_xy_z([c[0], c[1]]))
}

fn alive(game: &mut impl Game, ped: [u64; 2]) -> bool {
    let exists = game
        .call(DOES_ENTITY_EXIST, &ped)
        .is_some_and(|c| c[0] & 0xff != 0);
    let dead = game
        .call(IS_ENTITY_DEAD, &ped)
        .is_some_and(|c| c[0] & 0xff != 0);
    exists && !dead
}

/// Takes over the character closest to a point near the player (the point
/// moves round the player between attempts, to find different ones).
fn acquire(
    game: &mut impl Game,
    player_ped: [u64; 2],
    player_pos: [f32; 3],
    taken: &[[u64; 2]],
    tick: u32,
) -> Option<[u64; 2]> {
    #[allow(clippy::cast_precision_loss)] // small counter
    let angle = (tick / ACQUIRE_EVERY) as f32 * 2.4;
    let center = [
        player_pos[0] + 15.0 * angle.cos(),
        player_pos[1] + 15.0 * angle.sin(),
        player_pos[2],
    ];
    let [v0, v1] = pack_vector(center);
    let args = [v0, v1, f32_cell(SEARCH_RADIUS), 1, 1, 0, 0, 0, 0, 0];
    let (found, ped) = game.call_out(GET_CLOSEST_PED, &args, 5, [0, 0])?;
    if found[0] & 0xff == 0 || ped == [0, 0] || ped == player_ped || taken.contains(&ped) {
        return None;
    }
    if !alive(game, ped) {
        return None;
    }
    let (a, b) = (ped[0], ped[1]);
    // Drivers and passengers are never taken: moved out of their vehicle
    // they stay invisible but solid (checked in game: cars hit them).
    let in_vehicle = game
        .call(IS_PED_IN_ANY_VEHICLE, &[a, b, 1, 0, 0])
        .is_none_or(|c| c[0] & 0xff != 0);
    if in_vehicle {
        return None;
    }
    game.call(SET_ENTITY_AS_MISSION_ENTITY, &[a, b, 1, 1])?;
    game.call(CLEAR_PED_TASKS_IMMEDIATELY, &[a, b, 0, 0])?;
    game.call(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[a, b, 1])?;
    game.call(SET_ENTITY_INVINCIBLE, &[a, b, 1])?;
    game.call(SET_PED_CAN_RAGDOLL, &[a, b, 0])?;
    Some(ped)
}

fn place(game: &mut impl Game, ped: [u64; 2], position: [f32; 3], heading: f32) {
    let [v0, v1] = pack_vector(position);
    let _ = game.call(
        SET_ENTITY_COORDS_NO_OFFSET,
        &[ped[0], ped[1], v0, v1, 0, 0, 0, 0],
    );
    let _ = game.call(SET_ENTITY_HEADING, &[ped[0], ped[1], f32_cell(heading)]);
}

fn release(game: &mut impl Game, ped: [u64; 2]) {
    let _ = game.call(SET_ENTITY_INVINCIBLE, &[ped[0], ped[1], 0]);
    let _ = game.call(SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, &[ped[0], ped[1], 0]);
    let _ = game.call_out(SET_PED_AS_NO_LONGER_NEEDED, &[0], 0, ped);
}
