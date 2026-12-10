//! Server configuration: safe defaults, then an optional file, then
//! environment overrides, then validation.
//!
//! SECURITY.md §3: the server listens on loopback only. A non-loopback bind
//! address is refused until all P0 requirements are done.
//!
//! The file (`SIXM_CONFIG`) is a flat TOML subset: `key = value` lines, `#`
//! comments, values bare or in double quotes without escapes. Unknown or
//! repeated keys are errors (fail closed). Secrets never go in the file: the
//! dev token is accepted only from `SIXM_DEV_TOKEN`. See
//! `config/server.example.toml`.

use std::fmt;
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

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
    /// Movement authority (ROADMAP › Rozhodnutí: autorita nad pohybem):
    /// `true` = game clients report their character (`PlayerState`, checked
    /// by the server), `false` = the server simulates `PlayerInput`.
    /// Chosen by the server, never by the client.
    pub client_movement: bool,
}

impl ServerConfig {
    pub const DEFAULT_PORT: u16 = 7777;
    pub const TICK_RATE_RANGE: (u16, u16) = (1, 128);
    pub const MAX_CLIENTS_RANGE: (u16, u16) = (1, 1024);
    pub const AOI_RADIUS_RANGE: (f32, f32) = (1.0, 10_000.0);
    pub const BENCH_AREA_RANGE: (f32, f32) = (1.0, 100_000.0);

    /// Largest configuration file read.
    pub const MAX_FILE_BYTES: usize = 16 * 1024;

    /// Settings that a file and the environment can both set: (file key,
    /// environment variable).
    pub const SETTINGS: [(&'static str, &'static str); 7] = [
        ("bind", "SIXM_BIND"),
        ("tick_rate_hz", "SIXM_TICK_RATE"),
        ("max_clients", "SIXM_MAX_CLIENTS"),
        ("aoi_radius_m", "SIXM_AOI_RADIUS"),
        ("client_movement", "SIXM_CLIENT_MOVEMENT"),
        ("cert", "SIXM_CERT"),
        ("key", "SIXM_KEY"),
    ];

    /// Defaults, then the file named by `SIXM_CONFIG` (if set), then
    /// `SIXM_BIND`, `SIXM_TICK_RATE`, `SIXM_MAX_CLIENTS`, `SIXM_AOI_RADIUS`,
    /// `SIXM_CERT`, `SIXM_KEY` and (only with `dev-insecure`) `SIXM_DEV_TOKEN`
    /// and `SIXM_BENCH_AREA`.
    pub fn from_env() -> Result<Self, ConfigError> {
        let file = match std::env::var_os("SIXM_CONFIG") {
            Some(path) => {
                let path = PathBuf::from(path);
                let text = read_bounded(&path)?;
                let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                Some((text, dir))
            }
            None => None,
        };
        Self::from_sources(
            file.as_ref()
                .map(|(text, dir)| (text.as_str(), dir.as_path())),
            |key| std::env::var(key).ok(),
        )
    }

    /// Like [`Self::from_env`] without a file and with an injectable lookup.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        Self::from_sources(None, lookup)
    }

    /// File contents (and the directory relative paths in it are resolved
    /// against) plus environment lookup, in that order of precedence.
    pub fn from_sources(
        file: Option<(&str, &Path)>,
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let mut cfg = Self::default();
        if let Some((text, dir)) = file {
            for (key, value) in parse_file(text)? {
                cfg.apply(key, &value, key, Some(dir))?;
            }
        }
        for (key, env) in Self::SETTINGS {
            if let Some(value) = lookup(env) {
                cfg.apply(key, &value, env, None)?;
            }
        }
        if let Some(v) = lookup("SIXM_BENCH_AREA") {
            let area = v
                .trim()
                .parse()
                .map_err(|_| ConfigError::Parse("SIXM_BENCH_AREA"))?;
            cfg.bench_area_m = Some(area);
        }
        if let Some(token) = lookup("SIXM_DEV_TOKEN") {
            cfg.auth = dev_token_policy(token.trim())?;
        }
        cfg.validate()?;
        Ok(cfg)
    }

    /// Sets one setting; `label` names the source in errors.
    fn apply(
        &mut self,
        key: &str,
        value: &str,
        label: &'static str,
        base: Option<&Path>,
    ) -> Result<(), ConfigError> {
        let value = value.trim();
        let parse_err = || ConfigError::Parse(label);
        match key {
            "bind" => self.bind = value.parse().map_err(|_| parse_err())?,
            "tick_rate_hz" => self.tick_rate_hz = value.parse().map_err(|_| parse_err())?,
            "max_clients" => self.max_clients = value.parse().map_err(|_| parse_err())?,
            "aoi_radius_m" => self.aoi_radius_m = value.parse().map_err(|_| parse_err())?,
            "client_movement" => {
                self.client_movement = match value {
                    "true" => true,
                    "false" => false,
                    _ => return Err(parse_err()),
                }
            }
            "cert" | "key" => {
                if value.is_empty() {
                    return Err(parse_err());
                }
                let path = match base {
                    Some(dir) => dir.join(value),
                    None => PathBuf::from(value),
                };
                if key == "cert" {
                    self.cert_path = Some(path);
                } else {
                    self.key_path = Some(path);
                }
            }
            _ => return Err(parse_err()),
        }
        Ok(())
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
            client_movement: false,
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

/// Reads at most [`ServerConfig::MAX_FILE_BYTES`] of UTF-8.
fn read_bounded(path: &Path) -> Result<String, ConfigError> {
    let file = std::fs::File::open(path).map_err(|_| ConfigError::FileRead)?;
    let limit = u64::try_from(ServerConfig::MAX_FILE_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|_| ConfigError::FileRead)?;
    if bytes.len() > ServerConfig::MAX_FILE_BYTES {
        return Err(ConfigError::FileTooLarge);
    }
    String::from_utf8(bytes).map_err(|_| ConfigError::FileRead)
}

/// Parses the flat file format into (known key, value) pairs.
fn parse_file(text: &str) -> Result<Vec<(&'static str, String)>, ConfigError> {
    if text.len() > ServerConfig::MAX_FILE_BYTES {
        return Err(ConfigError::FileTooLarge);
    }
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = index.saturating_add(1);
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let (key, rest) = trimmed
            .split_once('=')
            .ok_or(ConfigError::FileSyntax { line })?;
        let key = key.trim();
        if SECRET_KEYS.contains(&key) {
            return Err(ConfigError::SecretInFile { line });
        }
        let known = ServerConfig::SETTINGS
            .iter()
            .map(|(k, _)| *k)
            .find(|k| *k == key)
            .ok_or(ConfigError::UnknownKey { line })?;
        if out.iter().any(|(k, _)| *k == known) {
            return Err(ConfigError::DuplicateKey { line });
        }
        out.push((
            known,
            parse_value(rest.trim()).ok_or(ConfigError::FileSyntax { line })?,
        ));
    }
    Ok(out)
}

/// Keys that would hold secrets; refused so they cannot end up in a file.
const SECRET_KEYS: [&str; 3] = ["dev_token", "auth_token", "token"];

/// `"quoted"` (no escapes, no inner quote) or bare up to a `#` comment.
fn parse_value(rest: &str) -> Option<String> {
    let value = if let Some(inner) = rest.strip_prefix('"') {
        let (inner, after) = inner.split_once('"')?;
        let after = after.trim();
        if !(after.is_empty() || after.starts_with('#')) || inner.contains('\\') {
            return None;
        }
        inner
    } else {
        let bare = rest.split_once('#').map_or(rest, |(v, _)| v).trim();
        if bare.contains('"') {
            return None;
        }
        bare
    };
    (!value.is_empty()).then(|| value.to_owned())
}

/// Configuration error. Never contains secrets or file contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Parse(&'static str),
    OutOfRange(&'static str),
    NonLoopbackBind(SocketAddr),
    DevInsecureNotBuilt,
    FileRead,
    FileTooLarge,
    FileSyntax { line: usize },
    UnknownKey { line: usize },
    DuplicateKey { line: usize },
    SecretInFile { line: usize },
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
            Self::FileRead => write!(f, "cannot read config file (SIXM_CONFIG) as UTF-8"),
            Self::FileTooLarge => write!(
                f,
                "config file larger than {} bytes",
                ServerConfig::MAX_FILE_BYTES
            ),
            Self::FileSyntax { line } => {
                write!(f, "config file line {line}: expected key = value")
            }
            Self::UnknownKey { line } => write!(f, "config file line {line}: unknown key"),
            Self::DuplicateKey { line } => write!(f, "config file line {line}: repeated key"),
            Self::SecretInFile { line } => write!(
                f,
                "config file line {line}: secrets are not read from the file, use SIXM_DEV_TOKEN"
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
    fn client_movement_is_off_by_default_and_strictly_parsed() {
        assert!(!load(&[]).unwrap().client_movement);
        assert!(
            load(&[("SIXM_CLIENT_MOVEMENT", "true")])
                .unwrap()
                .client_movement
        );
        assert!(
            !load(&[("SIXM_CLIENT_MOVEMENT", "false")])
                .unwrap()
                .client_movement
        );
        for bad in ["1", "yes", "TRUE", ""] {
            assert_eq!(
                load(&[("SIXM_CLIENT_MOVEMENT", bad)]),
                Err(ConfigError::Parse("SIXM_CLIENT_MOVEMENT")),
                "{bad:?}"
            );
        }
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

    fn from_file(text: &str, env: &[(&str, &str)]) -> Result<ServerConfig, ConfigError> {
        let map: HashMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        ServerConfig::from_sources(Some((text, Path::new("conf"))), |k| map.get(k).cloned())
    }

    const EXAMPLE: &str = include_str!("../../../config/server.example.toml");

    #[test]
    fn example_file_is_valid_and_matches_defaults() {
        let cfg = from_file(EXAMPLE, &[]).unwrap();
        let defaults = ServerConfig::default();
        assert_eq!(cfg.bind, defaults.bind);
        assert_eq!(cfg.tick_rate_hz, defaults.tick_rate_hz);
        assert_eq!(cfg.max_clients, defaults.max_clients);
        assert_eq!(cfg.aoi_radius_m, defaults.aoi_radius_m);
    }

    #[test]
    fn file_values_apply_and_env_wins() {
        let text = "# comment\n\nbind = \"127.0.0.1:9100\"  # trailing\n\
                    tick_rate_hz = 20\nmax_clients=8\naoi_radius_m = 90.5\n\
                    cert = \"dev-certs/cert.pem\"\nkey = dev-certs/key.pem\n";
        let cfg = from_file(text, &[]).unwrap();
        assert_eq!(cfg.bind.port(), 9100);
        assert_eq!((cfg.tick_rate_hz, cfg.max_clients), (20, 8));
        assert_eq!(cfg.aoi_radius_m, 90.5);
        // Relative paths resolve against the file's directory.
        assert_eq!(
            cfg.cert_path,
            Some(Path::new("conf").join("dev-certs/cert.pem"))
        );
        assert_eq!(
            cfg.key_path,
            Some(Path::new("conf").join("dev-certs/key.pem"))
        );

        let cfg = from_file(text, &[("SIXM_TICK_RATE", "60"), ("SIXM_KEY", "/k.pem")]).unwrap();
        assert_eq!(cfg.tick_rate_hz, 60, "env overrides the file");
        assert_eq!(
            cfg.key_path,
            Some(PathBuf::from("/k.pem")),
            "env paths as given"
        );
        assert_eq!(cfg.max_clients, 8, "file value kept where env is silent");
    }

    #[test]
    fn malformed_files_are_rejected_with_line() {
        let cases: &[(&str, ConfigError)] = &[
            ("bind", ConfigError::FileSyntax { line: 1 }),
            (
                "[server]\nbind = 127.0.0.1:1",
                ConfigError::FileSyntax { line: 1 },
            ),
            ("\nport = 1", ConfigError::UnknownKey { line: 2 }),
            (
                "max_clients = 4\nmax_clients = 5",
                ConfigError::DuplicateKey { line: 2 },
            ),
            ("cert = \"unterminated", ConfigError::FileSyntax { line: 1 }),
            ("cert = \"a\" junk", ConfigError::FileSyntax { line: 1 }),
            ("cert = \"C:\\certs\"", ConfigError::FileSyntax { line: 1 }),
            ("cert = a\"b", ConfigError::FileSyntax { line: 1 }),
            ("cert =   # nothing", ConfigError::FileSyntax { line: 1 }),
            (
                "dev_token = \"0123456789abcdef\"",
                ConfigError::SecretInFile { line: 1 },
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(from_file(text, &[]).as_ref(), Err(expected), "{text:?}");
        }
    }

    #[test]
    fn file_values_are_validated_like_env() {
        assert!(matches!(
            from_file("bind = 0.0.0.0:7777", &[]),
            Err(ConfigError::NonLoopbackBind(_))
        ));
        assert_eq!(
            from_file("max_clients = 5000", &[]),
            Err(ConfigError::OutOfRange("max_clients"))
        );
        assert_eq!(
            from_file("tick_rate_hz = fast", &[]),
            Err(ConfigError::Parse("tick_rate_hz"))
        );
        assert_eq!(
            from_file("aoi_radius_m = NaN", &[]),
            Err(ConfigError::OutOfRange("aoi_radius_m"))
        );
        // A bad environment value still fails after a good file.
        assert_eq!(
            from_file("max_clients = 4", &[("SIXM_MAX_CLIENTS", "x")]),
            Err(ConfigError::Parse("SIXM_MAX_CLIENTS"))
        );
    }

    #[test]
    fn oversized_file_is_rejected() {
        let big = "# x\n".repeat(ServerConfig::MAX_FILE_BYTES / 4 + 1);
        assert_eq!(from_file(&big, &[]), Err(ConfigError::FileTooLarge));
        let dir = std::env::temp_dir().join(format!("sixm-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.toml");
        std::fs::write(&path, &big).unwrap();
        assert_eq!(read_bounded(&path), Err(ConfigError::FileTooLarge));
        std::fs::write(&path, [0xff, 0xfe, b'\n']).unwrap();
        assert_eq!(read_bounded(&path), Err(ConfigError::FileRead));
        assert_eq!(
            read_bounded(&dir.join("missing.toml")),
            Err(ConfigError::FileRead)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn errors_never_echo_file_contents() {
        let secret = "s3cr3t-value-0123456789";
        for text in [
            format!("dev_token = {secret}"),
            format!("{secret} = 1"),
            format!("bind = {secret}"),
        ] {
            let err = from_file(&text, &[]).unwrap_err().to_string();
            assert!(!err.contains(secret), "{err}");
        }
    }
}
