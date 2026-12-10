//! 6M authoritative server core.
//!
//! Krok 1: configuration and metric primitives. Krok 2: entity registry,
//! sessions with bounded queues, central validation layer and tick loop.
//! Krok 3: QUIC transport (ADR-0001) in [`net`], test-token auth behind
//! the `dev-insecure` feature.
#![forbid(unsafe_code)]

// SECURITY.md §3: dev shortcuts must be impossible in release builds.
#[cfg(all(feature = "dev-insecure", not(debug_assertions)))]
compile_error!("the `dev-insecure` feature must not be enabled in release builds");

pub mod aoi;
pub mod auth;
#[cfg(feature = "dev-insecure")]
pub mod bench_world;
pub mod config;
pub mod entity;
pub mod metrics;
pub mod net;
pub mod runner;
pub mod server;
pub mod session;
pub mod transport;
pub mod validation;
