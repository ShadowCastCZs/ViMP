//! `sixm-sim`: dev tools for 6M.
//!
//! ```text
//! sixm-sim devcert [DIR]          write DIR/cert.pem and DIR/key.pem (default dev-certs)
//! sixm-sim clients N [ADDR]       connect N simulated clients (default 127.0.0.1:7777)
//! sixm-sim proxy LISTEN UPSTREAM  UDP proxy with SIXM_LOSS_PCT, SIXM_DELAY_MS,
//!                                 SIXM_JITTER_MS per direction (ADR-0001 spike)
//! ```
//! `clients` reads `SIXM_CERT` (default dev-certs/cert.pem) and
//! `SIXM_DEV_TOKEN` (the test token the server was started with).

mod proxy;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use sixm_client::predict::{Predictor, Reconciled, Smoothing};
use sixm_client::{ClientConfig, ClientError, RetryPolicy, connect_with_retry_observed};
use sixm_movement::MoveInput;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("devcert") => devcert(args.get(1).map_or("dev-certs", String::as_str)),
        Some("clients") => clients(args.get(1), args.get(2)),
        Some("proxy") => proxy_cmd(args.get(1), args.get(2)),
        Some("follow") => follow(args.get(1)),
        _ => Err(
            "usage: sixm-sim devcert [DIR] | sixm-sim clients N [ADDR] | sixm-sim proxy LISTEN UPSTREAM | sixm-sim follow [ADDR]"
                .to_owned(),
        ),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn proxy_cmd(listen: Option<&String>, upstream: Option<&String>) -> Result<(), String> {
    let listen = listen
        .ok_or("missing LISTEN")?
        .parse()
        .map_err(|_| "invalid LISTEN")?;
    let upstream = upstream
        .ok_or("missing UPSTREAM")?
        .parse()
        .map_err(|_| "invalid UPSTREAM")?;
    let imp = proxy::Impairment::from_env()?;
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(proxy::run(listen, upstream, imp))
}

/// Self-signed certificate for `localhost` / 127.0.0.1 / ::1.
fn devcert(dir: &str) -> Result<(), String> {
    let names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    let cert = rcgen::generate_simple_self_signed(names).map_err(|e| e.to_string())?;
    let dir = Path::new(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("cert.pem"), cert.cert.pem()).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("key.pem"), cert.signing_key.serialize_pem())
        .map_err(|e| e.to_string())?;
    println!(
        "wrote {} and {} (dev only, git-ignored)",
        dir.join("cert.pem").display(),
        dir.join("key.pem").display()
    );
    Ok(())
}

/// Client settings: server address (default 127.0.0.1:7777), pinned dev
/// certificate (`SIXM_CERT`, default `dev-certs/cert.pem`), dev token.
fn client_config(addr: Option<&String>) -> Result<ClientConfig, String> {
    let server = addr
        .map_or("127.0.0.1:7777", String::as_str)
        .parse()
        .map_err(|_| "invalid ADDR")?;
    let cert_path = std::env::var("SIXM_CERT")
        .map_or_else(|_| PathBuf::from("dev-certs/cert.pem"), PathBuf::from);
    let cert_pem =
        std::fs::read(&cert_path).map_err(|_| format!("cannot read {}", cert_path.display()))?;
    let trusted_cert =
        CertificateDer::from_pem_slice(&cert_pem).map_err(|_| "invalid certificate PEM")?;
    let auth_token = std::env::var("SIXM_DEV_TOKEN").map_err(|_| "SIXM_DEV_TOKEN not set")?;
    Ok(ClientConfig {
        server,
        server_name: "localhost".into(),
        trusted_cert,
        auth_token,
        client_build: concat!("sixm-sim ", env!("CARGO_PKG_VERSION")).into(),
        timeout: Duration::from_secs(5),
    })
}

/// A bot for servers with client movement (`SIXM_CLIENT_MOVEMENT=true`,
/// spike S1): reports its own character (`PlayerState`) circling 4 m around
/// the first other player it sees (the game), within the server's speed
/// limits. Runs `SIXM_SIM_SECONDS` (default 600).
fn follow(addr: Option<&String>) -> Result<(), String> {
    use sixm_proto::PlayerState;
    let cfg = client_config(addr)?;
    let seconds = std::env::var("SIXM_SIM_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(600u64)
        .clamp(1, 86_400);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let mut conn = sixm_client::connect_with_retry(&cfg, &RetryPolicy::default())
            .await
            .map_err(|e| e.to_string())?;
        let own = (conn.welcome.entity_index, conn.welcome.entity_generation);
        let rate = conn.welcome.tick_rate_hz.max(1);
        println!("follow bot: entity {own:?}, {rate} Hz");
        let period = Duration::from_nanos(1_000_000_000 / u64::from(rate));
        let dt = period.as_secs_f32();
        let end = Instant::now() + Duration::from_secs(seconds);
        let mut buffer = sixm_client::interp::SnapshotBuffer::new(64);
        let mut last_acked = None;
        let mut rejected = 0u64;
        // Start where the game player is expected (`SIXM_FOLLOW_START=x,y,z`),
        // inside its area of interest; the first state places freely.
        let start = std::env::var("SIXM_FOLLOW_START").ok().and_then(|v| {
            let c: Vec<f32> = v.split(',').filter_map(|x| x.trim().parse().ok()).collect();
            match c.as_slice() {
                [x, y, z] => Some([*x, *y, *z]),
                _ => None,
            }
        });
        let mut target: Option<[f32; 3]> = start;
        let mut pos = start.unwrap_or([0.0; 3]);
        let mut placed = false;
        let mut angle = 0.0f32;
        let mut seq = 0u32;
        let mut next = tokio::time::Instant::now();
        let mut report = Instant::now();
        while Instant::now() < end {
            if tokio::time::Instant::now() >= next {
                next += period;
                let Some(t) = target else { continue };
                angle = (angle + 0.5 * dt) % std::f32::consts::TAU;
                let goal = [t[0] + 4.0 * angle.cos(), t[1] + 4.0 * angle.sin(), t[2]];
                let d = [goal[0] - pos[0], goal[1] - pos[1], goal[2] - pos[2]];
                let dist = (d[0] * d[0] + d[1] * d[1]).sqrt();
                // Within the server's limits: 10 m/s on foot, 80 in a vehicle.
                let in_vehicle = dist > 50.0;
                let max = if in_vehicle { 80.0 } else { 10.0 } * dt;
                let k = if !placed || dist <= max {
                    1.0
                } else {
                    max / dist
                };
                let step = [d[0] * k, d[1] * k, (d[2] * k).clamp(-1.5, 1.5)];
                pos = [pos[0] + step[0], pos[1] + step[1], pos[2] + step[2]];
                placed = true;
                let heading = (-step[0]).atan2(step[1]).rem_euclid(std::f32::consts::TAU);
                let msg = PlayerState {
                    seq,
                    position: pos,
                    velocity: step
                        .map(|v| (v / dt).clamp(-PlayerState::MAX_SPEED, PlayerState::MAX_SPEED)),
                    heading,
                    flags: if in_vehicle {
                        PlayerState::FLAG_IN_VEHICLE
                    } else {
                        0
                    },
                };
                seq = seq.wrapping_add(1);
                let _ = conn.raw.send_state(&msg);
                if report.elapsed() >= Duration::from_secs(5) {
                    report = Instant::now();
                    println!("bot at {pos:.1?}, following {t:.1?}, sent {seq}");
                }
                continue;
            }
            let Ok(received) =
                tokio::time::timeout_at(next, conn.raw.recv_snapshot(&mut rejected)).await
            else {
                continue;
            };
            let (snap, _) = received.map_err(|e| e.to_string())?;
            buffer.insert(&snap);
            if let Some(ack) = buffer.ack()
                && last_acked != Some(ack.last_tick)
            {
                let _ = conn.raw.send_ack(&ack);
                last_acked = Some(ack.last_tick);
            }
            if let Some(o) = snap.own
                && !placed
                && start.is_none()
            {
                pos = o.position;
            }
            // The resolved state (base + delta), as the game client sees it.
            if let Some(tick) = buffer.latest_tick()
                && buffer.is_complete(tick)
            {
                #[allow(clippy::cast_precision_loss)] // ticks stay small
                let view = buffer.sample(tick as f64);
                if let Some(p) = view.iter().find(|(k, _)| **k != own).map(|(_, p)| *p) {
                    target = Some(p);
                }
            }
        }
        conn.raw.close().await;
        Ok(())
    })
}

fn clients(count: Option<&String>, addr: Option<&String>) -> Result<(), String> {
    let count: usize = count
        .ok_or("missing N")?
        .parse()
        .map_err(|_| "N must be a number")?;
    if !(1..=1024).contains(&count) {
        return Err("N must be 1..=1024".into());
    }
    let cfg = client_config(addr)?;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let mut tasks = Vec::with_capacity(count);
        for _ in 0..count {
            let cfg = cfg.clone();
            tasks.push(tokio::spawn(async move {
                let start = Instant::now();
                let mut causes = RetryCauses::default();
                let result = connect_with_retry_observed(&cfg, &RetryPolicy::default(), |e| {
                    causes.record(e);
                })
                .await;
                (start.elapsed(), result, causes)
            }));
        }
        let mut times = Vec::with_capacity(count);
        let mut failures = 0usize;
        let mut retried = 0usize;
        let mut causes = RetryCauses::default();
        let mut max_attempts = 0u32;
        let mut connections = Vec::with_capacity(count);
        for task in tasks {
            match task.await {
                Ok((elapsed, Ok(conn), c)) => {
                    causes.add(&c);
                    times.push(elapsed);
                    if conn.attempts > 1 {
                        retried = retried.saturating_add(1);
                    }
                    max_attempts = max_attempts.max(conn.attempts);
                    connections.push(conn);
                }
                Ok((_, Err(err), c)) => {
                    causes.add(&c);
                    failures = failures.saturating_add(1);
                    eprintln!("client failed: {err}");
                }
                Err(_) => failures = failures.saturating_add(1),
            }
        }
        times.sort_unstable();
        let pct = |p: usize| {
            let rank = times.len().saturating_mul(p).div_ceil(100).max(1);
            times
                .get(rank.saturating_sub(1))
                .copied()
                .unwrap_or_default()
        };
        println!(
            "clients: {} ok, {failures} failed, {retried} retried (max {max_attempts} attempts, retries: {causes}); handshake p50 {:?}, p99 {:?}, max {:?}",
            times.len(),
            pct(50),
            pct(99),
            times.last().copied().unwrap_or_default()
        );
        // Receive snapshots on every connection for a measurement window.
        let window = Duration::from_secs(
            std::env::var("SIXM_SIM_SECONDS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(3)
                .clamp(1, 600),
        );
        let t0 = Instant::now();
        let mut receivers = Vec::with_capacity(connections.len());
        for mut conn in connections {
            receivers.push(tokio::spawn(async move {
                let tick_rate = conn.welcome.tick_rate_hz;
                let own = (conn.welcome.entity_index, conn.welcome.entity_generation);
                let mut trace = ClientTrace::default();
                let mut rejected = 0u64;
                let mut acks = sixm_client::interp::SnapshotBuffer::new(64);
                let mut last_acked = None;
                // Local player: inputs at the tick rate through the predictor
                // (Úloha 3, krok 5).
                let mut predictor = sixm_movement::MoveParams::for_tick_rate(tick_rate)
                    .map(|p| Predictor::new(p, Smoothing::default()));
                let period = Duration::from_nanos(1_000_000_000 / u64::from(tick_rate.max(1)));
                let mut next_input = tokio::time::Instant::now();
                // Until the server applies the first input, the bench world
                // (not the player) moves the entity: those differences are
                // not prediction errors and are not counted.
                let mut controlled = false;
                let mut input_tick = 0u64;
                while t0.elapsed() < window {
                    if tokio::time::Instant::now() >= next_input {
                        next_input += period;
                        if let Some(p) = predictor.as_mut()
                            && let Some(msg) = p.tick(bot_input(own.0, input_tick))
                        {
                            let _ = conn.raw.send_input(&msg);
                        }
                        input_tick = input_tick.saturating_add(1);
                        continue;
                    }
                    let received = tokio::time::timeout_at(
                        next_input,
                        conn.raw.recv_snapshot(&mut rejected),
                    )
                    .await;
                    let Ok(received) = received else {
                        continue; // time for the next input
                    };
                    match received {
                        Ok((snap, len)) => {
                            let outcome = predictor
                                .as_mut()
                                .and_then(|p| p.reconcile_snapshot(&snap, own));
                            if let Some(Reconciled::Applied { error_m, snapped }) = outcome {
                                if controlled
                                    && error_m > 0.0
                                    && trace.errors.len() < MAX_ERRORS_KEPT
                                {
                                    trace.errors.push(error_m);
                                    trace.snaps = trace.snaps.saturating_add(u64::from(snapped));
                                }
                                if snap.last_processed_input.is_some() {
                                    controlled = true;
                                }
                            }
                            acks.insert(&snap);
                            if let Some(ack) = acks.ack()
                                && last_acked != Some(ack.last_tick)
                            {
                                let _ = conn.raw.send_ack(&ack);
                                last_acked = Some(ack.last_tick);
                            }
                            trace.bytes = trace.bytes.saturating_add(len as u64);
                            let arrival = Arrival {
                                at: t0.elapsed(),
                                tick: snap.server_tick,
                                part_count: snap.part_count,
                            };
                            trace.arrivals.push(arrival);
                            // A delta tick can be shown only once complete
                            // (all parts, base applied); a full one at once.
                            if snap.base_tick.is_none() || acks.is_complete(snap.server_tick) {
                                trace.shown.push(arrival);
                            }
                        }
                        Err(_) => break,
                    }
                }
                trace.rejected = rejected;
                if let Some(p) = predictor.as_ref() {
                    trace.reconciles = p.stats().reconciles;
                    trace.unconfirmed = p.unconfirmed();
                }
                trace.rtt = conn.raw.rtt();
                trace.tick_rate = tick_rate;
                conn.raw.close().await;
                trace
            }));
        }
        let mut traces = Vec::with_capacity(receivers.len());
        for r in receivers {
            if let Ok(t) = r.await {
                traces.push(t);
            }
        }
        report(&traces, window);
        if failures == 0 {
            Ok(())
        } else {
            Err(format!("{failures} clients failed"))
        }
    })
}

#[derive(Debug, Clone, Copy)]
struct Arrival {
    at: Duration,
    tick: u64,
    part_count: u8,
}

/// Correction samples kept per client (bounded memory on long runs).
const MAX_ERRORS_KEPT: usize = 100_000;

/// Deterministic bot stick: a new direction every 2 s, sprint every third
/// segment, standing still every fifth.
fn bot_input(seed: u32, tick: u64) -> MoveInput {
    let segment = tick / 60;
    let h = (u64::from(seed) ^ segment.wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_mul(0xBF58_476D_1CE4_E5B9);
    if segment % 5 == 4 {
        return MoveInput::idle();
    }
    let axis = |v: u64| i8::try_from(i64::try_from(v % 255).unwrap_or(0) - 127).unwrap_or(0);
    let flags = if segment.is_multiple_of(3) {
        MoveInput::FLAG_SPRINT
    } else {
        0
    };
    MoveInput::new(axis(h >> 20), axis(h >> 40), flags).unwrap_or_default()
}

#[derive(Debug, Default)]
struct ClientTrace {
    /// Non-zero prediction corrections (metres).
    errors: Vec<f32>,
    snaps: u64,
    reconciles: u64,
    unconfirmed: usize,
    arrivals: Vec<Arrival>,
    /// Arrivals that made a tick showable (interpolation replay).
    shown: Vec<Arrival>,
    bytes: u64,
    rejected: u64,
    rtt: Duration,
    tick_rate: u16,
}

/// Nearest-rank percentile of an unsorted list.
fn pct<T: Copy + PartialOrd>(values: &mut [T], p: usize) -> Option<T> {
    values.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = values.len().saturating_mul(p).div_ceil(100).max(1);
    values.get(rank.saturating_sub(1)).copied()
}

/// Delivery, gaps, RTT and interpolation holds over all clients
/// (ADR-0001 › Ověření).
#[allow(clippy::cast_precision_loss)]
fn report(traces: &[ClientTrace], window: Duration) {
    let secs = window.as_secs_f64().max(1e-3);
    let n = traces.len().max(1) as f64;
    let (mut expected, mut received, mut bytes, mut rejected) = (0u64, 0u64, 0u64, 0u64);
    let mut gaps_ms: Vec<f64> = Vec::new();
    let mut rtts: Vec<Duration> = traces.iter().map(|t| t.rtt).collect();
    for t in traces {
        bytes = bytes.saturating_add(t.bytes);
        rejected = rejected.saturating_add(t.rejected);
        received = received.saturating_add(t.arrivals.len() as u64);
        let (Some(first), Some(last)) = (
            t.arrivals.iter().map(|a| a.tick).min(),
            t.arrivals.iter().map(|a| a.tick).max(),
        ) else {
            continue;
        };
        let parts = t.arrivals.last().map_or(1, |a| u64::from(a.part_count));
        expected = expected.saturating_add((last - first + 1).saturating_mul(parts));
        // Gaps between arrivals of new (higher) ticks.
        let mut newest = None;
        let mut last_at: Option<Duration> = None;
        for a in &t.arrivals {
            if newest.is_some_and(|tick: u64| a.tick <= tick) {
                continue;
            }
            if let Some(prev) = last_at {
                gaps_ms.push((a.at - prev).as_secs_f64() * 1000.0);
            }
            newest = Some(a.tick);
            last_at = Some(a.at);
        }
    }
    let delivery = if expected == 0 {
        0.0
    } else {
        received as f64 * 100.0 / expected as f64
    };
    println!(
        "datagrams: delivered {delivery:.2} % ({received}/{expected}), payload {:.0} B/s per client, rejected {rejected}",
        bytes as f64 / secs / n
    );
    let (g50, g99) = (
        pct(&mut gaps_ms, 50).unwrap_or(0.0),
        pct(&mut gaps_ms, 99).unwrap_or(0.0),
    );
    let gmax = gaps_ms.last().copied().unwrap_or(0.0);
    println!("new-tick gaps: p50 {g50:.1} ms, p99 {g99:.1} ms, max {gmax:.1} ms");
    let mut rtt = |p| pct(&mut rtts, p).unwrap_or_default().as_secs_f64() * 1000.0;
    println!(
        "RTT (client, QUIC estimate): p50 {:.2} ms, p99 {:.2} ms",
        rtt(50),
        rtt(99)
    );
    let holds: Vec<String> = [2.0, 3.0, 4.0, 5.0]
        .iter()
        .map(|&d| format!("{d} ticks {:.2} %", hold_fraction(traces, d) * 100.0))
        .collect();
    println!(
        "interpolation holds (render past newest snapshot): {}",
        holds.join(", ")
    );
    let reconciles: u64 = traces.iter().map(|t| t.reconciles).sum();
    let snaps: u64 = traces.iter().map(|t| t.snaps).sum();
    let mut errors: Vec<f32> = traces
        .iter()
        .flat_map(|t| t.errors.iter().copied())
        .collect();
    let corrections = errors.len();
    let share = if reconciles == 0 {
        0.0
    } else {
        corrections as f64 * 100.0 / reconciles as f64
    };
    let (e50, e99) = (
        pct(&mut errors, 50).unwrap_or(0.0),
        pct(&mut errors, 99).unwrap_or(0.0),
    );
    let emax = errors.last().copied().unwrap_or(0.0);
    let unconfirmed_max = traces.iter().map(|t| t.unconfirmed).max().unwrap_or(0);
    println!(
        "prediction: {corrections} corrections in {reconciles} reconciles ({share:.3} %), size p50 {e50:.3} m, p99 {e99:.3} m, max {emax:.3} m, snaps {snaps}, unconfirmed at end max {unconfirmed_max}"
    );
}

/// Replays when each client could show a tick (see `ClientTrace::shown`) through the client `Interpolator`
/// at 120 fps (after a 1 s warm-up) and returns the share of frames where
/// the render tick was past the newest snapshot (entity held still).
#[allow(clippy::cast_precision_loss)]
fn hold_fraction(traces: &[ClientTrace], delay_ticks: f64) -> f64 {
    use sixm_client::interp::Interpolator;
    use sixm_proto::{BoundedVec, Snapshot};
    let (mut frames, mut holds) = (0u64, 0u64);
    for t in traces {
        let Some(end) = t.shown.last().map(|a| a.at) else {
            continue;
        };
        let mut interp = Interpolator::new(t.tick_rate, delay_ticks, 64);
        let mut ai = 0;
        let mut now = Duration::ZERO;
        while now <= end {
            while let Some(a) = t.shown.get(ai) {
                if a.at > now {
                    break;
                }
                let snap = Snapshot {
                    server_tick: a.tick,
                    part: 0,
                    part_count: 1,
                    last_processed_input: None,
                    origin: [0; 3],
                    own: None,
                    base_tick: None,
                    entities: BoundedVec::default(),
                    moved: BoundedVec::default(),
                    removed: BoundedVec::default(),
                };
                interp.on_snapshot(&snap, a.at);
                ai += 1;
            }
            if now >= Duration::from_secs(1)
                && let (Some(render), Some(latest)) =
                    (interp.render_tick(now), interp.buffer().latest_tick())
            {
                frames += 1;
                if render > latest as f64 {
                    holds += 1;
                }
            }
            now += Duration::from_micros(8_333);
        }
    }
    if frames == 0 {
        0.0
    } else {
        holds as f64 / frames as f64
    }
}

/// Why handshakes were retried (`clients` report).
#[derive(Debug, Default, Clone, Copy)]
struct RetryCauses {
    overloaded: u32,
    timeout: u32,
    other: u32,
}

impl RetryCauses {
    fn record(&mut self, e: &ClientError) {
        let slot = match e {
            ClientError::Rejected(sixm_proto::DisconnectCode::Overloaded) => &mut self.overloaded,
            ClientError::Timeout => &mut self.timeout,
            _ => &mut self.other,
        };
        *slot = slot.saturating_add(1);
    }

    fn add(&mut self, o: &Self) {
        self.overloaded = self.overloaded.saturating_add(o.overloaded);
        self.timeout = self.timeout.saturating_add(o.timeout);
        self.other = self.other.saturating_add(o.other);
    }
}

impl std::fmt::Display for RetryCauses {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} overloaded, {} timeout, {} other",
            self.overloaded, self.timeout, self.other
        )
    }
}
