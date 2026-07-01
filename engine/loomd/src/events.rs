use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Ingest,
    Candidates,
    Plan,
    Validate,
    Render,
    Overlay,
    Concat,
}

impl Stage {
    pub fn all_ordered() -> &'static [Stage] {
        &[
            Stage::Ingest,
            Stage::Candidates,
            Stage::Plan,
            Stage::Validate,
            Stage::Render,
            Stage::Overlay,
            Stage::Concat,
        ]
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Stage::Ingest => "ingest",
            Stage::Candidates => "candidates",
            Stage::Plan => "plan",
            Stage::Validate => "validate",
            Stage::Render => "render",
            Stage::Overlay => "overlay",
            Stage::Concat => "concat",
        }
    }
}

impl std::fmt::Display for Stage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpSummary {
    pub id: String,
    pub file: String,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventKind {
    RunStarted {
        url: String,
        params: serde_json::Value,
    },
    StageStarted {
        stage: Stage,
    },
    StageDone {
        stage: Stage,
        artifact: Option<String>,
        duration_s: f64,
    },
    RunDone {
        eps: Vec<EpSummary>,
    },
    Error {
        class: String,
        message: String,
        stage: Option<Stage>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: String,
    #[serde(flatten)]
    pub kind: EventKind,
    pub run_id: String,
    pub command_id: String,
}

fn now_iso() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
}

pub struct EventWriter {
    path: String,
    run_id: String,
    command_id: String,
    seq: u64,
}

impl EventWriter {
    pub fn new(dir: &str, run_id: &str, command_id: &str) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("cannot create events dir {dir}"))?;
        let path = Path::new(dir)
            .join("events.jsonl")
            .to_string_lossy()
            .into_owned();
        let seq = if Path::new(&path).exists() {
            let text = fs::read_to_string(&path)?;
            text.lines()
                .filter_map(|l| serde_json::from_str::<Event>(l).ok())
                .map(|e| e.seq)
                .max()
                .unwrap_or(0)
        } else {
            0
        };
        Ok(Self {
            path,
            run_id: run_id.into(),
            command_id: command_id.into(),
            seq,
        })
    }

    pub fn emit(&mut self, kind: EventKind) -> Result<Event> {
        self.seq += 1;
        let event = Event {
            seq: self.seq,
            ts: now_iso(),
            kind,
            run_id: self.run_id.clone(),
            command_id: self.command_id.clone(),
        };
        let line = serde_json::to_string(&event)?;
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        writeln!(f, "{line}")?;
        f.sync_all()?;
        Ok(event)
    }

    pub fn events_path(&self) -> &str {
        &self.path
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StageStatus {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub done_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunJson {
    pub run_id: String,
    pub status: String,
    pub current_stage: Option<String>,
    pub stages: BTreeMap<String, StageStatus>,
    pub episodes: Vec<EpSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
}

pub fn project_run_json(events: &[Event]) -> RunJson {
    let run_id = events.first().map(|e| e.run_id.clone()).unwrap_or_default();
    let mut stages: BTreeMap<String, StageStatus> = BTreeMap::new();
    for s in Stage::all_ordered() {
        stages.insert(
            s.as_str().into(),
            StageStatus {
                status: "pending".into(),
                started_at: None,
                done_at: None,
                duration_s: None,
                artifact: None,
            },
        );
    }

    let mut status = "pending".to_string();
    let mut current_stage: Option<String> = None;
    let mut episodes = Vec::new();
    let mut error = None;
    let mut started_at = None;

    for e in events {
        match &e.kind {
            EventKind::RunStarted { .. } => {
                status = "running".into();
                started_at = Some(e.ts.clone());
            }
            EventKind::StageStarted { stage } => {
                current_stage = Some(stage.as_str().into());
                if let Some(ss) = stages.get_mut(stage.as_str()) {
                    ss.status = "running".into();
                    ss.started_at = Some(e.ts.clone());
                }
            }
            EventKind::StageDone {
                stage,
                artifact,
                duration_s,
            } => {
                if let Some(ss) = stages.get_mut(stage.as_str()) {
                    ss.status = "done".into();
                    ss.done_at = Some(e.ts.clone());
                    ss.duration_s = Some(*duration_s);
                    ss.artifact = artifact.clone();
                }
                if current_stage.as_deref() == Some(stage.as_str()) {
                    current_stage = None;
                }
            }
            EventKind::RunDone { eps } => {
                status = "done".into();
                current_stage = None;
                episodes = eps.clone();
            }
            EventKind::Error { message, .. } => {
                status = "error".into();
                error = Some(message.clone());
            }
        }
    }

    RunJson {
        run_id,
        status,
        current_stage,
        stages,
        episodes,
        error,
        started_at,
    }
}

pub fn load_events(path: &str) -> Result<Vec<Event>> {
    if !Path::new(path).exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path)?;
    let mut events = Vec::new();
    for line in text.lines() {
        if !line.trim().is_empty() {
            events.push(serde_json::from_str(line)?);
        }
    }
    Ok(events)
}

pub fn write_run_json(dir: &str, run: &RunJson) -> Result<()> {
    let path = Path::new(dir).join("run.json");
    let json = serde_json::to_string_pretty(run)?;
    fs::write(&path, json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projection_is_idempotent() {
        let events = vec![
            Event {
                seq: 1,
                ts: "2026-06-05T10:00:00+07:00".into(),
                kind: EventKind::RunStarted {
                    url: "https://example.com".into(),
                    params: serde_json::json!({}),
                },
                run_id: "test-001".into(),
                command_id: "cmd-1".into(),
            },
            Event {
                seq: 2,
                ts: "2026-06-05T10:00:01+07:00".into(),
                kind: EventKind::StageStarted {
                    stage: Stage::Ingest,
                },
                run_id: "test-001".into(),
                command_id: "cmd-1".into(),
            },
            Event {
                seq: 3,
                ts: "2026-06-05T10:07:00+07:00".into(),
                kind: EventKind::StageDone {
                    stage: Stage::Ingest,
                    artifact: Some("source.mp4".into()),
                    duration_s: 420.0,
                },
                run_id: "test-001".into(),
                command_id: "cmd-1".into(),
            },
        ];

        let r1 = project_run_json(&events);
        let r2 = project_run_json(&events);
        assert_eq!(r1.status, "running");
        assert_eq!(r1.current_stage, None);
        assert_eq!(r1.stages["ingest"].status, "done");
        assert_eq!(r1.stages["ingest"].duration_s, Some(420.0));
        assert_eq!(r1.stages["candidates"].status, "pending");
        assert_eq!(
            serde_json::to_string(&r1).unwrap(),
            serde_json::to_string(&r2).unwrap()
        );
    }

    #[test]
    fn ts_is_populated() {
        let ts = super::now_iso();
        assert!(!ts.is_empty(), "timestamp must not be empty");
        assert!(ts.contains("T"), "timestamp must be ISO-8601: {ts}");
        assert!(ts.len() > 10, "timestamp too short: {ts}");
    }

    #[test]
    fn json_shape_matches_sse_client() {
        let stage_done = EventKind::StageDone {
            stage: Stage::Ingest,
            artifact: Some("source.mp4".into()),
            duration_s: 420.0,
        };
        let json = serde_json::to_string(&stage_done).unwrap();
        assert!(
            json.contains("\"kind\":\"stage_done\""),
            "JS expects kind=stage_done: {json}"
        );
        assert!(
            json.contains("\"stage\":\"ingest\""),
            "stage must be snake_case: {json}"
        );

        let run_done = EventKind::RunDone { eps: vec![] };
        let json = serde_json::to_string(&run_done).unwrap();
        assert!(
            json.contains("\"kind\":\"run_done\""),
            "JS expects kind=run_done: {json}"
        );

        let run_started = EventKind::RunStarted {
            url: "u".into(),
            params: serde_json::json!({}),
        };
        let json = serde_json::to_string(&run_started).unwrap();
        assert!(
            json.contains("\"kind\":\"run_started\""),
            "JS expects kind=run_started: {json}"
        );

        let error = EventKind::Error {
            class: "transport".into(),
            message: "fail".into(),
            stage: Some(Stage::Render),
        };
        let json = serde_json::to_string(&error).unwrap();
        assert!(
            json.contains("\"kind\":\"error\""),
            "JS expects kind=error: {json}"
        );
        assert!(
            json.contains("\"stage\":\"render\""),
            "stage in error must be snake_case: {json}"
        );
    }

    #[test]
    fn projection_resume_skips_done() {
        let events = vec![
            Event {
                seq: 1,
                ts: "t1".into(),
                kind: EventKind::RunStarted {
                    url: "u".into(),
                    params: serde_json::json!({}),
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 2,
                ts: "t2".into(),
                kind: EventKind::StageStarted {
                    stage: Stage::Ingest,
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 3,
                ts: "t3".into(),
                kind: EventKind::StageDone {
                    stage: Stage::Ingest,
                    artifact: Some("source.mp4".into()),
                    duration_s: 420.0,
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 4,
                ts: "t4".into(),
                kind: EventKind::StageStarted {
                    stage: Stage::Candidates,
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 5,
                ts: "t5".into(),
                kind: EventKind::StageDone {
                    stage: Stage::Candidates,
                    artifact: Some("candidates.json".into()),
                    duration_s: 120.0,
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
        ];
        let r = project_run_json(&events);
        assert_eq!(r.stages["ingest"].status, "done");
        assert_eq!(r.stages["candidates"].status, "done");
        assert_eq!(r.stages["plan"].status, "pending");
        assert_eq!(r.status, "running");
    }

    #[test]
    fn error_event_sets_status() {
        let events = vec![
            Event {
                seq: 1,
                ts: "t".into(),
                kind: EventKind::RunStarted {
                    url: "u".into(),
                    params: serde_json::json!({}),
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 2,
                ts: "t".into(),
                kind: EventKind::StageStarted {
                    stage: Stage::Render,
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 3,
                ts: "t".into(),
                kind: EventKind::Error {
                    class: "bad_artifact".into(),
                    message: "EP1.mp4 not ffprobe-parseable".into(),
                    stage: Some(Stage::Render),
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
        ];
        let r = project_run_json(&events);
        assert_eq!(r.status, "error");
        assert_eq!(r.error, Some("EP1.mp4 not ffprobe-parseable".to_string()));
        assert_eq!(r.stages["render"].status, "running");
    }

    #[test]
    fn command_id_deterministic() {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};
        let compute = |url: &str, params: &str| {
            let mut h = DefaultHasher::new();
            url.hash(&mut h);
            params.hash(&mut h);
            format!("cmd-{:016x}", h.finish())
        };
        let id1 = compute("https://example.com", "{\"speed\":1.2}");
        let id2 = compute("https://example.com", "{\"speed\":1.2}");
        let id3 = compute("https://other.com", "{\"speed\":1.0}");
        assert_eq!(id1, id2, "same intent must produce same command_id");
        assert_ne!(
            id1, id3,
            "different intent must produce different command_id"
        );
    }

    #[test]
    fn run_done_sets_episodes() {
        let events = vec![
            Event {
                seq: 1,
                ts: "t".into(),
                kind: EventKind::RunStarted {
                    url: "u".into(),
                    params: serde_json::json!({}),
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
            Event {
                seq: 2,
                ts: "t".into(),
                kind: EventKind::RunDone {
                    eps: vec![EpSummary {
                        id: "EP1".into(),
                        file: "EP1.mp4".into(),
                        duration_s: 829.0,
                    }],
                },
                run_id: "r".into(),
                command_id: "c".into(),
            },
        ];
        let r = project_run_json(&events);
        assert_eq!(r.status, "done");
        assert_eq!(r.episodes.len(), 1);
        assert_eq!(r.episodes[0].id, "EP1");
    }
}
