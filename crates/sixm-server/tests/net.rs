//! End-to-end tests over real QUIC on loopback: handshake with two and more
//! clients, rejection paths and hostile input (Úloha 1, krok 3).
#![cfg(feature = "dev-insecure")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use sixm_client::{ClientConfig, ClientError, RawConnection, connect};
use sixm_proto::{DisconnectCode, MessageType, PROTOCOL_VERSION};
use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::net::{RunningServer, TlsIdentity};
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
