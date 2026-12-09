//! Userspace UDP proxy that impairs traffic (ADR-0001 › Ověření): random
//! loss, fixed delay and uniform jitter, applied independently in each
//! direction. Independent per-packet delays also reorder packets, as real
//! jitter does. Dev tool: listens on loopback only.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tokio::net::UdpSocket;
use tokio::sync::Mutex;

/// Largest UDP payload forwarded; QUIC stays below 1500.
const MAX_PACKET: usize = 2048;
/// Distinct client addresses served at once.
const MAX_CLIENTS: usize = 2048;

/// Network impairment for one direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Impairment {
    /// Drop probability in percent (0..=100).
    pub loss_pct: f64,
    pub delay: Duration,
    /// Extra delay, uniform in `0..=jitter`.
    pub jitter: Duration,
}

impl Impairment {
    /// From `SIXM_LOSS_PCT`, `SIXM_DELAY_MS`, `SIXM_JITTER_MS` (defaults 0).
    pub fn from_env() -> Result<Self, String> {
        let num = |key: &str| -> Result<f64, String> {
            match std::env::var(key) {
                Ok(v) => v
                    .trim()
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite() && *x >= 0.0)
                    .ok_or_else(|| format!("invalid {key}")),
                Err(_) => Ok(0.0),
            }
        };
        let loss_pct = num("SIXM_LOSS_PCT")?;
        if loss_pct > 100.0 {
            return Err("SIXM_LOSS_PCT must be 0..=100".into());
        }
        let ms = |v: f64| Duration::from_secs_f64((v / 1000.0).min(10.0));
        Ok(Self {
            loss_pct,
            delay: ms(num("SIXM_DELAY_MS")?),
            jitter: ms(num("SIXM_JITTER_MS")?),
        })
    }

    /// `None` = drop, otherwise the delay for this packet.
    fn decide(&self, rng: &AtomicU64) -> Option<Duration> {
        let r = next(rng);
        #[allow(clippy::cast_precision_loss)]
        let u = (r >> 11) as f64 / (1u64 << 53) as f64;
        if u * 100.0 < self.loss_pct {
            return None;
        }
        let j = (next(rng) >> 11) as f64 / (1u64 << 53) as f64;
        Some(self.delay + self.jitter.mul_f64(j))
    }
}

/// xorshift64*: shared, lock-free, deterministic per seed.
fn next(state: &AtomicU64) -> u64 {
    let mut x = state.load(Ordering::Relaxed);
    loop {
        let mut y = x;
        y ^= y >> 12;
        y ^= y << 25;
        y ^= y >> 27;
        match state.compare_exchange_weak(x, y, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return y.wrapping_mul(0x2545_F491_4F6C_DD1D),
            Err(actual) => x = actual,
        }
    }
}

/// Forwards `listen` ↔ `upstream` until the process ends.
pub async fn run(listen: SocketAddr, upstream: SocketAddr, imp: Impairment) -> Result<(), String> {
    if !listen.ip().is_loopback() {
        return Err("proxy listens on loopback only".into());
    }
    let front = Arc::new(UdpSocket::bind(listen).await.map_err(|e| e.to_string())?);
    println!(
        "proxy {listen} -> {upstream}: loss {} %, delay {:?}, jitter {:?} (each direction)",
        imp.loss_pct, imp.delay, imp.jitter
    );
    let rng = Arc::new(AtomicU64::new(0x5EED_6D6D));
    let backs: Arc<Mutex<HashMap<SocketAddr, Arc<UdpSocket>>>> = Arc::default();
    let mut buf = vec![0u8; MAX_PACKET];
    loop {
        let Ok((n, client)) = front.recv_from(&mut buf).await else {
            continue;
        };
        let Some(packet) = buf.get(..n).map(<[u8]>::to_vec) else {
            continue;
        };
        let back = {
            let mut map = backs.lock().await;
            match map.get(&client) {
                Some(s) => Arc::clone(s),
                None => {
                    if map.len() >= MAX_CLIENTS {
                        continue;
                    }
                    let Ok(sock) = UdpSocket::bind((listen.ip(), 0)).await else {
                        continue;
                    };
                    let sock = Arc::new(sock);
                    map.insert(client, Arc::clone(&sock));
                    tokio::spawn(downstream(
                        Arc::clone(&sock),
                        Arc::clone(&front),
                        client,
                        imp,
                        Arc::clone(&rng),
                    ));
                    sock
                }
            }
        };
        if let Some(delay) = imp.decide(&rng) {
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = back.send_to(&packet, upstream).await;
            });
        }
    }
}

/// Server → client direction for one client.
async fn downstream(
    back: Arc<UdpSocket>,
    front: Arc<UdpSocket>,
    client: SocketAddr,
    imp: Impairment,
    rng: Arc<AtomicU64>,
) {
    let mut buf = vec![0u8; MAX_PACKET];
    loop {
        let Ok((n, _)) = back.recv_from(&mut buf).await else {
            continue;
        };
        let Some(packet) = buf.get(..n).map(<[u8]>::to_vec) else {
            continue;
        };
        if let Some(delay) = imp.decide(&rng) {
            let front = Arc::clone(&front);
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                let _ = front.send_to(&packet, client).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn imp(loss_pct: f64) -> Impairment {
        Impairment {
            loss_pct,
            delay: Duration::from_millis(20),
            jitter: Duration::from_millis(50),
        }
    }

    #[test]
    fn loss_rate_and_delay_range() {
        let rng = AtomicU64::new(1);
        let all: Vec<_> = (0..20_000).map(|_| imp(20.0).decide(&rng)).collect();
        let dropped = all.iter().filter(|d| d.is_none()).count();
        assert!((3_600..=4_400).contains(&dropped), "{dropped}");
        for d in all.into_iter().flatten() {
            assert!(d >= Duration::from_millis(20) && d <= Duration::from_millis(70));
        }
        assert!((0..1000).all(|_| imp(0.0).decide(&rng).is_some()));
        assert!((0..1000).all(|_| imp(100.0).decide(&rng).is_none()));
    }
}
