//! loomd — LoomCut render daemon (the deterministic "hands").
//!
//! Skeleton CLI proving the EDL contract end of the pipeline:
//!   loomd validate <plan.cutplan>        parse + structural gates
//!   loomd probe    <video>               read source duration
//!   loomd render   <plan.cutplan> ...     resolve parts → ffmpeg cut (stage ⑥ step 1)
//!
//! Later: candidate extraction, speed/reframe/overlay/ad-concat, job queue, server.

// EDL fields are deserialized now and read by render stages still to land.
#![allow(dead_code)]

mod assemble;
mod candidates;
mod cut;
mod edl;
pub mod events;
mod gate;
mod probe;
mod reframe;
mod speed;
mod timecode;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::fs;

use edl::CutPlan;
use gate::Severity;

#[derive(Parser)]
#[command(
    name = "loomd",
    version,
    about = "LoomCut render daemon — executes a .cutplan EDL"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Parse a .cutplan and run the structural gates.
    Validate {
        plan: String,
        /// Duration (secs) to assume when the source isn't probed (bound checks).
        #[arg(long)]
        assume_duration: Option<f64>,
    },
    /// Probe a video for its duration via ffprobe.
    Probe { video: String },
    /// Extract cut-point candidates (semantic SRT + silence + scene) → candidates.json.
    Candidates {
        /// Source video (for silence + scene signals). Optional if --srt given.
        #[arg(long)]
        video: Option<String>,
        /// SRT file (for semantic cue-end signals).
        #[arg(long)]
        srt: Option<String>,
        /// Scene-score threshold (0–1; lower = more scene cuts).
        #[arg(long, default_value_t = 0.3)]
        scene_threshold: f64,
        /// Where to write candidates.json.
        #[arg(long, default_value = "candidates.json")]
        out: String,
    },
    /// Resolve parts and cut them with ffmpeg.
    Render {
        plan: String,
        /// Output directory for the cut parts.
        #[arg(long, default_value = "out")]
        out: String,
        /// Print the ffmpeg commands instead of running them.
        #[arg(long)]
        dry_run: bool,
        /// Skip ffprobe and assume this source duration (useful with --dry-run).
        #[arg(long)]
        assume_duration: Option<f64>,
        /// Video encoder: "gpu" (h264_videotoolbox, default) or "cpu" (libx264).
        #[arg(long, default_value = "gpu")]
        encoder: String,
    },
    /// Overlay a logo PNG onto a rendered body (optionally with dark plate).
    Overlay {
        /// Rendered EP body MP4.
        body: String,
        /// Logo PNG (transparent).
        logo: String,
        /// Output path.
        output: String,
        /// Resolution "WxH" (default: 1080x1920).
        #[arg(long)]
        resolution: Option<String>,
        /// Banner width as fraction of frame width (0.0–1.0).
        #[arg(long, default_value_t = 0.34)]
        banner_width: f64,
        /// Position: top-left, top-right, mid-left, mid-right, bot-left, bot-right.
        #[arg(long, default_value = "bot-left")]
        banner_pos: String,
        /// Enable dark plate behind logo.
        #[arg(long)]
        banner_plate: bool,
        /// Plate opacity (0.0–1.0, only with --banner-plate).
        #[arg(long, default_value_t = 0.80)]
        banner_opacity: f64,
        /// Edge margin in pixels.
        #[arg(long, default_value_t = 48)]
        banner_margin: u32,
        #[arg(long, default_value = "gpu")]
        encoder: String,
    },
    /// Concat body + endcard via normalize-then-concat filter.
    Concat {
        /// Body MP4 (with banner).
        body: String,
        /// Endcard MP4 (appended at 1.0x).
        endcard: String,
        /// Output path.
        output: String,
        /// Endcard duration (seconds, for silent audio generation if needed).
        #[arg(long, default_value_t = 5.0)]
        endcard_dur: f64,
        /// Resolution "WxH".
        #[arg(long)]
        resolution: Option<String>,
        #[arg(long, default_value = "gpu")]
        encoder: String,
    },
    /// Assemble: split EP body at timecodes + splice ads/bumper/outro/endcard → final.
    /// Banner overlay is folded into body segments (never on ads/bumper/outro/endcard).
    Assemble {
        /// EP body MP4 to splice into.
        #[arg(long)]
        body: String,
        /// Mid-roll insert(s) as "path@timecode_s" (repeatable, must be sorted).
        #[arg(long)]
        insert: Vec<String>,
        /// Optional bumper clip (prepended at start).
        #[arg(long)]
        bumper: Option<String>,
        /// Optional outro clip (appended before endcard).
        #[arg(long)]
        outro: Option<String>,
        /// Optional endcard clip (appended at the very end).
        #[arg(long)]
        endcard: Option<String>,
        /// Output path.
        #[arg(long, default_value = "assembled.mp4")]
        output: String,
        /// Resolution "WxH" (default: 1080x1920).
        #[arg(long)]
        resolution: Option<String>,
        /// Video encoder: "gpu" or "cpu".
        #[arg(long, default_value = "cpu")]
        encoder: String,
        /// Logo PNG for banner overlay on body segments.
        #[arg(long)]
        logo: Option<String>,
        /// Banner width as fraction of frame width (0.0–1.0).
        #[arg(long, default_value_t = 0.34)]
        banner_width: f64,
        /// Position: top-left, top-right, mid-left, mid-right, bot-left, bot-right.
        #[arg(long, default_value = "bot-left")]
        banner_pos: String,
        /// Enable dark plate behind logo.
        #[arg(long)]
        banner_plate: bool,
        /// Plate opacity (0.0–1.0, only with --banner-plate).
        #[arg(long, default_value_t = 0.80)]
        banner_opacity: f64,
        /// Edge margin in pixels.
        #[arg(long, default_value_t = 48)]
        banner_margin: u32,
        /// Banner time-window as "from_s,to_s" in body time (repeatable). Legacy — prefer --overlay.
        #[arg(long)]
        banner_window: Vec<String>,
        /// Per-overlay JSON: {"asset","position","width_pct","from","to"} (repeatable). Overrides --logo/--banner-window.
        #[arg(long, name = "overlay")]
        overlay_json: Vec<String>,
        /// Keep intermediate files for debugging.
        #[arg(long)]
        keep_intermediates: bool,
    },
}

fn load(plan_path: &str) -> Result<CutPlan> {
    let text =
        fs::read_to_string(plan_path).with_context(|| format!("cannot read plan {plan_path:?}"))?;
    CutPlan::from_json(&text).with_context(|| format!("invalid .cutplan {plan_path:?}"))
}

fn print_gates(plan: &CutPlan, duration: f64) -> bool {
    let report = gate::run(plan, duration);
    if report.findings.is_empty() {
        println!("  gates: ✓ no findings");
    } else {
        for f in &report.findings {
            let tag = match f.severity {
                Severity::Fail => "⛔ FAIL",
                Severity::Warn => "⚠️  WARN",
            };
            println!("  {tag} [{}] {} — {}", f.gate, f.loc, f.msg);
        }
    }
    report.passed()
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Probe { video } => {
            let p = probe::probe(&video)?;
            println!(
                "duration: {:.3}s ({})",
                p.duration_secs,
                timecode::fmt_hms(p.duration_secs)
            );
        }

        Cmd::Candidates {
            video,
            srt,
            scene_threshold,
            out,
        } => {
            if video.is_none() && srt.is_none() {
                anyhow::bail!("need at least one of --video or --srt");
            }
            let srt_text = match &srt {
                Some(p) => Some(candidates::read_srt(p)?),
                None => None,
            };
            let cands = candidates::extract(video.as_deref(), srt_text.as_deref(), scene_threshold);
            let by_signal = |s: &str| {
                cands
                    .iter()
                    .filter(|c| c.signals.iter().any(|x| x == s))
                    .count()
            };
            println!(
                "candidates: {} total (semantic {}, silence {}, scene {})",
                cands.len(),
                by_signal("semantic"),
                by_signal("silence"),
                by_signal("scene")
            );
            fs::write(&out, candidates::to_json(&cands))
                .with_context(|| format!("cannot write {out:?}"))?;
            println!("  → {out}");
        }

        Cmd::Validate {
            plan,
            assume_duration,
        } => {
            let p = load(&plan)?;
            println!(
                "plan: {} (v{}) — {} episode(s)",
                p.id,
                p.version,
                p.episodes.len()
            );
            let duration = assume_duration.unwrap_or(0.0);
            if duration == 0.0 {
                println!("  (no source duration — bound/\"end\" checks limited)");
            }
            let ok = print_gates(&p, duration);
            if !ok {
                anyhow::bail!("gate FAIL — fix the EDL upstream (gate-integrity rule)");
            }
        }

        Cmd::Render {
            plan,
            out,
            dry_run,
            assume_duration,
            encoder,
        } => {
            let enc = cut::Encoder::parse(&encoder)?;
            let p = load(&plan)?;

            // Resolve source duration: probe, or fall back when allowed.
            let duration = match assume_duration {
                Some(d) => d,
                None => match probe::probe(&p.source.video) {
                    Ok(pr) => pr.duration_secs,
                    Err(e) if dry_run => {
                        eprintln!("warn: ffprobe failed ({e}); assuming duration 0 for dry-run");
                        0.0
                    }
                    Err(e) => return Err(e),
                },
            };

            // Gate before render — never render an invalid plan.
            println!("== gate ==");
            let ok = print_gates(&p, duration);
            if !ok {
                anyhow::bail!("gate FAIL — render aborted");
            }

            let jobs = cut::plan_jobs(&p, &out, duration)?;
            println!("== cut: {} part(s) → {}/ ==", jobs.len(), out);
            if !dry_run {
                fs::create_dir_all(&out)
                    .with_context(|| format!("cannot create out dir {out:?}"))?;
            }
            for job in &jobs {
                println!(
                    "  {} [{} → {}]  ({:.3}s)",
                    job.label,
                    timecode::fmt_hms(job.in_secs),
                    timecode::fmt_hms(job.out_secs),
                    job.out_secs - job.in_secs
                );
                if dry_run {
                    let args = cut::ffmpeg_args(&p.source.video, job, &enc);
                    println!("    ffmpeg {}", args.join(" "));
                } else {
                    cut::run_cut(&p.source.video, job, &enc)?;
                    let sidecar = serde_json::json!({
                        "part_id": job.label,
                        "resolved_ep_in": job.in_secs,
                        "resolved_ep_out": job.out_secs,
                        "speed": job.speed.unwrap_or(1.0),
                        "source_span": job.out_secs - job.in_secs,
                    });
                    let sidecar_path = job.output.replace(".mp4", ".manifest.json");
                    fs::write(&sidecar_path, serde_json::to_string_pretty(&sidecar)?)?;
                    println!("    ✓ {}", job.output);
                }
            }
            println!("done.");
        }

        Cmd::Overlay {
            body,
            logo,
            output,
            resolution,
            banner_width,
            banner_pos,
            banner_plate,
            banner_opacity,
            banner_margin,
            encoder,
        } => {
            let enc = cut::Encoder::parse(&encoder)?;
            let target = match resolution {
                Some(r) => cut::parse_resolution(&r)?,
                None => cut::Target { w: 1080, h: 1920 },
            };
            let banner = cut::BannerConfig {
                width_pct: banner_width,
                position: cut::BannerPosition::parse(&banner_pos)?,
                plate: banner_plate,
                plate_opacity: banner_opacity,
                margin: banner_margin,
            };
            let plate_str = if banner_plate { "plate" } else { "no-plate" };
            let banner_width_pct = banner_width * 100.0;
            println!("overlay: {body} + {logo} → {output} (width={banner_width_pct:.0}%, pos={banner_pos}, {plate_str})");
            cut::run_overlay(&body, &logo, &output, target, &enc, &banner)?;
            println!("  ✓ {output}");
        }

        Cmd::Concat {
            body,
            endcard,
            output,
            endcard_dur,
            resolution,
            encoder,
        } => {
            let enc = cut::Encoder::parse(&encoder)?;
            let target = match resolution {
                Some(r) => cut::parse_resolution(&r)?,
                None => cut::Target { w: 1080, h: 1920 },
            };
            println!("concat: {body} + {endcard} ({endcard_dur}s) → {output}");
            cut::run_concat(&body, &endcard, &output, endcard_dur, target, &enc)?;
            println!("  ✓ {output}");
        }

        Cmd::Assemble {
            body,
            insert,
            bumper,
            outro,
            endcard,
            output,
            resolution,
            encoder,
            logo,
            banner_width,
            banner_pos,
            banner_plate,
            banner_opacity,
            banner_margin,
            banner_window,
            overlay_json,
            keep_intermediates,
        } => {
            let enc = cut::Encoder::parse(&encoder)?;
            let target = match resolution {
                Some(r) => cut::parse_resolution(&r)?,
                None => cut::Target { w: 1080, h: 1920 },
            };

            let mut inserts = Vec::new();
            for raw in &insert {
                let (path, ts) = raw
                    .rsplit_once('@')
                    .with_context(|| format!("bad insert format {raw:?} — want path@timecode_s"))?;
                let at_s: f64 = ts
                    .parse()
                    .with_context(|| format!("bad timecode in {raw:?}: {ts:?}"))?;
                inserts.push(assemble::Insert {
                    clip: path.into(),
                    at_s,
                });
            }

            let banner = if !overlay_json.is_empty() {
                let mut overlays = Vec::new();
                for raw in &overlay_json {
                    let v: serde_json::Value = serde_json::from_str(raw)
                        .with_context(|| format!("bad --overlay JSON: {raw}"))?;
                    let asset = v
                        .get("asset")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| anyhow::anyhow!("--overlay missing 'asset': {raw}"))?
                        .to_string();
                    let pos_str = v
                        .get("position")
                        .and_then(|v| v.as_str())
                        .unwrap_or(&banner_pos);
                    let width = v
                        .get("width_pct")
                        .and_then(|v| v.as_f64())
                        .unwrap_or(banner_width);
                    let from_s = v.get("from").and_then(|v| v.as_f64());
                    let to_s = v.get("to").and_then(|v| v.as_f64());
                    overlays.push(assemble::Overlay {
                        asset,
                        config: cut::BannerConfig {
                            width_pct: width,
                            position: cut::BannerPosition::parse(pos_str)?,
                            plate: banner_plate,
                            plate_opacity: banner_opacity,
                            margin: banner_margin,
                        },
                        from_s,
                        to_s,
                    });
                }
                Some(assemble::BannerOverlay { overlays })
            } else if let Some(logo_path) = logo {
                let global_config = cut::BannerConfig {
                    width_pct: banner_width,
                    position: cut::BannerPosition::parse(&banner_pos)?,
                    plate: banner_plate,
                    plate_opacity: banner_opacity,
                    margin: banner_margin,
                };
                if banner_window.is_empty() {
                    Some(assemble::BannerOverlay {
                        overlays: vec![assemble::Overlay {
                            asset: logo_path,
                            config: global_config,
                            from_s: None,
                            to_s: None,
                        }],
                    })
                } else {
                    let mut overlays = Vec::new();
                    for raw in &banner_window {
                        let (from_str, to_str) = raw.split_once(',').with_context(|| {
                            format!("bad banner-window format {raw:?} — want from_s,to_s")
                        })?;
                        let from_s: f64 = from_str
                            .parse()
                            .with_context(|| format!("bad from in banner-window {raw:?}"))?;
                        let to_s: f64 = to_str
                            .parse()
                            .with_context(|| format!("bad to in banner-window {raw:?}"))?;
                        overlays.push(assemble::Overlay {
                            asset: logo_path.clone(),
                            config: global_config.clone(),
                            from_s: Some(from_s),
                            to_s: Some(to_s),
                        });
                    }
                    Some(assemble::BannerOverlay { overlays })
                }
            } else {
                None
            };

            let plan = assemble::AssemblePlan {
                body,
                inserts,
                bumper,
                outro,
                endcard,
                output: output.clone(),
                target,
                encoder: enc,
                banner,
                keep_intermediates,
            };

            println!(
                "assemble: {} mid-roll(s), bumper={}, outro={}, endcard={}, banner={}",
                plan.inserts.len(),
                plan.bumper.as_deref().unwrap_or("none"),
                plan.outro.as_deref().unwrap_or("none"),
                plan.endcard.as_deref().unwrap_or("none"),
                if plan.banner.is_some() { "yes" } else { "none" },
            );

            let result = assemble::run_assemble(&plan)?;
            println!(
                "  ✓ {output} ({:.1}s, {} pieces)",
                result.duration,
                result.pieces.len()
            );

            let offsets = result.splice_offsets();
            for (i, off) in offsets.iter().enumerate() {
                println!("  splice[{i}] at output {off:.3}s");
            }
        }
    }
    Ok(())
}
