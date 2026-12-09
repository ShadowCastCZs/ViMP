//! Server configuration: safe defaults, environment overrides, validation.
//!
//! SECURITY.md §3: the server listens on loopback only. A non-loopback bind
//! address is refused until all P0 requirements are done.

use std::fmt;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use crate::auth::AuthPolicy;

/// Validated server configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct ServerConfig {
    /// UDP address for QUIC. Must be loopback (see module docs).
    pub bind: SocketAddr,
    /// Simulation tick rate in Hz.
    pub tick_rate_hz: u16,
    /// Maximum number of concurrent client sessions.
    pub max_clients: u16,
    /// Client authentication. `DenyAll` unless built with `dev-insecure`.
    pub auth: AuthPolicy,
    /// TLS certificate chain (PEM) for QUIC.
    pub cert_path: Option<PathBuf>,
    /// TLS private key (PEM) for QUIC. Never logged.
    pub key_path: Option<PathBuf>,
    /// Area of interest: a client receives entities within this distance
    /// (metres) of its own entity. Radius only; grid comes in M5. 🧪
    pub aoi_radius_m: f32,
    /// Benchmark world (`dev-insecure` only): spread entities over a square
    /// of this side (metres) and move them on circles. `None` = off.
    pub bench_area_m: Option<f32>,
}

impl ServerConfig {
    pub const DEFAULT_PORT: u16 = 7777;
    pub const TICK_RATE_RANGE: (u16, u16) = (1, 128);
    pub const MAX_CLIENTS_RANGE: (u16, u16) = (1, 1024);
    pub const AOI_RADIUS_RANGE: (f32, f32) = (1.0, 10_000.0);
    pub const BENCH_AREA_RANGE: (f32, f32) = (1.0, 100_000.0);

    /// Defaults overridden by `SIXM_BIND`, `SIXM_TICK_RATE`, `SIXM_MAX_CLIENTS`,
    /// `SIXM_CERT`, `SIXM_KEY`, `SIXM_AOI_RADIUS` and (only with `dev-insecure`)
    /// `SIXM_DEV_TOKEN` and `SIXM_BENCH_AREA`.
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
        if let Some(v) = lookup("SIXM_AOI_RADIUS") {
            cfg.aoi_radius_m = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_AOI_RADIUS"))?;
        }
        if let Some(v) = lookup("SIXM_BENCH_AREA") {
            let area = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_BENCH_AREA"))?;
            cfg.bench_area_m = Some(area);
        }
        cfg.cert_path = lookup("SIXM_CERT").map(PathBuf::from);
        cfg.key_path = lookup("SIXM_KEY").map(PathBuf::from);
        if let Some(token) = lookup("SIXM_DEV_TOKEN") {
            cfg.auth = dev_token_policy(token.trim())?;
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
        // `contains` is false for NaN, so non-finite values fail closed.
        let (lo, hi) = Self::AOI_RADIUS_RANGE;
        if !(lo..=hi).contains(&self.aoi_radius_m) {
            return Err(ConfigError::OutOfRange("aoi_radius_m"));
        }
        if let Some(area) = self.bench_area_m {
            if !cfg!(feature = "dev-insecure") {
                return Err(ConfigError::DevInsecureNotBuilt);
            }
            let (lo, hi) = Self::BENCH_AREA_RANGE;
            if !(lo..=hi).contains(&area) {
                return Err(ConfigError::OutOfRange("bench_area_m"));
            }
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
            auth: AuthPolicy::DenyAll,
            cert_path: None,
            key_path: None,
            aoi_radius_m: 150.0,
            bench_area_m: None,
        }
    }
}

#[cfg(feature = "dev-insecure")]
fn dev_token_policy(token: &str) -> Result<AuthPolicy, ConfigError> {
    AuthPolicy::dev_token(token).ok_or(ConfigError::OutOfRange("SIXM_DEV_TOKEN"))
}

/// Without `dev-insecure` a configured test token is an error, not ignored,
/// so nobody believes a token protects a build that rejects everyone.
#[cfg(not(feature = "dev-insecure"))]
fn dev_token_policy(_token: &str) -> Result<AuthPolicy, ConfigError> {
    Err(ConfigError::DevInsecureNotBuilt)
}

/// Configuration error. Never contains secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Parse(&'static str),
    OutOfRange(&'static str),
    NonLoopbackBind(SocketAddr),
    DevInsecureNotBuilt,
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
            Self::DevInsecureNotBuilt => write!(
                f,
                "SIXM_DEV_TOKEN or SIXM_BENCH_AREA set, but the server was built without the dev-insecure feature"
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

    #[cfg(not(feature = "dev-insecure"))]
    #[test]
    fn dev_token_without_feature_is_an_error() {
        assert_eq!(
            load(&[("SIXM_DEV_TOKEN", "0123456789abcdef")]),
            Err(ConfigError::DevInsecureNotBuilt)
        );
        assert_eq!(load(&[]).unwrap().auth, AuthPolicy::DenyAll);
    }

    #[cfg(feature = "dev-insecure")]
    #[test]
    fn dev_token_is_validated() {
        assert!(load(&[("SIXM_DEV_TOKEN", "0123456789abcdef")]).is_ok());
        assert_eq!(
            load(&[("SIXM_DEV_TOKEN", "short")]),
            Err(ConfigError::OutOfRange("SIXM_DEV_TOKEN"))
        );
    }

    #[test]
    fn aoi_radius_is_validated() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let cfg = ServerConfig::from_lookup(env(&[("SIXM_AOI_RADIUS", "80")])).unwrap();
        assert_eq!(cfg.aoi_radius_m, 80.0);
        for bad in ["0", "-5", "NaN", "inf", "1e9"] {
            let pairs: &'static [(&'static str, &'static str)] =
                Box::leak(Box::new([("SIXM_AOI_RADIUS", bad)]));
            assert_eq!(
                ServerConfig::from_lookup(env(pairs)),
                Err(ConfigError::OutOfRange("aoi_radius_m")),
                "{bad}"
            );
        }
        assert_eq!(
            ServerConfig::from_lookup(env(&[("SIXM_AOI_RADIUS", "far")])),
            Err(ConfigError::Parse("SIXM_AOI_RADIUS"))
        );
    }

    #[cfg(not(feature = "dev-insecure"))]
    #[test]
    fn bench_world_needs_dev_insecure() {
        let lookup = |k: &str| (k == "SIXM_BENCH_AREA").then(|| "500".to_owned());
        assert_eq!(
            ServerConfig::from_lookup(lookup),
            Err(ConfigError::DevInsecureNotBuilt)
        );
    }
}
