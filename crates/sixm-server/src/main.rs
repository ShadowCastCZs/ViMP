//! `sixm-server` binary: validates configuration and runs the tick loop.
//! Transport (ADR-0001) arrives in krok 3; until then no client can connect.
//!
//! `SIXM_RUN_SECONDS` stops the loop after the given time (for measurement).

use std::process::ExitCode;
use std::time::{Duration, Instant};

use sixm_server::config::ServerConfig;
use sixm_server::server::{DEFAULT_MAX_ENTITIES, Server};
use sixm_server::session::SessionLimits;
use tracing_subscriber::EnvFilter;

const SUMMARY_EVERY: Duration = Duration::from_secs(5);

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
    tracing::info!(
        bind = %cfg.bind,
        tick_rate_hz = cfg.tick_rate_hz,
        max_clients = cfg.max_clients,
        protocol_version = sixm_proto::PROTOCOL_VERSION,
        "starting tick loop; transport not implemented yet"
    );

    let mut server = Server::new(cfg, SessionLimits::default(), DEFAULT_MAX_ENTITIES);
    run(&mut server, run_for);
    log_summary(&server);
    ExitCode::SUCCESS
}

/// Fixed-rate loop. A late tick does not try to catch up (no spiral).
fn run(server: &mut Server, run_for: Option<Duration>) {
    let period = server.tick_period();
    let started = Instant::now();
    let mut next = started;
    let mut last_summary = started;
    loop {
        server.tick();
        let now = Instant::now();
        if run_for.is_some_and(|limit| now.saturating_duration_since(started) >= limit) {
            break;
        }
        if now.saturating_duration_since(last_summary) >= SUMMARY_EVERY {
            log_summary(server);
            last_summary = now;
        }
        next = next.checked_add(period).unwrap_or(now);
        match next.checked_duration_since(now) {
            Some(wait) => std::thread::sleep(wait),
            None => next = now,
        }
    }
}

fn log_summary(server: &Server) {
    if let Some(s) = server.tick_summary() {
        tracing::info!(
            ticks = server.tick_count(),
            mean_us = s.mean.as_micros(),
            p95_us = s.p95.as_micros(),
            p99_us = s.p99.as_micros(),
            max_us = s.max.as_micros(),
            overruns = server.overruns(),
            sessions = server.session_count(),
            "tick time"
        );
    }
}
