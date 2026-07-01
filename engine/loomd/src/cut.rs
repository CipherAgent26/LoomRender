//! Stage ⑥: render a part. Fixed order within one ffmpeg pass: **cut → speed → reframe**.
//!
//! `.cutplan` → resolve [in, out) → compose a deterministic ffmpeg invocation per part.
//! cut = `-ss/-t` seek; speed = `setpts`/`atempo` (`speed.rs`); reframe = the 9:16 filtergraph
//! (`reframe.rs`). overlay / ad-concat are later stages, layered after this in that fixed order.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::Path;
use std::process::Command;

use crate::edl::{Candidate, CutPlan};
use crate::reframe::{self, Mode};
use crate::speed;
use crate::timecode::fmt_hms;

#[derive(Debug, Clone, Copy)]
pub enum Encoder {
    Gpu,
    Cpu,
}

impl Encoder {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        match s {
            "gpu" => Ok(Self::Gpu),
            "cpu" => Ok(Self::Cpu),
            other => anyhow::bail!("unknown encoder {other:?} (want gpu|cpu)"),
        }
    }
}

/// Target geometry resolved once from `plan.target`.
#[derive(Debug, Clone, Copy)]
pub struct Target {
    pub w: u32,
    pub h: u32,
}

/// Parse a `"WxH"` resolution (e.g. `"1080x1920"`).
pub fn parse_resolution(res: &str) -> Result<Target> {
    let (w, h) = res
        .split_once(['x', 'X'])
        .with_context(|| format!("bad resolution {res:?} (want WxH)"))?;
    Ok(Target {
        w: w.trim()
            .parse()
            .with_context(|| format!("bad width in {res:?}"))?,
        h: h.trim()
            .parse()
            .with_context(|| format!("bad height in {res:?}"))?,
    })
}

/// A resolved render job for one part.
#[derive(Debug)]
pub struct CutJob {
    pub label: String, // "EP1-P1"
    pub in_secs: f64,
    pub out_secs: f64,
    pub output: String,
    pub speed: Option<f64>,
    pub reframe: Option<Mode>,
    pub target: Target,
}

/// Build the ffmpeg argument vector for a part (cut + optional speed + optional reframe).
pub fn ffmpeg_args(src: &str, job: &CutJob, encoder: &Encoder) -> Vec<String> {
    let dur = job.out_secs - job.in_secs;
    let mut args: Vec<String> = vec!["-y".into()];
    if matches!(encoder, Encoder::Gpu) {
        args.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    // -ss and -t BEFORE -i = input options (limits INPUT duration).
    // This is critical for speed: setpts compresses output, so -t must limit
    // input frames, not cap output duration.
    args.extend([
        "-ss".into(),
        fmt_hms(job.in_secs),
        "-t".into(),
        fmt_hms(dur),
        "-i".into(),
        src.into(),
    ]);

    let needs_graph = job.reframe.is_some() || job.speed.is_some();
    if needs_graph {
        // Speed (time) is applied first, as a prefix to the reframe (geometry) fragment.
        let v_pre = job
            .speed
            .map(|s| format!("{},", speed::video_setpts(s)))
            .unwrap_or_default();

        let v_graph = match &job.reframe {
            Some(mode) => reframe::graph(mode, "0:v", "vout", &v_pre, job.target.w, job.target.h),
            // speed-only: keep geometry, just retime.
            None => format!("[0:v]{v_pre}null[vout]"),
        };

        if let Some(s) = job.speed {
            // Retime audio too; `0:a?` makes the audio branch optional so silent sources don't fail.
            let graph = format!("{v_graph};[0:a]{}[aout]", speed::audio_atempo(s));
            args.extend([
                "-filter_complex".into(),
                graph,
                "-map".into(),
                "[vout]".into(),
                "-map".into(),
                "[aout]".into(),
            ]);
        } else {
            args.extend([
                "-filter_complex".into(),
                v_graph,
                "-map".into(),
                "[vout]".into(),
                "-map".into(),
                "0:a?".into(), // copy source audio if present
            ]);
        }
    }

    match encoder {
        Encoder::Gpu => args.extend([
            "-c:v".into(),
            "h264_videotoolbox".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "3M".into(),
            "-bufsize".into(),
            "6M".into(),
            "-threads".into(),
            "8".into(),
            "-c:a".into(),
            "aac".into(),
            job.output.clone(),
        ]),
        Encoder::Cpu => args.extend([
            "-c:v".into(),
            "libx264".into(),
            "-crf".into(),
            "23".into(),
            "-maxrate".into(),
            "3M".into(),
            "-bufsize".into(),
            "6M".into(),
            "-preset".into(),
            "veryfast".into(),
            "-threads".into(),
            "8".into(),
            "-c:a".into(),
            "aac".into(),
            job.output.clone(),
        ]),
    }
    args
}

/// Resolve every part into a CutJob. `end_secs` resolves `"end"` / bounds.
pub fn plan_jobs(plan: &CutPlan, out_dir: &str, end_secs: f64) -> Result<Vec<CutJob>> {
    let target = parse_resolution(&plan.target.resolution)?;
    let cands: HashMap<&str, &Candidate> = plan.candidate_map();
    let mut jobs = Vec::new();
    for ep in &plan.episodes {
        for part in &ep.parts {
            let in_secs = part.in_.resolve(&cands, end_secs)?;
            let out_secs = part.out.resolve(&cands, end_secs)?;
            let label = part.id.clone();
            let output = Path::new(out_dir)
                .join(format!("{}.mp4", label))
                .to_string_lossy()
                .into_owned();

            // part-level setting wins over the plan default.
            let speed = part.speed.or(plan.defaults.speed);
            let reframe = part
                .reframe
                .as_ref()
                .or(plan.defaults.reframe.as_ref())
                .map(|r| Mode::parse(&r.mode, r.focus.as_ref().map(|f| f.x)));

            jobs.push(CutJob {
                label,
                in_secs,
                out_secs,
                output,
                speed,
                reframe,
                target,
            });
        }
    }
    Ok(jobs)
}

/// Execute one render job with ffmpeg.
pub fn run_cut(src: &str, job: &CutJob, encoder: &Encoder) -> Result<()> {
    let args = ffmpeg_args(src, job, encoder);
    let status = Command::new("ffmpeg")
        .args(&args)
        .status()
        .with_context(|| format!("failed to spawn ffmpeg for {}", job.label))?;
    if !status.success() {
        anyhow::bail!("ffmpeg render failed for {} (exit {status})", job.label);
    }
    Ok(())
}

fn encoder_args(encoder: &Encoder) -> Vec<String> {
    match encoder {
        Encoder::Gpu => vec![
            "-c:v".into(),
            "h264_videotoolbox".into(),
            "-b:v".into(),
            "3M".into(),
            "-maxrate".into(),
            "3M".into(),
            "-bufsize".into(),
            "6M".into(),
            "-threads".into(),
            "8".into(),
            "-c:a".into(),
            "aac".into(),
        ],
        Encoder::Cpu => vec![
            "-c:v".into(),
            "libx264".into(),
            "-crf".into(),
            "23".into(),
            "-maxrate".into(),
            "3M".into(),
            "-bufsize".into(),
            "6M".into(),
            "-preset".into(),
            "veryfast".into(),
            "-threads".into(),
            "8".into(),
            "-c:a".into(),
            "aac".into(),
        ],
    }
}

#[derive(Debug, Clone, Copy)]
pub enum BannerPosition {
    TopLeft,
    TopCenter,
    TopRight,
    MidLeft,
    Center,
    MidRight,
    BotLeft,
    BotCenter,
    BotRight,
}

impl BannerPosition {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "top-left" => Ok(Self::TopLeft),
            "top-center" => Ok(Self::TopCenter),
            "top-right" => Ok(Self::TopRight),
            "mid-left" => Ok(Self::MidLeft),
            "center" => Ok(Self::Center),
            "mid-right" => Ok(Self::MidRight),
            "bottom-left" | "bot-left" => Ok(Self::BotLeft),
            "bottom-center" => Ok(Self::BotCenter),
            "bottom-right" | "bot-right" => Ok(Self::BotRight),
            other => anyhow::bail!("unknown banner position {other:?} (want top-left|top-center|top-right|mid-left|center|mid-right|bottom-left|bottom-center|bottom-right)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct BannerConfig {
    pub width_pct: f64,
    pub position: BannerPosition,
    pub plate: bool,
    pub plate_opacity: f64,
    pub margin: u32,
}

impl Default for BannerConfig {
    fn default() -> Self {
        Self {
            width_pct: 0.34,
            position: BannerPosition::BotLeft,
            plate: false,
            plate_opacity: 0.80,
            margin: 48,
        }
    }
}

pub fn probe_image_size(path: &str) -> Result<(u32, u32)> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            path,
        ])
        .output()
        .with_context(|| format!("ffprobe failed for {path}"))?;
    let text = String::from_utf8_lossy(&output.stdout);
    let parts: Vec<&str> = text.trim().split(',').collect();
    if parts.len() >= 2 {
        let w: u32 = parts[0].parse().unwrap_or(0);
        let h: u32 = parts[1].parse().unwrap_or(0);
        if w > 0 && h > 0 {
            return Ok((w, h));
        }
    }
    anyhow::bail!("cannot read dimensions from {path}: {text}")
}

/// Pre-computed logo dimensions for banner filter generation.
/// Hoist this out of loops to avoid re-probing the logo per segment.
pub struct LogoDims {
    pub orig_w: u32,
    pub orig_h: u32,
}

impl LogoDims {
    pub fn probe(logo_path: &str) -> Result<Self> {
        let (orig_w, orig_h) = probe_image_size(logo_path)?;
        Ok(Self { orig_w, orig_h })
    }
}

/// Build the banner overlay filter fragment.
/// `bg_label` = the input pad for the video background (e.g. "0:v" or "bg").
/// `logo_input` = the input index for the logo PNG (e.g. "1:v").
/// `out_label` = the output pad label (e.g. "vout").
/// Build the banner overlay filter fragment.
/// `enable_expr` — optional ffmpeg enable expression (segment-local).
/// When `Some("between(t,2,5)")`, the overlay is only visible in that window.
/// When `None`, the overlay is persistent (backward-compat with today's behavior).
pub fn overlay_filter(
    bg_label: &str,
    logo_input: &str,
    out_label: &str,
    target: Target,
    banner: &BannerConfig,
    logo_dims: &LogoDims,
    enable_expr: Option<&str>,
    idx: usize,
) -> String {
    let logo_w = (target.w as f64 * banner.width_pct) as u32;
    let m = banner.margin;
    let enable_suffix = match enable_expr {
        Some(expr) => format!(":enable='{expr}'"),
        None => String::new(),
    };

    if banner.plate {
        let aspect = logo_dims.orig_w as f64 / logo_dims.orig_h as f64;
        let logo_h = (logo_w as f64 / aspect) as u32;
        let pad = (logo_w as f64 * 0.12) as u32;
        let plate_w = logo_w + pad * 2;
        let plate_h = logo_h + pad * 2;

        let (plate_x, plate_y) = overlay_position(banner.position, plate_w, plate_h, m);
        let logo_x = match banner.position {
            BannerPosition::TopLeft | BannerPosition::MidLeft | BannerPosition::BotLeft => {
                format!("{}+{pad}", m)
            }
            BannerPosition::TopCenter | BannerPosition::Center | BannerPosition::BotCenter => {
                format!("(main_w-{plate_w})/2+{pad}")
            }
            BannerPosition::TopRight | BannerPosition::MidRight | BannerPosition::BotRight => {
                format!("main_w-{plate_w}-{}+{pad}", m)
            }
        };
        let logo_y = match banner.position {
            BannerPosition::TopLeft | BannerPosition::TopCenter | BannerPosition::TopRight => {
                format!("{}+{pad}", m)
            }
            BannerPosition::MidLeft | BannerPosition::Center | BannerPosition::MidRight => {
                format!("(main_h-{plate_h})/2+{pad}")
            }
            BannerPosition::BotLeft | BannerPosition::BotCenter | BannerPosition::BotRight => {
                format!("main_h-{plate_h}-{}+{pad}", m)
            }
        };
        let opacity = banner.plate_opacity;
        format!(
            "color=c=#0a1322:s={plate_w}x{plate_h},format=rgba,colorchannelmixer=aa={opacity}[plate{idx}];\
             [{logo_input}]scale=w={logo_w}:h=-1,format=rgba[logo{idx}];\
             [{bg_label}][plate{idx}]overlay=x={plate_x}:y={plate_y}:shortest=1{enable_suffix}[wplate{idx}];\
             [wplate{idx}][logo{idx}]overlay=x={logo_x}:y={logo_y}:eof_action=repeat{enable_suffix}[{out_label}]"
        )
    } else {
        let (ov_x, ov_y) = overlay_position_direct(banner.position, m);
        format!(
            "[{logo_input}]scale=w={logo_w}:h=-1,format=rgba[logo{idx}];\
             [{bg_label}][logo{idx}]overlay=x={ov_x}:y={ov_y}:eof_action=repeat{enable_suffix}[{out_label}]"
        )
    }
}

/// Overlay a logo PNG onto a rendered body, optionally with a dark plate behind it.
pub fn run_overlay(
    body: &str,
    logo: &str,
    output: &str,
    target: Target,
    encoder: &Encoder,
    banner: &BannerConfig,
) -> Result<()> {
    let logo_dims = LogoDims::probe(logo)?;
    let filter = overlay_filter("0:v", "1:v", "vout", target, banner, &logo_dims, None, 0);

    let mut args: Vec<String> = vec!["-y".into()];
    if matches!(encoder, Encoder::Gpu) {
        args.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    args.extend([
        "-i".into(),
        body.into(),
        "-i".into(),
        logo.into(),
        "-filter_complex".into(),
        filter,
        "-map".into(),
        "[vout]".into(),
        "-map".into(),
        "0:a".into(),
    ]);
    args.extend(encoder_args(encoder));
    args.push(output.into());

    let status = Command::new("ffmpeg")
        .args(&args)
        .status()
        .with_context(|| format!("ffmpeg overlay failed for {output}"))?;
    if !status.success() {
        anyhow::bail!("ffmpeg overlay failed for {output} (exit {status})");
    }
    Ok(())
}

fn overlay_position(pos: BannerPosition, elem_w: u32, elem_h: u32, m: u32) -> (String, String) {
    match pos {
        BannerPosition::TopLeft => (format!("{m}"), format!("{m}")),
        BannerPosition::TopCenter => (format!("(main_w-{elem_w})/2"), format!("{m}")),
        BannerPosition::TopRight => (format!("main_w-{elem_w}-{m}"), format!("{m}")),
        BannerPosition::MidLeft => (format!("{m}"), format!("(main_h-{elem_h})/2")),
        BannerPosition::Center => (
            format!("(main_w-{elem_w})/2"),
            format!("(main_h-{elem_h})/2"),
        ),
        BannerPosition::MidRight => (
            format!("main_w-{elem_w}-{m}"),
            format!("(main_h-{elem_h})/2"),
        ),
        BannerPosition::BotLeft => (format!("{m}"), format!("main_h-{elem_h}-{m}")),
        BannerPosition::BotCenter => (
            format!("(main_w-{elem_w})/2"),
            format!("main_h-{elem_h}-{m}"),
        ),
        BannerPosition::BotRight => (
            format!("main_w-{elem_w}-{m}"),
            format!("main_h-{elem_h}-{m}"),
        ),
    }
}

fn overlay_position_direct(pos: BannerPosition, m: u32) -> (String, String) {
    match pos {
        BannerPosition::TopLeft => (format!("{m}"), format!("{m}")),
        BannerPosition::TopCenter => (format!("(main_w-overlay_w)/2"), format!("{m}")),
        BannerPosition::TopRight => (format!("main_w-overlay_w-{m}"), format!("{m}")),
        BannerPosition::MidLeft => (format!("{m}"), format!("(main_h-overlay_h)/2")),
        BannerPosition::Center => (
            format!("(main_w-overlay_w)/2"),
            format!("(main_h-overlay_h)/2"),
        ),
        BannerPosition::MidRight => (
            format!("main_w-overlay_w-{m}"),
            format!("(main_h-overlay_h)/2"),
        ),
        BannerPosition::BotLeft => (format!("{m}"), format!("main_h-overlay_h-{m}")),
        BannerPosition::BotCenter => (
            format!("(main_w-overlay_w)/2"),
            format!("main_h-overlay_h-{m}"),
        ),
        BannerPosition::BotRight => (
            format!("main_w-overlay_w-{m}"),
            format!("main_h-overlay_h-{m}"),
        ),
    }
}

/// Check if a file has an audio stream.
fn has_audio(path: &str) -> bool {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_name",
            "-of",
            "csv=p=0",
            path,
        ])
        .output();
    match out {
        Ok(o) => !String::from_utf8_lossy(&o.stdout).trim().is_empty(),
        Err(_) => false,
    }
}

/// Concat body + end-card via the concat filter (normalize both to same params).
pub fn run_concat(
    body: &str,
    endcard: &str,
    output: &str,
    endcard_dur: f64,
    target: Target,
    encoder: &Encoder,
) -> Result<()> {
    let endcard_has_audio = has_audio(endcard);

    let audio_part = if endcard_has_audio {
        "[0:a]aresample=44100[a0];[1:a]aresample=44100[a1]".to_string()
    } else {
        format!(
            "[0:a]aresample=44100[a0];anullsrc=r=44100:cl=stereo[a1raw];[a1raw]atrim=duration={endcard_dur}[a1]"
        )
    };

    let filter = format!(
        "[0:v]scale={w}:{h},setsar=1,fps=30[v0];\
         [1:v]scale={w}:{h},setsar=1,fps=30[v1];\
         {audio_part};\
         [v0][a0][v1][a1]concat=n=2:v=1:a=1[vout][aout]",
        w = target.w,
        h = target.h,
    );

    let mut args: Vec<String> = vec!["-y".into()];
    if matches!(encoder, Encoder::Gpu) {
        args.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    args.extend([
        "-i".into(),
        body.into(),
        "-i".into(),
        endcard.into(),
        "-filter_complex".into(),
        filter,
        "-map".into(),
        "[vout]".into(),
        "-map".into(),
        "[aout]".into(),
    ]);
    args.extend(encoder_args(encoder));
    args.push(output.into());

    let status = Command::new("ffmpeg")
        .args(&args)
        .status()
        .with_context(|| format!("ffmpeg concat failed for {output}"))?;
    if !status.success() {
        anyhow::bail!("ffmpeg concat failed for {output} (exit {status})");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(speed: Option<f64>, reframe: Option<Mode>) -> CutJob {
        CutJob {
            label: "EP1-P1".into(),
            in_secs: 1.0,
            out_secs: 5.0,
            output: "out/EP1-P1.mp4".into(),
            speed,
            reframe,
            target: Target { w: 1080, h: 1920 },
        }
    }

    #[test]
    fn plain_cut_has_no_filtergraph() {
        let a = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Cpu);
        assert!(!a.iter().any(|x| x == "-filter_complex"));
        assert!(a.iter().any(|x| x == "-ss"));
    }

    #[test]
    fn reframe_only_maps_optional_audio() {
        let a = ffmpeg_args(
            "src.mp4",
            &job(None, Some(Mode::CenterCrop { focus_x: 0.5 })),
            &Encoder::Cpu,
        );
        let j = a.join(" ");
        assert!(j.contains("-filter_complex"));
        assert!(j.contains("[vout]"));
        assert!(j.contains("0:a?")); // optional audio, no atempo
        assert!(!j.contains("atempo"));
    }

    #[test]
    fn speed_adds_atempo_and_maps_filtered_audio() {
        let a = ffmpeg_args(
            "src.mp4",
            &job(Some(1.5), Some(Mode::BlurPad)),
            &Encoder::Cpu,
        );
        let j = a.join(" ");
        assert!(j.contains("setpts=PTS/1.5"));
        assert!(j.contains("atempo=1.5"));
        assert!(j.contains("[aout]"));
    }

    #[test]
    fn gpu_encoder_uses_videotoolbox() {
        let a = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Gpu);
        let j = a.join(" ");
        assert!(j.contains("h264_videotoolbox"));
        assert!(j.contains("-b:v 3M"));
        assert!(j.contains("-hwaccel videotoolbox"));
        assert!(!j.contains("libx264"));
        assert!(!j.contains("-preset"));
    }

    #[test]
    fn gpu_hwaccel_before_input() {
        let a = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Gpu);
        let hwaccel_pos = a.iter().position(|x| x == "-hwaccel").unwrap();
        let input_pos = a.iter().position(|x| x == "-i").unwrap();
        assert!(hwaccel_pos < input_pos);
    }

    #[test]
    fn cpu_encoder_no_hwaccel() {
        let a = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Cpu);
        assert!(!a.iter().any(|x| x == "-hwaccel"));
    }

    #[test]
    fn both_encoders_have_thread_cap() {
        let gpu = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Gpu);
        let cpu = ffmpeg_args("src.mp4", &job(None, None), &Encoder::Cpu);
        assert!(gpu.iter().any(|x| x == "-threads"));
        assert!(cpu.iter().any(|x| x == "-threads"));
        assert!(gpu.iter().any(|x| x == "8"));
        assert!(cpu.iter().any(|x| x == "8"));
    }

    #[test]
    fn parse_resolution_works() {
        let t = parse_resolution("1080x1920").unwrap();
        assert_eq!((t.w, t.h), (1080, 1920));
        assert!(parse_resolution("nope").is_err());
    }
}
