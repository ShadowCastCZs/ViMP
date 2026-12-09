//! `sixm-server` binary: QUIC endpoint (ADR-0001) plus tick thread.
//!
//! Required: `SIXM_CERT`, `SIXM_KEY` (PEM; `sixm-sim devcert` creates dev
//! ones). Optional: `SIXM_BIND`, `SIXM_TICK_RATE`, `SIXM_MAX_CLIENTS`,
//! `SIXM_RUN_SECONDS` (stop after N seconds) and, only in a `dev-insecure`
//! build, `SIXM_DEV_TOKEN`.

use std::process::ExitCode;
use std::time::Duration;

use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::net::{RunningServer, TlsIdentity, log_summary};
use sixm_server::session::SessionLimits;
use tracing_subscriber::EnvFilter;

fn main() -> ExitCode {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let cfg = match ServerConfig::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::error!(%err, "invalid configuration");
            return ExitCode::FAILURE;
        }
    };
    let run_for = match std::env::var("SIXM_RUN_SECONDS")
        .ok()
        .map(|v| v.trim().parse::<u64>())
    {
        None => None,
        Some(Ok(secs)) => Some(Duration::from_secs(secs)),
        Some(Err(_)) => {
            tracing::error!("cannot parse SIXM_RUN_SECONDS");
            return ExitCode::FAILURE;
        }
    };
    let (Some(cert), Some(key)) = (cfg.cert_path.clone(), cfg.key_path.clone()) else {
        tracing::error!("SIXM_CERT and SIXM_KEY are required (dev: `sixm-sim devcert`)");
        return ExitCode::FAILURE;
    };
    let identity = match TlsIdentity::from_pem_files(&cert, &key) {
        Ok(identity) => identity,
        Err(err) => {
            tracing::error!(%err, "cannot load TLS identity");
            return ExitCode::FAILURE;
        }
    };
    if cfg.auth == AuthPolicy::DenyAll {
        tracing::warn!("no authentication available in this build: every client will be rejected");
    }
    tracing::info!(
        bind = %cfg.bind,
        tick_rate_hz = cfg.tick_rate_hz,
        max_clients = cfg.max_clients,
        auth = ?cfg.auth,
        protocol_version = sixm_proto::PROTOCOL_VERSION,
        "starting server"
    );

    let running = match RunningServer::start(cfg, SessionLimits::default(), identity) {
        Ok(running) => running,
        Err(err) => {
            tracing::error!(%err, "cannot start server");
            return ExitCode::FAILURE;
        }
    };
    match run_for {
        Some(limit) => std::thread::sleep(limit),
        None => {
            while running.is_running() {
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    }
    if let Some(server) = running.shutdown() {
        log_summary(&server);
    }
    ExitCode::SUCCESS
}
