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
use sixm_game::puppets::{Motion, PROBE_WINDOW_MS, Puppets, SNAP_M, TaskKind};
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
    assert_eq!(ok.motion, Motion::Task(TaskKind::AnyMeans), "default");
    let tele = parse(
        "server = 127.0.0.1:1\ncert = c.pem\npuppet_motion = teleport",
        base,
    )
    .unwrap();
    assert_eq!(tele.motion, Motion::Teleport);
    assert!(
        parse(
            "server = 127.0.0.1:1\ncert = c.pem\npuppet_motion = fly",
            base
        )
        .is_err()
    );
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
    /// Characters sitting in a vehicle; once asked about, the fake's
    /// closest-character search moves on to others.
    drivers: HashSet<[u64; 2]>,
    asked_drivers: HashSet<[u64; 2]>,
    released: Vec<[u64; 2]>,
    mission: HashSet<[u64; 2]>,
    /// Running movement task per character: goal and move blend.
    tasks: HashMap<[u64; 2], ([f32; 3], f32)>,
    task_count: u32,
    headings: HashMap<[u64; 2], f32>,
}

impl World {
    /// Characters with a task walk towards its goal (1.6 m/s per blend).
    fn advance(&mut self, dt: f32) {
        for (ped, (goal, blend)) in &self.tasks {
            let p = self.placed.entry(*ped).or_insert([0.0; 3]);
            let d = [goal[0] - p[0], goal[1] - p[1]];
            let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
            let step = (1.6 * blend * dt).min(len);
            if len > 0.0 {
                p[0] += d[0] / len * step;
                p[1] += d[1] / len * step;
            }
        }
    }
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
            natives::IS_PED_IN_ANY_VEHICLE => {
                assert_eq!(args.len(), 5, "e(2) b b b");
                let driver = self.drivers.contains(&ped);
                if driver {
                    self.asked_drivers.insert(ped);
                }
                yes(driver)
            }
            natives::SET_ENTITY_COORDS_NO_OFFSET => {
                assert_eq!(args.len(), 8, "e(2) v(2) b b b f");
                self.placed.insert(ped, vector_xy_z([args[2], args[3]]));
                yes(true)
            }
            natives::SET_ENTITY_AS_MISSION_ENTITY => {
                self.mission.insert(ped);
                yes(true)
            }
            natives::GET_ENTITY_COORDS => {
                let p = self.placed.get(&ped).copied().unwrap_or([0.0; 3]);
                let cell =
                    |lo: f32, hi: f32| u64::from(lo.to_bits()) | (u64::from(hi.to_bits()) << 32);
                Some([cell(p[0], p[1]), cell(p[2], 0.0), 0, 0])
            }
            natives::TASK_GO_STRAIGHT_TO_COORD => {
                assert_eq!(args.len(), 12, "e(2) f f f f a i a f f i");
                let f = |i: usize| f32::from_bits(args[i] as u32);
                self.tasks.insert(ped, ([f(2), f(3), f(4)], f(5)));
                self.task_count += 1;
                yes(true)
            }
            natives::TASK_GO_TO_COORD_ANY_MEANS => {
                assert_eq!(args.len(), 10, "e(2) v(2) f e(2) b h f");
                let goal = vector_xy_z([args[2], args[3]]);
                self.tasks
                    .insert(ped, (goal, f32::from_bits(args[4] as u32)));
                self.task_count += 1;
                yes(true)
            }
            natives::TASK_GO_STRAIGHT_TO_COORD_RELATIVE_TO_ENTITY => {
                assert_eq!(args.len(), 9, "e(2) e(2) v(2) f i i");
                self.task_count += 1;
                yes(true)
            }
            natives::CLEAR_PED_TASKS_IMMEDIATELY => {
                self.tasks.remove(&ped);
                yes(true)
            }
            natives::SET_ENTITY_HEADING => {
                self.headings.insert(ped, f32::from_bits(args[2] as u32));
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
                        .find(|p| {
                            !self.dead.contains(*p)
                                && !self.mission.contains(*p)
                                && !self.asked_drivers.contains(*p)
                        })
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
    let mut p = Puppets::new(Motion::Teleport);
    let players = [remote(7, 5.0), remote(8, -5.0)];
    // First attempt finds the player's own character: never taken.
    p.update(&mut world, [1, 0], [0.0; 3], &players, 0);
    assert!(p.is_empty());
    world.placed.insert([0, 0], [0.0; 3]); // the fake now offers others
    for _ in 0..61 {
        p.update(&mut world, [1, 0], [0.0; 3], &players, 0);
    }
    assert_eq!(p.len(), 2);
    assert!(!world.mission.contains(&[1, 0]), "own character untouched");
    let shown: Vec<[f32; 3]> = world.mission.iter().map(|ped| world.placed[ped]).collect();
    assert!(shown.contains(&[5.0, 0.0, 0.0]) && shown.contains(&[-5.0, 0.0, 0.0]));
    // A puppet dies: replaced by another character.
    let first = *world.mission.iter().next().unwrap();
    world.dead.insert(first);
    let update = p.update(&mut world, [1, 0], [0.0; 3], &players, 0);
    assert_eq!(update.lost, 1);
    for _ in 0..31 {
        p.update(&mut world, [1, 0], [0.0; 3], &players, 0);
    }
    assert_eq!(p.len(), 2);
    // A player leaves: its character goes back to the game.
    let update = p.update(&mut world, [1, 0], [0.0; 3], &players[..1], 0);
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

/// Úloha 5, krok 2: a walking player's puppet follows by movement tasks
/// (not re-issued every tick), stays close, and stops facing the server's
/// heading when the player stops.
#[test]
fn puppets_walk_after_their_player() {
    let mut world = World {
        peds: vec![[100, 0]],
        ..World::default()
    };
    world.placed.insert([0, 0], [0.0; 3]); // the fake offers other characters
    world.placed.insert([100, 0], [3.0, 0.0, 0.0]); // starts near the player
    let mut p = Puppets::new(Motion::Task(TaskKind::AnyMeans));
    let mut errors = Vec::new();
    for tick in 0..150i32 {
        let x = 2.0 + 1.5 * tick as f32 / 30.0; // walking 1.5 m/s along x
        let player = RemotePlayer {
            key: (7, 1),
            position: [x, 0.0, 0.0],
            heading: 4.71,
        };
        p.update(&mut world, [1, 0], [0.0; 3], &[player], tick * 33);
        world.advance(1.0 / 30.0);
        if tick > 30 {
            errors.push((world.placed[&[100, 0]][0] - x).abs());
        }
    }
    let stats = p.take_stats();
    assert!(
        stats.tasks >= 5 && stats.tasks <= 40,
        "re-issued, not every tick: {}",
        stats.tasks
    );
    assert_eq!(world.tasks[&[100, 0]].1, 1.0, "walk blend at 1.5 m/s");
    let worst = errors.iter().copied().fold(0.0f32, f32::max);
    assert!(worst < 1.0, "puppet keeps up: {worst}");
    let (_, p99, _) = stats.percentiles().unwrap();
    assert!(p99 < SNAP_M);
    // The player stops: the task ends, the puppet faces the server heading.
    let stop = RemotePlayer {
        key: (7, 1),
        position: world.placed[&[100, 0]],
        heading: 1.25,
    };
    for tick in 150..160i32 {
        p.update(&mut world, [1, 0], [0.0; 3], &[stop], tick * 33);
    }
    assert!(!world.tasks.contains_key(&[100, 0]));
    assert_eq!(world.headings[&[100, 0]], 1.25);
    // Far off (e.g. the player jumped): put in place, counted as a snap.
    let far = RemotePlayer {
        position: [50.0, 0.0, 0.0],
        ..stop
    };
    p.update(&mut world, [1, 0], [0.0; 3], &[far], 160 * 33);
    assert_eq!(world.placed[&[100, 0]], [50.0, 0.0, 0.0]);
    assert_eq!(p.take_stats().snaps, 1);
}

/// The in-game experiment cycles the task kinds and reports which one ran.
#[test]
fn probe_cycles_the_task_kinds() {
    let mut world = World {
        peds: vec![[100, 0]],
        ..World::default()
    };
    world.placed.insert([0, 0], [0.0; 3]);
    world.placed.insert([100, 0], [1.0, 0.0, 0.0]);
    let mut p = Puppets::new(Motion::Probe);
    let mut kinds = Vec::new();
    for step in 0..4 * TaskKind::ALL.len() as i32 {
        let now = step * PROBE_WINDOW_MS / 4;
        let player = RemotePlayer {
            key: (7, 1),
            position: [1.0 + step as f32, 0.0, 0.0],
            heading: 0.0,
        };
        p.update(&mut world, [1, 0], [0.0; 3], &[player], now);
        let kind = p.take_stats().kind;
        if kinds.last() != Some(&kind) {
            kinds.push(kind);
        }
    }
    let expected: Vec<_> = TaskKind::ALL.iter().map(|k| Some(*k)).collect();
    assert_eq!(kinds, expected);
    assert!(world.task_count >= 4, "a task in every window");
}

/// A puppet trailing its walking player runs, then sprints, to catch up.
#[test]
fn puppets_run_to_catch_up() {
    for (behind, blend) in [(0.5f32, 1.0f32), (2.0, 2.0), (2.8, 3.0)] {
        let mut world = World {
            peds: vec![[100, 0]],
            ..World::default()
        };
        world.placed.insert([0, 0], [0.0; 3]);
        world.placed.insert([100, 0], [10.0 - behind, 0.0, 0.0]);
        let mut p = Puppets::new(Motion::Task(TaskKind::AnyMeans));
        for tick in 0..3i32 {
            let player = RemotePlayer {
                key: (7, 1),
                position: [10.0 + 0.05 * tick as f32, 0.0, 0.0], // 1.5 m/s
                heading: 0.0,
            };
            p.update(&mut world, [1, 0], [0.0; 3], &[player], tick * 33);
        }
        assert_eq!(world.tasks[&[100, 0]].1, blend, "{behind} m behind");
    }
}

#[test]
fn drivers_are_never_taken_as_puppets() {
    let mut world = World {
        peds: vec![[100, 0], [101, 0]],
        drivers: [[100, 0]].into_iter().collect(),
        ..World::default()
    };
    world.placed.insert([0, 0], [0.0; 3]); // the fake offers others
    let mut p = Puppets::new(Motion::Teleport);
    for _ in 0..61 {
        p.update(&mut world, [1, 0], [0.0; 3], &[remote(7, 5.0)], 0);
    }
    assert_eq!(p.len(), 1);
    assert!(
        world.asked_drivers.contains(&[100, 0]),
        "the driver was found"
    );
    assert!(
        !world.mission.contains(&[100, 0]),
        "but left in its vehicle"
    );
    assert!(world.mission.contains(&[101, 0]));
}
