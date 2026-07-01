//! EDL (`.cutplan`) data model — the contract written by the planner agent and
//! executed by `loomd`. Mirrors `schema/cutplan.schema.json`.
//!
//! These are deserialize-focused structs. Only fields the engine acts on are
//! modelled strongly; the rest (overlay/ad styling) are kept simple for the
//! skeleton and will be enriched as the render stages land.

use serde::Deserialize;
use std::collections::HashMap;

use crate::timecode::Time;

#[derive(Debug, Deserialize)]
pub struct CutPlan {
    pub version: String,
    pub id: String,
    pub source: Source,
    pub target: Target,
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    #[serde(default)]
    pub defaults: Defaults,
    pub episodes: Vec<Episode>,
    #[serde(default)]
    pub meta: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct Source {
    pub video: String,
    #[serde(default)]
    pub srt: Option<String>,
    #[serde(default)]
    pub asr: Option<Asr>,
}

#[derive(Debug, Deserialize)]
pub struct Asr {
    pub enabled: bool,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Target {
    pub aspect: String,
    pub resolution: String,
    pub fps: f64,
    pub container: String,
    #[serde(default)]
    pub vcodec: Option<String>,
    #[serde(default)]
    pub acodec: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub t: Time,
    #[serde(default)]
    pub signals: Vec<String>,
    #[serde(default)]
    pub score: f64,
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Defaults {
    #[serde(default)]
    pub overlays: Vec<Overlay>,
    #[serde(default)]
    pub ad_policy: Option<AdPolicy>,
    #[serde(default)]
    pub reframe: Option<Reframe>,
    #[serde(default)]
    pub speed: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub struct Episode {
    pub id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub ad_policy: Option<AdPolicy>,
    pub parts: Vec<Part>,
}

#[derive(Debug, Deserialize)]
pub struct Part {
    pub id: String,
    #[serde(rename = "in")]
    pub in_: TimeRef,
    pub out: TimeRef,
    #[serde(default)]
    pub speed: Option<f64>,
    #[serde(default)]
    pub reframe: Option<Reframe>,
    #[serde(default)]
    pub overlays: Vec<Overlay>,
    #[serde(default)]
    pub ads: Vec<Ad>,
}

/// A point in the timeline: snap to a candidate id, or an explicit timecode.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub enum TimeRef {
    Snap {
        snap_to: String,
    },
    At {
        t: Time,
        #[serde(default)]
        manual: bool,
    },
}

#[derive(Debug, Deserialize)]
pub struct Reframe {
    pub mode: String, // center-crop | blur-pad | subject-track
    #[serde(default)]
    pub focus: Option<Focus>,
}

#[derive(Debug, Deserialize)]
pub struct Focus {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Deserialize)]
pub struct Overlay {
    #[serde(rename = "type")]
    pub kind: String,
    pub asset: String,
    #[serde(default)]
    pub from: Option<Time>,
    #[serde(default)]
    pub to: Option<Time>,
    #[serde(default)]
    pub opacity: Option<f64>,
    // position kept loose for the skeleton
    #[serde(default)]
    pub position: Option<serde_json::Value>,
}

#[derive(Debug, Deserialize)]
pub struct Ad {
    pub asset: String,
    pub at: serde_json::Value, // "start"|"end"|timecode|timeRef — resolved later
}

#[derive(Debug, Deserialize)]
pub struct AdPolicy {
    pub mode: String, // end | interval | manual
    #[serde(default)]
    pub asset_pool: Vec<String>,
    #[serde(default)]
    pub every_minutes: Option<f64>,
    #[serde(default)]
    pub snap: Option<bool>,
    #[serde(default)]
    pub rotate: Option<bool>,
}

// ---- helpers on the parsed model ----

impl CutPlan {
    /// Parse a `.cutplan` from JSON text.
    pub fn from_json(text: &str) -> anyhow::Result<Self> {
        Ok(serde_json::from_str(text)?)
    }

    /// Index candidates by id for `snap_to` resolution.
    pub fn candidate_map(&self) -> HashMap<&str, &Candidate> {
        self.candidates.iter().map(|c| (c.id.as_str(), c)).collect()
    }
}

impl TimeRef {
    /// Resolve to absolute seconds. `candidates` maps id -> Candidate;
    /// `end_secs` is what a `"end"` timecode resolves to.
    pub fn resolve(
        &self,
        candidates: &HashMap<&str, &Candidate>,
        end_secs: f64,
    ) -> anyhow::Result<f64> {
        match self {
            TimeRef::At { t, .. } => Ok(t.resolve(end_secs)),
            TimeRef::Snap { snap_to } => {
                let c = candidates.get(snap_to.as_str()).ok_or_else(|| {
                    anyhow::anyhow!("snap_to references unknown candidate id {snap_to:?}")
                })?;
                Ok(c.t.resolve(end_secs))
            }
        }
    }
}
