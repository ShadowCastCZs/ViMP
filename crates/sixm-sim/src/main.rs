//! `sixm-sim`: dev tools for 6M.
//!
//! ```text
//! sixm-sim devcert [DIR]          write DIR/cert.pem and DIR/key.pem (default dev-certs)
//! sixm-sim clients N [ADDR]       connect N simulated clients (default 127.0.0.1:7777)
//! ```
//! `clients` reads `SIXM_CERT` (default dev-certs/cert.pem) and
//! `SIXM_DEV_TOKEN` (the test token the server was started with).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;
use sixm_client::{ClientConfig, connect_with_retry};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("devcert") => devcert(args.get(1).map_or("dev-certs", String::as_str)),
        Some("clients") => clients(args.get(1), args.get(2)),
        _ => Err("usage: sixm-sim devcert [DIR] | sixm-sim clients N [ADDR]".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// Self-signed certificate for `localhost` / 127.0.0.1 / ::1.
fn devcert(dir: &str) -> Result<(), String> {
    let names = vec![
        "localhost".to_owned(),
        "127.0.0.1".to_owned(),
        "::1".to_owned(),
    ];
    let cert = rcgen::generate_simple_self_signed(names).map_err(|e| e.to_string())?;
    let dir = Path::new(dir);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("cert.pem"), cert.cert.pem()).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("key.pem"), cert.signing_key.serialize_pem())
        .map_err(|e| e.to_string())?;
    println!(
        "wrote {} and {} (dev only, git-ignored)",
        dir.join("cert.pem").display(),
        dir.join("key.pem").display()
    );
    Ok(())
}

fn clients(count: Option<&String>, addr: Option<&String>) -> Result<(), String> {
    let count: usize = count
        .ok_or("missing N")?
        .parse()
        .map_err(|_| "N must be a number")?;
    if !(1..=1024).contains(&count) {
        return Err("N must be 1..=1024".into());
    }
    let server = addr
        .map_or("127.0.0.1:7777", String::as_str)
        .parse()
        .map_err(|_| "invalid ADDR")?;
    let cert_path = std::env::var("SIXM_CERT")
        .map_or_else(|_| PathBuf::from("dev-certs/cert.pem"), PathBuf::from);
    let cert_pem =
        std::fs::read(&cert_path).map_err(|_| format!("cannot read {}", cert_path.display()))?;
    let trusted_cert =
        CertificateDer::from_pem_slice(&cert_pem).map_err(|_| "invalid certificate PEM")?;
    let auth_token = std::env::var("SIXM_DEV_TOKEN").map_err(|_| "SIXM_DEV_TOKEN not set")?;
    let cfg = ClientConfig {
        server,
        server_name: "localhost".into(),
        trusted_cert,
        auth_token,
        client_build: concat!("sixm-sim ", env!("CARGO_PKG_VERSION")).into(),
        timeout: Duration::from_secs(5),
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    rt.block_on(async move {
        let mut tasks = Vec::with_capacity(count);
        for _ in 0..count {
            let cfg = cfg.clone();
            tasks.push(tokio::spawn(async move {
                let start = Instant::now();
                let result = connect_with_retry(&cfg, 8, Duration::from_millis(50)).await;
                (start.elapsed(), result)
            }));
        }
        let mut times = Vec::with_capacity(count);
        let mut failures = 0usize;
        let mut connections = Vec::with_capacity(count);
        for task in tasks {
            match task.await {
                Ok((elapsed, Ok(conn))) => {
                    times.push(elapsed);
                    connections.push(conn);
                }
                Ok((_, Err(err))) => {
                    failures = failures.saturating_add(1);
                    eprintln!("client failed: {err}");
                }
                Err(_) => failures = failures.saturating_add(1),
            }
        }
        times.sort_unstable();
        let pct = |p: usize| {
            let rank = times.len().saturating_mul(p).div_ceil(100).max(1);
            times
                .get(rank.saturating_sub(1))
                .copied()
                .unwrap_or_default()
        };
        println!(
            "clients: {} ok, {failures} failed; handshake p50 {:?}, p99 {:?}, max {:?}",
            times.len(),
            pct(50),
            pct(99),
            times.last().copied().unwrap_or_default()
        );
        // Receive snapshots on every connection for a measurement window.
        let window = Duration::from_secs(
            std::env::var("SIXM_SIM_SECONDS")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(3)
                .clamp(1, 600),
        );
        let mut receivers = Vec::with_capacity(connections.len());
        for mut conn in connections {
            receivers.push(tokio::spawn(async move {
                let start = Instant::now();
                let (mut count, mut bytes, mut rejected) = (0u64, 0u64, 0u64);
                while start.elapsed() < window {
                    match conn.raw.recv_snapshot(&mut rejected).await {
                        Ok((_, len)) => {
                            count = count.saturating_add(1);
                            bytes = bytes.saturating_add(len as u64);
                        }
                        Err(_) => break,
                    }
                }
                conn.raw.close().await;
                (count, bytes, rejected)
            }));
        }
        let (mut total_count, mut total_bytes, mut total_rejected) = (0u64, 0u64, 0u64);
        let mut per_client_bps = Vec::with_capacity(receivers.len());
        for r in receivers {
            if let Ok((c, b, rej)) = r.await {
                total_count = total_count.saturating_add(c);
                total_bytes = total_bytes.saturating_add(b);
                total_rejected = total_rejected.saturating_add(rej);
                per_client_bps.push(b / window.as_secs().max(1));
            }
        }
        per_client_bps.sort_unstable();
        let secs = window.as_secs().max(1);
        let n = (per_client_bps.len() as u64).max(1);
        println!(
            "snapshots over {secs} s: {} datagrams/s per client, payload B/s per client avg {} / max {}, rejected {total_rejected}",
            total_count / secs / n,
            total_bytes / secs / n,
            per_client_bps.last().copied().unwrap_or_default()
        );
        if failures == 0 {
            Ok(())
        } else {
            Err(format!("{failures} clients failed"))
        }
    })
}
