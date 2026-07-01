//! Gates — deterministic checks on the EDL before any render spends compute.
//!
//! Skeleton implements the structural gates that need no media inspection:
//!   - timecode_validity : in < out, within source duration
//!   - boundary_snap     : every boundary snaps to a candidate or is explicit/manual
//!   - coverage          : (advisory) report gaps/overlaps between parts
//!
//! Remaining gates (overlay_bounds, ad_no_interrupt, asset_exists, duration_range)
//! land as their render stages do. Per the gate-integrity rule, a FAIL is fixed by
//! correcting the EDL upstream — never by weakening a gate.

use crate::edl::{CutPlan, TimeRef};
use crate::timecode::Time;

#[derive(Debug)]
pub struct Finding {
    pub gate: &'static str,
    pub severity: Severity,
    pub loc: String,
    pub msg: String,
}

#[derive(Debug, PartialEq)]
pub enum Severity {
    Fail,
    Warn,
}

#[derive(Debug, Default)]
pub struct GateReport {
    pub findings: Vec<Finding>,
}

impl GateReport {
    pub fn fails(&self) -> usize {
        self.findings
            .iter()
            .filter(|f| f.severity == Severity::Fail)
            .count()
    }
    pub fn passed(&self) -> bool {
        self.fails() == 0
    }
}

/// Run the structural gates that don't require decoding media.
/// `duration_secs` bounds `out`/`"end"`.
pub fn run(plan: &CutPlan, duration_secs: f64) -> GateReport {
    let mut report = GateReport::default();
    let cands = plan.candidate_map();

    for ep in &plan.episodes {
        // Track timeline coverage across parts for the coverage gate.
        let mut spans: Vec<(f64, f64, String)> = Vec::new();

        for part in &ep.parts {
            let loc = format!("{}/{}", ep.id, part.id);

            // Resolve in/out first (needed for natural-edge exemption + validity + coverage).
            let in_s = part.in_.resolve(&cands, duration_secs);
            let out_s = part.out.resolve(&cands, duration_secs);

            // boundary_snap — INTERIOR boundaries must snap to a candidate or be manual.
            // Natural source edges are exempt: start-of-file (in = 0) and end-of-file
            // (out = "end" or the source duration) bound nothing further, so they can't
            // land mid-line and don't need a candidate.
            for (which, tr, resolved) in [("in", &part.in_, &in_s), ("out", &part.out, &out_s)] {
                if let TimeRef::At { manual: false, t } = tr {
                    if is_natural_edge(which, t, resolved, duration_secs) {
                        continue;
                    }
                    report.findings.push(Finding {
                        gate: "boundary_snap",
                        severity: Severity::Warn,
                        loc: format!("{loc}.{which}"),
                        msg: "explicit interior timecode without manual:true — should snap to a candidate".into(),
                    });
                }
            }

            match (in_s, out_s) {
                (Ok(i), Ok(o)) => {
                    if i >= o {
                        report.findings.push(Finding {
                            gate: "timecode_validity",
                            severity: Severity::Fail,
                            loc: loc.clone(),
                            msg: format!("in ({i:.3}s) must be < out ({o:.3}s)"),
                        });
                    }
                    if duration_secs > 0.0 && o > duration_secs + 0.05 {
                        report.findings.push(Finding {
                            gate: "timecode_validity",
                            severity: Severity::Fail,
                            loc: loc.clone(),
                            msg: format!(
                                "out ({o:.3}s) exceeds source duration ({duration_secs:.3}s)"
                            ),
                        });
                    }
                    spans.push((i, o, loc.clone()));
                }
                (Err(e), _) | (_, Err(e)) => {
                    report.findings.push(Finding {
                        gate: "timecode_validity",
                        severity: Severity::Fail,
                        loc: loc.clone(),
                        msg: e.to_string(),
                    });
                }
            }
        }

        // coverage — advisory: report overlaps/gaps between consecutive parts.
        spans.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        for w in spans.windows(2) {
            let (_, prev_out, prev_loc) = &w[0];
            let (next_in, _, next_loc) = &w[1];
            let delta = next_in - prev_out;
            if delta.abs() > 0.05 {
                report.findings.push(Finding {
                    gate: "coverage",
                    severity: Severity::Warn,
                    loc: format!("{prev_loc} → {next_loc}"),
                    msg: if delta > 0.0 {
                        format!("gap of {delta:.3}s between parts")
                    } else {
                        format!("overlap of {:.3}s between parts", -delta)
                    },
                });
            }
        }
    }

    report
}

/// True when a boundary sits at a natural source edge — start-of-file (`in` = 0) or
/// end-of-file (`out` = the `"end"` sentinel, or a timecode at the source duration).
/// Such edges aren't interior cuts, so boundary_snap does not require a candidate.
fn is_natural_edge(which: &str, t: &Time, resolved: &anyhow::Result<f64>, duration: f64) -> bool {
    const EPS: f64 = 0.05;
    match which {
        "in" => {
            matches!(t, Time::Seconds(s) if *s <= EPS) || matches!(resolved, Ok(v) if *v <= EPS)
        }
        "out" => {
            matches!(t, Time::End)
                || (duration > 0.0 && matches!(resolved, Ok(v) if (*v - duration).abs() <= EPS))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(json: &str) -> CutPlan {
        CutPlan::from_json(json).unwrap()
    }

    fn snap_warns(r: &GateReport) -> usize {
        r.findings
            .iter()
            .filter(|f| f.gate == "boundary_snap")
            .count()
    }

    #[test]
    fn natural_edges_dont_warn() {
        // in=0 (start) and out="end" are natural edges → no boundary_snap warning.
        let p = plan(
            r#"{ "version":"1.0","id":"t","source":{"video":"x.mp4"},
                 "target":{"aspect":"9:16","resolution":"1080x1920","fps":30,"container":"mp4"},
                 "candidates":[{"id":"mid","t":"00:00:05.000","signals":["silence"],"score":0.9}],
                 "episodes":[
                   {"id":"EP1","parts":[{"id":"P1","in":{"t":0},"out":{"snap_to":"mid"}}]},
                   {"id":"EP2","parts":[{"id":"P2","in":{"snap_to":"mid"},"out":{"t":"end"}}]}
                 ] }"#,
        );
        let r = run(&p, 12.0);
        assert_eq!(snap_warns(&r), 0);
        assert!(r.passed());
    }

    #[test]
    fn interior_explicit_warns() {
        // out=30s is interior (source is 120s) and not manual → exactly one warning.
        let p = plan(
            r#"{ "version":"1.0","id":"t","source":{"video":"x.mp4"},
                 "target":{"aspect":"9:16","resolution":"1080x1920","fps":30,"container":"mp4"},
                 "candidates":[],
                 "episodes":[{"id":"EP1","parts":[
                   {"id":"P1","in":{"t":0},"out":{"t":"00:00:30.000"}}]}] }"#,
        );
        let r = run(&p, 120.0);
        assert_eq!(snap_warns(&r), 1);
    }

    #[test]
    fn out_past_source_fails() {
        let p = plan(
            r#"{ "version":"1.0","id":"t","source":{"video":"x.mp4"},
                 "target":{"aspect":"9:16","resolution":"1080x1920","fps":30,"container":"mp4"},
                 "candidates":[],
                 "episodes":[{"id":"EP1","parts":[
                   {"id":"P1","in":{"t":0,"manual":true},"out":{"t":"00:01:00.000","manual":true}}]}] }"#,
        );
        let r = run(&p, 30.0); // out 60s > source 30s
        assert!(!r.passed());
    }
}
