//! Ad-splice engine: split an EP body at timecodes, normalize all pieces,
//! concat [bumper?, seg1+banner, ad@T1, seg2+banner, …, segN+banner, outro?, endcard?] → final.
//! Banner overlay is folded into body segment re-encode — never applied to ads/bumper/outro/endcard.

use anyhow::{Context, Result};
use std::fs;
use std::path::Path;
use std::process::Command;

use std::collections::HashMap;

use crate::cut::{self, BannerConfig, Encoder, LogoDims, Target};
use crate::probe;
use crate::reframe;

/// One mid-roll insert: an ad clip to splice at a body timecode.
#[derive(Debug, Clone)]
pub struct Insert {
    pub clip: String,
    pub at_s: f64,
}

/// A single independent overlay with its own asset, position, and time window.
#[derive(Debug, Clone)]
pub struct Overlay {
    pub asset: String,
    pub config: BannerConfig,
    pub from_s: Option<f64>,
    pub to_s: Option<f64>,
}

/// Collection of overlays for body segments.
#[derive(Debug, Clone)]
pub struct BannerOverlay {
    pub overlays: Vec<Overlay>,
}

/// Full assembly plan.
#[derive(Debug)]
pub struct AssemblePlan {
    pub body: String,
    pub inserts: Vec<Insert>,
    pub bumper: Option<String>,
    pub outro: Option<String>,
    pub endcard: Option<String>,
    pub output: String,
    pub target: Target,
    pub encoder: Encoder,
    pub banner: Option<BannerOverlay>,
    pub keep_intermediates: bool,
}

/// Validation result — pure function, no side effects.
pub fn validate(
    inserts: &[Insert],
    body_dur: f64,
    bumper: &Option<String>,
    outro: &Option<String>,
    body: &str,
) -> Result<()> {
    let epsilon = 1.0;

    if !Path::new(body).exists() {
        anyhow::bail!("body does not exist: {body}");
    }
    if let Some(b) = bumper {
        if !Path::new(b.as_str()).exists() {
            anyhow::bail!("bumper does not exist: {b}");
        }
    }
    if let Some(o) = outro {
        if !Path::new(o.as_str()).exists() {
            anyhow::bail!("outro does not exist: {o}");
        }
    }

    for (i, ins) in inserts.iter().enumerate() {
        if !Path::new(&ins.clip).exists() {
            anyhow::bail!("insert clip does not exist: {}", ins.clip);
        }
        if ins.at_s <= epsilon {
            anyhow::bail!(
                "insert[{i}] at_s={:.3} is too close to start (must be > {epsilon}s)",
                ins.at_s
            );
        }
        if ins.at_s >= body_dur - epsilon {
            anyhow::bail!(
                "insert[{i}] at_s={:.3} is too close to end (body={body_dur:.3}s, must be < {:.3})",
                ins.at_s,
                body_dur - epsilon
            );
        }
    }

    for w in inserts.windows(2) {
        if w[1].at_s <= w[0].at_s {
            anyhow::bail!(
                "inserts not sorted: at_s={:.3} comes after at_s={:.3}",
                w[1].at_s,
                w[0].at_s
            );
        }
        if (w[1].at_s - w[0].at_s).abs() < epsilon {
            anyhow::bail!(
                "inserts too close together: {:.3} and {:.3} (must differ by >= {epsilon}s)",
                w[0].at_s,
                w[1].at_s
            );
        }
    }

    Ok(())
}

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

fn probe_dimensions(path: &str) -> Result<(u32, u32)> {
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=width,height",
            "-of",
            "csv=p=0",
            path,
        ])
        .output()
        .with_context(|| format!("ffprobe dimensions failed for {path}"))?;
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

fn is_target_aspect(w: u32, h: u32, target: &Target) -> bool {
    let src_ratio = w as f64 / h as f64;
    let tgt_ratio = target.w as f64 / target.h as f64;
    (src_ratio - tgt_ratio).abs() < 0.05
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
            "-ar".into(),
            "44100".into(),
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
            "-ar".into(),
            "44100".into(),
        ],
    }
}

fn split_body(
    body: &str,
    timecodes: &[f64],
    body_dur: f64,
    target: &Target,
    encoder: &Encoder,
    tmp_dir: &str,
    banner: Option<&BannerOverlay>,
    logo_dims_map: &HashMap<String, LogoDims>,
) -> Result<Vec<String>> {
    let mut boundaries = vec![0.0];
    boundaries.extend_from_slice(timecodes);
    boundaries.push(body_dur);

    let mut segments = Vec::new();
    for i in 0..boundaries.len() - 1 {
        let start = boundaries[i];
        let seg_end = boundaries[i + 1];
        let dur = seg_end - start;
        let out_path = format!("{tmp_dir}/seg_{i}.mp4");

        let mut args: Vec<String> = vec!["-y".into()];
        if matches!(encoder, Encoder::Gpu) {
            args.extend(["-hwaccel".into(), "videotoolbox".into()]);
        }
        args.extend([
            "-ss".into(),
            format!("{start:.6}"),
            "-t".into(),
            format!("{dur:.6}"),
            "-i".into(),
            body.into(),
        ]);

        let active: Vec<(&Overlay, Option<String>)> = banner.map(|bov| {
            bov.overlays.iter().filter_map(|ov| {
                match (ov.from_s, ov.to_s) {
                    (Some(from), Some(to)) => {
                        let local_start = (from.max(start) - start).max(0.0);
                        let local_end = (to.min(seg_end) - start).max(0.0);
                        if local_start >= local_end { return None; }
                        eprintln!("  resolved_overlay: seg_{i} asset={} pos={:?} local=[{local_start:.2}..{local_end:.2}]", ov.asset, ov.config.position);
                        Some((ov, Some(format!("between(t\\,{local_start:.3}\\,{local_end:.3})"))))
                    }
                    _ => Some((ov, None)),
                }
            }).collect()
        }).unwrap_or_default();

        let active_count = active.len();

        if !active.is_empty() {
            for (ov, _) in &active {
                args.extend(["-i".into(), ov.asset.clone()]);
            }
            let mut filter_parts: Vec<String> = Vec::new();
            filter_parts.push(format!(
                "[0:v]scale={}:{},setsar=1,fps=30[bg]",
                target.w, target.h
            ));
            let mut prev_label = "bg".to_string();
            for (k, (ov, enable_expr)) in active.iter().enumerate() {
                let input_idx = k + 1;
                let out_label = if k == active.len() - 1 {
                    "vout".to_string()
                } else {
                    format!("ov{k}")
                };
                let dims = logo_dims_map.get(&ov.asset);
                let dims = match dims {
                    Some(d) => d,
                    None => {
                        eprintln!("  warn: no LogoDims for {} — skipping overlay", ov.asset);
                        prev_label = out_label;
                        continue;
                    }
                };
                let ov_filter = cut::overlay_filter(
                    &prev_label,
                    &format!("{input_idx}:v"),
                    &out_label,
                    *target,
                    &ov.config,
                    dims,
                    enable_expr.as_deref(),
                    k,
                );
                filter_parts.push(ov_filter);
                prev_label = out_label;
            }
            if prev_label != "vout" {
                let last = filter_parts.last_mut().unwrap();
                *last = last.replace(&format!("[{prev_label}]"), "[vout]");
            }
            filter_parts.push("[0:a]aresample=44100,aformat=channel_layouts=stereo[aout]".into());
            args.extend([
                "-filter_complex".into(),
                filter_parts.join(";"),
                "-map".into(),
                "[vout]".into(),
                "-map".into(),
                "[aout]".into(),
            ]);
        } else {
            args.extend([
                "-vf".into(),
                format!("scale={}:{},setsar=1,fps=30", target.w, target.h),
                "-af".into(),
                "aresample=44100,aformat=channel_layouts=stereo".into(),
            ]);
        }

        let seg_encoder = if active_count > 1 && matches!(encoder, Encoder::Gpu) {
            eprintln!("  warn: multi-overlay in seg_{i} — falling back to CPU");
            &Encoder::Cpu
        } else {
            encoder
        };
        args.extend(encoder_args(seg_encoder));
        args.push(out_path.clone());

        let status = Command::new("ffmpeg")
            .args(&args)
            .status()
            .with_context(|| format!("ffmpeg split failed for segment {i}"))?;
        if !status.success() {
            anyhow::bail!("ffmpeg split failed for segment {i} (exit {status})");
        }
        if !Path::new(&out_path).exists() {
            anyhow::bail!(
                "ffmpeg produced no output for segment {i} (silent failure — check filtergraph)"
            );
        }
        segments.push(out_path);
    }
    Ok(segments)
}

/// Normalize a clip to the house contract. If not 9:16, apply blur-pad.
/// If no audio, synthesize silence.
fn normalize_clip(clip: &str, output: &str, target: &Target, encoder: &Encoder) -> Result<()> {
    let (w, h) = probe_dimensions(clip)?;
    let clip_has_audio = has_audio(clip);
    let needs_blurpad = !is_target_aspect(w, h, target);

    let mut args: Vec<String> = vec!["-y".into()];
    if matches!(encoder, Encoder::Gpu) {
        args.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    args.extend(["-i".into(), clip.into()]);

    if !clip_has_audio {
        args.extend([
            "-f".into(),
            "lavfi".into(),
            "-i".into(),
            "anullsrc=r=44100:cl=stereo".into(),
        ]);
    }

    if needs_blurpad {
        let graph = reframe::graph(
            &reframe::Mode::BlurPad,
            "0:v",
            "vout",
            "",
            target.w,
            target.h,
        );
        let vf = format!("{graph};[vout]setsar=1,fps=30[vfinal]");
        if clip_has_audio {
            let filter = format!("{vf};[0:a]aresample=44100,aformat=channel_layouts=stereo[aout]");
            args.extend([
                "-filter_complex".into(),
                filter,
                "-map".into(),
                "[vfinal]".into(),
                "-map".into(),
                "[aout]".into(),
            ]);
        } else {
            args.extend([
                "-filter_complex".into(),
                vf,
                "-map".into(),
                "[vfinal]".into(),
                "-map".into(),
                "1:a".into(),
                "-shortest".into(),
            ]);
        }
    } else {
        let vf = format!("scale={}:{},setsar=1,fps=30", target.w, target.h);
        args.extend(["-vf".into(), vf]);
        if clip_has_audio {
            args.extend([
                "-af".into(),
                "aresample=44100,aformat=channel_layouts=stereo".into(),
            ]);
        } else {
            args.extend([
                "-map".into(),
                "0:v".into(),
                "-map".into(),
                "1:a".into(),
                "-shortest".into(),
            ]);
        }
    }

    args.extend(encoder_args(encoder));
    args.push(output.into());

    let status = Command::new("ffmpeg")
        .args(&args)
        .status()
        .with_context(|| format!("ffmpeg normalize failed for {clip}"))?;
    if !status.success() {
        anyhow::bail!("ffmpeg normalize failed for {clip} (exit {status})");
    }
    Ok(())
}

/// N-way concat of normalized clips (all at house contract).
fn concat_all(pieces: &[String], output: &str, target: &Target, encoder: &Encoder) -> Result<()> {
    let n = pieces.len();
    let mut args: Vec<String> = vec!["-y".into()];
    if matches!(encoder, Encoder::Gpu) {
        args.extend(["-hwaccel".into(), "videotoolbox".into()]);
    }
    for p in pieces {
        args.extend(["-i".into(), p.clone()]);
    }

    let mut filter_parts = Vec::new();
    let mut concat_inputs = String::new();
    for i in 0..n {
        filter_parts.push(format!(
            "[{i}:v]scale={}:{},setsar=1,fps=30[v{i}]",
            target.w, target.h
        ));
        filter_parts.push(format!(
            "[{i}:a]aresample=44100,aformat=channel_layouts=stereo[a{i}]"
        ));
        concat_inputs.push_str(&format!("[v{i}][a{i}]"));
    }
    filter_parts.push(format!("{concat_inputs}concat=n={n}:v=1:a=1[vout][aout]"));

    let filter = filter_parts.join(";");
    args.extend([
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
        anyhow::bail!("ffmpeg N-way concat failed for {output} (exit {status})");
    }
    Ok(())
}

/// Run the full assembly pipeline.
pub fn run_assemble(plan: &AssemblePlan) -> Result<AssembleResult> {
    let body_probe = probe::probe(&plan.body)?;
    let body_dur = body_probe.duration_secs;

    validate(
        &plan.inserts,
        body_dur,
        &plan.bumper,
        &plan.outro,
        &plan.body,
    )?;

    if let Some(ref ec) = plan.endcard {
        if !Path::new(ec.as_str()).exists() {
            anyhow::bail!("endcard does not exist: {ec}");
        }
    }

    let out_dir = Path::new(&plan.output)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| ".".into());
    let tmp_dir = format!("{out_dir}/.assemble_tmp");
    fs::create_dir_all(&tmp_dir).with_context(|| format!("cannot create temp dir {tmp_dir}"))?;

    let timecodes: Vec<f64> = plan.inserts.iter().map(|i| i.at_s).collect();

    let mut logo_dims_map: HashMap<String, LogoDims> = HashMap::new();
    if let Some(bov) = &plan.banner {
        for ov in &bov.overlays {
            if !logo_dims_map.contains_key(&ov.asset) {
                logo_dims_map.insert(ov.asset.clone(), LogoDims::probe(&ov.asset)?);
            }
        }
    }

    let banner_note = match &plan.banner {
        Some(bov) => format!(" (with {} overlay(s))", bov.overlays.len()),
        None => String::new(),
    };
    println!(
        "  splitting body into {} segment(s){banner_note}...",
        timecodes.len() + 1
    );
    let segments = split_body(
        &plan.body,
        &timecodes,
        body_dur,
        &plan.target,
        &plan.encoder,
        &tmp_dir,
        plan.banner.as_ref(),
        &logo_dims_map,
    )?;
    println!("  banner-in-split working — {} segments", segments.len());

    let mut normalized_ads = Vec::new();
    for (i, ins) in plan.inserts.iter().enumerate() {
        let norm_path = format!("{tmp_dir}/norm_ad_{i}.mp4");
        println!("  normalizing ad[{i}]: {}", ins.clip);
        normalize_clip(&ins.clip, &norm_path, &plan.target, &plan.encoder)?;
        normalized_ads.push(norm_path);
    }

    let mut norm_bumper = None;
    if let Some(b) = &plan.bumper {
        let path = format!("{tmp_dir}/norm_bumper.mp4");
        println!("  normalizing bumper: {b}");
        normalize_clip(b, &path, &plan.target, &plan.encoder)?;
        norm_bumper = Some(path);
    }

    let mut norm_outro = None;
    if let Some(o) = &plan.outro {
        let path = format!("{tmp_dir}/norm_outro.mp4");
        println!("  normalizing outro: {o}");
        normalize_clip(o, &path, &plan.target, &plan.encoder)?;
        norm_outro = Some(path);
    }

    let mut norm_endcard = None;
    if let Some(ec) = &plan.endcard {
        let path = format!("{tmp_dir}/norm_endcard.mp4");
        println!("  normalizing endcard: {ec}");
        normalize_clip(ec, &path, &plan.target, &plan.encoder)?;
        norm_endcard = Some(path);
    }

    let mut timeline: Vec<String> = Vec::new();
    let mut timeline_labels: Vec<String> = Vec::new();

    if let Some(ref b) = norm_bumper {
        timeline.push(b.clone());
        timeline_labels.push("bumper".into());
    }

    for (i, seg) in segments.iter().enumerate() {
        timeline.push(seg.clone());
        timeline_labels.push(format!("seg{i}"));
        if i < normalized_ads.len() {
            timeline.push(normalized_ads[i].clone());
            timeline_labels.push(format!("ad{i}"));
        }
    }

    if let Some(ref o) = norm_outro {
        timeline.push(o.clone());
        timeline_labels.push("outro".into());
    }

    if let Some(ref ec) = norm_endcard {
        timeline.push(ec.clone());
        timeline_labels.push("endcard".into());
    }

    println!(
        "  concat working — {} pieces: [{}]",
        timeline.len(),
        timeline_labels.join(", ")
    );
    concat_all(&timeline, &plan.output, &plan.target, &plan.encoder)?;

    let mut piece_durations = Vec::new();
    for p in &timeline {
        let dur = probe::probe(p)?.duration_secs;
        piece_durations.push(dur);
    }

    if !plan.keep_intermediates {
        let _ = fs::remove_dir_all(&tmp_dir);
    } else {
        println!("  --keep-intermediates: tmp dir preserved at {tmp_dir}");
    }

    let final_probe = probe::probe(&plan.output)?;

    Ok(AssembleResult {
        output: plan.output.clone(),
        duration: final_probe.duration_secs,
        pieces: timeline_labels,
        piece_durations,
        body_duration: body_dur,
    })
}

#[derive(Debug)]
pub struct AssembleResult {
    pub output: String,
    pub duration: f64,
    pub pieces: Vec<String>,
    pub piece_durations: Vec<f64>,
    pub body_duration: f64,
}

impl AssembleResult {
    /// Compute output-timeline offsets for each splice point (where an ad starts).
    pub fn splice_offsets(&self) -> Vec<f64> {
        let mut offsets = Vec::new();
        let mut cursor = 0.0;
        for (i, label) in self.pieces.iter().enumerate() {
            if label.starts_with("ad") {
                offsets.push(cursor);
            }
            cursor += self.piece_durations[i];
        }
        offsets
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_unsorted_inserts() {
        let inserts = vec![
            Insert {
                clip: "/dev/null".into(),
                at_s: 100.0,
            },
            Insert {
                clip: "/dev/null".into(),
                at_s: 50.0,
            },
        ];
        let err = validate(&inserts, 200.0, &None, &None, "/dev/null").unwrap_err();
        assert!(err.to_string().contains("not sorted"), "got: {err}");
    }

    #[test]
    fn validate_rejects_out_of_range_start() {
        let inserts = vec![Insert {
            clip: "/dev/null".into(),
            at_s: 0.5,
        }];
        let err = validate(&inserts, 200.0, &None, &None, "/dev/null").unwrap_err();
        assert!(err.to_string().contains("too close to start"), "got: {err}");
    }

    #[test]
    fn validate_rejects_out_of_range_end() {
        let inserts = vec![Insert {
            clip: "/dev/null".into(),
            at_s: 199.5,
        }];
        let err = validate(&inserts, 200.0, &None, &None, "/dev/null").unwrap_err();
        assert!(err.to_string().contains("too close to end"), "got: {err}");
    }

    #[test]
    fn validate_rejects_too_close_inserts() {
        let inserts = vec![
            Insert {
                clip: "/dev/null".into(),
                at_s: 50.0,
            },
            Insert {
                clip: "/dev/null".into(),
                at_s: 50.5,
            },
        ];
        let err = validate(&inserts, 200.0, &None, &None, "/dev/null").unwrap_err();
        assert!(err.to_string().contains("too close together"), "got: {err}");
    }

    #[test]
    fn validate_accepts_valid_inserts() {
        let inserts = vec![
            Insert {
                clip: "/dev/null".into(),
                at_s: 50.0,
            },
            Insert {
                clip: "/dev/null".into(),
                at_s: 100.0,
            },
            Insert {
                clip: "/dev/null".into(),
                at_s: 150.0,
            },
        ];
        assert!(validate(&inserts, 200.0, &None, &None, "/dev/null").is_ok());
    }

    #[test]
    fn validate_accepts_no_inserts() {
        let inserts: Vec<Insert> = vec![];
        assert!(validate(&inserts, 200.0, &None, &None, "/dev/null").is_ok());
    }

    #[test]
    fn validate_rejects_missing_body() {
        let inserts: Vec<Insert> = vec![];
        let err = validate(&inserts, 200.0, &None, &None, "/nonexistent/body.mp4").unwrap_err();
        assert!(
            err.to_string().contains("body does not exist"),
            "got: {err}"
        );
    }

    #[test]
    fn splice_offsets_computed_correctly() {
        let result = AssembleResult {
            output: "out.mp4".into(),
            duration: 45.0,
            pieces: vec![
                "seg0".into(),
                "ad0".into(),
                "seg1".into(),
                "ad1".into(),
                "seg2".into(),
            ],
            piece_durations: vec![10.0, 5.0, 10.0, 5.0, 15.0],
            body_duration: 35.0,
        };
        let offsets = result.splice_offsets();
        assert_eq!(offsets.len(), 2);
        assert!((offsets[0] - 10.0).abs() < 0.001);
        assert!((offsets[1] - 25.0).abs() < 0.001);
    }

    #[test]
    fn splice_offsets_with_bumper() {
        let result = AssembleResult {
            output: "out.mp4".into(),
            duration: 48.0,
            pieces: vec!["bumper".into(), "seg0".into(), "ad0".into(), "seg1".into()],
            piece_durations: vec![3.0, 10.0, 5.0, 30.0],
            body_duration: 40.0,
        };
        let offsets = result.splice_offsets();
        assert_eq!(offsets.len(), 1);
        assert!((offsets[0] - 13.0).abs() < 0.001);
    }
}
