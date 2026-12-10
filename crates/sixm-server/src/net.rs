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
//! - Each connection holds at most `conn_frame_quota` frames in the shared
//!   queue to the tick, and the quotas of all connections fit in it, so noisy
//!   clients cannot crowd out others (SECURITY.md §1 H4). Over its quota a
//!   connection's datagrams are dropped and its stream is not read
//!   (backpressure through QUIC flow control).
//! - Every connection is address-validated with a QUIC retry token, 0-RTT is
//!   off, TLS 1.3 only, one bidirectional stream per connection.

use std::collections::HashMap;
use std::fs;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use quinn::crypto::rustls::QuicServerConfig;
use quinn::{Endpoint, Incoming, RecvStream, SendStream, VarInt};
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use sixm_proto::Channel;
use sixm_proto::frame::{MAX_DATAGRAM_FRAME, STREAM_LEN_PREFIX, StreamBuffer};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

pub use crate::runner::{MetricsSnapshot, log_summary};

use crate::config::ServerConfig;
use crate::metrics::{TrafficBudget, TrafficReport, TrafficSample};
use crate::runner::{SharedMetrics, TickLimits, TickThread, update_metrics};
use crate::server::{DEFAULT_MAX_ENTITIES, Server};
use crate::session::{SessionLimits, TokenBucket};
use crate::transport::{ConnId, SendError, ServerTransport, TransportEvent};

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
    /// Frames from all connections waiting for the tick thread. At least
    /// `max_connections × conn_frame_quota`.
    pub frame_queue: usize,
    /// Frames one connection may have waiting in `frame_queue`.
    pub conn_frame_quota: usize,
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
    /// How often tick-time and traffic metrics are summarised and logged.
    pub metrics_interval: Duration,
}

impl NetLimits {
    pub fn for_server(cfg: &ServerConfig, limits: &SessionLimits) -> Self {
        let max_connections = usize::from(cfg.max_clients).saturating_mul(2);
        let conn_frame_quota = 32;
        Self {
            frame_queue: max_connections.saturating_mul(conn_frame_quota),
            conn_frame_quota,
            out_queue: 64,
            events_per_tick: 4096,
            max_connections,
            idle_timeout: Duration::from_secs(10),
            connect_timeout: limits.handshake_timeout,
            conn_rate_per_sec: limits.rate_per_sec.saturating_mul(2),
            conn_rate_burst: limits.rate_burst.saturating_mul(2),
            metrics_interval: Duration::from_secs(5),
        }
    }

    /// Rejects limits under which the shared frame queue could fill up.
    pub fn validate(&self) -> Result<(), NetError> {
        let reserved = self
            .max_connections
            .checked_mul(self.conn_frame_quota)
            .ok_or(NetError::Config("frame quotas overflow"))?;
        if self.conn_frame_quota == 0 || self.max_connections == 0 {
            return Err(NetError::Config("connection limits must be positive"));
        }
        if reserved > self.frame_queue {
            return Err(NetError::Config(
                "frame_queue must hold max_connections × conn_frame_quota",
            ));
        }
        Ok(())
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
    Config(&'static str),
    Tls(&'static str),
    Bind(String),
    Runtime(String),
}

impl std::fmt::Display for NetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(m) => write!(f, "config: {m}"),
            Self::Tls(m) => write!(f, "TLS: {m}"),
            Self::Bind(m) => write!(f, "bind: {m}"),
            Self::Runtime(m) => write!(f, "runtime: {m}"),
        }
    }
}

impl std::error::Error for NetError {}

/// Application bytes of one connection (frames, before QUIC).
#[derive(Debug, Default)]
struct PayloadCounters {
    down: AtomicU64,
    up: AtomicU64,
}

impl PayloadCounters {
    fn add(counter: &AtomicU64, bytes: usize) {
        counter.fetch_add(u64::try_from(bytes).unwrap_or(u64::MAX), Ordering::Relaxed);
    }
}

/// Established connections, read by the metrics reporter. Bounded by
/// `max_connections`; entries are removed when the connection task ends.
type ConnRegistry = Arc<Mutex<HashMap<ConnId, (quinn::Connection, Arc<PayloadCounters>)>>>;

/// Removes a connection from the registry when its task ends.
struct RegistryGuard {
    registry: ConnRegistry,
    conn: ConnId,
}

impl Drop for RegistryGuard {
    fn drop(&mut self) {
        self.registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.conn);
    }
}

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
    /// The connection's quota slot, freed when the tick thread takes it.
    _slot: OwnedSemaphorePermit,
}

/// QUIC side of [`ServerTransport`], owned by the tick thread. Connection
/// tasks feed it through bounded channels; it never blocks.
struct QuicServerTransport {
    life_rx: std_mpsc::Receiver<Lifecycle>,
    frame_rx: std_mpsc::Receiver<FrameEvent>,
    outs: HashMap<ConnId, mpsc::Sender<OutFrame>>,
}

impl ServerTransport for QuicServerTransport {
    fn poll(&mut self, max_frames: usize, out: &mut Vec<TransportEvent>) {
        // Lifecycle first, so a connection is known before its frames.
        while let Ok(event) = self.life_rx.try_recv() {
            match event {
                Lifecycle::Connected { conn, out: tx } => {
                    self.outs.insert(conn, tx);
                    out.push(TransportEvent::Connected(conn));
                }
                Lifecycle::Closed { conn } => {
                    self.outs.remove(&conn);
                    out.push(TransportEvent::Closed(conn));
                }
            }
        }
        for event in self.frame_rx.try_iter().take(max_frames) {
            out.push(TransportEvent::Frame {
                conn: event.conn,
                channel: event.channel,
                bytes: event.bytes,
            });
        }
    }

    fn send(&mut self, conn: ConnId, channel: Channel, frame: Vec<u8>) -> Result<(), SendError> {
        let tx = self.outs.get(&conn).ok_or(SendError::Closed)?;
        tx.try_send(OutFrame {
            channel,
            bytes: frame,
        })
        .map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => SendError::Full,
            mpsc::error::TrySendError::Closed(_) => SendError::Closed,
        })
    }

    /// Dropping the sender lets the writer flush queued frames, finish the
    /// stream and close the connection.
    fn close(&mut self, conn: ConnId) {
        self.outs.remove(&conn);
    }
}

/// A running server: network runtime plus tick thread.
#[derive(Debug)]
pub struct RunningServer {
    local_addr: SocketAddr,
    tick: Option<TickThread>,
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
        let net = NetLimits::for_server(&cfg, &limits);
        Self::start_with(cfg, limits, net, identity)
    }

    /// [`Self::start`] with explicit network limits (tests, benchmarks).
    pub fn start_with(
        cfg: ServerConfig,
        limits: SessionLimits,
        net: NetLimits,
        identity: TlsIdentity,
    ) -> Result<Self, NetError> {
        cfg.validate().map_err(|e| NetError::Bind(e.to_string()))?;
        net.validate()?;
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
        let metrics = SharedMetrics::default();
        let registry = ConnRegistry::default();
        runtime.spawn(accept_loop(
            endpoint.clone(),
            life_tx,
            frame_tx,
            net,
            Arc::clone(&registry),
        ));
        runtime.spawn(traffic_reporter(registry, Arc::clone(&metrics), net));

        let server = Server::new(cfg, limits, DEFAULT_MAX_ENTITIES);
        let transport = QuicServerTransport {
            life_rx,
            frame_rx,
            outs: HashMap::new(),
        };
        let tick_limits = TickLimits {
            events_per_tick: net.events_per_tick,
            metrics_interval: net.metrics_interval,
        };
        let tick = TickThread::spawn_with_metrics(server, transport, tick_limits, metrics)
            .map_err(|e| NetError::Runtime(e.to_string()))?;

        tracing::info!(%local_addr, "QUIC endpoint listening");
        Ok(Self {
            local_addr,
            tick: Some(tick),
            endpoint,
            runtime: Some(runtime),
        })
    }

    /// Latest metrics (tick time, sessions, per-client traffic).
    pub fn metrics(&self) -> MetricsSnapshot {
        self.tick
            .as_ref()
            .map(TickThread::metrics)
            .unwrap_or_default()
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Disconnects every client with `ServerShutdown`, stops the tick thread
    /// and the endpoint, and returns the final server state.
    pub fn shutdown(mut self) -> Option<Server> {
        let server = self.tick.take().and_then(TickThread::shutdown);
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
        self.tick.as_ref().is_some_and(TickThread::is_running)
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
    registry: ConnRegistry,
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
            Arc::clone(&registry),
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
    registry: ConnRegistry,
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
    let counters = Arc::new(PayloadCounters::default());
    registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(conn_id, (connection.clone(), Arc::clone(&counters)));
    let _registered = RegistryGuard {
        registry,
        conn: conn_id,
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
            let quota = Arc::new(Semaphore::new(net.conn_frame_quota));
            let input = Input {
                conn: conn_id,
                frame_tx: &frame_tx,
                quota: &quota,
                counters: &counters,
            };
            tokio::select! {
                code = read_stream(recv, &input, limiter.clone()) => code,
                code = read_datagrams(&connection, &input, limiter) => code,
                code = write_frames(&connection, send, out_rx, &counters) => code,
            }
        }
        Ok(Err(_)) => close_code::NORMAL,
        Err(_) => close_code::HANDSHAKE_TIMEOUT,
    };
    let _ = life_tx.send(Lifecycle::Closed { conn: conn_id });
    connection.close(VarInt::from_u32(close), b"");
}

/// What both readers of one connection share.
struct Input<'a> {
    conn: ConnId,
    frame_tx: &'a std_mpsc::SyncSender<FrameEvent>,
    /// Free slots of this connection in `frame_tx`.
    quota: &'a Arc<Semaphore>,
    counters: &'a PayloadCounters,
}

/// Reads length-prefixed frames from the client stream. Returns a close code.
async fn read_stream(mut recv: RecvStream, input: &Input<'_>, mut limiter: TokenBucket) -> u32 {
    let conn_id = input.conn;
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
        PayloadCounters::add(&input.counters.up, n);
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
                    // connection rate closes the connection. Over the quota
                    // the stream waits (QUIC flow control pushes back).
                    if !limiter.try_take(Instant::now()) {
                        tracing::debug!(conn = conn_id, "stream frame rate exceeded");
                        return close_code::PROTOCOL_ERROR;
                    }
                    let Ok(slot) = Arc::clone(input.quota).acquire_owned().await else {
                        return close_code::NORMAL;
                    };
                    let event = FrameEvent {
                        conn: conn_id,
                        channel: Channel::Stream,
                        bytes: frame,
                        _slot: slot,
                    };
                    // Quotas fit in the queue; full only while frames of
                    // just-closed connections still wait there.
                    if input.frame_tx.try_send(event).is_err() {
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

/// Forwards client datagrams. Oversized, excess or over-quota datagrams are
/// dropped.
async fn read_datagrams(
    connection: &quinn::Connection,
    input: &Input<'_>,
    mut limiter: TokenBucket,
) -> u32 {
    loop {
        let Ok(datagram) = connection.read_datagram().await else {
            return close_code::NORMAL;
        };
        PayloadCounters::add(&input.counters.up, datagram.len());
        if datagram.len() > MAX_DATAGRAM_FRAME || !limiter.try_take(Instant::now()) {
            continue;
        }
        let Ok(slot) = Arc::clone(input.quota).try_acquire_owned() else {
            continue;
        };
        let _ = input.frame_tx.try_send(FrameEvent {
            conn: input.conn,
            channel: Channel::Datagram,
            bytes: datagram.to_vec(),
            _slot: slot,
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
    counters: &PayloadCounters,
) -> u32 {
    while let Some(OutFrame {
        channel,
        bytes: frame,
    }) = out_rx.recv().await
    {
        if channel == Channel::Datagram {
            let len = frame.len();
            if len <= connection.max_datagram_size().unwrap_or(0)
                && connection.send_datagram(frame.into()).is_ok()
            {
                PayloadCounters::add(&counters.down, len);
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
            Ok(Ok(())) => PayloadCounters::add(&counters.down, wire.len()),
            Ok(Err(_)) => return close_code::NORMAL,
            Err(_) => return close_code::OVERLOADED,
        }
    }
    let _ = send.finish();
    let _ = tokio::time::timeout(Duration::from_secs(1), send.stopped()).await;
    close_code::NORMAL
}

/// Every `metrics_interval`: per-client UDP and payload bytes per second from
/// QUIC statistics, logged and compared against [`TrafficBudget`]. Only
/// connections seen in the previous sample count (full window).
async fn traffic_reporter(registry: ConnRegistry, metrics: SharedMetrics, net: NetLimits) {
    let mut interval = tokio::time::interval(net.metrics_interval);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut prev: HashMap<ConnId, TrafficSample> = HashMap::new();
    let mut prev_at = Instant::now();
    loop {
        interval.tick().await;
        let now = Instant::now();
        let current: HashMap<ConnId, TrafficSample> = registry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(&id, (conn, counters))| {
                let stats = conn.stats();
                let sample = TrafficSample {
                    down_wire: stats.udp_tx.bytes,
                    up_wire: stats.udp_rx.bytes,
                    down_payload: counters.down.load(Ordering::Relaxed),
                    up_payload: counters.up.load(Ordering::Relaxed),
                    sent_packets: stats.path.sent_packets,
                    lost_packets: stats.path.lost_packets,
                    rtt: stats.path.rtt,
                };
                (id, sample)
            })
            .collect();
        let deltas: Vec<TrafficSample> = current
            .iter()
            .filter_map(|(id, cur)| prev.get(id).map(|old| delta(cur, old)))
            .collect();
        let window = now.saturating_duration_since(prev_at);
        if let Some(report) = TrafficReport::from_samples(&deltas, window)
            && report.clients > 0
        {
            log_traffic(&report);
            update_metrics(&metrics, |m| m.traffic = Some(report));
        }
        prev = current;
        prev_at = now;
    }
}

fn delta(cur: &TrafficSample, old: &TrafficSample) -> TrafficSample {
    TrafficSample {
        down_wire: cur.down_wire.saturating_sub(old.down_wire),
        up_wire: cur.up_wire.saturating_sub(old.up_wire),
        down_payload: cur.down_payload.saturating_sub(old.down_payload),
        up_payload: cur.up_payload.saturating_sub(old.up_payload),
        sent_packets: cur.sent_packets.saturating_sub(old.sent_packets),
        lost_packets: cur.lost_packets.saturating_sub(old.lost_packets),
        rtt: cur.rtt,
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // log output
fn log_traffic(r: &TrafficReport) {
    tracing::info!(
        clients = r.clients,
        down_wire_bps_mean = r.down_wire_bps.mean as u64,
        down_wire_bps_p95 = r.down_wire_bps.p95 as u64,
        down_wire_bps_max = r.down_wire_bps.max as u64,
        up_wire_bps_max = r.up_wire_bps.max as u64,
        down_payload_bps_mean = r.down_payload_bps.mean as u64,
        rtt_ms_p95 = r.rtt_ms.p95,
        loss_pct = r.loss_pct,
        "traffic per client"
    );
    for exceeded in r.exceeded(&TrafficBudget::ARCHITECTURE) {
        tracing::warn!(?exceeded, "traffic budget exceeded");
    }
}
