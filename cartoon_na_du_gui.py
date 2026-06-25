"""
cartoon_na_du_gui — Logo Overlay Watcher (GUI version)
=======================================================
เวอร์ชันหน้าต่าง (Tkinter) ของ cartoon_na_du.py
- เลือกโฟลเดอร์ RAW (input) / Final (output) / ไฟล์โลโก้ ด้วยปุ่ม Browse
- กดเริ่ม/หยุด ได้, มี progress bar + log ในหน้าต่าง
- จำค่าที่ตั้งล่าสุดไว้ใน cartoon_na_du_config.json

ต้องมี FFmpeg/ffprobe ใน PATH (winget install ffmpeg)
Tkinter มากับ Python อยู่แล้ว — ไม่ต้องลงเพิ่ม
"""

import json
import os
import queue
import subprocess
import sys
import threading
import time
from datetime import datetime
from pathlib import Path

import tkinter as tk
from tkinter import filedialog, messagebox, ttk

if hasattr(sys.stdout, "reconfigure"):
    sys.stdout.reconfigure(encoding="utf-8", errors="replace")

APP_TITLE = "LoomRender [Beta]"

# ค่าเริ่มต้น (จะถูกแทนที่ด้วยค่าที่บันทึกไว้ ถ้ามี)
DEFAULTS = {
    "input_dir": "",
    "output_dir": "",
    "logo_file": "",
    "logo_position": "ล่างขวา",
    "logo_start": 180,
    "logo_interval": 300,
    "logo_duration": 10,
    "logo_width": 150,
    "margin": 10,
    "poll_seconds": 30,
    "stable_seconds": 10,
}

LOGO_POSITIONS = {
    "บนซ้าย":   "{margin}:{margin}",
    "บนกลาง":  "(W-w)/2:{margin}",
    "บนขวา":   "W-w-{margin}:{margin}",
    "ล่างซ้าย":  "{margin}:H-h-{margin}",
    "ล่างกลาง": "(W-w)/2:H-h-{margin}",
    "ล่างขวา":  "W-w-{margin}:H-h-{margin}",
}

# ปิด subprocess console window เด้งบน Windows
_CREATE_NO_WINDOW = 0x08000000 if os.name == "nt" else 0


def app_dir() -> Path:
    """โฟลเดอร์ของโปรแกรม — รองรับทั้งรันเป็น .py และ compile เป็น .exe"""
    if getattr(sys, "frozen", False):
        return Path(sys.executable).parent
    return Path(__file__).parent


CONFIG_PATH = app_dir() / "cartoon_na_du_config.json"


def load_config() -> dict:
    cfg = dict(DEFAULTS)
    try:
        if CONFIG_PATH.exists():
            cfg.update(json.loads(CONFIG_PATH.read_text(encoding="utf-8")))
    except Exception:
        pass
    return cfg


def save_config(cfg: dict):
    try:
        CONFIG_PATH.write_text(
            json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8"
        )
    except Exception:
        pass


# ============================================================
#  Render core — รับ config เป็น parameter, ส่ง log ผ่าน callback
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
        subprocess.run(
            [name, "-version"], capture_output=True, check=False,
            creationflags=_CREATE_NO_WINDOW,
        )
        return True
    except FileNotFoundError:
        return False


def get_duration(path: Path) -> float | None:
    result = subprocess.run(
        ["ffprobe", "-v", "error", "-show_entries", "format=duration",
         "-of", "default=noprint_wrappers=1:nokey=1", str(path)],
        capture_output=True, text=True, encoding="utf-8", errors="replace",
        creationflags=_CREATE_NO_WINDOW,
    )
    try:
        return float(result.stdout.strip())
    except Exception:
        return None


class StopRequested(Exception):
    pass


class Renderer:
    """หุ้ม logic การ render — ผูกกับ config 1 ชุด + worker"""

    def __init__(self, cfg: dict, worker: "Worker"):
        self.cfg = cfg
        self.worker = worker
        self.input_dir = Path(cfg["input_dir"])
        self.output_dir = Path(cfg["output_dir"])
        self.logo_file = cfg["logo_file"]
        self.log_file = self.output_dir / "log.md"

    # ---- helpers ----
    def log(self, msg: str):
        self.worker.emit("log", msg)

    def is_stable(self, path: Path) -> bool:
        """รอให้ขนาดไฟล์หยุดเปลี่ยน — กันไฟล์ที่ยัง copy/download อยู่"""
        try:
            s1 = path.stat().st_size
            self.worker.sleep(self.cfg["stable_seconds"])
            s2 = path.stat().st_size
            return s1 == s2 and s2 > 0
        except Exception:
            return False

    def write_log(self, name, duration, elapsed, size_mb, success, error=""):
        self.output_dir.mkdir(parents=True, exist_ok=True)
        m, s = divmod(int(elapsed), 60)
        lines = [
            f"## {now_str()} — cartoon_na_du\n",
            "| ชื่อไฟล์ | ความยาว | ใช้เวลา | ขนาดผลลัพธ์ | สถานะ |",
            "|---------|---------|---------|------------|-------|",
            f"| {name[:60]} | {fmt_duration(duration) if duration else '-'} "
            f"| {m}m {s}s | {size_mb:.0f} MB | {'✓ สำเร็จ' if success else '✗ ล้มเหลว'} |",
        ]
        if error:
            lines.append(f"\n**Error:** {error[:200]}")
        lines.append("\n---\n")
        block = "\n".join(lines)
        existing = self.log_file.read_text(encoding="utf-8") if self.log_file.exists() else ""
        self.log_file.write_text(block + existing, encoding="utf-8")

    def process_video(self, video_path: Path, out_path: Path,
                      duration: float | None) -> tuple[bool, str]:
        c = self.cfg
        enable_expr = (
            f"gte(t\\,{c['logo_start']})"
            f"*lt(mod(t-{c['logo_start']}\\,{c['logo_interval']})\\,{c['logo_duration']})"
        )
        pos_template = LOGO_POSITIONS.get(c.get("logo_position", "ล่างขวา"),
                                          LOGO_POSITIONS["ล่างขวา"])
        pos_expr = pos_template.format(margin=c['margin'])
        filter_complex = (
            f"[1:v]scale={c['logo_width']}:-1[logo];"
            f"[0:v][logo]overlay={pos_expr}:enable={enable_expr}"
        )
        # --- atomic write: render ลงไฟล์ชั่วคราวก่อน เสร็จแล้วค่อย rename ---
        # ไฟล์ output ที่ "มีอยู่" จึงแปลว่า "เสร็จสมบูรณ์ 100%" เสมอ
        # ถ้าค้างกลางคัน เหลือแค่ .part.mp4 (ถูกลบทิ้ง) → ไม่ถูกนับว่า done → ทำใหม่
        tmp_path = out_path.with_name(out_path.stem + ".part.mp4")
        cmd = [
            "ffmpeg", "-y",
            "-i", str(video_path),
            "-i", self.logo_file,
            "-filter_complex", filter_complex,
            "-c:a", "copy",
            "-progress", "pipe:1",
            "-loglevel", "error",
            str(tmp_path),
        ]

        proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, encoding="utf-8", errors="replace",
            creationflags=_CREATE_NO_WINDOW,
        )
        try:
            for raw_line in proc.stdout:
                if self.worker.stop_event.is_set():
                    proc.terminate()
                    proc.wait()
                    tmp_path.unlink(missing_ok=True)  # ทิ้งไฟล์ค้าง
                    return False, "ผู้ใช้สั่งหยุด"
                line = raw_line.strip()
                if line.startswith("out_time="):
                    ts = line.split("=", 1)[1]
                    if ts and ts not in ("N/A", ""):
                        current = parse_time_to_seconds(ts)
                        if duration and duration > 0:
                            pct = min(100.0, current / duration * 100)
                            self.worker.emit("progress", pct)
        finally:
            proc.wait()

        if proc.returncode != 0:
            msg = proc.stderr.read()[:400].strip() or f"exit code {proc.returncode}"
            tmp_path.unlink(missing_ok=True)  # ล้มเหลว → ทิ้งไฟล์ค้าง ไม่ปล่อยให้ดูเหมือนเสร็จ
            return False, msg

        # สำเร็จ → ย้ายเข้าที่จริงแบบ atomic
        try:
            os.replace(tmp_path, out_path)
        except OSError as e:
            tmp_path.unlink(missing_ok=True)
            return False, f"rename ล้มเหลว: {e}"
        self.worker.emit("progress", 100.0)
        return True, ""

    def scan_new(self) -> list[Path]:
        # นับเฉพาะ output ที่เสร็จจริง (ไม่รวมไฟล์ชั่วคราว .part.mp4)
        done = {
            f.name for f in self.output_dir.glob("*.mp4")
            if not f.name.endswith(".part.mp4")
        }
        return [f for f in sorted(self.input_dir.glob("*.mp4")) if f.name not in done]

    def clean_stale_temps(self) -> int:
        """ลบไฟล์ .part.mp4 ที่ค้างจากการรันครั้งก่อน (เช่น ปิดโปรแกรมกลางคัน)"""
        n = 0
        try:
            for f in self.output_dir.glob("*.part.mp4"):
                f.unlink(missing_ok=True)
                n += 1
        except Exception:
            pass
        return n

    def handle(self, vid: Path):
        name = vid.name
        out_path = self.output_dir / name
        self.worker.emit("status", f"กำลังทำ: {name[:40]}")
        self.worker.emit("progress", 0.0)
        self.log(f"[{now_str()}] ไฟล์ใหม่: {name}")
        self.log(f"      รอให้ไฟล์พร้อม ({self.cfg['stable_seconds']}s)...")

        if not self.is_stable(vid):
            self.log("      ยังไม่พร้อม จะลองใหม่รอบหน้า")
            return

        duration = get_duration(vid)
        if duration:
            self.log(f"      ความยาว : {fmt_duration(duration)}")

        t0 = time.time()
        success, err = self.process_video(vid, out_path, duration)
        elapsed = time.time() - t0
        m_el, s_el = divmod(int(elapsed), 60)
        size_mb = out_path.stat().st_size / 1_048_576 if success and out_path.exists() else 0

        if success:
            self.log(f"      เสร็จแล้ว ✓  {m_el}m {s_el}s  ({size_mb:.0f} MB)")
        else:
            self.log(f"      ล้มเหลว ✗  {m_el}m {s_el}s — {err[:120]}")
        self.write_log(name, duration, elapsed, size_mb, success, err)


# ============================================================
#  Worker thread — รัน watcher โดยไม่ทำให้ UI ค้าง
# ============================================================

class Worker(threading.Thread):
    def __init__(self, cfg: dict, out_queue: "queue.Queue"):
        super().__init__(daemon=True)
        self.cfg = cfg
        self.q = out_queue
        self.stop_event = threading.Event()

    def emit(self, kind: str, payload):
        self.q.put((kind, payload))

    def sleep(self, seconds: float):
        """sleep ที่ขัดจังหวะได้ทันทีเมื่อสั่งหยุด"""
        end = time.time() + seconds
        while time.time() < end:
            if self.stop_event.is_set():
                raise StopRequested()
            time.sleep(0.2)

    def run(self):
        r = Renderer(self.cfg, self)
        try:
            # ตรวจเครื่องมือ/พาธ
            if not check_tool("ffmpeg") or not check_tool("ffprobe"):
                self.emit("error", "ไม่พบ FFmpeg/ffprobe ใน PATH — winget install ffmpeg")
                return
            if not os.path.isfile(r.logo_file):
                self.emit("error", f"ไม่พบไฟล์โลโก้: {r.logo_file}")
                return
            if not r.input_dir.is_dir():
                self.emit("error", f"ไม่พบโฟลเดอร์ RAW: {r.input_dir}")
                return
            r.output_dir.mkdir(parents=True, exist_ok=True)
            stale = r.clean_stale_temps()
            if stale:
                self.emit("log", f"ล้างไฟล์ค้างจากรอบก่อน {stale} ไฟล์ (.part.mp4)")

            self.emit("log", "=" * 50)
            self.emit("log", f"  RAW    : {r.input_dir}")
            self.emit("log", f"  Final  : {r.output_dir}")
            self.emit("log", f"  Logo   : เริ่ม {self.cfg['logo_start']}s -> "
                             f"ทุก {self.cfg['logo_interval']//60} นาที x "
                             f"{self.cfg['logo_duration']}s")
            self.emit("log", f"  Watcher: ตรวจทุก {self.cfg['poll_seconds']}s")
            self.emit("log", "=" * 50)

            # รอบแรก
            existing = r.scan_new()
            if existing:
                self.emit("log", f"พบ {len(existing)} ไฟล์รอ render")
                for vid in existing:
                    if self.stop_event.is_set():
                        raise StopRequested()
                    if not (r.output_dir / vid.name).exists():
                        r.handle(vid)
            else:
                self.emit("log", "ไม่มีไฟล์ใหม่ในตอนนี้")

            # Watcher loop
            self.emit("status", "กำลังเฝ้าโฟลเดอร์…")
            self.emit("log", f"\n[Watcher] เฝ้าโฟลเดอร์อยู่… (ทุก {self.cfg['poll_seconds']}s)")
            while not self.stop_event.is_set():
                self.sleep(self.cfg["poll_seconds"])
                for vid in r.scan_new():
                    if self.stop_event.is_set():
                        raise StopRequested()
                    if not (r.output_dir / vid.name).exists():
                        r.handle(vid)
        except StopRequested:
            self.emit("log", "\n[Watcher] หยุดแล้ว")
        except Exception as e:  # noqa: BLE001
            self.emit("error", f"ผิดพลาด: {e}")
        finally:
            self.emit("done", None)


# ============================================================
#  GUI
# ============================================================

class App:
    def __init__(self, root: tk.Tk):
        self.root = root
        self.cfg = load_config()
        self.worker: Worker | None = None
        self.q: queue.Queue = queue.Queue()

        root.title(APP_TITLE)
        root.geometry("720x560")
        root.minsize(640, 480)

        self.vars = {}
        self._build()
        self._poll_queue()
        root.protocol("WM_DELETE_WINDOW", self._on_close)

    # ---- layout ----
    def _build(self):
        pad = {"padx": 8, "pady": 4}
        frm = ttk.Frame(self.root, padding=10)
        frm.pack(fill="both", expand=True)
        frm.columnconfigure(1, weight=1)

        # โฟลเดอร์/ไฟล์
        self._path_row(frm, 0, "โฟลเดอร์ RAW (input)", "input_dir", self._browse_dir)
        self._path_row(frm, 1, "โฟลเดอร์ Final (output)", "output_dir", self._browse_dir)
        self._path_row(frm, 2, "ไฟล์โลโก้ (PNG)", "logo_file", self._browse_logo)

        # ค่าตัวเลข (logo + watcher)
        opts = ttk.LabelFrame(frm, text="ตั้งค่าโลโก้ / watcher", padding=8)
        opts.grid(row=3, column=0, columnspan=3, sticky="ew", **pad)
        specs = [
            ("logo_start", "เริ่มที่ (วิ)"), ("logo_interval", "ทุก (วิ)"),
            ("logo_duration", "นาน (วิ)"), ("logo_width", "กว้าง (px)"),
            ("margin", "ขอบ (px)"), ("poll_seconds", "ตรวจทุก (วิ)"),
            ("stable_seconds", "รอไฟล์นิ่ง (วิ)"),
        ]
        for i, (key, label) in enumerate(specs):
            col = i % 4
            rw = i // 4
            cell = ttk.Frame(opts)
            cell.grid(row=rw, column=col, padx=6, pady=3, sticky="w")
            ttk.Label(cell, text=label).pack(side="left")
            var = tk.StringVar(value=str(self.cfg.get(key, DEFAULTS[key])))
            self.vars[key] = var
            ttk.Entry(cell, textvariable=var, width=6).pack(side="left", padx=4)

        # ตำแหน่งโลโก้
        pos_row = (len(specs) // 4) + 1
        pos_cell = ttk.Frame(opts)
        pos_cell.grid(row=pos_row, column=0, columnspan=4, padx=6, pady=6, sticky="w")
        ttk.Label(pos_cell, text="ตำแหน่งโลโก้:").pack(side="left")
        pos_var = tk.StringVar(value=self.cfg.get("logo_position", DEFAULTS["logo_position"]))
        self.vars["logo_position"] = pos_var
        pos_combo = ttk.Combobox(pos_cell, textvariable=pos_var,
                                 values=list(LOGO_POSITIONS.keys()),
                                 state="readonly", width=12)
        pos_combo.pack(side="left", padx=6)

        # ปุ่มควบคุม + สถานะ
        ctrl = ttk.Frame(frm)
        ctrl.grid(row=4, column=0, columnspan=3, sticky="ew", **pad)
        self.btn_start = ttk.Button(ctrl, text="▶ เริ่มทำงาน", command=self._start)
        self.btn_start.pack(side="left")
        self.btn_stop = ttk.Button(ctrl, text="■ หยุด", command=self._stop, state="disabled")
        self.btn_stop.pack(side="left", padx=6)
        self.status = tk.StringVar(value="พร้อม")
        ttk.Label(ctrl, textvariable=self.status).pack(side="left", padx=12)

        # progress
        self.progress = ttk.Progressbar(frm, mode="determinate", maximum=100)
        self.progress.grid(row=5, column=0, columnspan=3, sticky="ew", **pad)

        # log
        logfrm = ttk.LabelFrame(frm, text="Log", padding=4)
        logfrm.grid(row=6, column=0, columnspan=3, sticky="nsew", **pad)
        frm.rowconfigure(6, weight=1)
        self.txt = tk.Text(logfrm, wrap="word", height=12, state="disabled",
                           font=("Consolas", 10))
        self.txt.pack(side="left", fill="both", expand=True)
        sb = ttk.Scrollbar(logfrm, command=self.txt.yview)
        sb.pack(side="right", fill="y")
        self.txt.config(yscrollcommand=sb.set)

    def _path_row(self, parent, row, label, key, browse_cmd):
        ttk.Label(parent, text=label).grid(row=row, column=0, sticky="w", padx=8, pady=4)
        var = tk.StringVar(value=self.cfg.get(key, ""))
        self.vars[key] = var
        ttk.Entry(parent, textvariable=var).grid(row=row, column=1, sticky="ew", padx=4, pady=4)
        ttk.Button(parent, text="Browse…",
                   command=lambda k=key: browse_cmd(k)).grid(row=row, column=2, padx=8, pady=4)

    # ---- browse handlers ----
    def _browse_dir(self, key):
        start = self.vars[key].get() or str(Path.home())
        path = filedialog.askdirectory(title="เลือกโฟลเดอร์", initialdir=start)
        if path:
            self.vars[key].set(os.path.normpath(path))

    def _browse_logo(self, key):
        start = self.vars[key].get() or str(Path.home())
        path = filedialog.askopenfilename(
            title="เลือกไฟล์โลโก้",
            initialdir=os.path.dirname(start) if os.path.isfile(start) else start,
            filetypes=[("รูปภาพ", "*.png *.jpg *.jpeg *.webp"), ("ทั้งหมด", "*.*")],
        )
        if path:
            self.vars[key].set(os.path.normpath(path))

    # ---- collect/validate config ----
    def _collect_cfg(self) -> dict | None:
        cfg = {}
        cfg["input_dir"] = self.vars["input_dir"].get().strip()
        cfg["output_dir"] = self.vars["output_dir"].get().strip()
        cfg["logo_file"] = self.vars["logo_file"].get().strip()
        cfg["logo_position"] = self.vars["logo_position"].get()
        if not cfg["input_dir"] or not cfg["output_dir"] or not cfg["logo_file"]:
            messagebox.showwarning("ยังไม่ครบ", "กรุณาเลือกโฟลเดอร์ RAW, Final และไฟล์โลโก้")
            return None
        for key in ("logo_start", "logo_interval", "logo_duration",
                    "logo_width", "margin", "poll_seconds", "stable_seconds"):
            try:
                cfg[key] = int(float(self.vars[key].get()))
                if cfg[key] < 0:
                    raise ValueError
            except ValueError:
                messagebox.showwarning("ค่าไม่ถูกต้อง", f"ช่อง '{key}' ต้องเป็นตัวเลข ≥ 0")
                return None
        return cfg

    # ---- start/stop ----
    def _start(self):
        cfg = self._collect_cfg()
        if cfg is None:
            return
        save_config(cfg)
        self.cfg = cfg
        self._set_running(True)
        self._log("เริ่มทำงาน…")
        self.worker = Worker(cfg, self.q)
        self.worker.start()

    def _stop(self):
        if self.worker and self.worker.is_alive():
            self.status.set("กำลังหยุด…")
            self.btn_stop.config(state="disabled")
            self.worker.stop_event.set()

    def _set_running(self, running: bool):
        self.btn_start.config(state="disabled" if running else "normal")
        self.btn_stop.config(state="normal" if running else "disabled")
        self.status.set("กำลังทำงาน…" if running else "พร้อม")
        if not running:
            self.progress["value"] = 0

    # ---- queue pump (thread-safe UI update) ----
    def _poll_queue(self):
        try:
            while True:
                kind, payload = self.q.get_nowait()
                if kind == "log":
                    self._log(payload)
                elif kind == "progress":
                    self.progress["value"] = payload
                elif kind == "status":
                    self.status.set(payload)
                elif kind == "error":
                    self._log("ERROR: " + str(payload))
                    messagebox.showerror("ผิดพลาด", str(payload))
                elif kind == "done":
                    self._set_running(False)
                    self.worker = None
        except queue.Empty:
            pass
        self.root.after(120, self._poll_queue)

    def _log(self, msg: str):
        self.txt.config(state="normal")
        self.txt.insert("end", msg + "\n")
        self.txt.see("end")
        self.txt.config(state="disabled")

    def _on_close(self):
        if self.worker and self.worker.is_alive():
            if not messagebox.askokcancel("ออกจากโปรแกรม", "กำลังทำงานอยู่ — ออกเลยไหม?"):
                return
            self.worker.stop_event.set()
        self.root.destroy()


def main():
    root = tk.Tk()
    App(root)
    root.mainloop()


if __name__ == "__main__":
    main()
