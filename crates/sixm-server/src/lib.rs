//! 6M authoritative server core.
//!
//! Krok 1: configuration and metric primitives. Krok 2: entity registry,
//! sessions with bounded queues, central validation layer and tick loop.
//! Transport (ADR-0001) follows in krok 3.
#![forbid(unsafe_code)]

pub mod config;
pub mod entity;
pub mod metrics;
pub mod server;
pub mod session;
pub mod validation;
