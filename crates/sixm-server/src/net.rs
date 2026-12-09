//! QUIC network layer (ADR-0001) and its bridge to the tick thread.
//!
//! ```text
//! [tokio tasks per connection] --lifecycle (1+1 per conn)--> [tick thread: Server]
//!                              --frames (bounded, try_send)-->
//!                              <--per-conn out queue (bounded)--
//! ```
//! - The tick thread owns [`Server`]; network tasks never touch game state.
//! - All queues are bounded. A full queue drops a datagram or closes the
//!   offending connection; it never blocks the tick (ARCHITECTURE.md §3).
//! - Every connection is address-validated with a QUIC retry token, 0-RTT is
//!   off, TLS 1.3 only, one bidirectional stream per connection.

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use quinn::crypto::rustls::QuicServerConfig;
use quinn::{Endpoint, Incoming, RecvStream, SendStream, VarInt};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use sixm_proto::frame::{MAX_DATAGRAM_FRAME, STREAM_LEN_PREFIX, StreamBuffer};
use sixm_proto::{Channel, Disconnect, DisconnectCode, PROTOCOL_VERSION, encode_frame};
use tokio::sync::mpsc;

use crate::config::ServerConfig;
use crate::server::{ConnectError, DEFAULT_MAX_ENTITIES, Server, TickReport};
use crate::session::{DisconnectReason, SessionId, SessionLimits, TokenBucket};

/// ALPN protocol id; a client speaking anything else fails the TLS handshake.
pub const ALPN: &[u8] = b"sixm";

/// Longest time one frame may wait for the client's flow-control window. 🧪
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// QUIC application close codes.
pub mod close_code {
    pub const NORMAL: u32 = 0;
    pub const PROTOCOL_ERROR: u32 = 1;
    pub const OVERLOADED: u32 = 2;
    pub const HANDSHAKE_TIMEOUT: u32 = 3;
    pub const SHUTDOWN: u32 = 4;
}

/// Network-side limits. 🧪 until M7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetLimits {
    /// Frames from all connections waiting for the tick thread.
    pub frame_queue: usize,
    /// Frames per connection waiting to be written.
    pub out_queue: usize,
    /// Events the tick thread handles per tick (rest wait).
    pub events_per_tick: usize,
    /// Connections in any state (TLS handshake included).
    pub max_connections: usize,
    /// QUIC idle timeout.
    pub idle_timeout: Duration,
    /// Time for TLS handshake and opening the stream.
    pub connect_timeout: Duration,
    /// Per-connection frame rate before the tick (2× session rate).
    pub conn_rate_per_sec: u32,
    pub conn_rate_burst: u32,
}

impl NetLimits {
    pub fn for_server(cfg: &ServerConfig, limits: &SessionLimits) -> Self {
        Self {
            frame_queue: 4096,
            out_queue: 64,
            events_per_tick: 4096,
            max_connections: usize::from(cfg.max_clients).saturating_mul(2),
            idle_timeout: Duration::from_secs(10),
            connect_timeout: limits.handshake_timeout,
            conn_rate_per_sec: limits.rate_per_sec.saturating_mul(2),
            conn_rate_burst: limits.rate_burst.saturating_mul(2),
        }
    }
}

/// Server TLS identity. The key is never logged (no `Debug` output of it).
pub struct TlsIdentity {
    pub chain: Vec<CertificateDer<'static>>,
    pub key: PrivateKeyDer<'static>,
}

impl std::fmt::Debug for TlsIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TlsIdentity({} certs, key <redacted>)", self.chain.len())
    }
}

impl TlsIdentity {
    /// Loads a PEM certificate chain and PEM private key.
    pub fn from_pem_files(cert: &Path, key: &Path) -> Result<Self, NetError> {
        let cert_pem = fs::read(cert).map_err(|_| NetError::Tls("cannot read certificate file"))?;
        let key_pem = fs::read(key).map_err(|_| NetError::Tls("cannot read key file"))?;
        let chain = CertificateDer::pem_slice_iter(&cert_pem)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| NetError::Tls("invalid certificate PEM"))?;
        if chain.is_empty() {
            return Err(NetError::Tls("no certificate in PEM"));
        }
        let key = PrivateKeyDer::from_pem_slice(&key_pem)
            .map_err(|_| NetError::Tls("invalid key PEM"))?;
        Ok(Self { chain, key })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetError {
    Tls(&'static str),
    Bind(String),
    Runtime(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tls(m) => write!(f, "TLS: {m}"),
            Self::Bind(m) => write!(f, "bind: {m}"),
            Self::Runtime(m) => write!(f, "runtime: {m}"),
        }
    }
}

impl std::error::Error for NetError {}

type ConnId = u64;

enum Lifecycle {
    Connected {
        conn: ConnId,
        out: mpsc::Sender<OutFrame>,
    },
    Closed {
        conn: ConnId,
    },
}

/// A frame queued for one connection.
#[derive(Debug)]
struct OutFrame {
    channel: Channel,
    bytes: Vec<u8>,
}

struct FrameEvent {
    conn: ConnId,
    channel: Channel,
    bytes: Vec<u8>,
}

/// A running server: network runtime plus tick thread.
#[derive(Debug)]
pub struct RunningServer {
    local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    tick_thread: Option<JoinHandle<Server>>,
    endpoint: Endpoint,
    runtime: Option<tokio::runtime::Runtime>,
}

impl RunningServer {
    /// Starts the QUIC endpoint and the tick thread.
    pub fn start(
        cfg: ServerConfig,
        limits: SessionLimits,
        identity: TlsIdentity,
    ) -> Result<Self, NetError> {
        cfg.validate().map_err(|e| NetError::Bind(e.to_string()))?;
        let net = NetLimits::for_server(&cfg, &limits);
        let server_config = quic_server_config(identity, &net)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("sixm-net")
            .enable_io()
            .enable_time()
            .build()
            .map_err(|e| NetError::Runtime(e.to_string()))?;
        let endpoint = {
            let _guard = runtime.enter();
            Endpoint::server(server_config, cfg.bind).map_err(|e| NetError::Bind(e.to_string()))?
        };
        let local_addr = endpoint
            .local_addr()
            .map_err(|e| NetError::Bind(e.to_string()))?;

        let (life_tx, life_rx) = std_mpsc::channel::<Lifecycle>();
        let (frame_tx, frame_rx) = std_mpsc::sync_channel::<FrameEvent>(net.frame_queue);
        let stop = Arc::new(AtomicBool::new(false));

        runtime.spawn(accept_loop(endpoint.clone(), life_tx, frame_tx, net));

        let server = Server::new(cfg, limits, DEFAULT_MAX_ENTITIES);
        let tick_stop = Arc::clone(&stop);
        let tick_thread = std::thread::Builder::new()
            .name("sixm-tick".into())
            .spawn(move || tick_loop(server, life_rx, frame_rx, tick_stop, net))
            .map_err(|e| NetError::Runtime(e.to_string()))?;

        tracing::info!(%local_addr, "QUIC endpoint listening");
        Ok(Self {
            local_addr,
            stop,
            tick_thread: Some(tick_thread),
            endpoint,
            runtime: Some(runtime),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Disconnects every client with `ServerShutdown`, stops the tick thread
    /// and the endpoint, and returns the final server state.
    pub fn shutdown(mut self) -> Option<Server> {
        self.stop.store(true, Ordering::Release);
        let server = self.tick_thread.take().and_then(|t| t.join().ok());
        if let Some(rt) = self.runtime.take() {
            let endpoint = self.endpoint.clone();
            rt.block_on(async move {
                // Let writers flush Disconnect frames before closing.
                let _ =
                    tokio::time::timeout(Duration::from_millis(500), endpoint.wait_idle()).await;
                endpoint.close(VarInt::from_u32(close_code::SHUTDOWN), b"shutdown");
            });
            rt.shutdown_timeout(Duration::from_secs(1));
        }
        server
    }

    /// Blocks until the tick thread ends (only after [`Self::shutdown`] or a
    /// fatal error), for the binary.
    pub fn is_running(&self) -> bool {
        self.tick_thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn quic_server_config(
    identity: TlsIdentity,
    net: &NetLimits,
) -> Result<quinn::ServerConfig, NetError> {
    let mut tls = rustls::ServerConfig::builder_with_provider(crypto_provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|_| NetError::Tls("TLS 1.3 unavailable"))?
        .with_no_client_auth()
        .with_single_cert(identity.chain, identity.key)
        .map_err(|_| NetError::Tls("certificate and key do not match"))?;
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = 0; // no 0-RTT (replay), ADR-0001
    let crypto =
        QuicServerConfig::try_from(tls).map_err(|_| NetError::Tls("QUIC crypto config"))?;
    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    server_config.transport_config(Arc::new(transport_config(net)?));
    server_config.migration(false);
    Ok(server_config)
}

/// The rustls crypto backend (ROADMAP › Rozhodnutí: `ring`).
///
/// rustls 0.23.48 deprecates the ring provider because it lacks
/// post-quantum key exchange. Switching to `aws-lc-rs` is an open decision
/// (TODO.md); until then the deprecation is allowed here, in one place.
#[allow(deprecated)]
pub fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Transport parameters shared by server and tests.
pub fn transport_config(net: &NetLimits) -> Result<quinn::TransportConfig, NetError> {
    let mut tc = quinn::TransportConfig::default();
    tc.max_concurrent_bidi_streams(VarInt::from_u32(1));
    tc.max_concurrent_uni_streams(VarInt::from_u32(0));
    tc.max_idle_timeout(Some(
        net.idle_timeout
            .try_into()
            .map_err(|_| NetError::Runtime("idle timeout out of range".into()))?,
    ));
    tc.stream_receive_window(VarInt::from_u32(16 * 1024));
    tc.receive_window(VarInt::from_u32(64 * 1024));
    tc.send_window(256 * 1024);
    tc.datagram_receive_buffer_size(Some(64 * 1024));
    tc.datagram_send_buffer_size(64 * 1024);
    Ok(tc)
}

async fn accept_loop(
    endpoint: Endpoint,
    life_tx: std_mpsc::Sender<Lifecycle>,
    frame_tx: std_mpsc::SyncSender<FrameEvent>,
    net: NetLimits,
) {
    let next_conn = AtomicU64::new(1);
    let active = Arc::new(AtomicUsize::new(0));
    while let Some(incoming) = endpoint.accept().await {
        if !incoming.remote_address_validated() {
            // Address validation: the client must echo a retry token.
            let _ = incoming.retry();
            continue;
        }
        if active.load(Ordering::Acquire) >= net.max_connections {
            incoming.refuse();
            continue;
        }
        let conn = next_conn.fetch_add(1, Ordering::Relaxed);
        let guard = ActiveGuard::new(Arc::clone(&active));
        tokio::spawn(handle_connection(
            incoming,
            conn,
            life_tx.clone(),
            frame_tx.clone(),
            net,
            guard,
        ));
    }
}

/// Decrements the active-connection count when a connection task ends.
struct ActiveGuard(Arc<AtomicUsize>);

impl ActiveGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::AcqRel);
        Self(counter)
    }
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

async fn handle_connection(
    incoming: Incoming,
    conn_id: ConnId,
    life_tx: std_mpsc::Sender<Lifecycle>,
    frame_tx: std_mpsc::SyncSender<FrameEvent>,
    net: NetLimits,
    _guard: ActiveGuard,
) {
    let connection = match tokio::time::timeout(net.connect_timeout, incoming).await {
        Ok(Ok(c)) => c,
        Ok(Err(err)) => {
            tracing::debug!(conn = conn_id, %err, "QUIC handshake failed");
            return;
        }
        Err(_) => {
            tracing::debug!(conn = conn_id, "QUIC handshake timed out");
            return;
        }
    };
    let (out_tx, out_rx) = mpsc::channel::<OutFrame>(net.out_queue);
    if life_tx
        .send(Lifecycle::Connected {
            conn: conn_id,
            out: out_tx,
        })
        .is_err()
    {
        connection.close(VarInt::from_u32(close_code::SHUTDOWN), b"shutdown");
        return;
    }

    let stream = tokio::time::timeout(net.connect_timeout, connection.accept_bi()).await;
    let close = match stream {
        Ok(Ok((send, recv))) => {
            let limiter =
                TokenBucket::new(net.conn_rate_per_sec, net.conn_rate_burst, Instant::now());
            tokio::select! {
                code = read_stream(recv, conn_id, &frame_tx, limiter.clone()) => code,
                code = read_datagrams(&connection, conn_id, &frame_tx, limiter) => code,
                code = write_frames(&connection, send, out_rx) => code,
            }
        }
        Ok(Err(_)) => close_code::NORMAL,
        Err(_) => close_code::HANDSHAKE_TIMEOUT,
    };
    let _ = life_tx.send(Lifecycle::Closed { conn: conn_id });
    connection.close(VarInt::from_u32(close), b"");
}

/// Reads length-prefixed frames from the client stream. Returns a close code.
async fn read_stream(
    mut recv: RecvStream,
    conn_id: ConnId,
    frame_tx: &std_mpsc::SyncSender<FrameEvent>,
    mut limiter: TokenBucket,
) -> u32 {
    let mut reassembly = StreamBuffer::new();
    let mut buf = [0u8; 2048];
    loop {
        let want = reassembly.free().min(buf.len());
        let Some(window) = buf.get_mut(..want) else {
            return close_code::PROTOCOL_ERROR;
        };
        let n = match recv.read(window).await {
            Ok(Some(n)) => n,
            Ok(None) | Err(_) => return close_code::NORMAL,
        };
        let Some(chunk) = buf.get(..n) else {
            return close_code::PROTOCOL_ERROR;
        };
        if reassembly.push(chunk).is_err() {
            return close_code::PROTOCOL_ERROR;
        }
        loop {
            match reassembly.pop_frame() {
                Ok(Some(frame)) => {
                    // A stream frame cannot be dropped silently: over the
                    // connection rate or a full queue closes the connection.
                    if !limiter.try_take(Instant::now()) {
                        tracing::debug!(conn = conn_id, "stream frame rate exceeded");
                        return close_code::PROTOCOL_ERROR;
                    }
                    let event = FrameEvent {
                        conn: conn_id,
                        channel: Channel::Stream,
                        bytes: frame,
                    };
                    if frame_tx.try_send(event).is_err() {
                        return close_code::OVERLOADED;
                    }
                }
                Ok(None) => break,
                Err(err) => {
                    tracing::debug!(conn = conn_id, %err, "invalid stream framing");
                    return close_code::PROTOCOL_ERROR;
                }
            }
        }
    }
}

/// Forwards client datagrams. Oversized or excess datagrams are dropped.
async fn read_datagrams(
    connection: &quinn::Connection,
    conn_id: ConnId,
    frame_tx: &std_mpsc::SyncSender<FrameEvent>,
    mut limiter: TokenBucket,
) -> u32 {
    loop {
        let Ok(datagram) = connection.read_datagram().await else {
            return close_code::NORMAL;
        };
        if datagram.len() > MAX_DATAGRAM_FRAME || !limiter.try_take(Instant::now()) {
            continue;
        }
        let _ = frame_tx.try_send(FrameEvent {
            conn: conn_id,
            channel: Channel::Datagram,
            bytes: datagram.to_vec(),
        });
    }
}

/// Writes frames queued by the tick thread: stream frames with the length
/// prefix, datagrams as they are (dropped if QUIC cannot send them now).
/// Ends when the tick thread drops the sender (session over): finishes the
/// stream and waits for the ack.
async fn write_frames(
    connection: &quinn::Connection,
    mut send: SendStream,
    mut out_rx: mpsc::Receiver<OutFrame>,
) -> u32 {
    while let Some(OutFrame {
        channel,
        bytes: frame,
    }) = out_rx.recv().await
    {
        if channel == Channel::Datagram {
            if frame.len() <= connection.max_datagram_size().unwrap_or(0) {
                let _ = connection.send_datagram(frame.into());
            }
            continue;
        }
        let Ok(len) = u16::try_from(frame.len()) else {
            continue;
        };
        let mut wire = Vec::with_capacity(STREAM_LEN_PREFIX.saturating_add(frame.len()));
        wire.extend_from_slice(&len.to_be_bytes());
        wire.extend_from_slice(&frame);
        // A client that stops reading must not pin this task (and its
        // connection slot) forever: keep-alives would prevent the idle timeout.
        match tokio::time::timeout(WRITE_TIMEOUT, send.write_all(&wire)).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return close_code::NORMAL,
            Err(_) => return close_code::OVERLOADED,
        }
    }
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
    close_code::NORMAL
}

/// Tick thread: owns the [`Server`], applies network events, runs ticks at
/// the configured rate and hands outgoing frames to connections.
fn tick_loop(
    mut server: Server,
    life_rx: std_mpsc::Receiver<Lifecycle>,
    frame_rx: std_mpsc::Receiver<FrameEvent>,
    stop: Arc<AtomicBool>,
    net: NetLimits,
) -> Server {
    let mut conn_to_session: HashMap<ConnId, SessionId> = HashMap::new();
    let mut outs: HashMap<SessionId, mpsc::Sender<OutFrame>> = HashMap::new();
    let period = server.tick_period();
    let mut next = Instant::now();
    let mut last_summary = next;
    loop {
        let now = Instant::now();
        // Lifecycle first, so a connection is known before its frames.
        while let Ok(event) = life_rx.try_recv() {
            match event {
                Lifecycle::Connected { conn, out } => match server.connect(now) {
                    Ok(id) => {
                        conn_to_session.insert(conn, id);
                        outs.insert(id, out);
                    }
                    Err(err) => {
                        tracing::debug!(conn, ?err, "connection refused");
                        let code = match err {
                            ConnectError::ServerFull => DisconnectCode::ServerFull,
                            // Transient: the client may retry shortly.
                            ConnectError::TooManyPendingHandshakes => DisconnectCode::Overloaded,
                        };
                        refuse(&out, code);
                    }
                },
                Lifecycle::Closed { conn } => {
                    if let Some(id) = conn_to_session.remove(&conn) {
                        server.close(id);
                    }
                }
            }
        }
        for event in frame_rx.try_iter().take(net.events_per_tick) {
            if let Some(&id) = conn_to_session.get(&event.conn) {
                server.receive(id, event.channel, &event.bytes, now);
            }
        }
        let stopping = stop.load(Ordering::Acquire);
        if stopping {
            server.disconnect_all(DisconnectReason::ServerShutdown);
        }

        let report = server.tick_at(now);
        dispatch(&mut server, &mut outs, &mut conn_to_session, &report);

        if stopping {
            return server;
        }
        if now.saturating_duration_since(last_summary) >= Duration::from_secs(5) {
            log_summary(&server);
            last_summary = now;
        }
        next = next.checked_add(period).unwrap_or(now);
        let after = Instant::now();
        match next.checked_duration_since(after) {
            Some(wait) => std::thread::sleep(wait),
            None => next = after,
        }
    }
}

/// Sends this tick's frames, then drops the senders of ended sessions so
/// their writers flush and close.
fn dispatch(
    server: &mut Server,
    outs: &mut HashMap<SessionId, mpsc::Sender<OutFrame>>,
    conn_to_session: &mut HashMap<ConnId, SessionId>,
    report: &TickReport,
) {
    for out in server.take_outgoing() {
        let Some(tx) = outs.get(&out.session) else {
            continue;
        };
        let channel = out.channel;
        let sent = tx.try_send(OutFrame {
            channel,
            bytes: out.frame,
        });
        // A full queue drops a datagram (newer state follows next tick) but
        // ends the session for a stream frame instead of buffering forever.
        if sent.is_err() && channel == Channel::Stream {
            server.disconnect(out.session, DisconnectReason::Overloaded);
        }
    }
    for (id, _) in &report.disconnected {
        outs.remove(id);
        conn_to_session.retain(|_, s| s != id);
    }
}

fn refuse(out: &mpsc::Sender<OutFrame>, code: DisconnectCode) {
    let msg = Disconnect {
        code,
        server_protocol_version: PROTOCOL_VERSION,
    };
    let mut buf = [0u8; 16];
    if let Ok(len) = encode_frame(&msg, &mut buf)
        && let Some(frame) = buf.get(..len)
    {
        let _ = out.try_send(OutFrame {
            channel: Channel::Stream,
            bytes: frame.to_vec(),
        });
    }
}

pub fn log_summary(server: &Server) {
    if let Some(s) = server.tick_summary() {
        tracing::info!(
            ticks = server.tick_count(),
            mean_us = s.mean.as_micros(),
            p95_us = s.p95.as_micros(),
            p99_us = s.p99.as_micros(),
            max_us = s.max.as_micros(),
            overruns = server.overruns(),
            sessions = server.session_count(),
            rejections = server.rejections(),
            "tick time"
        );
    }
}
