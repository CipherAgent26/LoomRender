//! M2 — speed (time-stretch). One layer: time only, no geometry.
//!
//! A part's `speed` factor (s>1 = faster, s<1 = slower) maps to:
//!   - video: `setpts=PTS/s`
//!   - audio: `atempo=s` (chained, because a single atempo only spans 0.5–2.0)
//! These are composed by `cut.rs` into the render pass — never run standalone.

/// Video presentation-timestamp expression for a speed factor.
pub fn video_setpts(speed: f64) -> String {
    format!("setpts=PTS/{speed}")
}

/// Audio tempo chain. `atempo` is bounded to [0.5, 2.0], so factors outside the
/// range are reached by chaining (e.g. 3.0 → atempo=2.0,atempo=1.5).
pub fn audio_atempo(speed: f64) -> String {
    let mut s = speed;
    let mut parts = Vec::new();
    while s > 2.0 {
        parts.push("atempo=2.0".to_string());
        s /= 2.0;
    }
    while s < 0.5 {
        parts.push("atempo=0.5".to_string());
        s *= 2.0;
    }
    parts.push(format!("atempo={s}"));
    parts.join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setpts_for_speed() {
        assert_eq!(video_setpts(1.5), "setpts=PTS/1.5");
    }

    #[test]
    fn atempo_in_range_is_single() {
        assert_eq!(audio_atempo(1.5), "atempo=1.5");
        assert_eq!(audio_atempo(0.75), "atempo=0.75");
    }

    #[test]
    fn atempo_chains_outside_range() {
        // 3.0 needs two stages: 2.0 then 1.5
        assert_eq!(audio_atempo(3.0), "atempo=2.0,atempo=1.5");
        // 0.25 needs two stages: 0.5 then 0.5
        assert_eq!(audio_atempo(0.25), "atempo=0.5,atempo=0.5");
    }
}
