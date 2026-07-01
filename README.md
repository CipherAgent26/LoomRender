# LoomRender [Beta]

Public logo-rendering tools for the Loom family.

LoomRender has two layers:

- **Windows watcher GUI**: drop videos into a RAW folder and get logo-rendered videos in a Final folder.
- **Rust engine (`engine/loomd`)**: deterministic CLI used by LoomCut-style pipelines for cut, speed, reframe, overlay, concat, and assemble work.

## Windows Watcher

Logo overlay watcher — วางคลิปลงโฟลเดอร์ ได้วิดีโอพร้อมโลโก้ออกมาอัตโนมัติ

### Features

- เลือกโฟลเดอร์ RAW (input) / Final (output) / ไฟล์โลโก้ ด้วยปุ่ม Browse
- เลือกตำแหน่งโลโก้ได้ 6 จุด (บนซ้าย/กลาง/ขวา, ล่างซ้าย/กลาง/ขวา)
- ตั้งเวลาเริ่มแสดงโลโก้, ความถี่, ความนาน
- Watcher mode — เปิดค้างไว้ มีคลิปใหม่โผล่ก็ render ให้อัตโนมัติ
- Atomic write — ไฟล์ output เสร็จสมบูรณ์เสมอ ไม่มีไฟล์ค้างกลางคัน
- จำค่าที่ตั้งล่าสุดไว้ เปิดครั้งหน้าไม่ต้องตั้งใหม่

### Download

ดาวน์โหลด **LoomRender.exe** จาก [Releases](../../releases/latest) — ดับเบิลคลิกเปิดได้เลย

### Requirements

- **FFmpeg** ใน PATH — ติดตั้ง: `winget install ffmpeg`

### Usage

1. เปิด LoomRender
2. Browse เลือกโฟลเดอร์ RAW, Final, และไฟล์โลโก้
3. ตั้งค่าตำแหน่ง/เวลาโลโก้ตามต้องการ
4. กด **Start**
5. วางคลิปลงโฟลเดอร์ RAW แล้วรับผลลัพธ์ในโฟลเดอร์ Final

## Rust Engine

`engine/loomd` is the standalone render engine extracted from LoomCut.

```bash
cd engine/loomd
cargo test
cargo build
```

Common commands:

```bash
# Validate a cutplan without rendering media.
cargo run -- validate examples/sample.cutplan --assume-duration 3002

# Probe a video duration.
cargo run -- probe /path/to/video.mp4

# Render cutplan parts.
cargo run -- render examples/test.cutplan --out examples/out --encoder cpu

# Add a logo overlay to a rendered body.
cargo run -- overlay body.mp4 logo.png out.mp4 --banner-width 0.20 --banner-pos bot-right --encoder cpu

# Assemble a final file with optional logo, inserts, bumper, outro, and endcard.
cargo run -- assemble --body body.mp4 --logo logo.png --output final.mp4 --encoder cpu
```

The engine shells out to `ffmpeg` and `ffprobe`; keep both on `PATH`.

## Repository Safety

This is a public repo. Do not commit local config, credentials, raw media, rendered outputs, logs, or release binaries. The `.gitignore` is intentionally strict for those paths and file types.
