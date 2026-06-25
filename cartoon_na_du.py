import subprocess
import sys
import os
import time
from datetime import datetime
from pathlib import Path

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

# ============================================================
#  การตั้งค่า — แก้ไขได้ตามต้องการ
# ============================================================
INPUT_DIR     = r"D:\Boom\การ์ตูนน่าดู"
OUTPUT_DIR    = r"D:\Boom\การ์ตูนน่าดู_Final"
LOGO_FILE     = r"D:\logo\logo_gox1.png"

LOGO_START    = 180
LOGO_INTERVAL = 300
LOGO_DURATION = 10
LOGO_WIDTH    = 150
MARGIN        = 10

POLL_SECONDS   = 30   # ตรวจโฟลเดอร์ทุกกี่วินาที
STABLE_SECONDS = 10   # รอให้ไฟล์หยุดโต ก่อน render

LOG_FILE = Path(OUTPUT_DIR) / "log.md"
# ============================================================


def now_str() -> str:
    return datetime.now().strftime("%Y-%m-%d %H:%M:%S")


def fmt_duration(secs: float) -> str:
    h, rem = divmod(int(secs), 3600)
    m, s = divmod(rem, 60)
    return f"{h:02d}:{m:02d}:{s:02d}"


def parse_time_to_seconds(time_str: str) -> float:
    try:
        h, m, s = time_str.split(":")
        return int(h) * 3600 + int(m) * 60 + float(s)
    except Exception:
        return 0.0


def check_tool(name: str) -> bool:
    try:
        subprocess.run([name, "-version"], capture_output=True, check=False)
        return True
    except FileNotFoundError:
        return False


def get_duration(path: Path) -> float | None:
    result = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration",
         "-of", "default=noprint_wrappers=1:nokey=1", str(path)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
    )
    try:
        return float(result.stdout.strip())
    except Exception:
        return None


def is_stable(path: Path) -> bool:
    """รอให้ขนาดไฟล์หยุดเปลี่ยน — กันไฟล์ที่ยัง copy/download อยู่"""
    try:
        s1 = path.stat().st_size
        time.sleep(STABLE_SECONDS)
        s2 = path.stat().st_size
        return s1 == s2 and s2 > 0
    except Exception:
        return False


def write_log(name: str, duration: float | None, elapsed: float,
              size_mb: float, success: bool, error: str = ""):
    Path(OUTPUT_DIR).mkdir(parents=True, exist_ok=True)
    m, s = divmod(int(elapsed), 60)
    lines = [
        f"## {now_str()} — cartoon_na_du\n",
        f"| ชื่อไฟล์ | ความยาว | ใช้เวลา | ขนาดผลลัพธ์ | สถานะ |",
        f"|---------|---------|---------|------------|-------|",
        f"| {name[:60]} | {fmt_duration(duration) if duration else '-'} "
        f"| {m}m {s}s | {size_mb:.0f} MB | {'✓ สำเร็จ' if success else '✗ ล้มเหลว'} |",
    ]
    if error:
        lines.append(f"\n**Error:** {error[:200]}")
    lines.append("\n---\n")
    block = "\n".join(lines)
    existing = LOG_FILE.read_text(encoding="utf-8") if LOG_FILE.exists() else ""
    LOG_FILE.write_text(block + existing, encoding="utf-8")


def process_video(video_path: Path, out_path: Path, duration: float | None) -> tuple[bool, str]:
    enable_expr = (
        f"gte(t\\,{LOGO_START})"
        f"*lt(mod(t-{LOGO_START}\\,{LOGO_INTERVAL})\\,{LOGO_DURATION})"
    )
    filter_complex = (
        f"[1:v]scale={LOGO_WIDTH}:-1[logo];"
        f"[0:v][logo]overlay=W-w-{MARGIN}:H-h-{MARGIN}:enable={enable_expr}"
    )
    cmd = [
        "ffmpeg", "-n",
        "-i", str(video_path),
        "-i", LOGO_FILE,
        "-filter_complex", filter_complex,
        "-c:a", "copy",
        "-progress", "pipe:1",
        "-loglevel", "error",
        str(out_path),
    ]

    proc = subprocess.Popen(
        cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        text=True, encoding="utf-8", errors="replace",
    )

    start = time.time()
    try:
        for raw_line in proc.stdout:
            line = raw_line.strip()
            if line.startswith("out_time="):
                ts = line.split("=", 1)[1]
                if ts and ts not in ("N/A", ""):
                    current = parse_time_to_seconds(ts)
                    elapsed = time.time() - start
                    if duration and duration > 0:
                        pct = min(100.0, current / duration * 100)
                        bar = "#" * int(pct / 5) + "-" * (20 - int(pct / 5))
                        print(
                            f"\r      [{bar}] {pct:5.1f}%  "
                            f"{fmt_duration(current)}/{fmt_duration(duration)}  {elapsed:.0f}s",
                            end="", flush=True,
                        )
    except KeyboardInterrupt:
        proc.terminate()
        proc.wait()
        print("\n      ยกเลิกโดยผู้ใช้")
        return False, "ยกเลิกโดยผู้ใช้"

    proc.wait()
    if proc.returncode != 0:
        msg = proc.stderr.read()[:400].strip() or f"exit code {proc.returncode}"
        print(f"\n      FFmpeg: {msg}")
        return False, msg
    return True, ""


def scan_new() -> list[Path]:
    done = {f.name for f in Path(OUTPUT_DIR).glob("*.mp4")}
    return [f for f in sorted(Path(INPUT_DIR).glob("*.mp4")) if f.name not in done]


def handle(vid: Path):
    name = vid.name
    display = (name[:62] + "...") if len(name) > 65 else name
    out_path = Path(OUTPUT_DIR) / name

    print(f"\n[{now_str()}] ไฟล์ใหม่: {display}")
    print(f"      รอให้ไฟล์พร้อม ({STABLE_SECONDS}s)...", end="", flush=True)

    if not is_stable(vid):
        print(" ยังไม่พร้อม จะลองใหม่รอบหน้า")
        return

    duration = get_duration(vid)
    if duration:
        print(f"\r      ความยาว : {fmt_duration(duration)}                    ")

    t0 = time.time()
    success, err = process_video(vid, out_path, duration)
    elapsed = time.time() - t0
    m_el, s_el = divmod(int(elapsed), 60)
    size_mb = out_path.stat().st_size / 1_048_576 if success and out_path.exists() else 0

    if success:
        print(f"\r      เสร็จแล้ว ✓  {m_el}m {s_el}s  ({size_mb:.0f} MB)          ")
    else:
        print(f"\r      ล้มเหลว   ✗  {m_el}m {s_el}s                           ")

    write_log(name, duration, elapsed, size_mb, success, err)


def main():
    print("=" * 55)
    print("   cartoon_na_du — การ์ตูนน่าดู")
    print("=" * 55)

    if not check_tool("ffmpeg"):
        print("ERROR: ไม่พบ FFmpeg — winget install ffmpeg")
        sys.exit(1)
    if not os.path.isfile(LOGO_FILE):
        print(f"ERROR: ไม่พบ logo: {LOGO_FILE}")
        sys.exit(1)
    if not os.path.isdir(INPUT_DIR):
        print(f"ERROR: ไม่พบโฟลเดอร์: {INPUT_DIR}")
        sys.exit(1)

    Path(OUTPUT_DIR).mkdir(parents=True, exist_ok=True)

    print(f"  Input  : {INPUT_DIR}")
    print(f"  Output : {OUTPUT_DIR}")
    print(f"  Timing : เริ่ม {LOGO_START}s -> ทุก {LOGO_INTERVAL//60} นาที x {LOGO_DURATION}s")
    print(f"  Watcher: ทุก {POLL_SECONDS} วินาที")
    print("=" * 55)

    # --- รอบแรก: ประมวลผลไฟล์ที่มีอยู่แล้ว ---
    existing = scan_new()
    if existing:
        print(f"\nพบ {len(existing)} ไฟล์รอ render")
        for vid in existing:
            out_path = Path(OUTPUT_DIR) / vid.name
            if not out_path.exists():
                handle(vid)
    else:
        print("\nไม่มีไฟล์ใหม่ในตอนนี้")

    # --- Watcher loop: คอยเฝ้าต่อเนื่อง ---
    print(f"\n[Watcher] เฝ้าโฟลเดอร์อยู่... (ทุก {POLL_SECONDS}s)")
    while True:
        try:
            time.sleep(POLL_SECONDS)
            for vid in scan_new():
                out_path = Path(OUTPUT_DIR) / vid.name
                if not out_path.exists():
                    handle(vid)
        except KeyboardInterrupt:
            print("\n[Watcher] หยุดแล้ว")
            break


if __name__ == "__main__":
    main()
