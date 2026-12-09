//! `sixm-server` binary. Úloha 1, krok 1: loads and validates configuration.
//! Transport (ADR-0001) and tick loop arrive in the next steps.

use std::process::ExitCode;

use sixm_server::config::ServerConfig;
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
    tracing::info!(
        bind = %cfg.bind,
        tick_rate_hz = cfg.tick_rate_hz,
        max_clients = cfg.max_clients,
        protocol_version = sixm_proto::PROTOCOL_VERSION,
        "configuration loaded; transport not implemented yet"
    );
    ExitCode::SUCCESS
}
