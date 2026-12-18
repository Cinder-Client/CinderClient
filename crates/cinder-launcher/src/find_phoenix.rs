//! Locate the installed Phoenix `Discord.exe`.
//!
//! Phoenix installs as `%LocalAppData%\Discord\phoenix-<version>\Discord.exe`
//! (one giant native binary). The legacy Electron client installs as
//! `app-<version>\` and carries `resources\app.asar`; we explicitly skip those
//! so we never target the wrong client.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;

pub fn find() -> Result<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .context("LOCALAPPDATA not set")?;
    let root = local.join("Discord");
    if !root.is_dir() {
        bail!("{} does not exist", root.display());
    }

    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for entry in std::fs::read_dir(&root)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(ver) = name.strip_prefix("phoenix-") else {
            continue; // skips the `phoenix` data dir and any `app-*` Electron build
        };
        let exe = entry.path().join("Discord.exe");
        if !exe.is_file() {
            continue;
        }
        // Defensive: a real Phoenix build has no app.asar beside it.
        if entry.path().join("resources").join("app.asar").is_file() {
            continue;
        }
        let parsed = parse_version(ver);
        if best.as_ref().is_none_or(|(b, _)| parsed > *b) {
            best = Some((parsed, exe));
        }
    }

    match best {
        Some((_, exe)) => Ok(exe),
        None => bail!(
            "no phoenix-* build with Discord.exe under {} (is Phoenix installed?)",
            root.display()
        ),
    }
}

fn parse_version(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.parse().unwrap_or(0)).collect()
}
