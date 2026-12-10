//! Showing other players in the game (safe, through [`Game`]): each remote
//! player gets a game character ("puppet") taken over from the nearby
//! world, kept by the game (mission entity), deaf to the world, invincible,
//! and moved to the interpolated position every tick. Spawning new
//! characters needs engine internals (spike S1), so taking over is the
//! first step. Also corrects the own character when the server keeps it
//! elsewhere (a refused movement).

use std::collections::HashMap;

use crate::natives::{
    CLEAR_PED_TASKS_IMMEDIATELY, DOES_ENTITY_EXIST, GET_CLOSEST_PED, IS_ENTITY_DEAD,
    SET_BLOCKING_OF_NON_TEMPORARY_EVENTS, SET_ENTITY_AS_MISSION_ENTITY,
    SET_ENTITY_COORDS_NO_OFFSET, SET_ENTITY_HEADING, SET_ENTITY_INVINCIBLE,
    SET_PED_AS_NO_LONGER_NEEDED, SET_PED_CAN_RAGDOLL,
};
use crate::net::RemotePlayer;
use crate::probe::{Game, pack_vector};

/// Ticks between attempts to find a character for a player.
const ACQUIRE_EVERY: u32 = 30;
/// Search radius around the player (metres).
const SEARCH_RADIUS: f32 = 60.0;
/// Own character further than this from the server's position...
const CORRECT_AFTER_M: f32 = 10.0;
/// ...for this many ticks is put back where the server keeps it.
const CORRECT_AFTER_TICKS: u32 = 30;

fn f32_cell(v: f32) -> u64 {
    u64::from(v.to_bits())
}

/// Puppets of the remote players.
#[derive(Debug, Default)]
pub struct Puppets {
    by_player: HashMap<(u32, u32), [u64; 2]>,
    waiting: HashMap<(u32, u32), u32>,
    tick: u32,
    far_ticks: u32,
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
    pub fn len(&self) -> usize {
        self.by_player.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_player.is_empty()
    }

    /// One game tick: keep a puppet per remote player at its position.
    pub fn update(
        &mut self,
        game: &mut impl Game,
        player_ped: [u64; 2],
        player_pos: [f32; 3],
        remote: &[RemotePlayer],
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
            if let Some(ped) = self.by_player.remove(&key) {
                release(game, ped);
                out.released += 1;
            }
        }
        self.waiting.retain(|k, _| wanted.contains(k));
        for r in remote {
            let ped = match self.by_player.get(&r.key) {
                Some(ped) if alive(game, *ped) => *ped,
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
                    let taken: Vec<[u64; 2]> = self.by_player.values().copied().collect();
                    match acquire(game, player_ped, player_pos, &taken, self.tick) {
                        Some(ped) => {
                            self.by_player.insert(r.key, ped);
                            self.waiting.remove(&r.key);
                            out.acquired += 1;
                            ped
                        }
                        None => continue,
                    }
                }
            };
            place(game, ped, r.position, r.heading);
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
        for (_, ped) in self.by_player.drain() {
            release(game, ped);
            n += 1;
        }
        n
    }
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
