//! `sixm-server` binary: QUIC endpoint (ADR-0001) plus tick thread.
//!
//! Configuration: optional file `SIXM_CONFIG` (see
//! `config/server.example.toml`), overridden by environment variables
//! (`config::ServerConfig::from_env`). Required: certificate and key (PEM;
//! `cert`/`key` in the file or `SIXM_CERT`/`SIXM_KEY`; `sixm-sim devcert`
//! creates dev ones). Also `SIXM_RUN_SECONDS` (stop after N seconds) and,
//! only in a `dev-insecure` build, `SIXM_DEV_TOKEN`.

use std::process::ExitCode;
use std::time::Duration;

use sixm_server::auth::AuthPolicy;
use sixm_server::config::ServerConfig;
use sixm_server::net::{MetricsSnapshot, RunningServer, TlsIdentity, log_summary};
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
        tracing::error!(
            "certificate and key are required: cert/key in SIXM_CONFIG or SIXM_CERT/SIXM_KEY (dev: `sixm-sim devcert`)"
        );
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
    let last = running.metrics();
    if let Some(server) = running.shutdown() {
        log_summary(&server);
    }
    // One stable key=value line on stdout for benchmark scripts.
    println!("{}", metrics_line(&last));
    ExitCode::SUCCESS
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // report output
fn metrics_line(m: &MetricsSnapshot) -> String {
    let mut line = format!(
        "METRICS ticks={} overruns={} sessions={} rejections={} datagram_drops={}",
        m.ticks, m.overruns, m.sessions, m.rejections, m.datagram_drops
    );
    if let Some(t) = m.tick {
        line.push_str(&format!(
            " tick_mean_us={} tick_p95_us={} tick_p99_us={} tick_max_us={}",
            t.mean.as_micros(),
            t.p95.as_micros(),
            t.p99.as_micros(),
            t.max.as_micros()
        ));
    }
    if let Some((mean, max)) = m.ack_lag {
        line.push_str(&format!(" ack_lag_mean={mean:.2} ack_lag_max={max}"));
    }
    line.push_str(&format!(
        " deferred_changes={} max_deferred_age={}",
        m.deferred_changes, m.max_deferred_age
    ));
    if let Some(r) = m.traffic {
        line.push_str(&format!(
            " clients={} down_wire_bps_mean={} down_wire_bps_p95={} down_wire_bps_max={} up_wire_bps_mean={} up_wire_bps_max={} down_payload_bps_mean={} rtt_ms_p95={:.2} loss_pct={:.3}",
            r.clients,
            r.down_wire_bps.mean as u64,
            r.down_wire_bps.p95 as u64,
            r.down_wire_bps.max as u64,
            r.up_wire_bps.mean as u64,
            r.up_wire_bps.max as u64,
            r.down_payload_bps.mean as u64,
            r.rtt_ms.p95,
            r.loss_pct
        ));
    }
    line
}
