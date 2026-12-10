//! 6M client core: connection to a `sixm-server` and the handshake.
//!
//! [`ClientSession`] holds the protocol logic over any [`ClientTransport`];
//! [`QuicClientTransport`] is the QUIC implementation ([`RawConnection`]).
//!
//! The client trusts exactly one certificate (pinned, ADR-0001); there is no
//! "accept any certificate" mode. Server messages are decoded with the same
//! bounded decoder as on the server and never trusted beyond their checks.
#![forbid(unsafe_code)]

pub mod interp;
pub mod predict;

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use quinn::crypto::rustls::QuicClientConfig;
use quinn::{Endpoint, RecvStream, SendStream, VarInt};
use rustls_pki_types::CertificateDer;
use sixm_proto::frame::{StreamBuffer, encode_stream_frame};
use sixm_proto::{
    BoundedString, Channel, Direction, Disconnect, DisconnectCode, Hello, MessageType,
    PROTOCOL_VERSION, PlayerInput, PlayerState, ProtoError, Snapshot, SnapshotAck, Welcome,
    decode_frame, encode_frame,
};

/// Must match the server's ALPN.
pub const ALPN: &[u8] = b"sixm";

/// Connection settings. The token is never printed by `Debug`.
#[derive(Clone)]
pub struct ClientConfig {
    pub server: SocketAddr,
    /// Name the certificate is issued for (dev certificate: `localhost`).
    pub server_name: String,
    /// The only certificate the client trusts.
    pub trusted_cert: CertificateDer<'static>,
    pub auth_token: String,
    pub client_build: String,
    pub timeout: Duration,
}

impl fmt::Debug for ClientConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientConfig")
            .field("server", &self.server)
            .field("server_name", &self.server_name)
            .field("auth_token", &"<redacted>")
            .field("client_build", &self.client_build)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientError {
    Config(&'static str),
    Connect(String),
    /// The server ended the session with this code.
    Rejected(DisconnectCode),
    Protocol(ProtoError),
    /// The server sent a message the client did not expect.
    Unexpected(MessageType),
    Timeout,
    Closed,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(m) => write!(f, "config: {m}"),
            Self::Connect(m) => write!(f, "connect: {m}"),
            Self::Rejected(code) => write!(f, "rejected by server: {code:?}"),
            Self::Protocol(e) => write!(f, "protocol: {e}"),
            Self::Unexpected(t) => write!(f, "unexpected message {t:?}"),
            Self::Timeout => write!(f, "timed out"),
            Self::Closed => write!(f, "connection closed"),
        }
    }
}

impl std::error::Error for ClientError {}

impl ClientError {
    /// Worth retrying: the server was busy, the handshake was lost on the
    /// network or the connection broke before `Welcome`. Rejections for
    /// auth, version or a full server are final.
    pub fn is_transient(&self) -> bool {
        matches!(
            self,
            Self::Timeout
                | Self::Closed
                | Self::Rejected(DisconnectCode::Overloaded | DisconnectCode::HandshakeTimeout)
        )
    }
}

/// rustls 0.23.48 deprecates the ring provider (no post-quantum key
/// exchange); see the server's `net::crypto_provider` and TODO.md.
#[allow(deprecated)]
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// Byte-level connection to a server (ADR-0001: QUIC is replaceable). One
/// reliable ordered stream plus unreliable datagrams; framing, decoding and
/// validation live in [`ClientSession`], not in the transport.
// Used with concrete types only, so the futures' `Send` is known to callers.
#[allow(async_fn_in_trait)]
pub trait ClientTransport {
    /// Writes bytes to the reliable stream.
    async fn write_stream(&mut self, bytes: &[u8]) -> Result<(), ClientError>;
    /// Reads stream bytes into `buf`; `Ok(None)` when the server finished it.
    async fn read_stream(&mut self, buf: &mut [u8]) -> Result<Option<usize>, ClientError>;
    /// Sends one datagram (may be dropped, never blocks).
    fn send_datagram(&self, bytes: &[u8]) -> Result<(), ClientError>;
    /// Next received datagram.
    async fn read_datagram(&mut self) -> Result<Vec<u8>, ClientError>;
    /// Round-trip estimate, if the transport has one (measurement only).
    fn rtt(&self) -> Option<Duration>;
    async fn close(self);
}

/// QUIC implementation of [`ClientTransport`] (quinn + rustls, pinned cert).
#[derive(Debug)]
pub struct QuicClientTransport {
    endpoint: Endpoint,
    connection: quinn::Connection,
    send: SendStream,
    recv: RecvStream,
}

impl QuicClientTransport {
    /// Connects, completes TLS and opens the stream. Sends nothing.
    pub async fn open(cfg: &ClientConfig) -> Result<Self, ClientError> {
        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(cfg.trusted_cert.clone())
            .map_err(|_| ClientError::Config("invalid trusted certificate"))?;
        let mut tls = rustls::ClientConfig::builder_with_provider(crypto_provider())
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(|_| ClientError::Config("TLS 1.3 unavailable"))?
            .with_root_certificates(roots)
            .with_no_client_auth();
        tls.alpn_protocols = vec![ALPN.to_vec()];
        tls.enable_early_data = false;
        let crypto = QuicClientConfig::try_from(tls)
            .map_err(|_| ClientError::Config("QUIC crypto config"))?;
        let mut client_config = quinn::ClientConfig::new(Arc::new(crypto));
        let mut transport = quinn::TransportConfig::default();
        transport.keep_alive_interval(Some(Duration::from_secs(2)));
        transport.max_concurrent_uni_streams(VarInt::from_u32(0));
        // Acks and inputs go stale fast: under congestion QUIC drops the
        // oldest queued datagrams instead of releasing a burst later.
        transport.datagram_send_buffer_size(4 * 1024);
        client_config.transport_config(Arc::new(transport));

        let bind = SocketAddr::from((Ipv4Addr::LOCALHOST, 0));
        let mut endpoint =
            Endpoint::client(bind).map_err(|e| ClientError::Connect(e.to_string()))?;
        endpoint.set_default_client_config(client_config);

        let connecting = endpoint
            .connect(cfg.server, &cfg.server_name)
            .map_err(|e| ClientError::Connect(e.to_string()))?;
        let connection = tokio::time::timeout(cfg.timeout, connecting)
            .await
            .map_err(|_| ClientError::Timeout)?
            .map_err(|e| match e {
                quinn::ConnectionError::TimedOut => ClientError::Timeout,
                e => ClientError::Connect(e.to_string()),
            })?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| ClientError::Connect(e.to_string()))?;
        Ok(Self {
            endpoint,
            connection,
            send,
            recv,
        })
    }
}

impl ClientTransport for QuicClientTransport {
    async fn write_stream(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.send
            .write_all(bytes)
            .await
            .map_err(|_| ClientError::Closed)
    }

    async fn read_stream(&mut self, buf: &mut [u8]) -> Result<Option<usize>, ClientError> {
        self.recv.read(buf).await.map_err(|_| ClientError::Closed)
    }

    fn send_datagram(&self, bytes: &[u8]) -> Result<(), ClientError> {
        self.connection
            .send_datagram(bytes.to_vec().into())
            .map_err(|e| ClientError::Connect(e.to_string()))
    }

    async fn read_datagram(&mut self) -> Result<Vec<u8>, ClientError> {
        self.connection
            .read_datagram()
            .await
            .map(|d| d.to_vec())
            .map_err(|_| ClientError::Closed)
    }

    fn rtt(&self) -> Option<Duration> {
        Some(self.connection.stats().path.rtt)
    }

    async fn close(self) {
        self.connection.close(VarInt::from_u32(0), b"bye");
        let _ = tokio::time::timeout(Duration::from_secs(1), self.endpoint.wait_idle()).await;
    }
}

/// Protocol layer over any [`ClientTransport`]: stream framing, message
/// encoding, bounded decoding and timeouts. Low-level access is public for
/// tests and the simulator.
#[derive(Debug)]
pub struct ClientSession<T> {
    transport: T,
    reassembly: StreamBuffer,
    timeout: Duration,
}

/// A QUIC connection before or after the handshake.
pub type RawConnection = ClientSession<QuicClientTransport>;

impl RawConnection {
    /// Connects over QUIC, completes TLS and opens the stream. Sends nothing.
    pub async fn open(cfg: &ClientConfig) -> Result<Self, ClientError> {
        let transport = QuicClientTransport::open(cfg).await?;
        Ok(ClientSession::new(transport, cfg.timeout))
    }
}

impl<T: ClientTransport> ClientSession<T> {
    pub fn new(transport: T, timeout: Duration) -> Self {
        Self {
            transport,
            reassembly: StreamBuffer::new(),
            timeout,
        }
    }

    /// Writes raw bytes to the stream (tests send malformed data this way).
    pub async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.transport.write_stream(bytes).await
    }

    /// Sends a raw datagram.
    pub fn send_datagram(&self, bytes: &[u8]) -> Result<(), ClientError> {
        self.transport.send_datagram(bytes)
    }

    /// Sends `Hello` with the given fields.
    pub async fn send_hello(
        &mut self,
        protocol_version: u16,
        client_build: &str,
        auth_token: &str,
    ) -> Result<(), ClientError> {
        let hello = Hello {
            protocol_version,
            client_build: BoundedString::try_from(client_build)
                .map_err(|_| ClientError::Config("client_build too long"))?,
            auth_token: BoundedString::try_from(auth_token)
                .map_err(|_| ClientError::Config("auth_token too long"))?,
        };
        let mut buf = [0u8; 256];
        let len = encode_stream_frame(&hello, &mut buf).map_err(ClientError::Protocol)?;
        let wire = buf.get(..len).ok_or(ClientError::Config("encode"))?;
        self.send_raw(wire).await
    }

    /// Next complete server frame (type byte + payload), validated for size,
    /// type and direction. `Closed` when the server finished the stream.
    pub async fn recv_frame(&mut self) -> Result<Vec<u8>, ClientError> {
        tokio::time::timeout(self.timeout, self.recv_frame_inner())
            .await
            .map_err(|_| ClientError::Timeout)?
    }

    async fn recv_frame_inner(&mut self) -> Result<Vec<u8>, ClientError> {
        let mut buf = [0u8; 2048];
        loop {
            if let Some(frame) = self.reassembly.pop_frame().map_err(ClientError::Protocol)? {
                decode_frame(&frame, Channel::Stream, Direction::ServerToClient)
                    .map_err(ClientError::Protocol)?;
                return Ok(frame);
            }
            let want = self.reassembly.free().min(buf.len());
            let window = buf.get_mut(..want).ok_or(ClientError::Closed)?;
            match self.transport.read_stream(window).await? {
                Some(n) => {
                    let chunk = buf.get(..n).ok_or(ClientError::Closed)?;
                    self.reassembly.push(chunk).map_err(ClientError::Protocol)?;
                }
                None => return Err(ClientError::Closed),
            }
        }
    }

    /// Next server datagram as a validated `Snapshot` part. Datagrams that
    /// fail validation are skipped (counted in `rejected`), never trusted.
    pub async fn recv_snapshot(
        &mut self,
        rejected: &mut u64,
    ) -> Result<(Snapshot, usize), ClientError> {
        loop {
            let datagram = tokio::time::timeout(self.timeout, self.transport.read_datagram())
                .await
                .map_err(|_| ClientError::Timeout)??;
            let decoded = decode_frame(&datagram, Channel::Datagram, Direction::ServerToClient)
                .and_then(|frame| frame.decode::<Snapshot>());
            match decoded {
                Ok(snapshot) => return Ok((snapshot, datagram.len())),
                Err(_) => *rejected = rejected.saturating_add(1),
            }
        }
    }

    /// Waits for `Welcome`; a `Disconnect` becomes [`ClientError::Rejected`].
    pub async fn expect_welcome(&mut self) -> Result<Welcome, ClientError> {
        let frame = self.recv_frame().await?;
        let parsed = decode_frame(&frame, Channel::Stream, Direction::ServerToClient)
            .map_err(ClientError::Protocol)?;
        match parsed.msg_type {
            MessageType::Welcome => parsed.decode::<Welcome>().map_err(ClientError::Protocol),
            MessageType::Disconnect => {
                let d = parsed
                    .decode::<Disconnect>()
                    .map_err(ClientError::Protocol)?;
                Err(ClientError::Rejected(d.code))
            }
            other => Err(ClientError::Unexpected(other)),
        }
    }

    /// Waits for the server to end the session; returns its code.
    pub async fn expect_disconnect(&mut self) -> Result<DisconnectCode, ClientError> {
        loop {
            let frame = self.recv_frame().await?;
            let parsed = decode_frame(&frame, Channel::Stream, Direction::ServerToClient)
                .map_err(ClientError::Protocol)?;
            if parsed.msg_type == MessageType::Disconnect {
                let d = parsed
                    .decode::<Disconnect>()
                    .map_err(ClientError::Protocol)?;
                return Ok(d.code);
            }
        }
    }

    /// Sends a `SnapshotAck` datagram (dropped silently if it cannot be sent
    /// now; the next ack supersedes it).
    pub fn send_ack(&self, ack: &SnapshotAck) -> Result<(), ClientError> {
        let mut buf = [0u8; 1 + SnapshotAck::MAX_PAYLOAD];
        let n = encode_frame(ack, &mut buf).map_err(ClientError::Protocol)?;
        let frame = buf.get(..n).ok_or(ClientError::Config("ack buffer"))?;
        self.send_datagram(frame)
    }

    /// Sends a `PlayerInput` datagram (dropped silently if it cannot be sent
    /// now; the next one repeats the latest inputs).
    pub fn send_input(&self, input: &PlayerInput) -> Result<(), ClientError> {
        let mut buf = [0u8; 1 + PlayerInput::MAX_PAYLOAD];
        let n = encode_frame(input, &mut buf).map_err(ClientError::Protocol)?;
        let frame = buf.get(..n).ok_or(ClientError::Config("input buffer"))?;
        self.send_datagram(frame)
    }

    /// Sends a `PlayerState` datagram (servers with client movement; the
    /// next one supersedes a lost one).
    pub fn send_state(&self, state: &PlayerState) -> Result<(), ClientError> {
        let mut buf = [0u8; 1 + PlayerState::MAX_PAYLOAD];
        let n = encode_frame(state, &mut buf).map_err(ClientError::Protocol)?;
        let frame = buf.get(..n).ok_or(ClientError::Config("state buffer"))?;
        self.send_datagram(frame)
    }

    /// Current RTT estimate (measurement only; zero if unknown).
    pub fn rtt(&self) -> Duration {
        self.transport.rtt().unwrap_or_default()
    }

    /// Closes the connection gracefully.
    pub async fn close(self) {
        self.transport.close().await;
    }
}

/// Handshaked client connection.
#[derive(Debug)]
pub struct Connection {
    pub raw: RawConnection,
    pub welcome: Welcome,
    /// Handshake attempts it took (1 = first try).
    pub attempts: u32,
}

/// Connects and performs the versioned handshake.
pub async fn connect(cfg: &ClientConfig) -> Result<Connection, ClientError> {
    let mut raw = RawConnection::open(cfg).await?;
    raw.send_hello(PROTOCOL_VERSION, &cfg.client_build, &cfg.auth_token)
        .await?;
    let welcome = raw.expect_welcome().await?;
    Ok(Connection {
        raw,
        welcome,
        attempts: 1,
    })
}

/// How [`connect_with_retry`] repeats a failed handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Total handshake attempts, including the first (at least 1).
    pub max_attempts: u32,
    /// Delay before the first retry; doubles with every further retry.
    pub base_delay: Duration,
    /// Upper bound of one delay (before jitter).
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_attempts: 8,
            base_delay: Duration::from_millis(50),
            max_delay: Duration::from_secs(2),
        }
    }
}

impl RetryPolicy {
    /// Delay before retry number `retry` (0-based), without jitter.
    pub fn backoff(&self, retry: u32) -> Duration {
        self.base_delay
            .saturating_mul(1u32 << retry.min(16))
            .min(self.max_delay)
    }
}

/// [`connect`] that retries transient failures ([`ClientError::is_transient`]:
/// `Overloaded`, a lost handshake, a timeout) with exponential backoff and
/// jitter, so many clients do not retry in lockstep. Final errors return
/// immediately; after the last attempt its error is returned.
pub async fn connect_with_retry(
    cfg: &ClientConfig,
    policy: &RetryPolicy,
) -> Result<Connection, ClientError> {
    connect_with_retry_observed(cfg, policy, |_| {}).await
}

/// [`connect_with_retry`] that reports each error it retries (measurement).
pub async fn connect_with_retry_observed(
    cfg: &ClientConfig,
    policy: &RetryPolicy,
    mut on_retry: impl FnMut(&ClientError),
) -> Result<Connection, ClientError> {
    let max_attempts = policy.max_attempts.max(1);
    let mut retry = 0u32;
    loop {
        match connect(cfg).await {
            Ok(mut conn) => {
                conn.attempts = retry.saturating_add(1);
                return Ok(conn);
            }
            Err(e) if e.is_transient() && retry.saturating_add(1) < max_attempts => {
                on_retry(&e);
                let backoff = policy.backoff(retry);
                tokio::time::sleep(backoff.saturating_add(jitter(backoff))).await;
                retry = retry.saturating_add(1);
            }
            Err(e) => return Err(e),
        }
    }
}

/// Up to `max` of extra delay, from the clock's sub-second noise (no RNG
/// dependency; spreading retries does not need quality randomness).
fn jitter(max: Duration) -> Duration {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let max_nanos = u32::try_from(max.as_nanos()).unwrap_or(u32::MAX);
    Duration::from_nanos(u64::from(nanos.checked_rem(max_nanos.max(1)).unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// Transport with a scripted server side: proves the protocol layer does
    /// not depend on QUIC.
    #[derive(Debug, Default)]
    struct Scripted {
        stream_in: VecDeque<Vec<u8>>,
        datagrams_in: VecDeque<Vec<u8>>,
        written: Vec<u8>,
        sent_datagrams: std::cell::RefCell<Vec<Vec<u8>>>,
    }

    impl ClientTransport for Scripted {
        async fn write_stream(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
            self.written.extend_from_slice(bytes);
            Ok(())
        }
        async fn read_stream(&mut self, buf: &mut [u8]) -> Result<Option<usize>, ClientError> {
            let Some(chunk) = self.stream_in.pop_front() else {
                return Ok(None);
            };
            buf[..chunk.len()].copy_from_slice(&chunk);
            Ok(Some(chunk.len()))
        }
        fn send_datagram(&self, bytes: &[u8]) -> Result<(), ClientError> {
            self.sent_datagrams.borrow_mut().push(bytes.to_vec());
            Ok(())
        }
        async fn read_datagram(&mut self) -> Result<Vec<u8>, ClientError> {
            self.datagrams_in.pop_front().ok_or(ClientError::Closed)
        }
        fn rtt(&self) -> Option<Duration> {
            None
        }
        async fn close(self) {}
    }

    fn stream_frame<M: sixm_proto::Message>(msg: &M) -> Vec<u8> {
        let mut buf = [0u8; 256];
        let n = encode_stream_frame(msg, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    fn session(t: Scripted) -> ClientSession<Scripted> {
        ClientSession::new(t, Duration::from_secs(1))
    }

    #[tokio::test]
    async fn handshake_over_split_stream_chunks() {
        let welcome = Welcome {
            protocol_version: PROTOCOL_VERSION,
            session_id: 7,
            entity_index: 1,
            entity_generation: 0,
            tick_rate_hz: 30,
            server_tick: 99,
        };
        let wire = stream_frame(&welcome);
        let mut t = Scripted::default();
        for byte in &wire {
            t.stream_in.push_back(vec![*byte]); // worst case: 1 byte per read
        }
        let mut s = session(t);
        s.send_hello(PROTOCOL_VERSION, "test", "0123456789abcdef")
            .await
            .unwrap();
        assert_eq!(s.expect_welcome().await.unwrap(), welcome);
        let hello_len = usize::from(u16::from_be_bytes([
            s.transport.written[0],
            s.transport.written[1],
        ]));
        assert_eq!(s.transport.written.len(), 2 + hello_len);
    }

    #[tokio::test]
    async fn disconnect_is_reported_as_rejection() {
        let mut t = Scripted::default();
        t.stream_in.push_back(stream_frame(&Disconnect {
            code: DisconnectCode::AuthFailed,
            server_protocol_version: PROTOCOL_VERSION,
        }));
        let mut s = session(t);
        assert!(matches!(
            s.expect_welcome().await,
            Err(ClientError::Rejected(DisconnectCode::AuthFailed))
        ));
    }

    #[tokio::test]
    async fn hostile_datagrams_are_skipped_and_counted() {
        let snap = Snapshot {
            server_tick: 5,
            part: 0,
            part_count: 1,
            last_processed_input: None,
            origin: [0; 3],
            own: None,
            base_tick: None,
            entities: sixm_proto::BoundedVec::default(),
            moved: sixm_proto::BoundedVec::default(),
            removed: sixm_proto::BoundedVec::default(),
        };
        let mut good = [0u8; 64];
        let n = encode_frame(&snap, &mut good).unwrap();
        let mut t = Scripted::default();
        t.datagrams_in.extend([
            vec![],
            vec![0xFF; 1200],
            vec![MessageType::SnapshotAck as u8, 1, 0], // client→server type
            good[..n - 1].to_vec(),                     // truncated
            good[..n].to_vec(),
        ]);
        let mut s = session(t);
        let mut rejected = 0;
        let (got, len) = s.recv_snapshot(&mut rejected).await.unwrap();
        assert_eq!((got, len, rejected), (snap, n, 4));
        assert!(matches!(
            s.recv_snapshot(&mut rejected).await,
            Err(ClientError::Closed)
        ));
    }

    #[tokio::test]
    async fn ack_is_sent_as_datagram() {
        let s = session(Scripted::default());
        s.send_ack(&SnapshotAck {
            last_tick: 3,
            history: 1,
        })
        .unwrap();
        let sent = s.transport.sent_datagrams.borrow();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0][0], MessageType::SnapshotAck as u8);
    }

    #[test]
    fn only_transient_errors_are_retried() {
        for e in [
            ClientError::Timeout,
            ClientError::Closed,
            ClientError::Rejected(DisconnectCode::Overloaded),
            ClientError::Rejected(DisconnectCode::HandshakeTimeout),
        ] {
            assert!(e.is_transient(), "{e}");
        }
        for e in [
            ClientError::Config("x"),
            ClientError::Connect("tls".into()),
            ClientError::Rejected(DisconnectCode::AuthFailed),
            ClientError::Rejected(DisconnectCode::ProtocolVersionMismatch),
            ClientError::Rejected(DisconnectCode::ServerFull),
            ClientError::Unexpected(MessageType::Snapshot),
        ] {
            assert!(!e.is_transient(), "{e}");
        }
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        let p = RetryPolicy {
            max_attempts: 100,
            base_delay: Duration::from_millis(50),
            max_delay: Duration::from_secs(2),
        };
        assert_eq!(p.backoff(0), Duration::from_millis(50));
        assert_eq!(p.backoff(1), Duration::from_millis(100));
        assert_eq!(p.backoff(5), Duration::from_millis(1600));
        assert_eq!(p.backoff(6), Duration::from_secs(2));
        assert_eq!(p.backoff(u32::MAX), Duration::from_secs(2));
        assert!(jitter(p.backoff(3)) < p.backoff(3));
    }
}
