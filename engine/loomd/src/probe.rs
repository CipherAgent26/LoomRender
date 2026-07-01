//! Source probing via `ffprobe`. Stage ① of the pipeline needs the source
//! duration (to resolve `"end"` and to bound-check `out`).

use anyhow::{Context, Result};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct Probe {
    pub duration_secs: f64,
}

/// Run `ffprobe` on a video and read its duration in seconds.
pub fn probe(video: &str) -> Result<Probe> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
            video,
        ])
        .output()
        .with_context(|| format!("failed to spawn ffprobe for {video:?}"))?;

    if !out.status.success() {
        anyhow::bail!(
            "ffprobe failed for {video:?}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }

    let s = String::from_utf8_lossy(&out.stdout);
    let duration_secs: f64 = s
        .trim()
        .parse()
        .with_context(|| format!("could not parse ffprobe duration {:?}", s.trim()))?;

    Ok(Probe { duration_secs })
}
