//! 6M authoritative server core.
//!
//! Úloha 1, krok 1: configuration with safe defaults and metric primitives.
//! Tick loop, entity registry and validation layer follow in krok 2.
#![forbid(unsafe_code)]

pub mod config;
pub mod metrics;
