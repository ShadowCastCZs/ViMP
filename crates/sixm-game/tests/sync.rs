//! Multiplayer parts of the adapter without the game: settings, the state
//! sent to the server, and puppets on a fake game.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::{HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI};
use std::path::Path;

use sixm_game::config::{MAX_FILE_BYTES, parse};
use sixm_game::natives;
use sixm_game::net::{LocalState, RemotePlayer, heading_of, player_state};
use sixm_game::probe::{Cells, Game, vector_xy_z};
use sixm_game::puppets::Puppets;
use sixm_proto::PlayerState;

#[test]
fn settings_are_strict() {
    let base = Path::new("C:/mods");
    let ok = parse(
        "# comment\nserver = 127.0.0.1:7777\ncert = \"dev/cert.pem\"\n",
        base,
    )
    .unwrap();
    assert_eq!(ok.server.port(), 7777);
    assert_eq!(ok.cert, base.join("dev/cert.pem"));
    for bad in [
        "",
        "server = 127.0.0.1:7777",
        "cert = c.pem",
        "server = localhost:7777\ncert = c.pem",
        "server = 127.0.0.1:1\nserver = 127.0.0.1:2\ncert = c.pem",
        "server = 127.0.0.1:1\ncert = c.pem\ntoken = secret",
        "just text",
    ] {
        assert!(parse(bad, base).is_err(), "{bad:?}");
    }
    assert!(parse(&"#".repeat(MAX_FILE_BYTES + 1), base).is_err());
}

#[test]
fn heading_follows_the_games_convention() {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-5;
    assert!(close(heading_of(0.0, 1.0), 0.0), "+y is 0");
    assert!(
        close(heading_of(-1.0, 0.0), FRAC_PI_2),
        "west is a quarter turn"
    );
    assert!(close(heading_of(0.0, -1.0), PI));
    assert!(close(heading_of(1.0, 0.0), 3.0 * FRAC_PI_2));
}

#[test]
fn local_state_becomes_a_valid_player_state() {
    let l = LocalState {
        position: [1.0, 2.0, 3.0],
        velocity: [500.0, -500.0, 1.0],
        heading: -0.5,
        in_vehicle: true,
    };
    let s = player_state(9, &l).unwrap();
    assert_eq!(
        s.velocity,
        [PlayerState::MAX_SPEED, -PlayerState::MAX_SPEED, 1.0]
    );
    assert!((0.0..=std::f32::consts::TAU).contains(&s.heading));
    assert_eq!(s.flags, PlayerState::FLAG_IN_VEHICLE);
    let nan = LocalState {
        position: [f32::NAN, 0.0, 0.0],
        ..l
    };
    assert!(
        player_state(10, &nan).is_none(),
        "never send what the server refuses"
    );
}

/// Fake world: characters 100.. nearby, the player is 1.
#[derive(Default)]
struct World {
    peds: Vec<[u64; 2]>,
    dead: HashSet<[u64; 2]>,
    placed: HashMap<[u64; 2], [f32; 3]>,
    released: Vec<[u64; 2]>,
    mission: HashSet<[u64; 2]>,
}

impl Game for World {
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells> {
        let ped = [
            args.first().copied().unwrap_or(0),
            args.get(1).copied().unwrap_or(0),
        ];
        let yes = |b: bool| Some([u64::from(b), 0, 0, 0]);
        match id {
            natives::DOES_ENTITY_EXIST => yes(ped == [1, 0] || self.peds.contains(&ped)),
            natives::IS_ENTITY_DEAD => yes(self.dead.contains(&ped)),
            natives::SET_ENTITY_COORDS_NO_OFFSET => {
                assert_eq!(args.len(), 8, "e(2) v(2) b b b f");
                self.placed.insert(ped, vector_xy_z([args[2], args[3]]));
                yes(true)
            }
            natives::SET_ENTITY_AS_MISSION_ENTITY => {
                self.mission.insert(ped);
                yes(true)
            }
            _ => yes(true),
        }
    }

    fn player_ped(&mut self) -> Option<[u64; 2]> {
        Some([1, 0])
    }

    fn call_out(
        &mut self,
        id: u64,
        args: &[u64],
        out_at: usize,
        inout: [u64; 2],
    ) -> Option<(Cells, [u64; 2])> {
        match id {
            natives::GET_CLOSEST_PED => {
                assert_eq!((args.len(), out_at), (10, 5), "v(2) f b b a b b b b");
                // Closest: the player first, then the first living character.
                let pick = if self.placed.is_empty() && self.released.is_empty() {
                    Some([1, 0])
                } else {
                    self.peds
                        .iter()
                        .find(|p| !self.dead.contains(*p) && !self.mission.contains(*p))
                        .copied()
                };
                Some(match pick {
                    Some(p) => ([1, 0, 0, 0], p),
                    None => ([0; 4], inout),
                })
            }
            natives::SET_PED_AS_NO_LONGER_NEEDED => {
                self.released.push(inout);
                self.mission.remove(&inout);
                Some(([0; 4], [0, 0]))
            }
            _ => None,
        }
    }
}

fn remote(key: u32, x: f32) -> RemotePlayer {
    RemotePlayer {
        key: (key, 1),
        position: [x, 0.0, 0.0],
        heading: 0.0,
    }
}

#[test]
fn puppets_follow_remote_players_and_are_given_back() {
    let mut world = World {
        peds: (100..110).map(|i| [i, 0]).collect(),
        ..World::default()
    };
    let mut p = Puppets::default();
    let players = [remote(7, 5.0), remote(8, -5.0)];
    // First attempt finds the player's own character: never taken.
    p.update(&mut world, [1, 0], [0.0; 3], &players);
    assert!(p.is_empty());
    world.placed.insert([0, 0], [0.0; 3]); // the fake now offers others
    for _ in 0..61 {
        p.update(&mut world, [1, 0], [0.0; 3], &players);
    }
    assert_eq!(p.len(), 2);
    assert!(!world.mission.contains(&[1, 0]), "own character untouched");
    let shown: Vec<[f32; 3]> = world.mission.iter().map(|ped| world.placed[ped]).collect();
    assert!(shown.contains(&[5.0, 0.0, 0.0]) && shown.contains(&[-5.0, 0.0, 0.0]));
    // A puppet dies: replaced by another character.
    let first = *world.mission.iter().next().unwrap();
    world.dead.insert(first);
    let update = p.update(&mut world, [1, 0], [0.0; 3], &players);
    assert_eq!(update.lost, 1);
    for _ in 0..31 {
        p.update(&mut world, [1, 0], [0.0; 3], &players);
    }
    assert_eq!(p.len(), 2);
    // A player leaves: its character goes back to the game.
    let update = p.update(&mut world, [1, 0], [0.0; 3], &players[..1]);
    assert_eq!((update.released, p.len()), (1, 1));
    assert_eq!(world.released.len(), 1);
    assert_eq!(p.release_all(&mut world), 1);
    assert!(p.is_empty());
}

#[test]
fn own_character_goes_back_only_after_a_lasting_disagreement() {
    let mut world = World::default();
    let mut p = Puppets::default();
    let server = Some([100.0, 0.0, 0.0]);
    assert!(
        !p.correct_own(&mut world, [1, 0], [100.5, 0.0, 0.0], server),
        "close enough"
    );
    for _ in 0..29 {
        assert!(!p.correct_own(&mut world, [1, 0], [150.0, 0.0, 0.0], server));
    }
    assert!(p.correct_own(&mut world, [1, 0], [150.0, 0.0, 0.0], server));
    assert_eq!(world.placed[&[1, 0]], [100.0, 0.0, 0.0]);
    assert!(!p.correct_own(&mut world, [1, 0], [150.0, 0.0, 0.0], None));
}
