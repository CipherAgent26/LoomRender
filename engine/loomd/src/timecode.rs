//! Timecode parsing for the EDL.
//!
//! A timecode in a `.cutplan` is one of:
//!   - `"HH:MM:SS.mmm"`  (e.g. "00:12:04.500")
//!   - a float of seconds (e.g. 724.5)
//!   - the sentinel `"end"`
//!
//! Internally we resolve everything to `Time`, then to absolute seconds.

use serde::Deserialize;

/// A point in time as written in the EDL, before resolution against a duration.
#[derive(Debug, Clone, PartialEq)]
pub enum Time {
    /// An absolute offset in seconds from the start of the source.
    Seconds(f64),
    /// The sentinel "end" — resolved to the segment/source end at use time.
    End,
}

impl Time {
    /// Resolve to absolute seconds. `end_secs` is the value `End` maps to.
    pub fn resolve(&self, end_secs: f64) -> f64 {
        match self {
            Time::Seconds(s) => *s,
            Time::End => end_secs,
        }
    }
}

/// Parse "HH:MM:SS.mmm" into seconds. Returns None if the shape is wrong.
fn parse_hms(s: &str) -> Option<f64> {
    let (h, m, rest) = {
        let mut parts = s.splitn(3, ':');
        let h = parts.next()?;
        let m = parts.next()?;
        let rest = parts.next()?;
        (h, m, rest)
    };
    let h: f64 = h.parse().ok()?;
    let m: f64 = m.parse().ok()?;
    let sec: f64 = rest.parse().ok()?; // handles "SS" and "SS.mmm"
    if !(0.0..60.0).contains(&m) || !(0.0..60.0).contains(&sec) {
        return None;
    }
    Some(h * 3600.0 + m * 60.0 + sec)
}

// Accept either a JSON string ("00:01:02.500" | "end") or a JSON number.
impl<'de> Deserialize<'de> for Time {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Str(String),
            Num(f64),
        }
        match Raw::deserialize(deserializer)? {
            Raw::Num(n) => {
                if n < 0.0 {
                    return Err(serde::de::Error::custom("timecode seconds must be >= 0"));
                }
                Ok(Time::Seconds(n))
            }
            Raw::Str(s) => {
                if s == "end" {
                    Ok(Time::End)
                } else if let Some(secs) = parse_hms(&s) {
                    Ok(Time::Seconds(secs))
                } else {
                    Err(serde::de::Error::custom(format!(
                        "invalid timecode {s:?}: expected HH:MM:SS.mmm, seconds, or \"end\""
                    )))
                }
            }
        }
    }
}

/// Format absolute seconds back into HH:MM:SS.mmm (for logs / ffmpeg args).
pub fn fmt_hms(secs: f64) -> String {
    let total_ms = (secs * 1000.0).round() as i64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60) % 60;
    let h = total_s / 3600;
    format!("{h:02}:{m:02}:{s:02}.{ms:03}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hms() {
        assert_eq!(parse_hms("00:12:04.500"), Some(724.5));
        assert_eq!(parse_hms("01:00:00"), Some(3600.0));
        assert_eq!(parse_hms("00:61:00"), None); // minutes out of range
        assert_eq!(parse_hms("12:04"), None); // missing a field
    }

    #[test]
    fn roundtrip_fmt() {
        assert_eq!(fmt_hms(724.5), "00:12:04.500");
        assert_eq!(fmt_hms(3600.0), "01:00:00.000");
    }

    #[test]
    fn deserializes_variants() {
        assert_eq!(
            serde_json::from_str::<Time>("724.5").unwrap(),
            Time::Seconds(724.5)
        );
        assert_eq!(
            serde_json::from_str::<Time>("\"00:12:04.500\"").unwrap(),
            Time::Seconds(724.5)
        );
        assert_eq!(serde_json::from_str::<Time>("\"end\"").unwrap(), Time::End);
        assert!(serde_json::from_str::<Time>("\"nope\"").is_err());
    }
}
