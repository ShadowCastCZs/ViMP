//! Adapter settings: `sixm-game.cfg` next to the DLL (`key = value` lines,
//! `#` comments). The dev token comes only from the environment
//! (`SIXM_DEV_TOKEN`), never from the file. No file = probe only, no network.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use crate::puppets::{Motion, TaskKind};

/// Largest settings file read.
pub const MAX_FILE_BYTES: usize = 4 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameConfig {
    pub server: SocketAddr,
    /// Pinned server certificate (PEM); relative to the file's folder.
    pub cert: PathBuf,
    /// How other players' characters move (`puppet_motion`, default `task`
    /// = `any_means`; `probe` cycles the task kinds in game).
    pub motion: Motion,
}

/// Parses the settings text; `Err` names the first bad line.
pub fn parse(text: &str, base: &Path) -> Result<GameConfig, String> {
    if text.len() > MAX_FILE_BYTES {
        return Err("file too large".into());
    }
    let (mut server, mut cert, mut motion) = (None, None, None);
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {}: expected key = value", n + 1));
        };
        let value = value.trim().trim_matches('"');
        match key.trim() {
            "server" if server.is_none() => {
                server = Some(
                    value
                        .parse()
                        .map_err(|_| format!("line {}: bad server", n + 1))?,
                );
            }
            "cert" if cert.is_none() && !value.is_empty() => cert = Some(base.join(value)),
            "puppet_motion" if motion.is_none() => {
                motion = Some(match value {
                    "task" | "any_means" => Motion::Task(TaskKind::AnyMeans),
                    "straight" => Motion::Task(TaskKind::StraightForever),
                    "straight_timed" => Motion::Task(TaskKind::StraightTimed),
                    "relative" => Motion::Task(TaskKind::RelativeToOwn),
                    "teleport" => Motion::Teleport,
                    "probe" => Motion::Probe,
                    _ => {
                        return Err(format!(
                            "line {}: puppet_motion is task, any_means, straight, straight_timed, relative, teleport or probe",
                            n + 1
                        ));
                    }
                });
            }
            other => return Err(format!("line {}: unknown or repeated key {other:?}", n + 1)),
        }
    }
    Ok(GameConfig {
        server: server.ok_or("missing server")?,
        cert: cert.ok_or("missing cert")?,
        motion: motion.unwrap_or_default(),
    })
}
