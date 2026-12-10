//! The tick thread: owns the [`Server`] and drives it from any
//! [`ServerTransport`] (ADR-0001: QUIC is replaceable).
//!
//! ```text
//! [transport] --poll: connect/frame/close--> [tick thread: Server]
//!             <--send / close (non-blocking)--
//! ```
//! The tick thread never blocks on the network: a full outgoing queue drops a
//! datagram or ends the session (stream frame), it never waits.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use sixm_proto::{Channel, Disconnect, DisconnectCode, PROTOCOL_VERSION, encode_frame};

use crate::metrics::{LatencySummary, TrafficReport};
use crate::server::{ConnectError, Server, TickReport};
use crate::session::{DisconnectReason, SessionId};
use crate::transport::{ConnId, SendError, ServerTransport, TransportEvent};

/// Latest metrics of a running server, refreshed every
/// [`TickLimits::metrics_interval`] (ROADMAP Úloha 1, krok 5).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MetricsSnapshot {
    /// Tick-time summary over the last `TICK_WINDOW` ticks.
    pub tick: Option<LatencySummary>,
    pub ticks: u64,
    pub overruns: u64,
    pub sessions: usize,
    pub rejections: u64,
    /// Per-client traffic over the last full interval (QUIC only).
    pub traffic: Option<TrafficReport>,
    /// Client datagrams dropped over the rate budget since start.
    pub datagram_drops: u64,
    /// Snapshot ack lag in ticks over acking sessions: (mean, max).
    pub ack_lag: Option<(f64, u64)>,
    /// Entity changes deferred by the byte budget since start.
    pub deferred_changes: u64,
    /// Longest a deferred change had been outdated on its client during the
    /// last interval, in ticks.
    pub max_deferred_age: u64,
}

pub(crate) type SharedMetrics = Arc<Mutex<MetricsSnapshot>>;

pub(crate) fn update_metrics(metrics: &SharedMetrics, f: impl FnOnce(&mut MetricsSnapshot)) {
    let mut guard = metrics.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut guard);
}

/// Tick-thread limits. 🧪 until M7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TickLimits {
    /// Frames handled per tick (the rest wait in the transport's queue).
    pub events_per_tick: usize,
    /// How often tick metrics are summarised and logged.
    pub metrics_interval: Duration,
}

impl Default for TickLimits {
    fn default() -> Self {
        Self {
            events_per_tick: 4096,
            metrics_interval: Duration::from_secs(5),
        }
    }
}

/// A running tick thread over some transport.
#[derive(Debug)]
pub struct TickThread {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Server>>,
    metrics: SharedMetrics,
}

impl TickThread {
    /// Starts the tick thread; it owns `server` and `transport`.
    pub fn spawn<T: ServerTransport>(
        server: Server,
        transport: T,
        limits: TickLimits,
    ) -> std::io::Result<Self> {
        Self::spawn_with_metrics(server, transport, limits, SharedMetrics::default())
    }

    pub(crate) fn spawn_with_metrics<T: ServerTransport>(
        server: Server,
        transport: T,
        limits: TickLimits,
        metrics: SharedMetrics,
    ) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let tick_stop = Arc::clone(&stop);
        let tick_metrics = Arc::clone(&metrics);
        let handle = std::thread::Builder::new()
            .name("sixm-tick".into())
            .spawn(move || tick_loop(server, transport, &tick_stop, limits, &tick_metrics))?;
        Ok(Self {
            stop,
            handle: Some(handle),
            metrics,
        })
    }

    pub fn metrics(&self) -> MetricsSnapshot {
        self.metrics
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn is_running(&self) -> bool {
        self.handle.as_ref().is_some_and(|h| !h.is_finished())
    }

    /// Disconnects every session with `ServerShutdown` (one last tick sends
    /// the `Disconnect` frames), stops the thread and returns the server.
    pub fn shutdown(mut self) -> Option<Server> {
        self.stop.store(true, Ordering::Release);
        self.handle.take().and_then(|h| h.join().ok())
    }
}

impl Drop for TickThread {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// Maps transport connections to sessions.
#[derive(Debug, Default)]
struct Links {
    by_conn: HashMap<ConnId, SessionId>,
    by_session: HashMap<SessionId, ConnId>,
}

fn tick_loop<T: ServerTransport>(
    mut server: Server,
    mut transport: T,
    stop: &AtomicBool,
    limits: TickLimits,
    metrics: &SharedMetrics,
) -> Server {
    let mut links = Links::default();
    let mut events = Vec::new();
    let period = server.tick_period();
    let mut next = Instant::now();
    let mut last_summary = next;
    loop {
        let now = Instant::now();
        events.clear();
        transport.poll(limits.events_per_tick, &mut events);
        for event in events.drain(..) {
            match event {
                TransportEvent::Connected(conn) => match server.connect(now) {
                    Ok(id) => {
                        links.by_conn.insert(conn, id);
                        links.by_session.insert(id, conn);
                    }
                    Err(err) => {
                        tracing::debug!(conn, ?err, "connection refused");
                        let code = match err {
                            ConnectError::ServerFull => DisconnectCode::ServerFull,
                            // Transient: the client may retry shortly.
                            ConnectError::TooManyPendingHandshakes => DisconnectCode::Overloaded,
                        };
                        refuse(&mut transport, conn, code);
                    }
                },
                TransportEvent::Frame {
                    conn,
                    channel,
                    bytes,
                } => {
                    if let Some(&id) = links.by_conn.get(&conn) {
                        server.receive(id, channel, &bytes, now);
                    }
                }
                TransportEvent::Closed(conn) => {
                    if let Some(id) = links.by_conn.remove(&conn) {
                        links.by_session.remove(&id);
                        server.close(id);
                    }
                }
            }
        }
        let stopping = stop.load(Ordering::Acquire);
        if stopping {
            server.disconnect_all(DisconnectReason::ServerShutdown);
        }

        let report = server.tick_at(now);
        dispatch(&mut server, &mut transport, &mut links, &report);

        if stopping {
            return server;
        }
        if now.saturating_duration_since(last_summary) >= limits.metrics_interval {
            log_summary(&server);
            update_metrics(metrics, |m| {
                m.tick = server.tick_summary();
                m.ticks = server.tick_count();
                m.overruns = server.overruns();
                m.sessions = server.session_count();
                m.rejections = server.rejections();
                m.ack_lag = server.ack_lag_summary();
                m.datagram_drops = server.datagram_drops();
                m.deferred_changes = server.deferred_changes();
                m.max_deferred_age = server.take_max_deferred_age();
            });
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

/// Sends this tick's frames, then closes the connections of ended sessions
/// (after their queued frames, e.g. `Disconnect`).
fn dispatch<T: ServerTransport>(
    server: &mut Server,
    transport: &mut T,
    links: &mut Links,
    report: &TickReport,
) {
    for out in server.take_outgoing() {
        let Some(&conn) = links.by_session.get(&out.session) else {
            continue;
        };
        let channel = out.channel;
        // A full queue drops a datagram (newer state follows next tick) but
        // ends the session for a stream frame instead of buffering forever.
        if transport.send(conn, channel, out.frame) == Err(SendError::Full)
            && channel == Channel::Stream
        {
            server.disconnect(out.session, DisconnectReason::Overloaded);
        }
    }
    for (id, _) in &report.disconnected {
        if let Some(conn) = links.by_session.remove(id) {
            links.by_conn.remove(&conn);
            transport.close(conn);
        }
    }
}

fn refuse<T: ServerTransport>(transport: &mut T, conn: ConnId, code: DisconnectCode) {
    let msg = Disconnect {
        code,
        server_protocol_version: PROTOCOL_VERSION,
    };
    let mut buf = [0u8; 16];
    if let Ok(len) = encode_frame(&msg, &mut buf)
        && let Some(frame) = buf.get(..len)
    {
        let _ = transport.send(conn, Channel::Stream, frame.to_vec());
    }
    transport.close(conn);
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
