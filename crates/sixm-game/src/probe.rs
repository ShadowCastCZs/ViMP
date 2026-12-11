//! Read-only measuring probe (spike S1): what the adapter can read from the
//! game each tick and how often it gets to run. Safe: talks to the game only
//! through [`Game`], so it is tested with a fake.

use std::fmt::Write as _;
use std::time::Duration;

use crate::natives::{
    DOES_ENTITY_EXIST, GET_ENTITY_COORDS, GET_ENTITY_HEADING, GET_ENTITY_HEALTH, GET_FRAME_COUNT,
    GET_GAME_TIMER, SET_ENTITY_COORDS, SET_ENTITY_HEADING, SET_ENTITY_HEALTH,
};

/// Result cells of one native call.
pub type Cells = [u64; 4];

/// Access to the game's natives from the game script thread.
pub trait Game {
    /// Calls a bound native; `None` if it is not bound.
    fn call(&mut self, id: u64, args: &[u64]) -> Option<Cells>;
    /// The local player's ped (2 cells), via the hooked handler's original.
    fn player_ped(&mut self) -> Option<[u64; 2]>;
    /// Calls a native whose argument cell `out_at` is a pointer to a
    /// 2-cell entity (in: `inout`, out: what the native wrote).
    fn call_out(
        &mut self,
        id: u64,
        args: &[u64],
        out_at: usize,
        inout: [u64; 2],
    ) -> Option<(Cells, [u64; 2])> {
        let _ = (id, args, out_at, inout);
        None
    }
}

fn lo_f32(cell: u64) -> f32 {
    f32::from_bits(cell as u32)
}

fn hi_f32(cell: u64) -> f32 {
    f32::from_bits((cell >> 32) as u32)
}

/// Position from a 2-cell vector, assuming x, y packed in the first cell
/// (low, high) and z in the low half of the second (layout to be confirmed
/// by the probe's log: it also prints the raw cells).
pub fn vector_xy_z(cells: [u64; 2]) -> [f32; 3] {
    let [a, b] = cells;
    [lo_f32(a), hi_f32(a), lo_f32(b)]
}

/// One tick's readings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub frame: i32,
    pub timer_ms: i32,
    pub ped: [u64; 2],
    pub exists: bool,
    pub coords_raw: [u64; 2],
    pub heading: f32,
    pub health: i32,
}

/// Reads one sample; `None` if any native is unbound.
pub fn sample(game: &mut impl Game) -> Option<Sample> {
    let frame = game.call(GET_FRAME_COUNT, &[])?[0] as i32;
    let timer_ms = game.call(GET_GAME_TIMER, &[])?[0] as i32;
    let ped = game.player_ped()?;
    let exists = game.call(DOES_ENTITY_EXIST, &ped)?[0] & 0xff != 0;
    let coords = game.call(GET_ENTITY_COORDS, &[ped[0], ped[1], 1])?;
    let heading = lo_f32(game.call(GET_ENTITY_HEADING, &ped)?[0]);
    let health = game.call(GET_ENTITY_HEALTH, &ped)?[0] as i32;
    Some(Sample {
        frame,
        timer_ms,
        ped,
        exists,
        coords_raw: [coords[0], coords[1]],
        heading,
        health,
    })
}

/// Per-second statistics of the probe.
#[derive(Debug, Default)]
pub struct Probe {
    window_start: Option<Duration>,
    ticks: u32,
    max_work: Duration,
    total_work: Duration,
    first: Option<Sample>,
    last: Option<Sample>,
    failed: u32,
    /// Frames with a tick and frames skipped between ticks (this window).
    covered: u32,
    missed: u32,
    /// Frame of the last tick, kept across windows.
    prev_frame: Option<i32>,
}

/// A frame gap larger than this is a reload or a counter reset, not
/// skipped frames.
const MAX_FRAME_GAP: i32 = 1000;

impl Probe {
    /// Records one tick at `now` that took `work`; returns a report line
    /// once a second.
    pub fn record(
        &mut self,
        now: Duration,
        sample: Option<Sample>,
        work: Duration,
    ) -> Option<String> {
        let start = *self.window_start.get_or_insert(now);
        self.ticks += 1;
        self.max_work = self.max_work.max(work);
        self.total_work += work;
        match sample {
            Some(s) => {
                self.first.get_or_insert(s);
                self.last = Some(s);
                let gap = self.prev_frame.map(|p| s.frame.wrapping_sub(p));
                match gap {
                    Some(0) => {}
                    Some(g) if g > 0 && g <= MAX_FRAME_GAP => {
                        self.covered += 1;
                        self.missed += u32::try_from(g - 1).unwrap_or(0);
                    }
                    _ => self.covered += 1,
                }
                self.prev_frame = Some(s.frame);
            }
            None => self.failed += 1,
        }
        let elapsed = now.saturating_sub(start);
        if elapsed < Duration::from_secs(1) {
            return None;
        }
        let line = self.report(elapsed);
        *self = Self {
            window_start: Some(now),
            prev_frame: self.prev_frame,
            ..Self::default()
        };
        Some(line)
    }

    fn report(&self, elapsed: Duration) -> String {
        let secs = elapsed.as_secs_f64();
        let mut line = format!(
            "ticks {:.1}/s, work mean {} us max {} us, failed {}",
            f64::from(self.ticks) / secs,
            self.total_work.as_micros() / u128::from(self.ticks.max(1)),
            self.max_work.as_micros(),
            self.failed
        );
        let seen = self.covered + self.missed;
        if seen > 0 {
            let _ = write!(
                line,
                ", frame coverage {:.1} % (missed {})",
                f64::from(self.covered) * 100.0 / f64::from(seen),
                self.missed
            );
        }
        if let (Some(a), Some(b)) = (self.first, self.last) {
            let frames = b.frame.wrapping_sub(a.frame);
            let timer = b.timer_ms.wrapping_sub(a.timer_ms);
            let pa = vector_xy_z(a.coords_raw);
            let pb = vector_xy_z(b.coords_raw);
            let dist: f32 = pa
                .iter()
                .zip(pb)
                .map(|(x, y)| (y - x) * (y - x))
                .sum::<f32>()
                .sqrt();
            let _ = write!(
                line,
                "; frames {frames}, game ms {timer}; ped {:#x}:{:#x} exists {}; coords raw {:#018x} {:#018x} = ({:.2}, {:.2}, {:.2}), moved {:.2} m; heading {:.1}; health {}",
                b.ped[0],
                b.ped[1],
                b.exists,
                b.coords_raw[0],
                b.coords_raw[1],
                pb[0],
                pb[1],
                pb[2],
                dist,
                b.heading,
                b.health
            );
        }
        line
    }
}

/// Packs a position as a 2-cell vector argument (x, y in the first cell,
/// z in the second: the layout `GET_ENTITY_COORDS` returns, checked in
/// game).
pub fn pack_vector(p: [f32; 3]) -> [u64; 2] {
    let [x, y, z] = p;
    [
        u64::from(x.to_bits()) | (u64::from(y.to_bits()) << 32),
        u64::from(z.to_bits()),
    ]
}

fn f32_cell(v: f32) -> u64 {
    u64::from(v.to_bits())
}

/// One-shot write test on the player's own ped: lift by 1 m, turn by
/// 1 rad, take 10 health; read back on the next tick, then restore heading
/// and health (gravity brings the position back).
#[derive(Debug, Default)]
pub struct WriteTest {
    pending: Option<(Sample, [f32; 3], f32, i32)>,
    done: bool,
}

impl WriteTest {
    /// Runs the next step; returns log lines.
    pub fn step(&mut self, game: &mut impl Game, now: Sample) -> Vec<String> {
        if self.done {
            return Vec::new();
        }
        let ped = now.ped;
        match self.pending.take() {
            None => {
                let p = vector_xy_z(now.coords_raw);
                let target = [p[0], p[1], p[2] + 1.0];
                let heading = (now.heading + 1.0) % std::f32::consts::TAU;
                let health = now.health - 10;
                let [v0, v1] = pack_vector(target);
                let a = game.call(SET_ENTITY_COORDS, &[ped[0], ped[1], v0, v1, 0, 0, 0, 0, 0]);
                let b = game.call(SET_ENTITY_HEADING, &[ped[0], ped[1], f32_cell(heading)]);
                let c = game.call(
                    SET_ENTITY_HEALTH,
                    &[ped[0], ped[1], health as u32 as u64, 0, 0, 0, 0],
                );
                self.pending = Some((now, target, heading, health));
                vec![format!(
                    "write test: set coords {target:.2?} (ok {}), heading {heading:.2} (ok {}), health {health} (ok {})",
                    a.is_some(),
                    b.is_some(),
                    c.is_some()
                )]
            }
            Some((before, target, heading, health)) => {
                self.done = true;
                let got = vector_xy_z(now.coords_raw);
                let lifted = got[2] - vector_xy_z(before.coords_raw)[2];
                let mut lines = vec![format!(
                    "write test read back: coords {got:.2?} (wanted {target:.2?}, z {lifted:+.2} m), heading {:.2} (wanted {heading:.2}), health {} (wanted {health})",
                    now.heading, now.health
                )];
                let r1 = game.call(
                    SET_ENTITY_HEADING,
                    &[ped[0], ped[1], f32_cell(before.heading)],
                );
                let r2 = game.call(
                    SET_ENTITY_HEALTH,
                    &[ped[0], ped[1], before.health as u32 as u64, 0, 0, 0, 0],
                );
                lines.push(format!(
                    "write test restored heading {:.2} (ok {}), health {} (ok {})",
                    before.heading,
                    r1.is_some(),
                    before.health,
                    r2.is_some()
                ));
                lines
            }
        }
    }
}
