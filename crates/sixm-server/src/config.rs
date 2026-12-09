//! Server configuration: safe defaults, environment overrides, validation.
//!
//! SECURITY.md §3: the server listens on loopback only. A non-loopback bind
//! address is refused until all P0 requirements are done.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};

/// Validated server configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// UDP address for QUIC. Must be loopback (see module docs).
    pub bind: SocketAddr,
    /// Simulation tick rate in Hz.
    pub tick_rate_hz: u16,
    /// Maximum number of concurrent client sessions.
    pub max_clients: u16,
}

impl ServerConfig {
    pub const DEFAULT_PORT: u16 = 7777;
    pub const TICK_RATE_RANGE: (u16, u16) = (1, 128);
    pub const MAX_CLIENTS_RANGE: (u16, u16) = (1, 1024);

    /// Defaults overridden by `SIXM_BIND`, `SIXM_TICK_RATE`, `SIXM_MAX_CLIENTS`.
    pub fn from_env() -> Result<Self, ConfigError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Like [`Self::from_env`] with an injectable lookup (for tests).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        if let Some(v) = lookup("SIXM_BIND") {
            cfg.bind = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_BIND"))?;
        }
        if let Some(v) = lookup("SIXM_TICK_RATE") {
            cfg.tick_rate_hz = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_TICK_RATE"))?;
        }
        if let Some(v) = lookup("SIXM_MAX_CLIENTS") {
            cfg.max_clients = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_MAX_CLIENTS"))?;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Rejects unsafe or out-of-range values (fail closed).
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !self.bind.ip().is_loopback() {
            return Err(ConfigError::NonLoopbackBind(self.bind));
        }
        let (lo, hi) = Self::TICK_RATE_RANGE;
        if !(lo..=hi).contains(&self.tick_rate_hz) {
            return Err(ConfigError::OutOfRange("tick_rate_hz"));
        }
        let (lo, hi) = Self::MAX_CLIENTS_RANGE;
        if !(lo..=hi).contains(&self.max_clients) {
            return Err(ConfigError::OutOfRange("max_clients"));
        }
        Ok(())
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from((Ipv4Addr::LOCALHOST, Self::DEFAULT_PORT)),
            tick_rate_hz: 30,
            max_clients: 64,
        }
    }
}

/// Configuration error. Never contains secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Parse(&'static str),
    OutOfRange(&'static str),
    NonLoopbackBind(SocketAddr),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(key) => write!(f, "cannot parse {key}"),
            Self::OutOfRange(field) => write!(f, "{field} out of range"),
            Self::NonLoopbackBind(addr) => write!(
                f,
                "refusing non-loopback bind {addr}: P0 security requirements are not complete"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn load(pairs: &[(&str, &str)]) -> Result<ServerConfig, ConfigError> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        ServerConfig::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn defaults_are_loopback_and_valid() {
        let cfg = load(&[]).unwrap();
        assert!(cfg.bind.ip().is_loopback());
        assert_eq!(cfg, ServerConfig::default());
    }

    #[test]
    fn env_overrides_apply() {
        let cfg = load(&[
            ("SIXM_BIND", "[::1]:9000"),
            ("SIXM_TICK_RATE", "60"),
            ("SIXM_MAX_CLIENTS", "10"),
        ])
        .unwrap();
        assert_eq!(cfg.bind.port(), 9000);
        assert_eq!(cfg.tick_rate_hz, 60);
        assert_eq!(cfg.max_clients, 10);
    }

    #[test]
    fn refuses_non_loopback_bind() {
        for addr in ["0.0.0.0:7777", "192.168.1.10:7777", "[::]:7777"] {
            assert!(matches!(
                load(&[("SIXM_BIND", addr)]),
                Err(ConfigError::NonLoopbackBind(_))
            ));
        }
    }

    #[test]
    fn rejects_bad_values() {
        assert_eq!(
            load(&[("SIXM_TICK_RATE", "0")]),
            Err(ConfigError::OutOfRange("tick_rate_hz"))
        );
        assert_eq!(
            load(&[("SIXM_TICK_RATE", "70000")]),
            Err(ConfigError::Parse("SIXM_TICK_RATE"))
        );
        assert_eq!(
            load(&[("SIXM_MAX_CLIENTS", "5000")]),
            Err(ConfigError::OutOfRange("max_clients"))
        );
        assert_eq!(
            load(&[("SIXM_BIND", "localhost")]),
            Err(ConfigError::Parse("SIXM_BIND"))
        );
    }
}
