# loomd

`loomd` is the deterministic render engine inside LoomRender. It executes media
operations from explicit CLI arguments and `.cutplan` EDL files.

It supports validation, probing, candidate extraction, cut/speed/reframe renders,
logo overlay, concat, and final assemble with body overlays and inserts.

## Build & test

```bash
cargo build
cargo test
```

Requires `ffmpeg` + `ffprobe` on PATH (tested with ffmpeg 8.0).

## CLI

```bash
# Parse a plan and run the structural gates (no media needed).
loomd validate examples/sample.cutplan --assume-duration 3002

# Read a source's duration.
loomd probe examples/raw/test.mp4

# Resolve every part (snap_to candidates, "end") and cut with ffmpeg.
loomd render examples/test.cutplan --out examples/out          # real cut
loomd render examples/sample.cutplan --dry-run --assume-duration 3002   # print ffmpeg cmds only

# Overlay a logo onto a rendered body.
loomd overlay body.mp4 logo.png out.mp4 --banner-width 0.20 --banner-pos bot-right

# Assemble a final file from body + optional logo/inserts/endcard.
loomd assemble --body body.mp4 --logo logo.png --output final.mp4
```

### Smoke test (self-contained, no real footage)

```bash
# generate a 12s test clip
mkdir -p examples/raw
ffmpeg -y -f lavfi -i testsrc=duration=12:size=320x240:rate=30 \
       -f lavfi -i sine=frequency=440:duration=12 \
       -c:v libx264 -preset ultrafast -c:a aac -shortest examples/raw/test.mp4

loomd render examples/test.cutplan --out examples/out
# → EP1-P1.mp4 (5.000s, 0→snap "mid"),  EP2-P1.mp4 (7.000s, "mid"→"end")
```

## Module map

| File           | Responsibility                                             |
|----------------|------------------------------------------------------------|
| `timecode.rs`  | parse `"HH:MM:SS.mmm"` / seconds / `"end"` → `Time`        |
| `edl.rs`       | `.cutplan` data model (mirrors `schema/cutplan.schema.json`); `TimeRef::resolve` (snap_to + end) |
| `probe.rs`     | `ffprobe` source duration                                  |
| `gate.rs`      | structural gates: timecode_validity, boundary_snap, coverage |
| `cut.rs`       | resolve parts → ffmpeg cut args + execution                |
| `assemble.rs`  | split body around inserts, apply body overlays, normalize clips, concat final |
| `main.rs`      | clap CLI: `validate` / `probe` / `render` / `overlay` / `concat` / `assemble` |

## What it proves

`parse .cutplan → gate → resolve (snap_to + "end") → deterministic ffmpeg cut`.
The agent never touches a frame; it only emits the EDL. Everything checkable is
checked before any render spends compute, and a gate FAIL is fixed upstream in the
EDL — never by weakening the gate.

## Public Repo Boundary

This engine is safe to publish as source. It has no Facebook, token-store,
server database, or LoomCut workspace dependencies. Runtime media, outputs, and
local credentials belong outside git.
