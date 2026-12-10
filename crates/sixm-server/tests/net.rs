//! End-to-end tests over real QUIC on loopback: handshake with two and more
//! clients, rejection paths and hostile input (Úloha 1, krok 3).
#![cfg(feature = "dev-insecure")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sixm_client::{
    ClientConfig, ClientError, RawConnection, RetryPolicy, connect, connect_with_retry,
};
use sixm_proto::{DisconnectCode, MessageType, PROTOCOL_VERSION};
use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::net::{NetError, NetLimits, RunningServer, TlsIdentity};
use sixm_server::session::SessionLimits;

const TOKEN: &str = "0123456789abcdef";

struct DevCert {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
}

fn dev_cert() -> DevCert {
    let c = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    DevCert {
        cert: c.cert.der().clone(),
        key: c.signing_key.serialize_der(),
    }
}

fn start(cert: &DevCert, limits: SessionLimits) -> RunningServer {
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    };
    let identity = TlsIdentity {
        chain: vec![cert.cert.clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key.clone())),
    };
    RunningServer::start(cfg, limits, identity).unwrap()
}

fn client_cfg(server: SocketAddr, cert: &DevCert, token: &str) -> ClientConfig {
    ClientConfig {
        server,
        server_name: "localhost".into(),
        trusted_cert: cert.cert.clone(),
        auth_token: token.into(),
        client_build: "net-test".into(),
        timeout: Duration::from_secs(5),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn several_clients_complete_handshake() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let welcomes = rt.block_on(async {
        let tasks: Vec<_> = (0..4)
            .map(|_| {
                let cfg = cfg.clone();
                tokio::spawn(async move { connect(&cfg).await })
            })
            .collect();
        let mut conns = Vec::new();
        for t in tasks {
            conns.push(t.await.unwrap().unwrap());
        }
        let welcomes: Vec<_> = conns.iter().map(|c| c.welcome).collect();
        for c in conns {
            c.raw.close().await;
        }
        welcomes
    });
    drop(rt);
    server.shutdown();

    assert_eq!(welcomes.len(), 4);
    let mut sessions: Vec<_> = welcomes.iter().map(|w| w.session_id).collect();
    sessions.sort_unstable();
    sessions.dedup();
    assert_eq!(sessions.len(), 4, "session ids must be unique");
    let mut entities: Vec<_> = welcomes
        .iter()
        .map(|w| (w.entity_index, w.entity_generation))
        .collect();
    entities.sort_unstable();
    entities.dedup();
    assert_eq!(entities.len(), 4, "entities must be unique");
    for w in &welcomes {
        assert_eq!(w.protocol_version, PROTOCOL_VERSION);
        assert_eq!(w.tick_rate_hz, 30);
    }
}

#[test]
fn wrong_token_is_rejected() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, "wrong-token-but-long");
    let result = runtime().block_on(async { connect(&cfg).await.map(|_| ()) });
    server.shutdown();
    assert_eq!(
        result,
        Err(ClientError::Rejected(DisconnectCode::AuthFailed))
    );
}

#[test]
fn version_mismatch_is_rejected_gracefully() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let code = runtime().block_on(async {
        let mut raw = RawConnection::open(&cfg).await.unwrap();
        raw.send_hello(PROTOCOL_VERSION + 1, "future", TOKEN)
            .await
            .unwrap();
        raw.expect_disconnect().await
    });
    server.shutdown();
    assert_eq!(code, Ok(DisconnectCode::ProtocolVersionMismatch));
}

#[test]
fn malformed_framing_closes_only_that_connection() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let (bad, good) = runtime().block_on(async {
        // Declared length 0xFFFF > MAX_STREAM_FRAME: stream desync, closed.
        let mut raw = RawConnection::open(&cfg).await.unwrap();
        raw.send_raw(&[0xFF, 0xFF, 1, 2, 3]).await.unwrap();
        let bad = raw.recv_frame().await;
        // The server keeps serving others.
        let good = connect(&cfg).await.map(|c| c.welcome.protocol_version);
        (bad, good)
    });
    server.shutdown();
    assert_eq!(bad, Err(ClientError::Closed));
    assert_eq!(good, Ok(PROTOCOL_VERSION));
}

#[test]
fn garbage_messages_lead_to_protocol_violation() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let code = runtime().block_on(async {
        let mut raw = RawConnection::open(&cfg).await.unwrap();
        // Well-framed but invalid: unknown type, server→client type, empty-ish.
        for _ in 0..4 {
            for frame in [&[0x7Fu8, 1][..], &[MessageType::Welcome as u8, 0], &[0x01]] {
                let len = u16::try_from(frame.len()).unwrap().to_be_bytes();
                raw.send_raw(&len).await.unwrap();
                raw.send_raw(frame).await.unwrap();
            }
        }
        raw.expect_disconnect().await
    });
    server.shutdown();
    assert_eq!(code, Ok(DisconnectCode::ProtocolViolation));
}

#[test]
fn oversized_datagrams_and_datagram_flood_do_not_break_server() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let ok = runtime().block_on(async {
        let conn = connect(&cfg).await.unwrap();
        for _ in 0..500 {
            let _ = conn.raw.send_datagram(&[0x7F; 900]);
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        connect(&cfg).await.map(|c| c.welcome.protocol_version)
    });
    server.shutdown();
    assert_eq!(ok, Ok(PROTOCOL_VERSION));
}

#[test]
fn silent_client_times_out() {
    let cert = dev_cert();
    let limits = SessionLimits {
        handshake_timeout: Duration::from_millis(300),
        ..SessionLimits::default()
    };
    let server = start(&cert, limits);
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let result = runtime().block_on(async {
        let mut raw = RawConnection::open(&cfg).await.unwrap();
        // Never send Hello.
        raw.recv_frame().await
    });
    server.shutdown();
    // Either the Disconnect frame or a closed connection; never a hang.
    assert!(
        matches!(result, Err(ClientError::Closed)) || result.is_ok(),
        "{result:?}"
    );
}

#[test]
fn shutdown_notifies_clients() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let mut conn = rt.block_on(async { connect(&cfg).await.unwrap() });
    let stopper = std::thread::spawn(move || server.shutdown());
    let code = rt.block_on(async { conn.raw.expect_disconnect().await });
    let _ = stopper.join();
    assert_eq!(code, Ok(DisconnectCode::ServerShutdown));
}

#[test]
fn client_rejects_untrusted_certificate() {
    let cert = dev_cert();
    let other = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &other, TOKEN);
    let result = runtime().block_on(async { connect(&cfg).await.map(|_| ()) });
    server.shutdown();
    assert!(matches!(result, Err(ClientError::Connect(_))), "{result:?}");
}

/// Collects snapshot parts until one complete tick is seen; returns its
/// entity keys and the tick.
async fn next_full_snapshot(raw: &mut RawConnection) -> (u64, Vec<(u32, u32)>) {
    use std::collections::BTreeMap;
    let mut rejected = 0u64;
    let mut parts: BTreeMap<u64, (u8, Vec<(u32, u32)>)> = BTreeMap::new();
    loop {
        let (snap, _) = raw.recv_snapshot(&mut rejected).await.unwrap();
        let entry = parts.entry(snap.server_tick).or_default();
        entry.0 += 1;
        entry.1.extend(
            snap.entities
                .as_slice()
                .iter()
                .map(|e| (e.entity_index, e.entity_generation)),
        );
        if entry.0 == snap.part_count {
            assert_eq!(rejected, 0);
            let mut keys = entry.1.clone();
            keys.sort_unstable();
            return (snap.server_tick, keys);
        }
    }
}

#[test]
fn snapshots_replicate_all_entities_and_despawns() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    rt.block_on(async {
        let mut a = connect(&cfg).await.unwrap();
        let b = connect(&cfg).await.unwrap();
        let key_a = (a.welcome.entity_index, a.welcome.entity_generation);
        let key_b = (b.welcome.entity_index, b.welcome.entity_generation);

        // Within a few ticks A sees both entities, at a tick after it joined.
        let mut seen_both = false;
        for _ in 0..30 {
            let (tick, keys) = next_full_snapshot(&mut a.raw).await;
            assert!(tick >= a.welcome.server_tick);
            assert!(keys.contains(&key_a), "own entity always replicated");
            if keys.contains(&key_b) {
                seen_both = true;
                break;
            }
        }
        assert!(seen_both, "B's entity never reached A");

        // B leaves; its entity disappears from A's snapshots.
        b.raw.close().await;
        let mut gone = false;
        for _ in 0..60 {
            let (_, keys) = next_full_snapshot(&mut a.raw).await;
            if !keys.contains(&key_b) {
                gone = true;
                break;
            }
        }
        assert!(gone, "despawned entity still replicated");
        a.raw.close().await;
    });
    drop(rt);
    server.shutdown();
}

#[test]
fn snapshot_rate_follows_tick_rate() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let (count, bytes) = rt.block_on(async {
        let mut c = connect(&cfg).await.unwrap();
        let mut rejected = 0;
        let start = tokio::time::Instant::now();
        let (mut count, mut bytes) = (0u32, 0usize);
        while start.elapsed() < Duration::from_secs(1) {
            let (_, len) = c.raw.recv_snapshot(&mut rejected).await.unwrap();
            count += 1;
            bytes += len;
        }
        c.raw.close().await;
        (count, bytes)
    });
    drop(rt);
    server.shutdown();
    println!("1 client: {count} snapshots/s, {bytes} B/s (payload incl. type byte)");
    // 30 Hz tick: allow for loopback scheduling noise.
    assert!((20..=40).contains(&count), "{count} snapshots in 1 s");
}

/// Krok 5: the running server reports tick time and per-client bytes/s
/// (UDP and payload) and two idle-moving clients stay within budget.
#[test]
fn metrics_report_tick_time_and_traffic() {
    use sixm_server::metrics::TrafficBudget;
    use sixm_server::net::NetLimits;

    let cert = dev_cert();
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    };
    let limits = SessionLimits::default();
    let net = NetLimits {
        metrics_interval: Duration::from_millis(300),
        ..NetLimits::for_server(&cfg, &limits)
    };
    let identity = TlsIdentity {
        chain: vec![cert.cert.clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key.clone())),
    };
    let server = RunningServer::start_with(cfg, limits, net, identity).unwrap();
    let ccfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let metrics = rt.block_on(async {
        let mut a = connect(&ccfg).await.unwrap();
        let mut b = connect(&ccfg).await.unwrap();
        let start = tokio::time::Instant::now();
        let mut rejected = 0;
        // Keep reading so QUIC flow is realistic; wait for two full windows.
        while start.elapsed() < Duration::from_millis(1200) {
            a.raw.recv_snapshot(&mut rejected).await.unwrap();
            b.raw.recv_snapshot(&mut rejected).await.unwrap();
        }
        let m = server.metrics();
        a.raw.close().await;
        b.raw.close().await;
        m
    });
    drop(rt);
    server.shutdown();

    let tick = metrics.tick.expect("tick summary");
    assert!(metrics.ticks > 0 && tick.p99 >= tick.p95 && tick.max >= tick.p99);
    assert_eq!(metrics.sessions, 2);
    let traffic = metrics.traffic.expect("traffic report");
    assert_eq!(traffic.clients, 2);
    // Wire bytes include QUIC overhead, so they exceed the payload.
    assert!(traffic.down_payload_bps.mean > 0.0);
    assert!(traffic.down_wire_bps.mean > traffic.down_payload_bps.mean);
    assert!(traffic.up_wire_bps.mean > 0.0, "ACKs flow upstream");
    assert!(
        traffic.exceeded(&TrafficBudget::ARCHITECTURE).is_empty(),
        "{traffic:?}"
    );
    println!("{traffic:?}");
}

/// SECURITY.md §8/§12: one client sending incomplete, wrong-direction and
/// oversized packets (then vanishing mid-frame) neither stalls the tick nor
/// disturbs a neighbour's snapshot stream, and new clients still join.
#[test]
fn hostile_client_does_not_disturb_others() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let (max_gap, joined) = rt.block_on(async {
        let mut good = connect(&cfg).await.unwrap();
        let mut rejected = 0;
        good.raw.recv_snapshot(&mut rejected).await.unwrap();

        let attacker = tokio::spawn({
            let cfg = cfg.clone();
            async move {
                let mut raw = RawConnection::open(&cfg).await.unwrap();
                // Truncated Hello inside a correctly sized frame.
                raw.send_raw(&[0, 3, MessageType::Hello as u8, 0x01, 0x00])
                    .await
                    .unwrap();
                for _ in 0..200 {
                    // Server→client types and junk as datagrams.
                    let _ = raw.send_datagram(&[MessageType::Snapshot as u8, 1, 2, 3]);
                    let _ = raw.send_datagram(&[MessageType::Welcome as u8]);
                    let _ = raw.send_datagram(&[]);
                    let _ = raw.send_datagram(&[0xFF; 1200]);
                }
                // Announce 4000 bytes, send 10, then disappear.
                let _ = raw.send_raw(&[0x0F, 0xA0]).await;
                let _ = raw.send_raw(&[0xAB; 10]).await;
                raw.close().await;
            }
        });

        let mut last = tokio::time::Instant::now();
        let mut max_gap = Duration::ZERO;
        let until = last + Duration::from_millis(1500);
        while tokio::time::Instant::now() < until {
            good.raw.recv_snapshot(&mut rejected).await.unwrap();
            let now = tokio::time::Instant::now();
            max_gap = max_gap.max(now - last);
            last = now;
        }
        attacker.await.unwrap();
        assert_eq!(rejected, 0);
        let joined = connect(&cfg).await.map(|c| c.welcome.protocol_version);
        good.raw.close().await;
        (max_gap, joined)
    });
    drop(rt);
    let state = server.shutdown().unwrap();
    assert_eq!(joined, Ok(PROTOCOL_VERSION));
    // 30 Hz = 33 ms between snapshots; allow scheduling noise, not a stall.
    assert!(
        max_gap < Duration::from_millis(250),
        "snapshot gap {max_gap:?}"
    );
    assert_eq!(state.overruns(), 0);
}

/// Úloha 2, krok 1: a real client acknowledges complete snapshots over
/// QUIC; the server records them and the ack lag stays small.
#[test]
fn client_acks_snapshots_over_quic() {
    use sixm_client::interp::SnapshotBuffer;
    use sixm_server::net::NetLimits;

    let cert = dev_cert();
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    };
    let limits = SessionLimits::default();
    let net = NetLimits {
        metrics_interval: Duration::from_millis(200),
        ..NetLimits::for_server(&cfg, &limits)
    };
    let identity = TlsIdentity {
        chain: vec![cert.cert.clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key.clone())),
    };
    let server = RunningServer::start_with(cfg, limits, net, identity).unwrap();
    let ccfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let metrics = rt.block_on(async {
        let mut c = connect(&ccfg).await.unwrap();
        let mut buf = SnapshotBuffer::new(64);
        let mut rejected = 0;
        let start = tokio::time::Instant::now();
        while start.elapsed() < Duration::from_millis(800) {
            let (snap, _) = c.raw.recv_snapshot(&mut rejected).await.unwrap();
            buf.insert(&snap);
            c.raw.send_ack(&buf.ack().unwrap()).unwrap();
        }
        let m = server.metrics();
        c.raw.close().await;
        m
    });
    drop(rt);
    let state = server.shutdown().unwrap();
    let (mean, max) = metrics.ack_lag.expect("server recorded acks");
    // Loopback: the ack for tick N arrives within a few ticks.
    assert!(max <= 5 && mean <= 3.0, "ack lag mean {mean}, max {max}");
    assert_eq!(state.rejections(), 0, "valid acks are never rejected");
}

/// Loopback UDP relay for one client at a time whose link can be cut: models
/// a client whose network vanishes without a QUIC close, or a handshake lost
/// on the way. Lives as long as the runtime it was started on.
struct Relay {
    addr: SocketAddr,
    cut: Arc<AtomicBool>,
}

async fn relay(upstream: SocketAddr) -> Relay {
    let front = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let back = Arc::new(tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap());
    back.connect(upstream).await.unwrap();
    let addr = front.local_addr().unwrap();
    let cut = Arc::new(AtomicBool::new(false));
    let peer: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
    tokio::spawn({
        let (front, back, cut, peer) = (front.clone(), back.clone(), cut.clone(), peer.clone());
        async move {
            let mut buf = [0u8; 2048];
            while let Ok((n, from)) = front.recv_from(&mut buf).await {
                *peer.lock().unwrap() = Some(from);
                if !cut.load(Ordering::Relaxed) {
                    let _ = back.send(&buf[..n]).await;
                }
            }
        }
    });
    tokio::spawn({
        let cut = cut.clone();
        async move {
            let mut buf = [0u8; 2048];
            while let Ok(n) = back.recv(&mut buf).await {
                let to = *peer.lock().unwrap();
                if let Some(to) = to
                    && !cut.load(Ordering::Relaxed)
                {
                    let _ = front.send_to(&buf[..n], to).await;
                }
            }
        }
    });
    Relay { addr, cut }
}

fn start_idle(cert: &DevCert, idle_timeout: Duration) -> RunningServer {
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    };
    let limits = SessionLimits::default();
    let net = NetLimits {
        idle_timeout,
        ..NetLimits::for_server(&cfg, &limits)
    };
    let identity = TlsIdentity {
        chain: vec![cert.cert.clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key.clone())),
    };
    RunningServer::start_with(cfg, limits, net, identity).unwrap()
}

/// Gate M2: a client whose network vanishes (no QUIC close) is dropped after
/// the idle timeout, its entity despawns, and it can connect again as a
/// fresh session.
#[test]
fn vanished_client_is_dropped_and_can_reconnect() {
    let cert = dev_cert();
    let server = start_idle(&cert, Duration::from_secs(1));
    let direct = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    rt.block_on(async {
        let link = relay(server.local_addr()).await;
        let via_relay = ClientConfig {
            server: link.addr,
            ..direct.clone()
        };
        let mut observer = connect(&direct).await.unwrap();
        let gone = connect(&via_relay).await.unwrap();
        let old = (gone.welcome.entity_index, gone.welcome.entity_generation);
        let old_session = gone.welcome.session_id;
        let mut seen = false;
        for _ in 0..30 {
            if next_full_snapshot(&mut observer.raw).await.1.contains(&old) {
                seen = true;
                break;
            }
        }
        assert!(seen, "entity never replicated");

        // The network vanishes; even the close is lost.
        link.cut.store(true, Ordering::Relaxed);
        drop(gone);
        let started = std::time::Instant::now();
        while next_full_snapshot(&mut observer.raw).await.1.contains(&old) {
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "never despawned"
            );
        }
        assert!(
            started.elapsed() >= Duration::from_millis(500),
            "despawn came from the idle timeout"
        );

        // Network is back: the client connects again as a new session.
        link.cut.store(false, Ordering::Relaxed);
        let back = connect(&via_relay).await.unwrap();
        assert_ne!(back.welcome.session_id, old_session);
        let new = (back.welcome.entity_index, back.welcome.entity_generation);
        assert_ne!(new, old);
        let mut replicated = false;
        for _ in 0..30 {
            let keys = next_full_snapshot(&mut observer.raw).await.1;
            assert!(!keys.contains(&old), "old entity came back");
            if keys.contains(&new) {
                replicated = true;
                break;
            }
        }
        assert!(replicated, "new entity never replicated");
        back.raw.close().await;
        observer.raw.close().await;
    });
    drop(rt);
    let m = server.metrics();
    server.shutdown();
    assert_eq!(m.rejections, 0);
}

/// The client repeats a handshake that timed out (lost on the network) with
/// backoff, and gives up after the last attempt.
#[test]
fn handshake_is_retried_after_timeout() {
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let rt = runtime();
    rt.block_on(async {
        let link = relay(server.local_addr()).await;
        let cfg = ClientConfig {
            server: link.addr,
            timeout: Duration::from_millis(300),
            ..client_cfg(server.local_addr(), &cert, TOKEN)
        };
        let policy = RetryPolicy {
            max_attempts: 10,
            base_delay: Duration::from_millis(50),
            max_delay: Duration::from_millis(200),
        };

        // Link down for the whole budget: final Timeout after 2 attempts.
        link.cut.store(true, Ordering::Relaxed);
        let short = RetryPolicy {
            max_attempts: 2,
            ..policy
        };
        let err = connect_with_retry(&cfg, &short).await.map(|_| ());
        assert_eq!(err, Err(ClientError::Timeout));

        // Link comes back while the client is retrying.
        let cut = link.cut.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            cut.store(false, Ordering::Relaxed);
        });
        let conn = connect_with_retry(&cfg, &policy).await.unwrap();
        assert!(conn.attempts >= 2, "first attempts were lost");
        conn.raw.close().await;
    });
    drop(rt);
    server.shutdown();
}

/// SECURITY.md §1 H4: noisy but valid clients (acks far over the rate, which
/// is dropped without a violation) must not fill the shared queue to the
/// tick thread so that an honest client's `Hello` is refused. The tick here
/// handles one frame per tick, so the queue would fill within a second.
#[test]
fn noisy_clients_cannot_starve_honest_handshake() {
    let cert = dev_cert();
    let cfg = ServerConfig {
        bind: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        max_clients: 4,
        ..ServerConfig::default()
    };
    let limits = SessionLimits::default();
    let net = NetLimits {
        frame_queue: 64,
        conn_frame_quota: 8,
        events_per_tick: 1,
        ..NetLimits::for_server(&cfg, &limits)
    };
    let identity = TlsIdentity {
        chain: vec![cert.cert.clone()],
        key: PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(cert.key.clone())),
    };
    let server = RunningServer::start_with(cfg, limits, net, identity).unwrap();
    let ccfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let result = rt.block_on(async {
        let stop = Arc::new(AtomicBool::new(false));
        let mut ready = Vec::new();
        for _ in 0..3 {
            let mut conn = connect(&ccfg).await.unwrap();
            let mut rejected = 0;
            let (snap, _) = conn.raw.recv_snapshot(&mut rejected).await.unwrap();
            ready.push((conn, snap.server_tick));
        }
        let mut noisy = Vec::new();
        for (conn, tick) in ready {
            let ack = sixm_proto::SnapshotAck {
                last_tick: tick,
                history: 0,
            };
            let stop = stop.clone();
            noisy.push(tokio::spawn(async move {
                while !stop.load(Ordering::Relaxed) {
                    for _ in 0..20 {
                        let _ = conn.raw.send_ack(&ack);
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                conn.raw.close().await;
            }));
        }
        // Let the noise build up in the queue.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let honest = connect(&ccfg).await.map(|c| c.welcome);
        stop.store(true, Ordering::Relaxed);
        for task in noisy {
            let _ = task.await;
        }
        honest
    });
    drop(rt);
    server.shutdown();
    assert!(result.is_ok(), "honest client refused: {result:?}");
}

/// Limits under which the shared queue could fill up are refused at start.
#[test]
fn limits_that_could_fill_the_queue_are_refused() {
    let cfg = ServerConfig::default();
    let limits = SessionLimits::default();
    let ok = NetLimits::for_server(&cfg, &limits);
    assert_eq!(ok.validate(), Ok(()));
    for bad in [
        NetLimits {
            frame_queue: ok.frame_queue - 1,
            ..ok
        },
        NetLimits {
            conn_frame_quota: 0,
            ..ok
        },
        NetLimits {
            conn_frame_quota: usize::MAX,
            ..ok
        },
    ] {
        assert!(
            matches!(bad.validate(), Err(NetError::Config(_))),
            "{bad:?}"
        );
    }
}

/// Protocol v5 end to end: a client streams `PlayerInput` at tick rate with
/// redundancy over real QUIC; nothing is rejected and snapshots keep coming.
#[test]
fn client_streams_inputs_over_quic() {
    use sixm_proto::{BoundedVec, InputCmd, PlayerInput};
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let snapshot_after = rt.block_on(async {
        let mut conn = connect(&cfg).await.unwrap();
        let mut history: Vec<InputCmd> = Vec::new();
        for seq in 0..60u32 {
            let x = i8::try_from(seq % 100).unwrap();
            history.insert(
                0,
                InputCmd {
                    x,
                    y: -x,
                    flags: InputCmd::FLAG_SPRINT,
                },
            );
            history.truncate(PlayerInput::MAX_INPUTS);
            let input = PlayerInput {
                newest_seq: seq,
                inputs: BoundedVec::try_from(history.clone()).unwrap(),
            };
            conn.raw.send_input(&input).unwrap();
            tokio::time::sleep(Duration::from_millis(33)).await;
        }
        // Older snapshots wait in the receive buffer; read until the newest
        // input shows up (or give up after ~3 s of snapshots).
        let mut rejected = 0;
        let mut newest = None;
        for _ in 0..90 {
            let (snap, _) = conn.raw.recv_snapshot(&mut rejected).await.unwrap();
            newest = newest.max(snap.last_processed_input);
            if newest == Some(59) {
                break;
            }
        }
        conn.raw.close().await;
        newest
    });
    drop(rt);
    let state = server.shutdown().unwrap();
    assert_eq!(state.rejections(), 0);
    // One input per tick at the tick rate: the queue absorbs jitter and the
    // last input is applied.
    assert_eq!(state.input_overflows(), 0);
    assert_eq!(snapshot_after, Some(59));
}

/// Úloha 3: client prediction against the real server over QUIC. Server
/// and client run the same `step`, so on loopback (no loss) there is not a
/// single correction.
#[test]
fn prediction_matches_the_real_server() {
    use sixm_client::predict::{Predictor, Smoothing};
    use sixm_movement::{MoveInput, MoveParams};
    let cert = dev_cert();
    let server = start(&cert, SessionLimits::default());
    let cfg = client_cfg(server.local_addr(), &cert, TOKEN);
    let rt = runtime();
    let stats = rt.block_on(async {
        let mut conn = connect(&cfg).await.unwrap();
        let own = (conn.welcome.entity_index, conn.welcome.entity_generation);
        let params = MoveParams::for_tick_rate(conn.welcome.tick_rate_hz).unwrap();
        let mut predictor = Predictor::new(params, Smoothing::default());
        let mut rejected = 0;
        for i in 0..120i32 {
            // Circle-ish stick motion with sprint every other second.
            let x = i8::try_from((i * 7) % 255 - 127).unwrap();
            let y = i8::try_from((i * 13) % 255 - 127).unwrap();
            let flags = if (i / 30) % 2 == 0 {
                MoveInput::FLAG_SPRINT
            } else {
                0
            };
            let input = predictor
                .tick(MoveInput::new(x, y, flags).unwrap())
                .unwrap();
            conn.raw.send_input(&input).unwrap();
            // Paced by the server: one snapshot per tick.
            let (snap, _) = conn.raw.recv_snapshot(&mut rejected).await.unwrap();
            predictor.reconcile_snapshot(&snap, own);
        }
        // Let the last inputs come back confirmed.
        for _ in 0..30 {
            let (snap, _) = conn.raw.recv_snapshot(&mut rejected).await.unwrap();
            predictor.reconcile_snapshot(&snap, own);
        }
        conn.raw.close().await;
        (predictor.stats(), predictor.unconfirmed())
    });
    drop(rt);
    let state = server.shutdown().unwrap();
    let (stats, unconfirmed) = stats;
    assert!(stats.reconciles > 100, "{stats:?}");
    assert_eq!(stats.corrections, 0, "{stats:?}");
    assert_eq!(unconfirmed, 0, "every input confirmed");
    assert_eq!(state.rejections(), 0);
}
