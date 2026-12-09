//! The real tick thread over the in-memory transport (ADR-0001: QUIC is
//! replaceable). Same protocol and validation, no sockets.
#![cfg(feature = "dev-insecure")]
#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::time::{Duration, Instant};

use sixm_proto::{
    BoundedString, Channel, Direction, Disconnect, DisconnectCode, Hello, MessageType,
    PROTOCOL_VERSION, Snapshot, SnapshotAck, Welcome, decode_frame, encode_frame,
};
use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::runner::{TickLimits, TickThread};
use sixm_server::server::Server;
use sixm_server::session::SessionLimits;
use sixm_server::transport::memory::{self, MemoryClient, MemoryLimits, MemoryNetwork};

const TOKEN: &str = "0123456789abcdef";

fn start(max_clients: u16, limits: MemoryLimits) -> (TickThread, MemoryNetwork) {
    let cfg = ServerConfig {
        max_clients,
        auth: AuthPolicy::dev_token(TOKEN).unwrap(),
        ..ServerConfig::default()
    };
    let server = Server::new(cfg, SessionLimits::default(), 64);
    let (transport, net) = memory::pair(limits);
    let tick = TickThread::spawn(
        server,
        transport,
        TickLimits {
            metrics_interval: Duration::from_millis(100),
            ..TickLimits::default()
        },
    )
    .unwrap();
    (tick, net)
}

fn hello() -> Vec<u8> {
    let msg = Hello {
        protocol_version: PROTOCOL_VERSION,
        client_build: BoundedString::try_from("memory-test").unwrap(),
        auth_token: BoundedString::try_from(TOKEN).unwrap(),
    };
    let mut buf = [0u8; 160];
    let n = encode_frame(&msg, &mut buf).unwrap();
    buf[..n].to_vec()
}

/// Waits up to 2 s for the next frame of `channel`.
fn next_frame(c: &MemoryClient, channel: Channel) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match c.recv() {
            Some((ch, frame)) if ch == channel => return frame,
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("no {channel:?} frame within 2 s");
}

fn decode<M: sixm_proto::Message>(channel: Channel, frame: &[u8]) -> M {
    decode_frame(frame, channel, Direction::ServerToClient)
        .unwrap()
        .decode::<M>()
        .unwrap()
}

#[test]
fn handshake_snapshots_ack_and_shutdown_without_quic() {
    let (tick, net) = start(4, MemoryLimits::default());
    let c = net.connect().unwrap();
    assert!(c.send(Channel::Stream, &hello()));
    let welcome: Welcome = decode(Channel::Stream, &next_frame(&c, Channel::Stream));
    assert_eq!(welcome.protocol_version, PROTOCOL_VERSION);

    let snap: Snapshot = decode(Channel::Datagram, &next_frame(&c, Channel::Datagram));
    assert!(snap.server_tick >= welcome.server_tick);
    let own = (welcome.entity_index, welcome.entity_generation);
    assert_eq!(
        snap.entities
            .as_slice()
            .first()
            .map(|e| (e.entity_index, e.entity_generation)),
        Some(own)
    );

    let ack = SnapshotAck {
        last_tick: snap.server_tick,
        history: 0,
    };
    let mut buf = [0u8; 32];
    let n = encode_frame(&ack, &mut buf).unwrap();
    assert!(c.send(Channel::Datagram, &buf[..n]));
    let deadline = Instant::now() + Duration::from_secs(2);
    while tick.metrics().ack_lag.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(tick.metrics().ack_lag.is_some(), "ack reached the server");

    let state = tick.shutdown().unwrap();
    assert_eq!(state.rejections(), 0);
    // Last tick sent Disconnect(ServerShutdown) and closed the connection.
    loop {
        let frame = next_frame(&c, Channel::Stream);
        if frame[0] == MessageType::Disconnect as u8 {
            let d: Disconnect = decode(Channel::Stream, &frame);
            assert_eq!(d.code, DisconnectCode::ServerShutdown);
            break;
        }
    }
    assert!(c.is_closed_by_server());
}

#[test]
fn full_server_refuses_over_memory() {
    let (tick, net) = start(1, MemoryLimits::default());
    let first = net.connect().unwrap();
    first.send(Channel::Stream, &hello());
    let _ = next_frame(&first, Channel::Stream); // Welcome
    let second = net.connect().unwrap();
    let d: Disconnect = decode(Channel::Stream, &next_frame(&second, Channel::Stream));
    assert_eq!(d.code, DisconnectCode::ServerFull);
    assert!(second.is_closed_by_server());
    tick.shutdown();
}

/// A client that never reads: its bounded queue fills, snapshots are
/// dropped, the tick keeps running and the session is not punished.
#[test]
fn non_reading_client_is_bounded() {
    let (tick, net) = start(
        4,
        MemoryLimits {
            outbound: 8,
            ..MemoryLimits::default()
        },
    );
    let lazy = net.connect().unwrap();
    lazy.send(Channel::Stream, &hello());
    std::thread::sleep(Duration::from_millis(500)); // ~15 ticks, queue holds 8
    let m = tick.metrics();
    assert_eq!((m.sessions, m.overruns), (1, 0));
    let mut queued = 0;
    while lazy.recv().is_some() {
        queued += 1;
    }
    assert_eq!(queued, 8, "queue stayed at its bound");
    tick.shutdown();
}

#[test]
fn client_close_ends_session() {
    let (tick, net) = start(4, MemoryLimits::default());
    let c = net.connect().unwrap();
    c.send(Channel::Stream, &hello());
    let _ = next_frame(&c, Channel::Stream);
    c.close();
    let deadline = Instant::now() + Duration::from_secs(2);
    while tick.metrics().sessions != 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(tick.metrics().sessions, 0);
    tick.shutdown();
}

/// Entity keys of the next snapshot part.
fn snapshot_keys(c: &MemoryClient) -> Vec<(u32, u32)> {
    let snap: Snapshot = decode(Channel::Datagram, &next_frame(c, Channel::Datagram));
    snap.entities
        .as_slice()
        .iter()
        .map(|e| (e.entity_index, e.entity_generation))
        .collect()
}

/// Gate M2: a client that leaves and connects again gets a new session and
/// entity; the old entity is no longer replicated to anyone.
#[test]
fn reconnect_gets_new_session_and_old_entity_despawns() {
    let (tick, net) = start(4, MemoryLimits::default());
    let observer = net.connect().unwrap();
    observer.send(Channel::Stream, &hello());
    let _: Welcome = decode(Channel::Stream, &next_frame(&observer, Channel::Stream));

    let first = net.connect().unwrap();
    first.send(Channel::Stream, &hello());
    let w1: Welcome = decode(Channel::Stream, &next_frame(&first, Channel::Stream));
    let old = (w1.entity_index, w1.entity_generation);
    let deadline = Instant::now() + Duration::from_secs(2);
    while !snapshot_keys(&observer).contains(&old) {
        assert!(Instant::now() < deadline, "first entity never replicated");
    }
    first.close();

    let second = net.connect().unwrap();
    second.send(Channel::Stream, &hello());
    let w2: Welcome = decode(Channel::Stream, &next_frame(&second, Channel::Stream));
    let new = (w2.entity_index, w2.entity_generation);
    assert_ne!(w2.session_id, w1.session_id, "fresh session");
    assert_ne!(new, old, "fresh entity (generation bumps on reuse)");

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let keys = snapshot_keys(&observer);
        if keys.contains(&new) && !keys.contains(&old) {
            break;
        }
        assert!(Instant::now() < deadline, "old entity still replicated");
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while tick.metrics().sessions != 2 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(tick.metrics().sessions, 2);
    let state = tick.shutdown().unwrap();
    assert_eq!(state.rejections(), 0);
}
