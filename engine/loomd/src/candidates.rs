//! M1 — candidate cut-point extraction.
//!
//! The planner never invents a timestamp; it picks boundaries from *candidates* the engine
//! extracts from three signals:
//!   - **semantic** : SRT cue ends (a line finishes = a natural pause/topic edge)
//!   - **silence**  : ffmpeg `silencedetect` (speech gaps = clean cut points)
//!   - **scene**    : ffmpeg scene-score (shot/scene changes)
//! Raw points are merged within a small epsilon (a silence that coincides with a scene cut
//! becomes one stronger candidate) and written to `candidates.json` in the EDL candidate shape.

use anyhow::{Context, Result};
use std::process::Command;

const MERGE_EPS: f64 = 0.5; // points within 0.5s collapse into one candidate

#[derive(Debug, Clone)]
pub struct Candidate {
    pub t: f64,
    pub signals: Vec<String>,
    pub score: f64,
    pub context: String,
}

/// SRT cue-end timestamps → semantic candidates, enriched with sentence-boundary + cue-gap.
pub fn srt_candidates(srt: &str) -> Vec<Candidate> {
    let mut cues: Vec<(f64, f64, String)> = Vec::new(); // (start, end, text)

    let mut cur_start: Option<f64> = None;
    let mut cur_end: Option<f64> = None;
    let mut cur_text = String::new();

    for line in srt.lines() {
        if let Some((lhs, rhs)) = line.split_once("-->") {
            if let (Some(s), Some(e)) = (parse_srt_time(lhs.trim()), parse_srt_time(rhs.trim())) {
                if let (Some(ps), Some(pe)) = (cur_start, cur_end) {
                    cues.push((ps, pe, std::mem::take(&mut cur_text)));
                }
                cur_start = Some(s);
                cur_end = Some(e);
                cur_text.clear();
            }
        } else if cur_end.is_some() {
            let trimmed = line.trim();
            if !trimmed.is_empty() && trimmed.parse::<u32>().is_err() {
                if !cur_text.is_empty() {
                    cur_text.push(' ');
                }
                cur_text.push_str(trimmed);
            }
        }
    }
    if let (Some(s), Some(e)) = (cur_start, cur_end) {
        cues.push((s, e, cur_text));
    }

    let mut out = Vec::new();

    for (_, end, ref text) in &cues {
        let (boost, is_sentence_end) = check_sentence_end(text);
        let mut signals = vec!["semantic".into()];
        let context;
        if is_sentence_end {
            signals.push("sentence-end".into());
            context = "srt cue end (sentence)".into();
        } else {
            context = "srt cue end".into();
        }
        out.push(Candidate {
            t: *end,
            signals,
            score: 0.5 + boost,
            context,
        });
    }

    // cue-gap: silence proxy from SRT timing gaps
    for pair in cues.windows(2) {
        let gap = pair[1].0 - pair[0].1;
        if gap >= 0.4 {
            let mid = pair[0].1 + gap / 2.0;
            out.push(Candidate {
                t: mid,
                signals: vec!["cue-gap".into()],
                score: (gap / 2.0).clamp(0.2, 1.0),
                context: format!("cue gap {gap:.2}s"),
            });
        }
    }

    out
}

fn check_sentence_end(text: &str) -> (f64, bool) {
    let trimmed = text
        .trim()
        .trim_end_matches(|c: char| "\"')]}".contains(c))
        .trim();
    if trimmed.is_empty() {
        return (0.0, false);
    }
    let last = trimmed.chars().last().unwrap();
    if ".!?…\u{0e2f}".contains(last) {
        (0.15, true)
    } else {
        (0.0, false)
    }
}

fn parse_srt_time(s: &str) -> Option<f64> {
    // "HH:MM:SS,mmm" (also tolerate '.')
    let s = s.split_whitespace().next()?;
    let s = s.replace(',', ".");
    let (hms, ms) = match s.split_once('.') {
        Some((a, b)) => (a, b),
        None => (s.as_str(), "0"),
    };
    let parts: Vec<&str> = hms.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: f64 = parts[0].parse().ok()?;
    let m: f64 = parts[1].parse().ok()?;
    let sec: f64 = parts[2].parse().ok()?;
    let frac: f64 = format!("0.{ms}").parse().unwrap_or(0.0);
    Some(h * 3600.0 + m * 60.0 + sec + frac)
}

/// ffmpeg silencedetect → midpoints of silence intervals.
pub fn silence_candidates(video: &str) -> Vec<Candidate> {
    let out = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-nostats",
            "-i",
            video,
            "-af",
            "silencedetect=noise=-30dB:d=0.4",
            "-f",
            "null",
            "-",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    let log = String::from_utf8_lossy(&out.stderr);
    let mut cands = Vec::new();
    let mut start: Option<f64> = None;
    for line in log.lines() {
        if let Some(p) = line.find("silence_start:") {
            start = line[p + 14..]
                .trim()
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok());
        } else if let Some(p) = line.find("silence_end:") {
            let end: Option<f64> = line[p + 12..]
                .trim()
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok());
            if let (Some(s), Some(e)) = (start, end) {
                let dur = e - s;
                cands.push(Candidate {
                    t: (s + e) / 2.0,
                    signals: vec!["silence".into()],
                    score: (dur / 2.0).clamp(0.2, 1.0),
                    context: format!("silence {dur:.2}s"),
                });
            }
            start = None;
        }
    }
    cands
}

/// ffmpeg scene-score → shot-change timestamps.
pub fn scene_candidates(video: &str, threshold: f64) -> Vec<Candidate> {
    let filter = format!("select='gt(scene,{threshold})',showinfo");
    let out = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-nostats",
            "-i",
            video,
            "-vf",
            &filter,
            "-an",
            "-f",
            "null",
            "-",
        ])
        .output();
    let Ok(out) = out else { return Vec::new() };
    let log = String::from_utf8_lossy(&out.stderr);
    let mut cands = Vec::new();
    for line in log.lines() {
        if let Some(p) = line.find("pts_time:") {
            if let Some(t) = line[p + 9..]
                .split_whitespace()
                .next()
                .and_then(|v| v.parse::<f64>().ok())
            {
                cands.push(Candidate {
                    t,
                    signals: vec!["scene".into()],
                    score: 0.6,
                    context: "scene cut".into(),
                });
            }
        }
    }
    cands
}

/// Merge raw candidates within MERGE_EPS, combining signals + boosting score; sort by t.
pub fn merge(mut raw: Vec<Candidate>) -> Vec<Candidate> {
    raw.sort_by(|a, b| a.t.partial_cmp(&b.t).unwrap_or(std::cmp::Ordering::Equal));
    let mut out: Vec<Candidate> = Vec::new();
    for c in raw {
        if let Some(last) = out.last_mut() {
            if (c.t - last.t).abs() <= MERGE_EPS {
                for s in c.signals {
                    if !last.signals.contains(&s) {
                        last.signals.push(s);
                    }
                }
                // multi-signal agreement is a stronger cut
                last.score =
                    (last.score.max(c.score) + 0.15 * (last.signals.len() as f64 - 1.0)).min(1.0);
                last.t = (last.t + c.t) / 2.0;
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// Full extraction: all signals → merged, id-assigned candidates.
pub fn extract(video: Option<&str>, srt: Option<&str>, scene_threshold: f64) -> Vec<Candidate> {
    let mut raw = Vec::new();
    if let Some(s) = srt {
        raw.extend(srt_candidates(s));
    }
    if let Some(v) = video {
        raw.extend(silence_candidates(v));
        raw.extend(scene_candidates(v, scene_threshold));
    }
    merge(raw)
}

/// Serialize to the EDL `candidates[]` JSON shape (matches schema/cutplan.schema.json).
pub fn to_json(cands: &[Candidate]) -> String {
    let mut s = String::from("{\n  \"candidates\": [\n");
    for (i, c) in cands.iter().enumerate() {
        let id = format!("c{:03}", i + 1);
        let signals = c
            .signals
            .iter()
            .map(|x| format!("\"{x}\""))
            .collect::<Vec<_>>()
            .join(", ");
        s.push_str(&format!(
            "    {{ \"id\": \"{id}\", \"t\": {:.3}, \"signals\": [{signals}], \"score\": {:.2}, \"context\": \"{}\" }}{}\n",
            c.t,
            c.score,
            c.context.replace('"', "'"),
            if i + 1 < cands.len() { "," } else { "" }
        ));
    }
    s.push_str("  ]\n}\n");
    s
}

/// Read an SRT file if present (helper for the CLI).
pub fn read_srt(path: &str) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read SRT {path:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srt_parses_cue_ends() {
        let srt = "1\n00:00:01,000 --> 00:00:04,500\nhello.\n\n2\n00:00:05,000 --> 00:00:08,000\nworld.\n";
        let c: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"semantic".into()))
            .collect();
        assert_eq!(c.len(), 2);
        assert!((c[0].t - 4.5).abs() < 1e-6);
        assert!((c[1].t - 8.0).abs() < 1e-6);
    }

    #[test]
    fn sentence_end_boost() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nThis is done.\n";
        let c: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"semantic".into()))
            .collect();
        assert_eq!(c.len(), 1);
        assert!((c[0].score - 0.65).abs() < 1e-6);
        assert!(c[0].signals.contains(&"sentence-end".into()));
    }

    #[test]
    fn no_punctuation_keeps_base() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nสวัสดีครับ\n";
        let c: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"semantic".into()))
            .collect();
        assert_eq!(c.len(), 1);
        assert!((c[0].score - 0.5).abs() < 1e-6);
        assert!(!c[0].signals.contains(&"sentence-end".into()));
    }

    #[test]
    fn thai_punctuation_boost() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nกรุงเทพฯ\n";
        let c: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"semantic".into()))
            .collect();
        assert_eq!(c.len(), 1);
        assert!((c[0].score - 0.65).abs() < 1e-6);
        assert!(c[0].signals.contains(&"sentence-end".into()));
    }

    #[test]
    fn trailing_quote_stripped() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\n\"Hello world.\"\n";
        let c: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"semantic".into()))
            .collect();
        assert!((c[0].score - 0.65).abs() < 1e-6);
    }

    #[test]
    fn cue_gap_detected() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nhello.\n\n2\n00:00:04,800 --> 00:00:08,000\nworld.\n";
        let gaps: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"cue-gap".into()))
            .collect();
        assert_eq!(gaps.len(), 1);
        assert!((gaps[0].t - 4.4).abs() < 1e-6); // midpoint of 4.0..4.8
        assert!((gaps[0].score - 0.4).abs() < 1e-6); // 0.8/2 = 0.4
    }

    #[test]
    fn cue_gap_ignored_small() {
        let srt = "1\n00:00:01,000 --> 00:00:04,000\nhello.\n\n2\n00:00:04,200 --> 00:00:08,000\nworld.\n";
        let gaps: Vec<_> = srt_candidates(srt)
            .into_iter()
            .filter(|c| c.signals.contains(&"cue-gap".into()))
            .collect();
        assert_eq!(gaps.len(), 0); // 0.2s < 0.4s threshold
    }

    #[test]
    fn merge_collapses_and_combines_signals() {
        let raw = vec![
            Candidate {
                t: 10.0,
                signals: vec!["silence".into()],
                score: 0.5,
                context: "".into(),
            },
            Candidate {
                t: 10.2,
                signals: vec!["scene".into()],
                score: 0.6,
                context: "".into(),
            },
            Candidate {
                t: 30.0,
                signals: vec!["semantic".into()],
                score: 0.5,
                context: "".into(),
            },
        ];
        let m = merge(raw);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].signals.len(), 2);
        assert!(m[0].score > 0.6);
    }

    #[test]
    fn parse_srt_time_handles_comma_and_dot() {
        assert!((parse_srt_time("00:01:02,500").unwrap() - 62.5).abs() < 1e-6);
        assert!((parse_srt_time("01:00:00.000").unwrap() - 3600.0).abs() < 1e-6);
    }
}
