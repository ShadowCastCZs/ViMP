//! 6M client core: QUIC connection to a `sixm-server` and the handshake.
//!
//! The client trusts exactly one certificate (pinned, ADR-0001); there is no
//! "accept any certificate" mode. Server messages are decoded with the same
//! bounded decoder as on the server and never trusted beyond their checks.
#![forbid(unsafe_code)]

pub mod interp;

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
    PROTOCOL_VERSION, ProtoError, Snapshot, SnapshotAck, Welcome, decode_frame, encode_frame,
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

/// rustls 0.23.48 deprecates the ring provider (no post-quantum key
/// exchange); see the server's `net::crypto_provider` and TODO.md.
#[allow(deprecated)]
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

/// An open QUIC connection with the bidirectional stream, before or after
/// the handshake. Low-level access is public for tests and the simulator.
#[derive(Debug)]
pub struct RawConnection {
    endpoint: Endpoint,
    connection: quinn::Connection,
    send: SendStream,
    recv: RecvStream,
    reassembly: StreamBuffer,
    timeout: Duration,
}

impl RawConnection {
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
            .map_err(|e| ClientError::Connect(e.to_string()))?;
        let (send, recv) = connection
            .open_bi()
            .await
            .map_err(|e| ClientError::Connect(e.to_string()))?;
        Ok(Self {
            endpoint,
            connection,
            send,
            recv,
            reassembly: StreamBuffer::new(),
            timeout: cfg.timeout,
        })
    }

    /// Writes raw bytes to the stream (tests send malformed data this way).
    pub async fn send_raw(&mut self, bytes: &[u8]) -> Result<(), ClientError> {
        self.send
            .write_all(bytes)
            .await
            .map_err(|_| ClientError::Closed)
    }

    /// Sends a raw datagram.
    pub fn send_datagram(&self, bytes: &[u8]) -> Result<(), ClientError> {
        self.connection
            .send_datagram(bytes.to_vec().into())
            .map_err(|e| ClientError::Connect(e.to_string()))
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
            match self.recv.read(window).await {
                Ok(Some(n)) => {
                    let chunk = buf.get(..n).ok_or(ClientError::Closed)?;
                    self.reassembly.push(chunk).map_err(ClientError::Protocol)?;
                }
                Ok(None) | Err(_) => return Err(ClientError::Closed),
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
            let datagram = tokio::time::timeout(self.timeout, self.connection.read_datagram())
                .await
                .map_err(|_| ClientError::Timeout)?
                .map_err(|_| ClientError::Closed)?;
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

    /// Closes the connection gracefully.
    /// Sends a `SnapshotAck` datagram (dropped silently by QUIC if it cannot
    /// be sent now; the next ack supersedes it).
    pub fn send_ack(&self, ack: &SnapshotAck) -> Result<(), ClientError> {
        let mut buf = [0u8; 1 + SnapshotAck::MAX_PAYLOAD];
        let n = encode_frame(ack, &mut buf).map_err(ClientError::Protocol)?;
        let frame = buf.get(..n).ok_or(ClientError::Config("ack buffer"))?;
        self.send_datagram(frame)
    }

    /// Current RTT estimate of the QUIC path (measurement only).
    pub fn rtt(&self) -> Duration {
        self.connection.stats().path.rtt
    }

    pub async fn close(self) {
        self.connection.close(VarInt::from_u32(0), b"bye");
        let _ = tokio::time::timeout(Duration::from_secs(1), self.endpoint.wait_idle()).await;
    }
}

/// Handshaked client connection.
#[derive(Debug)]
pub struct Connection {
    pub raw: RawConnection,
    pub welcome: Welcome,
}

/// Connects and performs the versioned handshake.
pub async fn connect(cfg: &ClientConfig) -> Result<Connection, ClientError> {
    let mut raw = RawConnection::open(cfg).await?;
    raw.send_hello(PROTOCOL_VERSION, &cfg.client_build, &cfg.auth_token)
        .await?;
    let welcome = raw.expect_welcome().await?;
    Ok(Connection { raw, welcome })
}

/// [`connect`] that retries only after `Disconnect(Overloaded)` (transient:
/// too many handshakes in flight), with exponential backoff and jitter so
/// many clients do not retry in lockstep. Other errors return immediately.
pub async fn connect_with_retry(
    cfg: &ClientConfig,
    max_attempts: u32,
    base_delay: Duration,
) -> Result<Connection, ClientError> {
    let mut attempt = 0u32;
    loop {
        match connect(cfg).await {
            Err(ClientError::Rejected(DisconnectCode::Overloaded))
                if attempt.saturating_add(1) < max_attempts =>
            {
                let backoff = base_delay.saturating_mul(1u32 << attempt.min(6));
                tokio::time::sleep(backoff.saturating_add(jitter(backoff))).await;
                attempt = attempt.saturating_add(1);
            }
            other => return other,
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
