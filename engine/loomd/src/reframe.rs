//! M2 — reframe. One layer: geometry only (16:9 or any → 9:16 vertical).
//!
//! Three modes, picked by the planner in the EDL:
//!   - **center-crop** : crop a 9:16 column from the source, shifted by `focus_x` (0=left,
//!                       0.5=center, 1=right), then scale to target. Sharpest; loses the sides.
//!   - **blur-pad**    : contain the whole frame over a blurred, zoomed copy of itself. Keeps
//!                       all content; cinematic letterbox feel.
//!   - **subject-track**: v1 falls back to blur-pad (real tracking is post-MVP).
//!
//! `graph()` returns a filtergraph fragment with explicit in/out pad labels so `cut.rs` can
//! compose it with the speed `setpts` (the `pre` argument) inside one `-filter_complex`.

#[derive(Debug, Clone)]
pub enum Mode {
    CenterCrop { focus_x: f64 },
    BlurPad,
    SubjectTrack, // v1: handled as BlurPad
}

impl Mode {
    /// Parse from the EDL `reframe.mode` string (+ optional focus x).
    pub fn parse(name: &str, focus_x: Option<f64>) -> Mode {
        match name {
            "center-crop" => Mode::CenterCrop {
                focus_x: focus_x.unwrap_or(0.5),
            },
            "subject-track" => Mode::SubjectTrack,
            _ => Mode::BlurPad, // "blur-pad" + any unknown
        }
    }
}

/// Build the reframe fragment of a filtergraph.
/// - `in_label`/`out_label` : filtergraph pad names (no brackets), e.g. "0:v" / "vout".
/// - `pre` : filters applied *before* reframe (e.g. `"setpts=PTS/1.5,"`); `""` if none.
/// - `w`,`h` : target dimensions (e.g. 1080×1920). `w/h` is the 9:16 crop ratio.
pub fn graph(mode: &Mode, in_label: &str, out_label: &str, pre: &str, w: u32, h: u32) -> String {
    match mode {
        Mode::CenterCrop { focus_x } => format!(
            "[{in_label}]{pre}crop=ih*{w}/{h}:ih:(iw-ih*{w}/{h})*{focus_x}:0,scale={w}:{h}[{out_label}]"
        ),
        Mode::BlurPad | Mode::SubjectTrack => format!(
            "[{in_label}]{pre}split=2[bg][fg];\
             [bg]scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},boxblur=24[bgb];\
             [fg]scale={w}:{h}:force_original_aspect_ratio=decrease[fgf];\
             [bgb][fgf]overlay=(W-w)/2:(H-h)/2[{out_label}]"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_modes() {
        assert!(matches!(
            Mode::parse("center-crop", None),
            Mode::CenterCrop { .. }
        ));
        assert!(matches!(Mode::parse("blur-pad", None), Mode::BlurPad));
        assert!(matches!(
            Mode::parse("subject-track", None),
            Mode::SubjectTrack
        ));
        assert!(matches!(Mode::parse("???", None), Mode::BlurPad)); // unknown → blur-pad
    }

    #[test]
    fn center_crop_focus_and_target() {
        let g = graph(
            &Mode::CenterCrop { focus_x: 0.5 },
            "0:v",
            "vout",
            "",
            1080,
            1920,
        );
        assert!(g.contains("crop=ih*1080/1920:ih"));
        assert!(g.contains("scale=1080:1920"));
        assert!(g.ends_with("[vout]"));
    }

    #[test]
    fn speed_pre_is_injected_before_reframe() {
        let g = graph(
            &Mode::CenterCrop { focus_x: 0.5 },
            "0:v",
            "vout",
            "setpts=PTS/1.5,",
            1080,
            1920,
        );
        // setpts comes first, before the crop
        let sp = g.find("setpts").unwrap();
        let cr = g.find("crop").unwrap();
        assert!(sp < cr);
    }

    #[test]
    fn blur_pad_builds_split_overlay() {
        let g = graph(&Mode::BlurPad, "0:v", "vout", "", 1080, 1920);
        assert!(g.contains("split=2[bg][fg]"));
        assert!(g.contains("boxblur"));
        assert!(g.contains("overlay=(W-w)/2:(H-h)/2[vout]"));
    }

    #[test]
    fn subject_track_falls_back_to_blur_pad() {
        let g = graph(&Mode::SubjectTrack, "0:v", "vout", "", 1080, 1920);
        assert!(g.contains("split=2")); // same graph as blur-pad
    }
}
