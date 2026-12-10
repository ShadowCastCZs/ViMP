//! Network side of the adapter (safe): a background thread with the 6M
//! client. The game tick never waits on it: they only swap small values
//! through [`Shared`] under a short lock.
//!
//! Every server tick it sends the newest local state (`PlayerState`, client
//! movement mode) and publishes the other players' interpolated positions;
//! snapshots are acked as usual (deltas, protocol v7).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use sixm_client::interp::{Interpolator, SnapshotBuffer};
use sixm_client::{ClientConfig, RetryPolicy, connect_with_retry};
use sixm_proto::PlayerState;

use crate::config::GameConfig;

/// The local character as the game reports it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalState {
    pub position: [f32; 3],
    pub velocity: [f32; 3],
    pub heading: f32,
    pub in_vehicle: bool,
}

/// Another player to show.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RemotePlayer {
    pub key: (u32, u32),
    pub position: [f32; 3],
    pub heading: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Status {
    #[default]
    Connecting,
    Connected {
        entity: (u32, u32),
    },
    Failed(String),
}

/// What the game tick and the network thread exchange.
#[derive(Debug, Default)]
pub struct Shared {
    pub local: Option<LocalState>,
    pub remote: Vec<RemotePlayer>,
    /// Where the server holds our character (exact, from snapshots).
    pub own_server: Option<[f32; 3]>,
    pub status: Status,
    pub sent: u64,
    pub snapshots: u64,
}

pub type SharedState = Arc<Mutex<Shared>>;

pub fn lock(shared: &SharedState) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Heading (radians, `0..TAU`) of movement `(dx, dy)` in the game's
/// convention: 0 faces +y, growing counter-clockwise.
pub fn heading_of(dx: f32, dy: f32) -> f32 {
    (-dx).atan2(dy).rem_euclid(std::f32::consts::TAU)
}

/// The `PlayerState` for local state `l` with sequence number `seq`, or
/// `None` if the game reported something the protocol refuses (it would be
/// refused by the server anyway).
pub fn player_state(seq: u32, l: &LocalState) -> Option<PlayerState> {
    let clamp = |v: f32| v.clamp(-PlayerState::MAX_SPEED, PlayerState::MAX_SPEED);
    let msg = PlayerState {
        seq,
        position: l.position,
        velocity: l.velocity.map(clamp),
        heading: l.heading.rem_euclid(std::f32::consts::TAU),
        flags: if l.in_vehicle {
            PlayerState::FLAG_IN_VEHICLE
        } else {
            0
        },
    };
    sixm_proto::Message::validate(&msg).ok().map(|()| msg)
}

/// Starts the network thread; returns the shared state right away.
pub fn start(cfg: GameConfig, token: String, log: impl Fn(String) + Send + 'static) -> SharedState {
    let shared: SharedState = Arc::default();
    let out = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("sixm-game-net".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    lock(&out).status = Status::Failed(format!("runtime: {err}"));
                    return;
                }
            };
            rt.block_on(run(cfg, token, out, log));
        });
    if let Err(err) = spawned {
        lock(&shared).status = Status::Failed(format!("thread: {err}"));
    }
    shared
}

async fn run(cfg: GameConfig, token: String, shared: SharedState, log: impl Fn(String)) {
    let trusted_cert = match std::fs::read(&cfg.cert)
        .ok()
        .and_then(|pem| CertificateDer::from_pem_slice(&pem).ok())
    {
        Some(cert) => cert,
        None => {
            let msg = format!("cannot read certificate {}", cfg.cert.display());
            log(msg.clone());
            lock(&shared).status = Status::Failed(msg);
            return;
        }
    };
    let client_cfg = ClientConfig {
        server: cfg.server,
        server_name: "localhost".into(),
        trusted_cert,
        auth_token: token,
        client_build: concat!("sixm-game ", env!("CARGO_PKG_VERSION")).into(),
        timeout: Duration::from_secs(5),
    };
    loop {
        lock(&shared).status = Status::Connecting;
        match connect_with_retry(&client_cfg, &RetryPolicy::default()).await {
            Ok(conn) => {
                let own = (conn.welcome.entity_index, conn.welcome.entity_generation);
                log(format!("connected to {} as entity {own:?}", cfg.server));
                lock(&shared).status = Status::Connected { entity: own };
                let reason = session(conn, &shared).await;
                log(format!("connection ended: {reason}"));
                // Nothing the server said still holds.
                let mut s = lock(&shared);
                s.own_server = None;
                s.remote.clear();
            }
            Err(err) => {
                log(format!("connect failed: {err}"));
                lock(&shared).status = Status::Failed(err.to_string());
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// One connection: sends states, receives snapshots until it fails.
async fn session(mut conn: sixm_client::Connection, shared: &SharedState) -> String {
    let rate = conn.welcome.tick_rate_hz.max(1);
    let own = (conn.welcome.entity_index, conn.welcome.entity_generation);
    let period = Duration::from_nanos(1_000_000_000 / u64::from(rate));
    let start = Instant::now();
    let mut interp = Interpolator::new(
        rate,
        Interpolator::DEFAULT_DELAY_TICKS,
        SnapshotBuffer::DELTA_CAPACITY.max(64),
    );
    let mut headings: HashMap<(u32, u32), ([f32; 3], f32)> = HashMap::new();
    let mut last_acked = None;
    let mut rejected = 0u64;
    let mut seq = 0u32;
    let mut next = tokio::time::Instant::now();
    loop {
        if tokio::time::Instant::now() >= next {
            next += period;
            let local = lock(shared).local;
            if let Some(state) = local.and_then(|l| player_state(seq, &l)) {
                if let Err(err) = conn.raw.send_state(&state) {
                    return format!("send: {err}");
                }
                seq = seq.wrapping_add(1);
                lock(shared).sent += 1;
            }
            let remote = publish(&interp, start.elapsed(), own, &mut headings);
            lock(shared).remote = remote;
            continue;
        }
        let received = tokio::time::timeout_at(next, conn.raw.recv_snapshot(&mut rejected)).await;
        let Ok(received) = received else {
            continue; // time to send
        };
        match received {
            Ok((snap, _)) => {
                interp.on_snapshot(&snap, start.elapsed());
                let mut s = lock(shared);
                s.snapshots += 1;
                if let Some(own_state) = snap.own {
                    s.own_server = Some(own_state.position);
                }
                drop(s);
                if let Some(ack) = interp.buffer().ack()
                    && last_acked != Some(ack.last_tick)
                {
                    let _ = conn.raw.send_ack(&ack);
                    last_acked = Some(ack.last_tick);
                }
            }
            Err(err) => return format!("receive: {err}"),
        }
    }
}

/// Interpolated other players, with a heading from their movement.
fn publish(
    interp: &Interpolator,
    now: Duration,
    own: (u32, u32),
    headings: &mut HashMap<(u32, u32), ([f32; 3], f32)>,
) -> Vec<RemotePlayer> {
    let positions = interp.sample(now);
    headings.retain(|key, _| positions.contains_key(key));
    positions
        .into_iter()
        .filter(|(key, _)| *key != own)
        .map(|(key, position)| {
            let entry = headings.entry(key).or_insert((position, 0.0));
            let (dx, dy) = (position[0] - entry.0[0], position[1] - entry.0[1]);
            if dx * dx + dy * dy > 0.05 * 0.05 {
                *entry = (position, heading_of(dx, dy));
            }
            RemotePlayer {
                key,
                position,
                heading: entry.1,
            }
        })
        .collect()
}
