//! Transport boundary (ADR-0001): what the tick thread needs from the
//! network, independent of QUIC.
//!
//! The tick thread owns a [`ServerTransport`] and only calls non-blocking
//! methods on it. Implementations: QUIC ([`crate::net`]) and an in-memory
//! transport ([`memory`]) for tests and tools.
//!
//! Contract for every implementation:
//! - [`ServerTransport::poll`] never blocks; it returns `Connected` for a
//!   connection before any of its frames, and `Closed` at most once, after
//!   which no more events for that connection follow.
//! - All queues are bounded. A frame that does not fit is refused with
//!   [`SendError::Full`]; nothing grows without limit.
//! - Frames are whole protocol frames (type byte + payload). Size limits per
//!   channel are enforced by the transport before frames reach the tick.
//! - A transport never decodes or trusts message content; validation stays
//!   in [`crate::validation`].

use sixm_proto::Channel;

/// Transport-assigned connection id, never reused while the server runs.
pub type ConnId = u64;

/// Something that happened on the network since the last poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportEvent {
    Connected(ConnId),
    Frame {
        conn: ConnId,
        channel: Channel,
        bytes: Vec<u8>,
    },
    Closed(ConnId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// The connection's outgoing queue is full (client does not read).
    Full,
    /// Unknown or already closed connection.
    Closed,
}

pub trait ServerTransport: Send + 'static {
    /// Appends ready events to `out` without blocking: every pending
    /// connect/close event, and at most `max_frames` frames.
    fn poll(&mut self, max_frames: usize, out: &mut Vec<TransportEvent>);

    /// Queues a frame for a connection without blocking.
    fn send(&mut self, conn: ConnId, channel: Channel, frame: Vec<u8>) -> Result<(), SendError>;

    /// Ends a connection after its queued frames are flushed. Idempotent.
    fn close(&mut self, conn: ConnId);
}

/// In-memory transport: no sockets, no encryption, same contract. For tests
/// and tools that drive the real tick thread without QUIC.
pub mod memory {
    use std::collections::{HashMap, VecDeque};
    use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
    use std::sync::{Arc, Mutex, PoisonError};

    use sixm_proto::Channel;

    use super::{ConnId, SendError, ServerTransport, TransportEvent};

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemoryLimits {
        /// Frames from all clients waiting for the tick.
        pub inbound: usize,
        /// Frames per connection waiting to be read by the client.
        pub outbound: usize,
    }

    impl Default for MemoryLimits {
        fn default() -> Self {
            Self {
                inbound: 4096,
                outbound: 64,
            }
        }
    }

    #[derive(Debug)]
    enum Inbound {
        Connected(ConnId, Arc<Mutex<Outbox>>),
        Frame(ConnId, Channel, Vec<u8>),
        Closed(ConnId),
    }

    #[derive(Debug, Default)]
    struct Outbox {
        frames: VecDeque<(Channel, Vec<u8>)>,
        closed: bool,
    }

    /// Server side; give it to the tick thread.
    #[derive(Debug)]
    pub struct MemoryTransport {
        lifecycle: Receiver<Inbound>,
        frames: Receiver<Inbound>,
        outboxes: HashMap<ConnId, Arc<Mutex<Outbox>>>,
        outbound: usize,
    }

    /// Client side factory; clone it freely.
    #[derive(Debug, Clone)]
    pub struct MemoryNetwork {
        lifecycle: Sender<Inbound>,
        frames: SyncSender<Inbound>,
        next: Arc<Mutex<ConnId>>,
    }

    /// One in-memory client connection.
    #[derive(Debug)]
    pub struct MemoryClient {
        id: ConnId,
        net: MemoryNetwork,
        outbox: Arc<Mutex<Outbox>>,
        open: bool,
    }

    pub fn pair(limits: MemoryLimits) -> (MemoryTransport, MemoryNetwork) {
        let (life_tx, life_rx) = mpsc::channel();
        let (frame_tx, frame_rx) = mpsc::sync_channel(limits.inbound);
        (
            MemoryTransport {
                lifecycle: life_rx,
                frames: frame_rx,
                outboxes: HashMap::new(),
                outbound: limits.outbound,
            },
            MemoryNetwork {
                lifecycle: life_tx,
                frames: frame_tx,
                next: Arc::new(Mutex::new(1)),
            },
        )
    }

    impl MemoryNetwork {
        /// Opens a connection (the server sees `Connected` on its next poll).
        pub fn connect(&self) -> Option<MemoryClient> {
            let id = {
                let mut next = self.next.lock().unwrap_or_else(PoisonError::into_inner);
                let id = *next;
                *next = next.checked_add(1)?;
                id
            };
            let outbox = Arc::new(Mutex::new(Outbox::default()));
            self.lifecycle
                .send(Inbound::Connected(id, Arc::clone(&outbox)))
                .ok()?;
            Some(MemoryClient {
                id,
                net: self.clone(),
                outbox,
                open: true,
            })
        }
    }

    impl MemoryClient {
        pub fn id(&self) -> ConnId {
            self.id
        }

        /// Sends a frame; `false` when the server's inbound queue is full
        /// (the frame is dropped, like a datagram under load).
        pub fn send(&self, channel: Channel, frame: &[u8]) -> bool {
            self.net
                .frames
                .try_send(Inbound::Frame(self.id, channel, frame.to_vec()))
                .is_ok()
        }

        /// Next frame from the server, if any.
        pub fn recv(&self) -> Option<(Channel, Vec<u8>)> {
            self.outbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .frames
                .pop_front()
        }

        /// Whether the server closed this connection (queued frames may still
        /// be readable).
        pub fn is_closed_by_server(&self) -> bool {
            self.outbox
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .closed
        }

        pub fn close(mut self) {
            self.shut();
        }

        fn shut(&mut self) {
            if std::mem::replace(&mut self.open, false) {
                let _ = self.net.lifecycle.send(Inbound::Closed(self.id));
            }
        }
    }

    impl Drop for MemoryClient {
        fn drop(&mut self) {
            self.shut();
        }
    }

    impl ServerTransport for MemoryTransport {
        fn poll(&mut self, max_frames: usize, out: &mut Vec<TransportEvent>) {
            // Lifecycle first, so a connection is known before its frames
            // (same ordering rule as the QUIC transport).
            loop {
                match self.lifecycle.try_recv() {
                    Ok(Inbound::Connected(id, outbox)) => {
                        self.outboxes.insert(id, outbox);
                        out.push(TransportEvent::Connected(id));
                    }
                    Ok(Inbound::Closed(id)) => {
                        if self.outboxes.remove(&id).is_some() {
                            out.push(TransportEvent::Closed(id));
                        }
                    }
                    Ok(Inbound::Frame(..))
                    | Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                        break;
                    }
                }
            }
            for event in self.frames.try_iter().take(max_frames) {
                if let Inbound::Frame(conn, channel, bytes) = event
                    && self.outboxes.contains_key(&conn)
                {
                    out.push(TransportEvent::Frame {
                        conn,
                        channel,
                        bytes,
                    });
                }
            }
        }

        fn send(
            &mut self,
            conn: ConnId,
            channel: Channel,
            frame: Vec<u8>,
        ) -> Result<(), SendError> {
            let outbox = self.outboxes.get(&conn).ok_or(SendError::Closed)?;
            let mut outbox = outbox.lock().unwrap_or_else(PoisonError::into_inner);
            if outbox.closed {
                return Err(SendError::Closed);
            }
            if outbox.frames.len() >= self.outbound {
                return Err(SendError::Full);
            }
            outbox.frames.push_back((channel, frame));
            Ok(())
        }

        fn close(&mut self, conn: ConnId) {
            if let Some(outbox) = self.outboxes.get(&conn) {
                outbox.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
            }
        }
    }
}
