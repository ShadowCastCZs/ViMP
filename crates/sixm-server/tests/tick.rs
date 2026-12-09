//! Server-level tests: handshake through the validation layer, bounded
//! queues, hostile input, capacity limits and tick-time measurement.
//! Joining needs the dev test token, so these run with `--features dev-insecure`
//! (CI: `--all-features`).
#![cfg(feature = "dev-insecure")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::time::{Duration, Instant};

use sixm_proto::{BoundedString, Channel, Hello, PROTOCOL_VERSION, encode_frame};
use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::server::{ConnectError, ReceiveOutcome, Server};
use sixm_server::session::{DisconnectReason, SessionId, SessionLimits, SessionState};
use sixm_server::validation::Rejection;

const TOKEN: &str = "0123456789abcdef";

fn config(max_clients: u16) -> ServerConfig {
    ServerConfig {
        max_clients,
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    }
}

fn hello(version: u16) -> Vec<u8> {
    let msg = Hello {
        protocol_version: version,
        client_build: BoundedString::try_from("sixm-test").unwrap(),
        auth_token: BoundedString::try_from(TOKEN).unwrap(),
    };
    let mut buf = [0u8; 160];
    let n = encode_frame(&msg, &mut buf).unwrap();
    buf[..n].to_vec()
}

fn server(max_clients: u16, max_entities: u32) -> Server {
    Server::new(config(max_clients), SessionLimits::default(), max_entities)
}

fn join(server: &mut Server, now: Instant) -> SessionId {
    let id = server.connect(now).unwrap();
    assert_eq!(
        server.receive(id, Channel::Stream, &hello(PROTOCOL_VERSION), now),
        ReceiveOutcome::Accepted
    );
    id
}

#[test]
fn hello_joins_world_on_next_tick() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let id = join(&mut s, now);
    assert_eq!(s.session(id).unwrap().state, SessionState::Joining);
    assert_eq!(s.entity_count(), 0);

    s.tick();
    let session = s.session(id).unwrap();
    assert_eq!(session.state, SessionState::Active);
    let entity = s.entity(session.entity.unwrap()).unwrap();
    assert_eq!(entity.owner, Some(id));
}

#[test]
fn close_despawns_entity() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let id = join(&mut s, now);
    s.tick();
    let entity = s.session(id).unwrap().entity.unwrap();
    s.close(id);
    let report = s.tick();
    assert_eq!(
        report.disconnected,
        vec![(id, DisconnectReason::ClientClosed)]
    );
    assert!(s.entity(entity).is_none());
    assert_eq!(s.session_count(), 0);
    assert_eq!(
        s.receive(id, Channel::Stream, &hello(PROTOCOL_VERSION), now),
        ReceiveOutcome::UnknownSession
    );
}

#[test]
fn version_mismatch_disconnects() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let id = s.connect(now).unwrap();
    let out = s.receive(id, Channel::Stream, &hello(PROTOCOL_VERSION + 1), now);
    assert!(matches!(
        out,
        ReceiveOutcome::Rejected(Rejection::ProtocolVersionMismatch { .. })
    ));
    let report = s.tick();
    assert_eq!(
        report.disconnected,
        vec![(id, DisconnectReason::ProtocolVersionMismatch)]
    );
    assert_eq!(s.entity_count(), 0);
}

#[test]
fn garbage_flood_disconnects_without_touching_world() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let good = join(&mut s, now);
    let bad = s.connect(now).unwrap();
    let garbage: [&[u8]; 5] = [&[], &[0], &[0xFF; 3], &[1, 0xFF, 0xFF], &[1; 5000]];
    for bytes in garbage.iter().cycle().take(1000) {
        let _ = s.receive(bad, Channel::Stream, bytes, now);
    }
    let report = s.tick();
    assert_eq!(
        report.disconnected,
        vec![(bad, DisconnectReason::TooManyViolations)]
    );
    // The well-behaved session is unaffected.
    assert_eq!(s.session(good).unwrap().state, SessionState::Active);
    assert_eq!(s.entity_count(), 1);
    assert!(s.rejections() > 0);
}

#[test]
fn rate_limit_rejects_burst() {
    // Violation limit lifted so the rate limiter, not the violation counter,
    // is what stops the flood.
    let limits = SessionLimits {
        max_violations: u32::MAX,
        ..SessionLimits::default()
    };
    let mut s = Server::new(config(64), limits, 16);
    let now = Instant::now();
    let id = s.connect(now).unwrap();
    let burst = limits.rate_burst;
    let mut limited = 0;
    for _ in 0..(burst + 5) {
        if let ReceiveOutcome::Rejected(Rejection::RateLimited) =
            s.receive(id, Channel::Datagram, &[0x7F], now)
        {
            limited += 1;
        }
    }
    assert_eq!(limited, 5);
}

#[test]
fn violations_disconnect_before_rate_limit() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let id = s.connect(now).unwrap();
    for _ in 0..100 {
        let _ = s.receive(id, Channel::Datagram, &[0x7F], now);
    }
    assert_eq!(
        s.session(id).unwrap().pending_disconnect,
        Some(DisconnectReason::TooManyViolations)
    );
    assert_eq!(
        s.receive(id, Channel::Stream, &hello(PROTOCOL_VERSION), now),
        ReceiveOutcome::Rejected(Rejection::SessionClosing)
    );
}

#[test]
fn server_full_and_world_full() {
    let now = Instant::now();
    let mut s = server(2, 1);
    let a = join(&mut s, now);
    let b = join(&mut s, now);
    assert_eq!(s.connect(now), Err(ConnectError::ServerFull));
    let report = s.tick();
    // Only one entity fits; the second join is refused, not panicked.
    assert_eq!(s.entity_count(), 1);
    assert_eq!(s.session(a).unwrap().state, SessionState::Active);
    assert_eq!(report.disconnected, vec![(b, DisconnectReason::WorldFull)]);
}

#[test]
fn inbox_overflow_is_bounded_and_fatal() {
    let limits = SessionLimits {
        inbox_capacity: 0,
        ..SessionLimits::default()
    };
    let mut s = Server::new(config(64), limits, 16);
    let now = Instant::now();
    let id = s.connect(now).unwrap();
    assert_eq!(
        s.receive(id, Channel::Stream, &hello(PROTOCOL_VERSION), now),
        ReceiveOutcome::Rejected(Rejection::InboxFull)
    );
    let report = s.tick();
    assert_eq!(
        report.disconnected,
        vec![(id, DisconnectReason::InboxOverflow)]
    );
}

/// M1 acceptance: tick time (mean, p95, p99) is measured with 64 joined
/// sessions over 300 ticks. There is no gameplay message yet, so this is the
/// baseline cost of the tick skeleton, not a load test (that is M7).
/// Prints the summary (`cargo test -p sixm-server --test tick -- --nocapture`).
#[test]
fn tick_time_with_64_sessions() {
    let now = Instant::now();
    let mut s = server(64, 4096);
    // Join in batches: at most `max_pending_handshakes` may be pending at once.
    for _ in 0..64 {
        join(&mut s, now);
        s.tick_at(now);
    }
    assert_eq!(s.entity_count(), 64);

    for _ in 0..300 {
        s.tick();
    }
    assert_eq!(s.session_count(), 64);
    let summary = s.tick_summary().unwrap();
    println!(
        "64 sessions, {} ticks: mean {:?}, p95 {:?}, p99 {:?}, max {:?}, overruns {}",
        summary.count,
        summary.mean,
        summary.p95,
        summary.p99,
        summary.max,
        s.overruns()
    );
    let budget = Duration::from_millis(33);
    assert!(
        summary.p99 < budget / 2,
        "p99 {:?} over 50 % budget",
        summary.p99
    );
}

/// Regression (security review, krok 2): sessions that never send `Hello`
/// must not hold slots forever.
#[test]
fn handshake_timeout_disconnects_silent_sessions() {
    let now = Instant::now();
    let mut s = server(4, 16);
    let silent = s.connect(now).unwrap();
    let good = join(&mut s, now);
    s.tick_at(now);
    let timeout = SessionLimits::default().handshake_timeout;

    let report = s.tick_at(now + timeout);
    assert!(report.disconnected.is_empty(), "not yet expired");
    let report = s.tick_at(now + timeout + Duration::from_millis(1));
    assert_eq!(
        report.disconnected,
        vec![(silent, DisconnectReason::HandshakeTimeout)]
    );
    // An active session is never subject to the handshake timeout.
    assert_eq!(s.session(good).unwrap().state, SessionState::Active);
}

/// Regression (security review, krok 2): unverified connections cannot
/// occupy all `max_clients` slots.
#[test]
fn pending_handshakes_are_capped() {
    let now = Instant::now();
    let pending_cap = SessionLimits::default().max_pending_handshakes;
    let mut s = server(64, 64);
    for _ in 0..pending_cap {
        s.connect(now).unwrap();
    }
    assert_eq!(s.connect(now), Err(ConnectError::TooManyPendingHandshakes));
    assert!(s.session_count() < 64);
    // After they time out, slots are free again.
    s.tick_at(now + SessionLimits::default().handshake_timeout + Duration::from_secs(1));
    assert_eq!(s.session_count(), 0);
    assert!(s.connect(now).is_ok());
}

/// More entities than fit one datagram: the snapshot is split into parts,
/// each within the datagram limit, together carrying every entity once.
#[test]
fn snapshot_splits_into_datagram_parts() {
    use sixm_proto::frame::MAX_DATAGRAM_FRAME;
    use sixm_proto::{Direction, Snapshot, decode_frame};

    let now = Instant::now();
    let mut s = server(64, 64);
    let mut ids = Vec::new();
    for _ in 0..6 {
        for _ in 0..10 {
            ids.push(join(&mut s, now));
        }
        s.tick();
    }
    let _ = s.take_outgoing();
    s.tick();
    let out = s.take_outgoing();
    let first = ids[0];
    let mut parts = Vec::new();
    for o in out.iter().filter(|o| o.session == first) {
        assert_eq!(o.channel, Channel::Datagram);
        assert!(o.frame.len() <= MAX_DATAGRAM_FRAME);
        let frame = decode_frame(&o.frame, Channel::Datagram, Direction::ServerToClient).unwrap();
        parts.push(frame.decode::<Snapshot>().unwrap());
    }
    assert_eq!(parts.len(), 2, "60 entities / 48 per part");
    assert!(
        parts
            .iter()
            .all(|p| p.part_count == 2 && p.server_tick == parts[0].server_tick)
    );
    let mut keys: Vec<_> = parts
        .iter()
        .flat_map(|p| {
            p.entities
                .as_slice()
                .iter()
                .map(|e| (e.entity_index, e.entity_generation))
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), 60);
    // Every active session gets the same number of parts.
    assert_eq!(out.len(), 60 * 2);
    assert_eq!(s.snapshot_truncations(), 0);
}
