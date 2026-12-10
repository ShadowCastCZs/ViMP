//! Prediction and reconciliation against a simulated server that follows
//! the real server's rules (stale inputs dropped, bounded queue, one input
//! per tick, shared `step`), with latency and loss in both directions.
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::collections::VecDeque;

use sixm_client::predict::{Predictor, Reconciled, Smoothing};
use sixm_movement::{MoveInput, MoveParams, MoveState, step};
use sixm_proto::{
    BoundedVec, Channel, Direction, EntityState, PlayerInput, Snapshot, decode_frame, encode_frame,
};

fn params() -> MoveParams {
    MoveParams::for_tick_rate(30).unwrap()
}

/// Mirrors `sixm-server`: validation of sequence numbers, the queue of 8
/// and `simulate_inputs`.
struct SimServer {
    state: MoveState,
    last_input_seq: Option<u32>,
    queue: VecDeque<(u32, MoveInput)>,
    last_processed: Option<u32>,
    tick: u64,
}

impl SimServer {
    fn new(position: [f32; 3]) -> Self {
        Self {
            state: MoveState { position },
            last_input_seq: None,
            queue: VecDeque::new(),
            last_processed: None,
            tick: 0,
        }
    }

    fn receive(&mut self, msg: &PlayerInput) {
        let next = self.last_input_seq.map_or(0, |s| s + 1);
        if msg.newest_seq < next {
            return; // stale
        }
        let fresh = ((msg.newest_seq - next) as usize + 1).min(msg.inputs.as_slice().len());
        let mut entries: Vec<_> = msg.sequenced().take(fresh).collect();
        entries.reverse();
        for (seq, cmd) in entries {
            if self.queue.len() >= 8 {
                self.queue.pop_front();
            }
            self.queue
                .push_back((seq, MoveInput::from_wire(cmd).unwrap()));
        }
        self.last_input_seq = Some(msg.newest_seq);
    }

    /// One tick; returns the snapshot data for the client.
    fn tick(&mut self) -> (u64, [f32; 3], Option<u32>) {
        self.tick += 1;
        if let Some((seq, input)) = self.queue.pop_front() {
            self.state = step(self.state, input, &params());
            self.last_processed = Some(seq);
        }
        (self.tick, self.state.position, self.last_processed)
    }
}

/// Fixed-latency link.
struct Link<T> {
    delay: usize,
    in_flight: VecDeque<(usize, T)>,
}

impl<T> Link<T> {
    fn new(delay: usize) -> Self {
        Self {
            delay,
            in_flight: VecDeque::new(),
        }
    }
    fn send(&mut self, now: usize, item: T) {
        self.in_flight.push_back((now + self.delay, item));
    }
    fn arrived(&mut self, now: usize) -> Vec<T> {
        let mut out = Vec::new();
        while self.in_flight.front().is_some_and(|(at, _)| *at <= now) {
            out.push(self.in_flight.pop_front().unwrap().1);
        }
        out
    }
}

/// Deterministic pseudo-random inputs.
fn input_at(i: usize) -> MoveInput {
    let h = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40;
    let axis = |v: u64| i8::try_from((v % 255) as i64 - 127).unwrap();
    MoveInput::new(
        axis(h),
        axis(h >> 8),
        (h >> 16) as u8 & MoveInput::KNOWN_FLAGS,
    )
    .unwrap()
}

struct Run {
    predictor: Predictor,
    /// Largest move of the rendered position in one tick.
    max_render_step: f32,
    /// Render position equals the prediction at the end (offset decayed).
    settled_at_end: bool,
}

/// Runs `ticks` client/server ticks. `drop_up(i)` / `drop_down(i)` decide
/// whether the datagram sent at tick `i` is lost.
fn run(
    ticks: usize,
    delay: usize,
    drop_up: impl Fn(usize) -> bool,
    drop_down: impl Fn(usize) -> bool,
) -> Run {
    let mut client = Predictor::new(params(), Smoothing::default());
    let mut server = SimServer::new([10.0, -5.0, 0.0]);
    let mut up: Link<PlayerInput> = Link::new(delay);
    let mut down = Link::new(delay);
    let mut last_render = None;
    let mut max_render_step: f32 = 0.0;
    for i in 0..ticks {
        let msg = client.tick(input_at(i)).unwrap();
        if !drop_up(i) {
            up.send(i, msg);
        }
        for msg in up.arrived(i) {
            server.receive(&msg);
        }
        let snap = server.tick();
        if !drop_down(i) {
            down.send(i, snap);
        }
        for (tick, pos, done) in down.arrived(i) {
            client.reconcile(tick, pos, done);
        }
        if let Some(r) = client.render_position() {
            if let Some(prev) = last_render {
                max_render_step = max_render_step.max(dist(prev, r));
            }
            last_render = Some(r);
        }
    }
    // Idle ticks let any remaining offset decay.
    for _ in 0..30 {
        let _ = client.tick(MoveInput::idle());
    }
    let settled_at_end = client.render_position() == client.predicted_position();
    Run {
        predictor: client,
        max_render_step,
        settled_at_end,
    }
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn no_loss_means_no_corrections() {
    for delay in [0, 1, 3, 6] {
        let r = run(600, delay, |_| false, |_| false);
        let s = r.predictor.stats();
        assert!(s.reconciles > 500, "delay {delay}");
        assert_eq!(s.corrections, 0, "delay {delay}: bit-identical replay");
        assert!(r.settled_at_end);
    }
}

#[test]
fn unconfirmed_inputs_follow_the_round_trip() {
    for delay in [0, 3, 6] {
        let mut c = Predictor::new(params(), Smoothing::default());
        let mut server = SimServer::new([0.0; 3]);
        let mut up: Link<PlayerInput> = Link::new(delay);
        let mut down = Link::new(delay);
        for i in 0..200 {
            up.send(i, c.tick(input_at(i)).unwrap());
            for msg in up.arrived(i) {
                server.receive(&msg);
            }
            down.send(i, server.tick());
            for (tick, pos, done) in down.arrived(i) {
                c.reconcile(tick, pos, done);
            }
        }
        assert!(
            c.unconfirmed() <= 2 * delay + 1,
            "delay {delay}: {}",
            c.unconfirmed()
        );
    }
}

#[test]
fn lost_snapshots_cause_no_corrections() {
    let r = run(600, 3, |_| false, |i| i % 5 != 0); // 80 % of snapshots lost
    assert_eq!(r.predictor.stats().corrections, 0);
}

#[test]
fn single_lost_inputs_are_covered_by_redundancy() {
    // Up to 3 consecutive losses are repaired by the repeated inputs.
    let r = run(600, 3, |i| i % 10 < 3, |_| false);
    assert_eq!(r.predictor.stats().corrections, 0);
}

#[test]
fn input_lost_beyond_redundancy_is_corrected_smoothly() {
    let p = params();
    // Four consecutive datagrams lost: the next one repeats only three of
    // them, so exactly one input never reaches the server.
    let r = run(300, 3, |i| (100..104).contains(&i), |_| false);
    let s = r.predictor.stats();
    assert!(s.corrections >= 1);
    assert_eq!(s.snaps, 0, "a one-step error is smoothed, not snapped");
    assert!(s.max_error_m <= p.max_step() * 1.001, "{}", s.max_error_m);
    // Rendering never jumps by more than a normal step plus a share of the
    // correction.
    assert!(
        r.max_render_step <= p.max_step() * 2.0,
        "{}",
        r.max_render_step
    );
    assert!(r.settled_at_end, "offset decays to zero");
}

#[test]
fn large_correction_snaps() {
    let mut c = Predictor::new(params(), Smoothing::default());
    c.tick(MoveInput::idle()).unwrap();
    assert!(matches!(
        c.reconcile(1, [0.0; 3], Some(0)),
        Reconciled::Applied { .. }
    ));
    // The server teleports the player 50 m away.
    match c.reconcile(2, [50.0, 0.0, 0.0], Some(0)) {
        Reconciled::Applied { error_m, snapped } => {
            assert!(snapped);
            assert!((error_m - 50.0).abs() < 1e-3);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(c.render_position(), Some([50.0, 0.0, 0.0]));
}

#[test]
fn stale_and_duplicate_snapshots_are_ignored() {
    let mut c = Predictor::new(params(), Smoothing::default());
    c.reconcile(10, [1.0, 0.0, 0.0], None);
    assert_eq!(c.reconcile(9, [99.0, 0.0, 0.0], None), Reconciled::Stale);
    assert_eq!(c.reconcile(10, [99.0, 0.0, 0.0], None), Reconciled::Stale);
    assert_eq!(c.predicted_position(), Some([1.0, 0.0, 0.0]));
}

#[test]
fn first_snapshot_replays_pending_inputs() {
    let p = params();
    let mut c = Predictor::new(p, Smoothing::default());
    assert_eq!(c.render_position(), None, "nothing known before a snapshot");
    let inputs: Vec<_> = (0..5).map(input_at).collect();
    for i in &inputs {
        c.tick(*i).unwrap();
    }
    // Server applied inputs 0 and 1 so far.
    let start = MoveState {
        position: [3.0, 4.0, 0.0],
    };
    let mut server = step(start, inputs[0], &p);
    server = step(server, inputs[1], &p);
    c.reconcile(1, server.position, Some(1));
    let mut expected = start;
    for i in &inputs {
        expected = step(expected, *i, &p);
    }
    assert_eq!(c.predicted_position(), Some(expected.position));
    assert_eq!(c.unconfirmed(), 3);
}

#[test]
fn history_stays_bounded_without_snapshots() {
    let mut c = Predictor::new(params(), Smoothing::default());
    for i in 0..1000 {
        c.tick(input_at(i)).unwrap();
    }
    assert_eq!(c.unconfirmed(), Predictor::MAX_HISTORY);
    assert_eq!(
        c.stats().history_overflows,
        (1000 - Predictor::MAX_HISTORY) as u64
    );
}

#[test]
fn datagrams_are_valid_and_sequenced() {
    let mut c = Predictor::new(params(), Smoothing::default());
    for i in 0..10u32 {
        let msg = c.tick(input_at(i as usize)).unwrap();
        assert_eq!(msg.newest_seq, i);
        let n = msg.inputs.as_slice().len();
        assert_eq!(n, (i as usize + 1).min(PlayerInput::MAX_INPUTS));
        assert_eq!(
            MoveInput::from_wire(msg.inputs.as_slice()[0]),
            Some(input_at(i as usize)),
            "newest first"
        );
        let mut buf = [0u8; 64];
        let len = encode_frame(&msg, &mut buf).unwrap();
        let back = decode_frame(&buf[..len], Channel::Datagram, Direction::ClientToServer)
            .unwrap()
            .decode::<PlayerInput>()
            .unwrap();
        assert_eq!(back, msg);
    }
    // Confirmed inputs are not repeated.
    c.reconcile(1, [0.0; 3], Some(9));
    let msg = c.tick(MoveInput::idle()).unwrap();
    assert_eq!(msg.inputs.as_slice().len(), 1);
}

#[test]
fn reconciles_only_from_the_exact_own_entity() {
    let mut c = Predictor::new(params(), Smoothing::default());
    c.tick(MoveInput::idle()).unwrap();
    let own = (7, 2);
    let entity = |key: (u32, u32), x: f32| EntityState {
        entity_index: key.0,
        entity_generation: key.1,
        position: [x, 0.0, 0.0],
    };
    let snap = |tick, own: Option<EntityState>| Snapshot {
        server_tick: tick,
        part: 0,
        part_count: 1,
        base_tick: None,
        last_processed_input: Some(0),
        origin: [0; 3],
        own,
        entities: BoundedVec::default(),
        moved: BoundedVec::default(),
        removed: BoundedVec::default(),
    };
    // No own entity, or one of an old generation: not used.
    assert_eq!(c.reconcile_snapshot(&snap(1, None), own), None);
    assert_eq!(
        c.reconcile_snapshot(&snap(2, Some(entity((7, 1), 9.0))), own),
        None
    );
    assert!(
        c.reconcile_snapshot(&snap(3, Some(entity(own, 4.123_457))), own)
            .is_some()
    );
    assert_eq!(c.predicted_position(), Some([4.123_457, 0.0, 0.0]), "exact");
    assert_eq!(c.unconfirmed(), 0);
}
