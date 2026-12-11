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

    // More players than one part holds (`Snapshot::MAX_ENTITIES`), all in
    // one point so each quantized entry is tiny: the count cap splits.
    const PLAYERS: usize = 150;
    let now = Instant::now();
    // No byte budget: this is about splitting, not prioritizing.
    let limits = SessionLimits {
        snapshot_budget_bps: u32::MAX,
        ..SessionLimits::default()
    };
    let mut s = Server::new(config(PLAYERS as u16), limits, PLAYERS as u32);
    let mut ids = Vec::new();
    while ids.len() < PLAYERS {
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
    assert_eq!(parts.len(), 2, "150 entities / 128 per part");
    assert!(
        parts
            .iter()
            .all(|p| p.part_count == 2 && p.server_tick == parts[0].server_tick)
    );
    let mut keys: Vec<_> = parts
        .iter()
        .flat_map(|p| p.states().map(|e| (e.entity_index, e.entity_generation)))
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), PLAYERS);
    // Own entity exact in part 0 only.
    assert!(parts[0].own.is_some() && parts[1].own.is_none());
    // Every active session gets the same number of parts.
    assert_eq!(out.len(), PLAYERS * 2);
    assert_eq!(s.snapshot_truncations(), 0);
}

mod aoi {
    use super::*;
    use sixm_proto::{Direction, Snapshot, decode_frame};
    use sixm_server::entity::EntityId;

    fn aoi_server(max_clients: u16, radius: f32) -> Server {
        let cfg = ServerConfig {
            aoi_radius_m: radius,
            ..config(max_clients)
        };
        // No byte budget: these tests check who is in the view.
        let limits = SessionLimits {
            snapshot_budget_bps: u32::MAX,
            ..SessionLimits::default()
        };
        Server::new(cfg, limits, 4096)
    }

    /// Joins `n` sessions (respecting the pending-handshake cap) and returns
    /// them with their entities.
    fn join_many(s: &mut Server, n: usize) -> Vec<(SessionId, EntityId)> {
        let now = Instant::now();
        let mut ids = Vec::new();
        while ids.len() < n {
            for _ in 0..(n - ids.len()).min(16) {
                ids.push(join(s, now));
            }
            s.tick();
        }
        let _ = s.take_outgoing();
        ids.into_iter()
            .map(|id| (id, s.session(id).unwrap().entity.unwrap()))
            .collect()
    }

    /// Entities each session receives in the next tick, in snapshot order.
    fn views(s: &mut Server) -> std::collections::HashMap<SessionId, Vec<(u32, u32)>> {
        s.tick();
        let mut out: std::collections::HashMap<SessionId, Vec<(u32, u32)>> = Default::default();
        for o in s.take_outgoing() {
            if o.channel != Channel::Datagram {
                continue;
            }
            let frame =
                decode_frame(&o.frame, Channel::Datagram, Direction::ServerToClient).unwrap();
            let snap = frame.decode::<Snapshot>().unwrap();
            out.entry(o.session)
                .or_default()
                .extend(snap.states().map(|e| (e.entity_index, e.entity_generation)));
        }
        out
    }

    fn key(e: EntityId) -> (u32, u32) {
        (e.index, e.generation)
    }

    /// ROADMAP Úloha 1, krok 6: a position change replicates only to clients
    /// whose area of interest contains the entity.
    #[test]
    fn position_change_replicates_only_within_radius() {
        let mut s = aoi_server(8, 150.0);
        let ids = join_many(&mut s, 3);
        let [(a, ea), (b, eb), (c, ec)] = [ids[0], ids[1], ids[2]];
        assert!(s.set_entity_position(ea, [0.0, 0.0, 0.0]));
        assert!(s.set_entity_position(eb, [150.0, 0.0, 0.0])); // exactly on the edge
        assert!(s.set_entity_position(ec, [0.0, 0.0, 1000.0]));

        let v = views(&mut s);
        assert_eq!(v[&a], vec![key(ea), key(eb)]);
        assert_eq!(v[&b], vec![key(eb), key(ea)]);
        assert_eq!(v[&c], vec![key(ec)], "far client sees only itself");

        // C moves next to A: now A and B see it, C sees them.
        assert!(s.set_entity_position(ec, [0.0, 0.0, 50.0]));
        // B leaves A's area.
        assert!(s.set_entity_position(eb, [150.1, 0.0, 0.0]));
        let mut v = views(&mut s);
        for list in v.values_mut() {
            list[1..].sort_unstable();
        }
        assert_eq!(v[&a], vec![key(ea), key(ec)]);
        // B (150.1, 0, 0) and C (0, 0, 50) are ~158 m apart: B sees nobody.
        assert_eq!(v[&b], vec![key(eb)]);
        assert_eq!(v[&c], vec![key(ec), key(ea)]);
    }

    #[test]
    fn rejects_invalid_positions() {
        let mut s = aoi_server(4, 150.0);
        let ids = join_many(&mut s, 1);
        let e = ids[0].1;
        for bad in [f32::NAN, f32::INFINITY, sixm_proto::MAX_COORD * 2.0] {
            assert!(!s.set_entity_position(e, [bad, 0.0, 0.0]));
        }
        assert_eq!(s.entity(e).unwrap().position, [0.0; 3]);
        let gone = EntityId {
            index: 999,
            generation: 0,
        };
        assert!(!s.set_entity_position(gone, [1.0, 0.0, 0.0]));
    }

    /// More visible entities than one snapshot carries: own entity first,
    /// then the nearest ones; the truncation is counted.
    #[test]
    fn crowded_view_keeps_nearest() {
        let max = sixm_server::server::MAX_VISIBLE;
        let n = max + 32;
        let mut s = aoi_server(1024, 10_000.0);
        let ids = join_many(&mut s, n);
        // Observer is the last joined entity, everyone else on a line.
        let (observer, own) = ids[n - 1];
        for (i, (_, e)) in ids.iter().enumerate() {
            #[allow(clippy::cast_precision_loss)]
            let x = if *e == own { 0.0 } else { (i + 1) as f32 };
            assert!(s.set_entity_position(*e, [x, 0.0, 0.0]));
        }
        let before = s.snapshot_truncations();
        let v = views(&mut s);
        let seen = &v[&observer];
        assert_eq!(seen.len(), max);
        assert_eq!(seen[0], key(own));
        let expected: std::collections::HashSet<_> =
            ids[..max - 1].iter().map(|(_, e)| key(*e)).collect();
        let got: std::collections::HashSet<_> = seen[1..].iter().copied().collect();
        assert_eq!(got, expected, "the nearest entities are kept");
        assert!(s.snapshot_truncations() > before);
    }
}

mod snapshot_ack {
    use super::*;
    use sixm_proto::SnapshotAck;

    fn ack_bytes(last_tick: u64, history: u32) -> Vec<u8> {
        let mut buf = [0u8; 32];
        let n = encode_frame(&SnapshotAck { last_tick, history }, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    /// Joined session that has been sent snapshots up to the returned tick.
    fn active(s: &mut Server, now: Instant) -> (SessionId, u64) {
        let id = join(s, now);
        s.tick();
        s.tick();
        let _ = s.take_outgoing();
        let sent = s.session(id).unwrap().last_sent_tick.unwrap();
        (id, sent)
    }

    #[test]
    fn valid_ack_is_recorded_and_lag_reported() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let (id, sent) = active(&mut s, now);
        assert_eq!(s.ack_lag(id), None);
        assert_eq!(
            s.receive(id, Channel::Datagram, &ack_bytes(sent, 0b1), now),
            ReceiveOutcome::Accepted
        );
        s.tick();
        let acked = s.session(id).unwrap().acked.unwrap();
        assert_eq!((acked.last_tick, acked.history), (sent, 0b1));
        assert_eq!(s.ack_lag(id), Some(1), "one more snapshot sent since");
    }

    #[test]
    fn ack_before_joining_is_rejected() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = join(&mut s, now); // Joining, nothing sent yet
        assert!(matches!(
            s.receive(id, Channel::Datagram, &ack_bytes(0, 0), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
    }

    #[test]
    fn ack_for_unsent_tick_is_a_violation() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let (id, sent) = active(&mut s, now);
        assert_eq!(
            s.receive(id, Channel::Datagram, &ack_bytes(sent + 1, 0), now),
            ReceiveOutcome::Rejected(Rejection::AckForUnsentTick)
        );
        assert_eq!(
            s.receive(id, Channel::Datagram, &ack_bytes(u64::MAX, 0), now),
            ReceiveOutcome::Rejected(Rejection::AckForUnsentTick)
        );
        assert_eq!(s.session(id).unwrap().violations, 2);
        s.tick();
        assert_eq!(s.session(id).unwrap().acked, None);
    }

    #[test]
    fn reordered_and_replayed_acks_are_harmless() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let (id, sent) = active(&mut s, now);
        for ack in [
            ack_bytes(sent, 0),
            ack_bytes(sent - 1, 0),
            ack_bytes(sent, 0),
        ] {
            assert_eq!(
                s.receive(id, Channel::Datagram, &ack, now),
                ReceiveOutcome::Accepted
            );
        }
        s.tick();
        let session = s.session(id).unwrap();
        assert_eq!(session.acked.unwrap().last_tick, sent);
        assert_eq!(session.violations, 0, "stale acks are not violations");
    }

    #[test]
    fn ack_rate_is_limited() {
        let now = Instant::now();
        let limits = SessionLimits {
            ack_rate_per_sec: 10,
            ack_burst: 5,
            ..SessionLimits::default()
        };
        let mut s = Server::new(config(4), limits, 16);
        let (id, sent) = active(&mut s, now);
        let outcomes: Vec<_> = (0..6)
            .map(|_| s.receive(id, Channel::Datagram, &ack_bytes(sent, 0), now))
            .collect();
        assert!(outcomes[..5].iter().all(|o| *o == ReceiveOutcome::Accepted));
        assert_eq!(
            outcomes[5],
            ReceiveOutcome::Rejected(Rejection::AckRateLimited)
        );
        // Over-budget datagrams are dropped, not counted as violations.
        assert_eq!(s.session(id).unwrap().violations, 0);
        assert_eq!(s.datagram_drops(), 1);
    }

    #[test]
    fn malformed_acks_are_rejected() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let (id, sent) = active(&mut s, now);
        let good = ack_bytes(sent, 0);
        // Wrong channel, truncated, trailing byte.
        assert!(matches!(
            s.receive(id, Channel::Stream, &good, now),
            ReceiveOutcome::Rejected(Rejection::Proto(_))
        ));
        assert!(matches!(
            s.receive(id, Channel::Datagram, &good[..good.len() - 1], now),
            ReceiveOutcome::Rejected(Rejection::Proto(_))
        ));
        let mut long = good.clone();
        long.push(0);
        assert!(matches!(
            s.receive(id, Channel::Datagram, &long, now),
            ReceiveOutcome::Rejected(Rejection::Proto(_))
        ));
        s.tick();
        assert_eq!(s.session(id).unwrap().acked, None);
    }
}

/// `PlayerInput` (protocol v5): state, ranges, sequence order, budgets, the
/// bounded queue and one applied input per tick.
mod player_input {
    use super::*;
    use sixm_proto::{BoundedVec, InputCmd, MessageType, PlayerInput, SnapshotAck};

    fn input_bytes(newest_seq: u32, xs: &[i8]) -> Vec<u8> {
        let msg = PlayerInput {
            newest_seq,
            inputs: BoundedVec::try_from(
                xs.iter()
                    .map(|&x| InputCmd { x, y: 0, flags: 0 })
                    .collect::<Vec<_>>(),
            )
            .unwrap(),
        };
        let mut buf = [0u8; 32];
        let n = encode_frame(&msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    fn active(s: &mut Server, now: Instant) -> SessionId {
        let id = join(s, now);
        s.tick();
        let _ = s.take_outgoing();
        id
    }

    /// Sequence numbers applied, one entry per tick that applied one.
    fn applied(s: &mut Server, id: SessionId, ticks: usize) -> Vec<u32> {
        let mut out = Vec::new();
        let mut last = s.session(id).unwrap().last_processed_input;
        for _ in 0..ticks {
            s.tick();
            let now = s.session(id).unwrap().last_processed_input;
            if now != last {
                out.push(now.unwrap());
                last = now;
            }
        }
        out
    }

    #[test]
    fn inputs_queue_once_in_order() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        // Newest first on the wire; 0 then 1 then 2 with redundancy.
        for bytes in [
            input_bytes(0, &[10]),
            input_bytes(1, &[11, 10]),
            input_bytes(2, &[12, 11, 10]),
        ] {
            assert_eq!(
                s.receive(id, Channel::Datagram, &bytes, now),
                ReceiveOutcome::Accepted
            );
        }
        assert_eq!(
            applied(&mut s, id, 6),
            vec![0, 1, 2],
            "one per tick, in order"
        );
        assert_eq!(s.session(id).unwrap().violations, 0);
    }

    #[test]
    fn lost_datagram_is_recovered_from_redundancy() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        s.receive(id, Channel::Datagram, &input_bytes(0, &[1]), now);
        // Datagrams with 1 and 2 were lost; 3 carries 3, 2, 1.
        s.receive(id, Channel::Datagram, &input_bytes(3, &[4, 3, 2, 1]), now);
        assert_eq!(applied(&mut s, id, 6), vec![0, 1, 2, 3]);
    }

    #[test]
    fn stale_and_replayed_inputs_are_dropped_not_punished() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        let first = input_bytes(5, &[5, 4]);
        assert_eq!(
            s.receive(id, Channel::Datagram, &first, now),
            ReceiveOutcome::Accepted
        );
        for old in [first.clone(), input_bytes(4, &[4]), input_bytes(1, &[1, 0])] {
            assert_eq!(
                s.receive(id, Channel::Datagram, &old, now),
                ReceiveOutcome::Rejected(Rejection::InputStale)
            );
        }
        assert_eq!(s.session(id).unwrap().violations, 0);
        assert_eq!(s.datagram_drops(), 3);
        assert_eq!(applied(&mut s, id, 4), vec![4, 5]);
    }

    #[test]
    fn huge_sequence_jump_is_a_violation() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        let gap = SessionLimits::default().max_input_seq_gap;
        // The first input must start near 0.
        assert_eq!(
            s.receive(id, Channel::Datagram, &input_bytes(gap, &[1]), now),
            ReceiveOutcome::Rejected(Rejection::InputSeqJump)
        );
        assert!(matches!(
            s.receive(id, Channel::Datagram, &input_bytes(gap - 1, &[1]), now),
            ReceiveOutcome::Accepted
        ));
        assert_eq!(
            s.receive(id, Channel::Datagram, &input_bytes(u32::MAX, &[1]), now),
            ReceiveOutcome::Rejected(Rejection::InputSeqJump)
        );
        assert_eq!(s.session(id).unwrap().violations, 2);
    }

    #[test]
    fn input_before_active_is_rejected() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = s.connect(now).unwrap();
        assert!(matches!(
            s.receive(id, Channel::Datagram, &input_bytes(0, &[1]), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
        let id = join(&mut s, now); // Joining
        assert!(matches!(
            s.receive(id, Channel::Datagram, &input_bytes(0, &[1]), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
    }

    #[test]
    fn out_of_range_input_is_rejected_on_the_wire() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        for raw in [
            vec![MessageType::PlayerInput as u8, 0, 1, 0x80, 0, 0], // x = -128
            vec![MessageType::PlayerInput as u8, 0, 1, 0, 0, 0x02], // unknown flag
            vec![MessageType::PlayerInput as u8, 0, 0],             // no inputs
            vec![MessageType::PlayerInput as u8, 0, 1, 0, 0],       // truncated
        ] {
            assert!(
                matches!(
                    s.receive(id, Channel::Datagram, &raw, now),
                    ReceiveOutcome::Rejected(Rejection::Proto(_))
                ),
                "{raw:?}"
            );
        }
        // On the stream the type is invalid.
        assert!(matches!(
            s.receive(id, Channel::Stream, &input_bytes(0, &[1]), now),
            ReceiveOutcome::Rejected(Rejection::Proto(_))
        ));
        assert_eq!(s.session(id).unwrap().violations, 5);
        assert!(applied(&mut s, id, 3).is_empty());
    }

    #[test]
    fn input_flood_is_dropped_and_queue_stays_bounded() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        let limits = SessionLimits::default();
        let mut accepted = 0u32;
        for seq in 0..200u32 {
            if s.receive(id, Channel::Datagram, &input_bytes(seq, &[1]), now)
                == ReceiveOutcome::Accepted
            {
                accepted += 1;
            }
        }
        assert_eq!(accepted, limits.input_burst, "own budget");
        assert_eq!(s.session(id).unwrap().violations, 0, "not punished");
        assert_eq!(s.session(id).unwrap().pending_disconnect, None);
        // The tick applies `commands_per_tick` commands; the queue never
        // holds more than `max_pending_inputs`, the oldest go first.
        for _ in 0..10 {
            s.tick();
            assert!(s.session(id).unwrap().pending_inputs.len() <= limits.max_pending_inputs);
        }
        let last = s.session(id).unwrap().pending_inputs.back().copied();
        assert_eq!(last.map(|(seq, _)| seq), Some(accepted - 1), "newest kept");
        assert!(s.input_overflows() > 0);
    }

    #[test]
    fn acks_and_inputs_at_tick_rate_do_not_starve_each_other() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        s.tick();
        let sent = s.session(id).unwrap().last_sent_tick.unwrap();
        let mut buf = [0u8; 32];
        let n = encode_frame(
            &SnapshotAck {
                last_tick: sent,
                history: 0,
            },
            &mut buf,
        )
        .unwrap();
        // One second of both at 30 Hz arrives at once (burst after loss).
        for seq in 0..30u32 {
            assert_eq!(
                s.receive(id, Channel::Datagram, &buf[..n], now),
                ReceiveOutcome::Accepted
            );
            assert_eq!(
                s.receive(id, Channel::Datagram, &input_bytes(seq, &[1]), now),
                ReceiveOutcome::Accepted
            );
        }
        assert_eq!(s.datagram_drops(), 0);
    }

    fn own_position(s: &Server, id: SessionId) -> [f32; 3] {
        let entity = s.session(id).unwrap().entity.unwrap();
        s.entity(entity).unwrap().position
    }

    #[test]
    fn snapshot_reports_last_processed_input() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        s.tick();
        let _ = s.take_outgoing();
        s.receive(id, Channel::Datagram, &input_bytes(0, &[1]), now);
        s.tick();
        let out = s.take_outgoing();
        let frame = out
            .iter()
            .find(|o| o.session == id && o.channel == Channel::Datagram)
            .unwrap();
        let snap = sixm_proto::decode_frame(
            &frame.frame,
            Channel::Datagram,
            sixm_proto::Direction::ServerToClient,
        )
        .unwrap()
        .decode::<sixm_proto::Snapshot>()
        .unwrap();
        assert_eq!(snap.last_processed_input, Some(0));
        // The snapshot shows the position after that input.
        let own = snap.own.unwrap().position;
        assert_eq!(own, own_position(&s, id));
        assert!(own[0] > 0.0);
    }

    #[test]
    fn movement_matches_the_shared_step() {
        use sixm_movement::{MoveInput, MoveParams, MoveState, step};
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        let params = MoveParams::for_tick_rate(30).unwrap();
        let mut expected = MoveState {
            position: own_position(&s, id),
        };
        let xs: [i8; 4] = [127, -60, 0, 33];
        for (seq, &x) in (0u32..).zip(&xs) {
            s.receive(id, Channel::Datagram, &input_bytes(seq, &[x]), now);
            s.tick();
            expected = step(expected, MoveInput::new(x, 0, 0).unwrap(), &params);
            assert_eq!(own_position(&s, id), expected.position, "bit-identical");
        }
        // No input: the player stays.
        s.tick();
        assert_eq!(own_position(&s, id), expected.position);
    }

    /// Sending many inputs at once gives no extra speed: at most one input
    /// per tick moves the player.
    #[test]
    fn faster_inputs_do_not_move_faster() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = active(&mut s, now);
        let start = own_position(&s, id);
        let mut seq = 0u32;
        for _ in 0..10 {
            // Ten ticks' worth of full-speed sprint inputs per tick.
            for _ in 0..10 {
                s.receive(id, Channel::Datagram, &sprint_bytes(seq), now);
                seq += 1;
            }
            s.tick();
        }
        let p = sixm_movement::MoveParams::for_tick_rate(30).unwrap();
        let moved = own_position(&s, id)[0] - start[0];
        assert!(moved <= 10.0 * p.sprint_speed_mps * p.dt + 1e-4, "{moved}");
        assert!(moved > 0.0);
    }

    fn sprint_bytes(seq: u32) -> Vec<u8> {
        let msg = PlayerInput {
            newest_seq: seq,
            inputs: BoundedVec::try_from(vec![InputCmd {
                x: 127,
                y: 0,
                flags: InputCmd::FLAG_SPRINT,
            }])
            .unwrap(),
        };
        let mut buf = [0u8; 32];
        let n = encode_frame(&msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }
}

/// SECURITY.md §6 / H16: the violation score decays over time.
mod violation_score {
    use super::*;

    const GARBAGE: &[u8] = &[0x7F];

    #[test]
    fn rare_mistakes_are_forgiven() {
        let start = Instant::now();
        let mut s = server(4, 16);
        let id = join(&mut s, start);
        let decay = SessionLimits::default().violation_decay;
        // One bad message per decay interval for a long time.
        for i in 0..100u32 {
            let at = start + decay * i;
            assert!(matches!(
                s.receive(id, Channel::Stream, GARBAGE, at),
                ReceiveOutcome::Rejected(_)
            ));
            assert!(s.session(id).unwrap().violations <= 1, "at {i}");
            assert_eq!(s.session(id).unwrap().pending_disconnect, None);
        }
    }

    #[test]
    fn a_burst_still_disconnects() {
        let now = Instant::now();
        let mut s = server(4, 16);
        let id = join(&mut s, now);
        let max = SessionLimits::default().max_violations;
        for i in 0..=max {
            s.receive(
                id,
                Channel::Stream,
                GARBAGE,
                now + Duration::from_millis(u64::from(i)),
            );
        }
        assert_eq!(
            s.session(id).unwrap().pending_disconnect,
            Some(DisconnectReason::TooManyViolations)
        );
    }

    #[test]
    fn slow_steady_abuse_still_disconnects() {
        // Two violations per decay interval outpace the decay of one.
        let start = Instant::now();
        let mut s = server(4, 16);
        let id = join(&mut s, start);
        let decay = SessionLimits::default().violation_decay;
        let mut disconnected_at = None;
        for i in 0..40u32 {
            let at = start + decay / 2 * i;
            s.receive(id, Channel::Stream, GARBAGE, at);
            if s.session(id).unwrap().pending_disconnect.is_some() {
                disconnected_at = Some(i);
                break;
            }
        }
        assert!(
            disconnected_at.is_some(),
            "net +1 per interval reaches the limit"
        );
    }
}

/// Tick-time benchmark of snapshot building (AOI + encoding) for many
/// players. Run: `cargo test --profile perf -p sixm-server --features
/// dev-insecure --test tick aoi_benchmark -- --ignored --nocapture`.
mod aoi_benchmark {
    use super::*;

    fn world(players: u16, spread_m: f32) -> (Server, Vec<SessionId>) {
        world_with(players, spread_m, SessionLimits::default())
    }

    fn world_with(players: u16, spread_m: f32, limits: SessionLimits) -> (Server, Vec<SessionId>) {
        let mut s = Server::new(config(players), limits, u32::from(players));
        let now = Instant::now();
        let mut ids = Vec::new();
        while ids.len() < usize::from(players) {
            for _ in 0..16 {
                if ids.len() == usize::from(players) {
                    break;
                }
                ids.push(join(&mut s, now));
            }
            s.tick();
            let _ = s.take_outgoing();
        }
        // Deterministic spread over a square (golden-ratio sequence).
        for (i, id) in ids.iter().enumerate() {
            let entity = s.session(*id).unwrap().entity.unwrap();
            let u = (i as f32 * 0.618_034).fract() - 0.5;
            let v = (i as f32 * 0.754_878).fract() - 0.5;
            assert!(s.set_entity_position(entity, [u * spread_m, v * spread_m, 0.0]));
        }
        (s, ids)
    }

    #[test]
    #[ignore = "benchmark"]
    fn aoi_benchmark() {
        for players in [64u16, 256, 1024] {
            for (name, spread) in [("1000 m", 1000.0), ("300 m", 300.0), ("point", 0.0)] {
                let (mut s, _) = world(players, spread);
                let mut times = Vec::new();
                let mut bytes = 0usize;
                for _ in 0..60 {
                    let t = Instant::now();
                    s.tick();
                    times.push(t.elapsed());
                    bytes += s
                        .take_outgoing()
                        .iter()
                        .map(|o| o.frame.len())
                        .sum::<usize>();
                }
                times.sort_unstable();
                let p50 = times[times.len() / 2];
                let p99 = times[times.len() * 99 / 100];
                println!(
                    "AOI {players:>5} players {name:>7}: tick p50 {:>8.1} us, p99 {:>8.1} us, {:>6} B/tick per client",
                    p50.as_secs_f64() * 1e6,
                    p99.as_secs_f64() * 1e6,
                    bytes / 60 / usize::from(players)
                );
            }
        }
    }

    /// Úloha 4, krok 3: cost and size of delta snapshots against full ones.
    /// Every player moves a little each tick (worst case for deltas: all
    /// entities "moved"), or only every 8th does; every client acks the
    /// tick it just got (no loss).
    #[test]
    #[ignore = "benchmark"]
    fn delta_benchmark() {
        use sixm_proto::SnapshotAck;
        for players in [64u16, 1024] {
            for (name, spread) in [("300 m", 300.0), ("point", 0.0)] {
                for moving_every in [1usize, 8] {
                    let default_budget = SessionLimits::default().snapshot_budget_bps;
                    for (mode, history, budget) in [
                        ("full ", 0usize, u32::MAX),
                        ("delta", 32, u32::MAX),
                        ("budgt", 32, default_budget),
                    ] {
                        let limits = SessionLimits {
                            delta_history: history,
                            snapshot_budget_bps: budget,
                            ..SessionLimits::default()
                        };
                        let (mut s, ids) = world_with(players, spread, limits);
                        let entities: Vec<_> = ids
                            .iter()
                            .map(|id| s.session(*id).unwrap().entity.unwrap())
                            .collect();
                        let mut now = Instant::now();
                        let mut times = Vec::new();
                        let mut bytes = 0usize;
                        for t in 0..90usize {
                            for (i, e) in entities.iter().enumerate() {
                                if (i + t) % moving_every == 0 {
                                    let p = s.entity(*e).unwrap().position;
                                    s.set_entity_position(*e, [p[0] + 0.17, p[1] - 0.05, p[2]]);
                                }
                            }
                            let start = Instant::now();
                            s.tick();
                            times.push(start.elapsed());
                            let out = s.take_outgoing();
                            if t >= 30 {
                                bytes += out.iter().map(|o| o.frame.len()).sum::<usize>();
                            }
                            now += Duration::from_millis(33);
                            let tick = s.tick_count();
                            for id in &ids {
                                let mut buf = [0u8; 32];
                                let ack = SnapshotAck {
                                    last_tick: tick,
                                    history: 0,
                                };
                                let n = encode_frame(&ack, &mut buf).unwrap();
                                s.receive(*id, Channel::Datagram, &buf[..n], now);
                            }
                        }
                        let times = &mut times[30..];
                        times.sort_unstable();
                        let p50 = times[times.len() / 2];
                        let p99 = times[times.len() * 99 / 100];
                        println!(
                            "DELTA {players:>5} {name:>6} moving 1/{moving_every} {mode}: tick p50 {:>8.1} us, p99 {:>8.1} us, {:>6} B/tick per client",
                            p50.as_secs_f64() * 1e6,
                            p99.as_secs_f64() * 1e6,
                            bytes / 60 / usize::from(players)
                        );
                    }
                }
            }
        }
    }
}

/// Úloha 4, krok 3: delta snapshots against the client's acks (protocol v7).
mod delta {
    use std::collections::{HashMap, VecDeque};

    use super::*;
    use sixm_client::interp::SnapshotBuffer;
    use sixm_proto::{Direction, Snapshot, SnapshotAck, decode_frame, dequantize, quantize};

    fn ack_bytes(last_tick: u64) -> Vec<u8> {
        let mut buf = [0u8; 32];
        let ack = SnapshotAck {
            last_tick,
            history: 0,
        };
        let n = encode_frame(&ack, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    /// Snapshot parts (with their frame size) per session for one tick.
    fn tick_snaps(s: &mut Server) -> HashMap<SessionId, Vec<(Snapshot, usize)>> {
        s.tick();
        let mut out: HashMap<SessionId, Vec<(Snapshot, usize)>> = HashMap::new();
        for o in s.take_outgoing() {
            if o.channel != Channel::Datagram {
                continue;
            }
            let frame =
                decode_frame(&o.frame, Channel::Datagram, Direction::ServerToClient).unwrap();
            let snap = frame.decode::<Snapshot>().unwrap();
            out.entry(o.session)
                .or_default()
                .push((snap, o.frame.len()));
        }
        out
    }

    fn bytes(parts: &[(Snapshot, usize)]) -> usize {
        parts.iter().map(|(_, n)| n).sum()
    }

    /// The server sends a delta against the newest acked tick it still
    /// keeps, and a full snapshot without one: never acked, base expired, or
    /// acked tick no longer in its history. Memory stays bounded meanwhile.
    #[test]
    fn deltas_follow_acks_and_fall_back_to_full() {
        let now = Instant::now();
        let mut s = server(8, 64);
        let ids: Vec<SessionId> = (0..4).map(|_| join(&mut s, now)).collect();
        let (a, b) = (ids[0], ids[1]);
        let first = tick_snaps(&mut s);
        assert!(first[&a].iter().all(|(p, _)| p.base_tick.is_none()));
        let t = first[&a][0].0.server_tick;
        assert_eq!(
            s.receive(a, Channel::Datagram, &ack_bytes(t), now),
            ReceiveOutcome::Accepted
        );

        let next = tick_snaps(&mut s);
        let delta = &next[&a];
        assert!(delta.iter().all(|(p, _)| p.base_tick == Some(t)));
        assert!(next[&b].iter().all(|(p, _)| p.base_tick.is_none()));
        // Nothing moved: the delta carries only the own entity.
        assert!(
            delta
                .iter()
                .all(|(p, _)| p.entities.is_empty() && p.moved.is_empty() && p.removed.is_empty())
        );
        assert!(bytes(delta) < bytes(&first[&a]), "delta is smaller");
        assert!(s.delta_snapshots() >= 1);

        // No further acks: the base ages out of the history, then full.
        let mut last = next;
        for _ in 0..Snapshot::MAX_BASE_AGE + 2 {
            last = tick_snaps(&mut s);
            for id in [a, b] {
                assert!(s.session(id).unwrap().sent_views_len() <= 32);
            }
        }
        assert!(last[&a].iter().all(|(p, _)| p.base_tick.is_none()));

        // An ack for a tick the server no longer keeps: full snapshot.
        assert_eq!(
            s.receive(b, Channel::Datagram, &ack_bytes(t), now),
            ReceiveOutcome::Accepted
        );
        let after = tick_snaps(&mut s);
        assert!(after[&b].iter().all(|(p, _)| p.base_tick.is_none()));
    }

    /// A client acking with delay while 20 % of the parts get lost, entities
    /// move, leave and join, ends with exactly the server's state.
    #[test]
    fn client_follows_deltas_under_loss_and_churn() {
        let mut now = Instant::now();
        let mut s = server(16, 64);
        let mut ids: Vec<SessionId> = (0..6).map(|_| join(&mut s, now)).collect();
        let observer = ids[0];
        let mut client = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        let mut acks: VecDeque<(u32, SnapshotAck)> = VecDeque::new();
        let mut rng = 0x9E37_79B9_7F4A_7C15u64;
        let mut rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut deltas_used = 0;
        let steps = 150u32;
        for step in 0..steps {
            let lossy = step < steps - 5;
            if lossy {
                for id in &ids[1..] {
                    if rand() % 3 == 0
                        && let Some(e) = s.session(*id).and_then(|x| x.entity)
                    {
                        #[allow(clippy::cast_precision_loss)]
                        let c = |r: u64| (r % 20_000) as f32 / 100.0 - 100.0;
                        s.set_entity_position(e, [c(rand()), c(rand()), 0.0]);
                    }
                }
                if step == 40 {
                    s.close(ids.remove(3));
                }
                if step == 70 {
                    ids.push(join(&mut s, now));
                }
            }
            now += Duration::from_millis(33);
            let snaps = tick_snaps(&mut s);
            for (snap, _) in snaps.get(&observer).into_iter().flatten() {
                if lossy && rand() % 5 == 0 {
                    continue;
                }
                deltas_used += usize::from(snap.base_tick.is_some());
                client.insert(snap);
            }
            if let Some(ack) = client.ack() {
                acks.push_back((step + 2, ack));
            }
            while acks.front().is_some_and(|(due, _)| *due <= step) {
                let (_, ack) = acks.pop_front().unwrap();
                let outcome =
                    s.receive(observer, Channel::Datagram, &ack_bytes(ack.last_tick), now);
                assert_eq!(outcome, ReceiveOutcome::Accepted);
            }
        }
        assert!(deltas_used > 50, "deltas in use: {deltas_used}");
        let latest = client.latest_tick().unwrap();
        assert!(client.is_complete(latest));
        let got = client.sample(latest as f64);
        let mut want = std::collections::BTreeMap::new();
        for id in &ids {
            let e = s.session(*id).unwrap().entity.unwrap();
            let p = s.entity(e).unwrap().position;
            let pos = if *id == observer {
                p
            } else {
                p.map(|c| dequantize(quantize(c).unwrap()))
            };
            want.insert((e.index, e.generation), pos);
        }
        assert_eq!(got, want);
        assert_eq!(s.session(observer).unwrap().violations, 0);
    }

    /// Úloha 4, krok 4: with a byte budget far below the changes, lossy
    /// delivery and late acks, the client never shows an entity at an older
    /// position than before, and catches up exactly once motion stops.
    #[test]
    fn budget_never_shows_older_state_and_converges() {
        let mut now = Instant::now();
        let limits = SessionLimits {
            snapshot_budget_bps: 1_500, // 50 B per tick at 30 Hz
            ..SessionLimits::default()
        };
        let mut s = Server::new(config(16), limits, 64);
        let ids: Vec<SessionId> = (0..12).map(|_| join(&mut s, now)).collect();
        s.tick();
        let _ = s.take_outgoing();
        let entities: Vec<_> = ids
            .iter()
            .map(|id| s.session(*id).unwrap().entity.unwrap())
            .collect();
        let observer = ids[0];
        s.set_entity_position(entities[0], [0.0, 0.0, 0.0]);
        // y encodes the step of the position: 0.25 m per step from 1 m (the
        // spawn point, y = 0, decodes as a step before all others).
        let y_of = |step: u32| 1.0 + step as f32 * 0.25;
        let step_of = |y: f32| ((y - 1.0) / 0.25).round() as i64;
        let mut client = SnapshotBuffer::new(SnapshotBuffer::DELTA_CAPACITY);
        let mut acks: VecDeque<(u32, u64)> = VecDeque::new();
        let mut rng = 0x2545_F491_4F6C_DD1Du64;
        let mut rand = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let mut shown: HashMap<(u32, u32), i64> = HashMap::new();
        let mut checked = 0;
        let mut last_checked = None;
        let moving_steps = 150u32;
        for step in 0..moving_steps + 90 {
            let lossy = step < moving_steps;
            if lossy {
                for (k, e) in entities.iter().enumerate().skip(1) {
                    s.set_entity_position(*e, [k as f32 * 5.0 - 30.0, y_of(step), 0.0]);
                }
            }
            now += Duration::from_millis(33);
            let snaps = tick_snaps(&mut s);
            // The other players ack everything at once (lossless), so the
            // deferred age below is the observer's alone.
            for id in &ids[1..] {
                s.receive(*id, Channel::Datagram, &ack_bytes(s.tick_count()), now);
            }
            for (snap, _) in snaps.get(&observer).into_iter().flatten() {
                if lossy && rand() % 5 == 0 {
                    continue;
                }
                client.insert(snap);
            }
            if let Some(ack) = client.ack() {
                if !lossy || rand() % 5 != 0 {
                    acks.push_back((step + 3, ack.last_tick));
                }
                // Newest complete tick: no entity may go back in time.
                if last_checked != Some(ack.last_tick) {
                    last_checked = Some(ack.last_tick);
                    for (key, p) in client.sample(ack.last_tick as f64) {
                        if key == (entities[0].index, entities[0].generation) {
                            continue;
                        }
                        let t = step_of(p[1]);
                        let prev = shown.insert(key, t);
                        assert!(
                            prev.is_none_or(|prev| prev <= t),
                            "{key:?} went back from {prev:?} to {t}"
                        );
                        checked += 1;
                    }
                }
            }
            while acks.front().is_some_and(|(due, _)| *due <= step) {
                let (_, tick) = acks.pop_front().unwrap();
                s.receive(observer, Channel::Datagram, &ack_bytes(tick), now);
            }
        }
        assert!(
            s.deferred_changes() > 1000,
            "budget was binding: {}",
            s.deferred_changes()
        );
        // 11 moving entities, ~50 B a tick shared with repeats while acks
        // lag (3 steps + loss): no change waits much past `max_stale` (1 s).
        let worst = s.take_max_deferred_age();
        assert!(worst <= 45, "max deferred age {worst} ticks");
        assert!(checked > 500, "{checked}");
        let latest = client.latest_tick().unwrap();
        assert!(client.is_complete(latest));
        let got = client.sample(latest as f64);
        let want: std::collections::BTreeMap<_, _> = entities
            .iter()
            .map(|e| {
                let p = s.entity(*e).unwrap().position;
                let p = if *e == entities[0] {
                    p
                } else {
                    p.map(|c| dequantize(quantize(c).unwrap()))
                };
                ((e.index, e.generation), p)
            })
            .collect();
        assert_eq!(got, want);
    }
}

/// S1 / ROADMAP › Rozhodnutí (autorita nad pohybem): game clients report
/// their character (`PlayerState`), the server checks it.
mod player_state {
    use super::*;
    use sixm_proto::PlayerState;
    use sixm_server::entity::EntityId;

    fn state_bytes(seq: u32, position: [f32; 3], flags: u8) -> Vec<u8> {
        let msg = PlayerState {
            seq,
            position,
            velocity: [0.0; 3],
            heading: 0.0,
            flags,
        };
        let mut buf = [0u8; 64];
        let n = encode_frame(&msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    fn client_server() -> Server {
        let cfg = ServerConfig {
            client_movement: true,
            ..config(4)
        };
        Server::new(cfg, SessionLimits::default(), 16)
    }

    /// Joined, active session and its entity.
    fn active(s: &mut Server, now: Instant) -> (SessionId, EntityId) {
        let id = join(s, now);
        s.tick();
        let _ = s.take_outgoing();
        (id, s.session(id).unwrap().entity.unwrap())
    }

    fn send(s: &mut Server, id: SessionId, bytes: &[u8], now: Instant) -> ReceiveOutcome {
        s.receive(id, Channel::Datagram, bytes, now)
    }

    #[test]
    fn movement_mode_is_the_servers_choice() {
        let now = Instant::now();
        // Default server: simulates inputs, refuses client states.
        let mut s = server(4, 16);
        let id = join(&mut s, now);
        assert!(matches!(
            send(&mut s, id, &state_bytes(0, [1.0, 0.0, 0.0], 0), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
        s.tick();
        assert!(matches!(
            send(&mut s, id, &state_bytes(0, [1.0, 0.0, 0.0], 0), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
        // Client-movement server: refuses inputs.
        let mut c = client_server();
        let (id, _) = active(&mut c, now);
        let input = {
            let msg = sixm_proto::PlayerInput {
                newest_seq: 0,
                inputs: sixm_proto::BoundedVec::try_from(vec![sixm_proto::InputCmd::default()])
                    .unwrap(),
            };
            let mut buf = [0u8; 32];
            let n = encode_frame(&msg, &mut buf).unwrap();
            buf[..n].to_vec()
        };
        assert!(matches!(
            send(&mut c, id, &input, now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
    }

    /// Protocol v9: the facing a game client reports reaches the others.
    #[test]
    fn reported_facing_reaches_other_players() {
        use sixm_proto::{Direction, Snapshot, decode_frame, quantize_heading};
        let now = Instant::now();
        let mut s = client_server();
        let (a, ea) = active(&mut s, now);
        let (_b, _) = active(&mut s, now);
        let msg = PlayerState {
            seq: 0,
            position: [3.0, 4.0, 0.0],
            velocity: [0.0; 3],
            heading: 1.5,
            flags: 0,
        };
        let mut buf = [0u8; 64];
        let n = encode_frame(&msg, &mut buf).unwrap();
        send(&mut s, a, &buf[..n], now);
        s.tick();
        let mut seen = None;
        for o in s.take_outgoing() {
            if o.session == a || o.channel != Channel::Datagram {
                continue;
            }
            let snap = decode_frame(&o.frame, Channel::Datagram, Direction::ServerToClient)
                .unwrap()
                .decode::<Snapshot>()
                .unwrap();
            for e in snap.entities.as_slice().iter().chain(snap.moved.as_slice()) {
                if (e.entity_index, e.entity_generation) == (ea.index, ea.generation) {
                    seen = Some(e.heading);
                }
            }
        }
        assert_eq!(seen, Some(quantize_heading(1.5)));
    }

    #[test]
    fn state_before_joining_is_rejected() {
        let now = Instant::now();
        let mut s = client_server();
        let id = join(&mut s, now); // Joining, not Active yet
        assert!(matches!(
            send(&mut s, id, &state_bytes(0, [1.0, 0.0, 0.0], 0), now),
            ReceiveOutcome::Rejected(Rejection::NotAllowedInState { .. })
        ));
    }

    #[test]
    fn possible_movement_is_applied_impossible_is_refused() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, e) = active(&mut s, now);
        // First state places the character (the game decides the start).
        assert_eq!(
            send(&mut s, id, &state_bytes(0, [500.0, 20.0, 3.0], 0), now),
            ReceiveOutcome::Accepted
        );
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [500.0, 20.0, 3.0]);
        // On foot one tick later: 0.3 m is fine.
        assert_eq!(
            send(&mut s, id, &state_bytes(1, [500.3, 20.0, 3.0], 0), now),
            ReceiveOutcome::Accepted
        );
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [500.3, 20.0, 3.0]);
        // A 50 m jump in one tick is a teleport: refused, character stays.
        let before = s.rejections();
        send(&mut s, id, &state_bytes(2, [550.0, 20.0, 3.0], 0), now);
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [500.3, 20.0, 3.0]);
        assert_eq!(s.rejections(), before + 1);
        assert_eq!(s.session(id).unwrap().violations, 1);
        // The same distance in a vehicle over 20 ticks (75 m/s) is fine.
        for _ in 0..19 {
            s.tick();
        }
        send(
            &mut s,
            id,
            &state_bytes(3, [550.0, 20.0, 3.0], PlayerState::FLAG_IN_VEHICLE),
            now,
        );
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [550.0, 20.0, 3.0]);
        // Falling 1.5 m in a tick (45 m/s) passes, 5 m (150 m/s) does not.
        send(&mut s, id, &state_bytes(4, [550.0, 20.0, 1.5], 0), now);
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [550.0, 20.0, 1.5]);
        send(&mut s, id, &state_bytes(5, [550.0, 20.0, -3.5], 0), now);
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [550.0, 20.0, 1.5]);
    }

    #[test]
    fn repeated_teleports_disconnect() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, _) = active(&mut s, now);
        send(&mut s, id, &state_bytes(0, [0.0, 0.0, 0.0], 0), now);
        s.tick();
        for seq in 1..=20u32 {
            let x = if seq % 2 == 0 { 0.0 } else { 900.0 };
            send(&mut s, id, &state_bytes(seq, [x, 0.0, 0.0], 0), now);
            s.tick();
        }
        assert!(
            s.session(id).is_none(),
            "disconnected for too many violations"
        );
    }

    /// A game-driven jump (cutscene, loading) keeps sending from the new
    /// place: one violation for the incident, the rest dropped, until the
    /// client puts its character back (adapter correction).
    #[test]
    fn one_violation_per_incident_until_the_client_corrects() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, e) = active(&mut s, now);
        send(&mut s, id, &state_bytes(0, [0.0; 3], 0), now);
        s.tick();
        for seq in 1..=30u32 {
            let x = 400.0 + seq as f32 * 0.1; // walking around far away
            send(&mut s, id, &state_bytes(seq, [x, 0.0, 0.0], 0), now);
            s.tick();
        }
        let session = s.session(id).expect("still connected");
        assert_eq!(session.violations, 1);
        assert!(s.state_drops() >= 29);
        assert_eq!(s.entity(e).unwrap().position, [0.0; 3]);
        // Corrected: back at the server's position, accepted again.
        send(&mut s, id, &state_bytes(31, [0.2, 0.0, 0.0], 0), now);
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [0.2, 0.0, 0.0]);
        // A new jump is a new incident.
        send(&mut s, id, &state_bytes(32, [900.0, 0.0, 0.0], 0), now);
        s.tick();
        assert_eq!(s.session(id).unwrap().violations, 2);
    }

    #[test]
    fn stale_states_are_dropped_and_jumps_punished() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, e) = active(&mut s, now);
        assert_eq!(
            send(&mut s, id, &state_bytes(10, [1.0, 0.0, 0.0], 0), now),
            ReceiveOutcome::Accepted
        );
        for stale in [10u32, 9, 0] {
            assert_eq!(
                send(&mut s, id, &state_bytes(stale, [2.0, 0.0, 0.0], 0), now),
                ReceiveOutcome::Rejected(Rejection::StateStale)
            );
        }
        assert_eq!(
            s.session(id).unwrap().violations,
            0,
            "reordering is not punished"
        );
        assert_eq!(
            send(&mut s, id, &state_bytes(10 + 256, [1.0, 0.0, 0.0], 0), now),
            ReceiveOutcome::Rejected(Rejection::StateSeqJump)
        );
        assert_eq!(s.session(id).unwrap().violations, 1);
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [1.0, 0.0, 0.0]);
    }

    #[test]
    fn states_share_the_input_rate_budget() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, _) = active(&mut s, now);
        let mut limited = 0;
        for seq in 0..100u32 {
            if let ReceiveOutcome::Rejected(Rejection::InputRateLimited) =
                send(&mut s, id, &state_bytes(seq, [0.0; 3], 0), now)
            {
                limited += 1;
            }
        }
        assert!(limited >= 50, "{limited}");
        assert_eq!(
            s.session(id).unwrap().violations,
            0,
            "over budget = dropped"
        );
    }

    #[test]
    fn malformed_states_are_violations() {
        let now = Instant::now();
        let mut s = client_server();
        let (id, e) = active(&mut s, now);
        let mut nan = state_bytes(0, [0.0; 3], 0);
        let at = nan.len() - 5 - 12 - 12; // first position float
        nan[at..at + 4].copy_from_slice(&f32::NAN.to_le_bytes());
        let mut bad_flags = state_bytes(0, [0.0; 3], 0);
        *bad_flags.last_mut().unwrap() = 0x80; // unknown flag, sent raw
        for bad in [nan, vec![MessageType_PLAYER_STATE], bad_flags] {
            assert!(matches!(
                send(&mut s, id, &bad, now),
                ReceiveOutcome::Rejected(Rejection::Proto(_))
            ));
        }
        s.tick();
        assert_eq!(s.entity(e).unwrap().position, [0.0; 3]);
        assert_eq!(s.session(id).unwrap().violations, 3);
    }

    #[allow(non_upper_case_globals)]
    const MessageType_PLAYER_STATE: u8 = sixm_proto::MessageType::PlayerState as u8;
}
