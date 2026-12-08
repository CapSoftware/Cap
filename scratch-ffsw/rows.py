"""rows.py: the export page's Advanced section on two builds of the app (base and head), on a hosted Windows runner.

python -I -u rows.py --base-dir <bin folder> --head-dir <bin folder> --out <dir> [--ocr <ocr.ps1>]
                     [--click-offset x,y] [--exports 1]

Rows, in order:
  S  a short Studio take made by the base app, the project every later row opens
  A  stills of the export page with Advanced open: base and head, light and dark, en and de
  B  head: a real click on the last switch of the Advanced section, the saved state before and after, a restart on
     the same profile, a second click
  E  head: the switch as drawn on a profile with no saved state, with a saved state in the older shape (field
     absent), in the 0.6.3 shape (field false) and with the field true
  D  head: one export with the preference on and one with it off (software adapter of the runner), base: one export
Each open is a throwaway profile (CAP_GPUI_APP_DATA_DIR) with the hooks CAP_GPUI_AUTO_EDITOR and
CAP_GPUI_AUTO_EXPORT_PAGE=advanced (rows A, B, E) or CAP_GPUI_AUTO_EXPORT (row D)."""
import argparse
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import time
import traceback
from ctypes import wintypes
from datetime import datetime, timezone
from pathlib import Path

import psutil

ap = argparse.ArgumentParser()
ap.add_argument("--base-dir", required=True)
ap.add_argument("--head-dir", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--ocr", default="")
ap.add_argument("--click-offset", default="")
ap.add_argument("--exports", type=int, default=1)
ap.add_argument("--steps", default="stills,click,defaults,frames,exports")
ap.add_argument("--settle", type=float, default=12.0)
ap.add_argument("--timeout", type=float, default=120.0)
A = ap.parse_args()

OUT = Path(A.out).resolve()
WORK = OUT / "work"
STILLS = OUT / "stills"
LOGS = OUT / "logs"
STATES = OUT / "states"
EXPORTS = OUT / "exports"
for d in (WORK, STILLS, LOGS, STATES, EXPORTS):
    d.mkdir(parents=True, exist_ok=True)
EXE = "cap-gpui.exe"
STAMP = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)Z")
RESULTS = {"started": datetime.now(timezone.utc).isoformat(), "args": vars(A), "notes": [], "stills": [], "click": {}, "defaults": [], "exports": []}
LIVE = []
user32 = ctypes.windll.user32
try:
    user32.SetProcessDPIAware()
except Exception:  # noqa: BLE001
    pass

OLD_SHAPE = {"format": "Mp4", "fps": 30, "export_to": "file", "resolution": "720p", "compression": "Maximum", "optimize_filesize": False,
             "cursor_only": False, "custom_bpp": None, "advanced_open": False, "organization_id": None, "turbo": False, "gif_quality": "High"}


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def save():
    tmp = OUT / "results.json.tmp"
    tmp.write_text(json.dumps(RESULTS, indent=1, default=str))
    os.replace(tmp, OUT / "results.json")


def read_log(path):
    try:
        return re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", Path(path).read_text(errors="replace"))
    except OSError:
        return ""


def windows_of(pid):
    found = []
    ENUM = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    @ENUM
    def top(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            rect = wintypes.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            buf = ctypes.create_unicode_buffer(256)
            user32.GetWindowTextW(hwnd, buf, 256)
            w, h = rect.right - rect.left, rect.bottom - rect.top
            if w > 1 and h > 1:
                found.append({"hwnd": hwnd, "title": buf.value, "x": rect.left, "y": rect.top, "w": w, "h": h})
        return True

    user32.EnumWindows(top, 0)
    return found


def raise_window(hwnd):
    user32.SetWindowPos(wintypes.HWND(hwnd), wintypes.HWND(0), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)
    user32.SetForegroundWindow(wintypes.HWND(hwnd))


def kill_tree(proc):
    try:
        parent = psutil.Process(proc.pid)
        for child in parent.children(recursive=True):
            child.kill()
    except psutil.Error:
        pass
    try:
        proc.kill()
    except OSError:
        pass
    try:
        proc.wait(timeout=15)
    except subprocess.TimeoutExpired:
        pass


def grab(name):
    path = STILLS / f"{name}-screen.png"
    try:
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "gdigrab", "-framerate", "1", "-i", "desktop", "-frames:v", "1", str(path)],
                       capture_output=True, timeout=40)
    except Exception:  # noqa: BLE001
        return None
    return path if path.exists() else None


def cut(screen, rect, name):
    """The window's part of a screen still as its own file, and as rgb bytes with its size."""
    x, y = max(0, rect["x"]), max(0, rect["y"])
    w, h = rect["w"] - (x - rect["x"]), rect["h"] - (y - rect["y"])
    part = STILLS / f"{name}.png"
    try:
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(screen), "-vf", f"crop='min({w},iw-{x})':'min({h},ih-{y})':{x}:{y}",
                        "-frames:v", "1", str(part)], capture_output=True, timeout=60)
        probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0",
                                str(part)], capture_output=True, text=True, timeout=30)
        pw, ph = (int(v) for v in probe.stdout.strip().split(","))
        run = subprocess.run(["ffmpeg", "-v", "error", "-i", str(part), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                             capture_output=True, timeout=60)
        raw = run.stdout if len(run.stdout) == pw * ph * 3 else None
        try:
            Path(screen).unlink()
        except OSError:
            pass
        return part, raw, pw, ph
    except Exception:  # noqa: BLE001
        return (part if part.exists() else None), None, 0, 0


def ocr(path):
    if not A.ocr or not path or not Path(path).exists():
        return None
    try:
        run = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", A.ocr, "-Path", str(path)],
                             capture_output=True, text=True, timeout=90, encoding="utf-8", errors="replace")
        return [l.strip() for l in run.stdout.splitlines() if l.strip()][:120]
    except Exception as error:  # noqa: BLE001
        return [f"OCR-ERROR {str(error)[:160]}"]


def ocr_boxes(path):
    if not A.ocr or not path or not Path(path).exists():
        return []
    try:
        run = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", A.ocr, "-Path", str(path), "-Boxes"],
                             capture_output=True, text=True, timeout=90, encoding="utf-8", errors="replace")
    except Exception:  # noqa: BLE001
        return []
    boxes = []
    for line in run.stdout.splitlines():
        parts = line.rstrip("\r").split("\t")
        if len(parts) == 5:
            try:
                boxes.append((parts[0].strip(), *(int(v) for v in parts[1:])))
            except ValueError:
                pass
    return boxes


def locate_switch(still):
    """The Force FFmpeg row's switch in a window still: the row from the OCR text boxes, the switch as the right-most
    switch-wide run of non-background pixels on the row's middle line."""
    if not still or not still.get("raw") or not still.get("file"):
        return {"error": "no still"}
    boxes = ocr_boxes(STILLS / still["file"])
    title = next((b for b in boxes if re.search(r"FFmpeg", b[0])), None)
    if not title:
        return {"error": "no FFmpeg line read", "lines": [b[0] for b in boxes][-12:]}
    below = [b for b in boxes if b[2] >= title[4] - 2 and b[2] <= title[4] + 30 and abs(b[1] - title[1]) < 30]
    desc = below[0] if below else None
    y0, y1 = title[2], (desc[4] if desc else title[4])
    cy = (y0 + y1) // 2
    raw, pw = still["raw"], still["pw"]
    bg = px(raw, pw, max(0, title[1] - 8), cy)
    runs, start = [], None
    for x in range(title[3] + 20, pw):
        r, g, b = px(raw, pw, x, cy)
        far = abs(r - bg[0]) + abs(g - bg[1]) + abs(b - bg[2]) > 40
        if far and start is None:
            start = x
        elif not far and start is not None:
            runs.append((start, x - 1))
            start = None
    if start is not None:
        runs.append((start, pw - 1))
    out = {"title": title[0], "title_box": title[1:], "description": desc[0] if desc else None, "row_mid_y": cy, "runs": runs[-6:]}
    kept = [r for r in runs if r[1] - r[0] >= 4]
    if not kept:
        out["error"] = "no run right of the title"
        return out
    last = kept[-1]
    group = [r for r in kept if last[1] - r[0] <= 70]
    run = (min(r[0] for r in group), max(r[1] for r in group))
    if not 8 <= run[1] - run[0] <= 70:
        out["error"] = f"switch span {run} is not switch-sized"
        return out
    out.update({"cx": (run[0] + run[1]) // 2, "cy": cy, "switch_x": run})
    return out


def reveal_advanced(app):
    """Maximise the editor and scroll the export settings column to its end, where Advanced's rows are."""
    w = app.editor()
    if not w:
        return
    user32.ShowWindow(wintypes.HWND(w["hwnd"]), 3)
    time.sleep(2.0)
    w = app.editor() or w
    raise_window(w["hwnd"])
    user32.SetCursorPos(int(w["x"] + w["w"] - 200), int(w["y"] + w["h"] // 2))
    time.sleep(0.3)
    for _ in range(15):
        user32.mouse_event(0x0800, 0, 0, -120, 0)
        time.sleep(0.08)
    time.sleep(1.5)


def base_env(root):
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": str(root),
        "CAP_GPUI_RECORDINGS_DIR": str(root / "recordings"),
        "CAP_GPUI_LOG_DIR": str(root / "logs"),
        "CAP_GPUI_NO_MENUS": "1",
        "CAP_GPUI_NO_TRAY": "1",
        "RUST_LOG": "cap_gpui=info,cap_recording=info,cap_editor=info,cap_rendering=debug,cap_export=info",
        "NO_COLOR": "1",
    })
    return env


def profile(name, theme="light", fresh=True):
    root = WORK / name
    if fresh and root.exists():
        shutil.rmtree(root)
    (root / "recordings").mkdir(parents=True, exist_ok=True)
    (root / "logs").mkdir(exist_ok=True)
    if fresh:
        (root / "store").write_text(json.dumps({
            "general_settings": {"serverUrl": "http://127.0.0.1:9", "enableNotifications": False, "hasCompletedOnboarding": True,
                                 "hasCompletedStartup": True, "recordingCountdown": 0, "enableTelemetry": False, "theme": theme,
                                 "postStudioRecordingBehaviour": "doNothing"},
            "recording_start_safety": {"confirmBeforeRecordingWithoutMicrophone": False},
        }))
    return root


def state_of(root, label):
    """The saved state file as it is on disk right now, and the one field."""
    path = root / "gpui-state.json"
    if not path.exists():
        return {"label": label, "file": "absent", "export": None, "force_ffmpeg_decoder": None}
    try:
        text = path.read_text(encoding="utf-8")
        (STATES / f"{label}.json").write_text(text, encoding="utf-8")
        data = json.loads(text)
        export = data.get("export")
        return {"label": label, "file": "present", "export_present": export is not None,
                "force_ffmpeg_decoder": (export or {}).get("force_ffmpeg_decoder", "FIELD ABSENT") if export is not None else None,
                "advanced_open": (export or {}).get("advanced_open") if export is not None else None}
    except Exception as error:  # noqa: BLE001
        return {"label": label, "file": "unreadable", "error": str(error)[:200]}


def record_project(bin_dir):
    root = profile("source")
    env = base_env(root)
    env.update({"CAP_GPUI_AUTO_RECORD": "studio:6", "CAP_GPUI_AUTO_NO_MIC": "1"})
    path = root / "app.log"
    handle = open(path, "wb")
    proc = subprocess.Popen([str(bin_dir / EXE)], env=env, stdout=handle, stderr=subprocess.STDOUT, cwd=str(bin_dir))
    LIVE.append(proc)
    deadline = time.monotonic() + 120
    done = False
    while time.monotonic() < deadline and proc.poll() is None:
        if "recording finished" in read_log(path):
            done = True
            break
        time.sleep(0.2)
    time.sleep(3)
    kill_tree(proc)
    handle.close()
    LIVE.clear()
    shutil.copy2(path, LOGS / "source.log")
    projects = sorted(p for p in (root / "recordings").glob("*.cap") if p.is_dir())
    RESULTS["notes"].append(f"source take: finished={done}, projects={[p.name for p in projects]}")
    return projects[-1] if projects else None


class App:
    """One launch of the app on a profile, with the editor opened on a copy of the project."""

    def __init__(self, name, bin_dir, root, project, extra_env):
        self.name, self.root = name, root
        dest = root / "recordings" / project.name
        if not dest.exists():
            shutil.copytree(project, dest)
        env = base_env(root)
        env["CAP_GPUI_AUTO_EDITOR"] = str(dest)
        env.update(extra_env)
        self.log_path = root / f"app-{name}.log"
        self.handle = open(self.log_path, "wb")
        self.t0 = time.monotonic()
        self.proc = subprocess.Popen([str(bin_dir / EXE)], env=env, stdout=self.handle, stderr=subprocess.STDOUT, cwd=str(bin_dir))
        LIVE.append(self.proc)

    def editor(self):
        wins = [w for w in windows_of(self.proc.pid) if w["w"] >= 600 and w["h"] >= 400]
        return max(wins, key=lambda w: w["w"] * w["h"]) if wins else None

    def wait_editor(self):
        while time.monotonic() < self.t0 + A.timeout and self.proc.poll() is None:
            w = self.editor()
            if w:
                return w
            time.sleep(0.3)
        return None

    def still(self, label):
        w = self.editor()
        if not w:
            return None
        raise_window(w["hwnd"])
        time.sleep(0.8)
        w = self.editor() or w
        screen = grab(label)
        if not screen:
            return None
        part, raw, pw, ph = cut(screen, w, label)
        return {"label": label, "file": part.name if part else None, "window": {k: w[k] for k in ("title", "x", "y", "w", "h")},
                "raw": raw, "pw": pw, "ph": ph}

    def close(self):
        for w in windows_of(self.proc.pid):
            user32.PostMessageW(wintypes.HWND(w["hwnd"]), 0x0010, 0, 0)
        end = time.monotonic() + 4
        while time.monotonic() < end and self.proc.poll() is None:
            time.sleep(0.2)
        closed_itself = self.proc.poll() is not None
        kill_tree(self.proc)
        self.handle.close()
        if self.proc in LIVE:
            LIVE.remove(self.proc)
        try:
            shutil.copy2(self.log_path, LOGS / f"{self.name}.log")
        except OSError:
            pass
        return closed_itself

    def lines(self, pattern, limit=8, width=300):
        rx = re.compile(pattern)
        seen = []
        for l in read_log(self.log_path).splitlines():
            if rx.search(l):
                bare = STAMP.sub("", l.strip()).strip()[:width]
                if bare not in seen:
                    seen.append(bare)
        return seen[:limit]


def px(raw, pw, x, y):
    i = (y * pw + x) * 3
    return raw[i], raw[i + 1], raw[i + 2]


def find_switch(base, head):
    """Where the head's window differs from the base's: the rows of the added line, and its right-most block."""
    if not (base and head and base["raw"] and head["raw"]):
        return {"error": "a still is missing"}
    if (base["pw"], base["ph"]) != (head["pw"], head["ph"]):
        return {"error": f"window sizes differ: base {base['pw']}x{base['ph']}, head {head['pw']}x{head['ph']}"}
    pw, ph = head["pw"], head["ph"]
    a, b = base["raw"], head["raw"]
    rows = []
    for y in range(ph):
        off = y * pw * 3
        ra, rb = a[off:off + pw * 3], b[off:off + pw * 3]
        if ra == rb:
            continue
        xs = [x for x in range(pw) if abs(ra[x * 3] - rb[x * 3]) + abs(ra[x * 3 + 1] - rb[x * 3 + 1]) + abs(ra[x * 3 + 2] - rb[x * 3 + 2]) > 45]
        if len(xs) >= 2:
            rows.append((y, xs))
    if not rows:
        return {"error": "the two windows do not differ"}
    bands = []
    for y, xs in rows:
        if bands and y - bands[-1]["y1"] <= 6:
            bands[-1]["y1"] = y
            bands[-1]["xs"].update(xs)
            bands[-1]["n"] += len(xs)
        else:
            bands.append({"y0": y, "y1": y, "xs": set(xs), "n": len(xs)})
    out = {"bands": [{"y0": band["y0"], "y1": band["y1"], "x0": min(band["xs"]), "x1": max(band["xs"]), "pixels": band["n"]} for band in bands][:12]}
    band = max(bands, key=lambda band: band["n"])
    cols = sorted(band["xs"])
    runs = [[cols[0], cols[0]]]
    for x in cols[1:]:
        if x - runs[-1][1] <= 8:
            runs[-1][1] = x
        else:
            runs.append([x, x])
    out["runs_in_largest_band"] = runs[-8:]
    wide = [r for r in runs if 14 <= r[1] - r[0] <= 90]
    if not wide:
        out["error"] = "no block of a switch's width at the right of the added line"
        return out
    run = wide[-1]
    ys = [y for y, xs in rows if band["y0"] <= y <= band["y1"] and any(run[0] <= x <= run[1] for x in xs)]
    out["switch"] = {"x0": run[0], "x1": run[1], "y0": min(ys), "y1": max(ys), "cx": (run[0] + run[1]) // 2, "cy": (min(ys) + max(ys)) // 2}
    return out


def mean_colour(still, box):
    if not still or not still["raw"]:
        return None
    x0, y0, x1, y1 = box
    sums, n = [0, 0, 0], 0
    for y in range(max(0, y0), min(still["ph"], y1 + 1)):
        for x in range(max(0, x0), min(still["pw"], x1 + 1)):
            r, g, b = px(still["raw"], still["pw"], x, y)
            sums[0] += r
            sums[1] += g
            sums[2] += b
            n += 1
    return [round(s / n) for s in sums] if n else None


def click(window, cx, cy):
    x, y = window["x"] + cx, window["y"] + cy
    user32.SetCursorPos(int(x), int(y))
    time.sleep(0.25)
    user32.mouse_event(0x0002, 0, 0, 0, 0)
    time.sleep(0.09)
    user32.mouse_event(0x0004, 0, 0, 0, 0)
    time.sleep(0.2)
    user32.SetCursorPos(int(window["x"] + 30), int(window["y"] + window["h"] - 30))
    return {"screen_x": x, "screen_y": y}


def public(still):
    return {k: v for k, v in (still or {}).items() if k != "raw"} if still else None


def open_page(name, bin_dir, root, project, locale="en"):
    app = App(name, bin_dir, root, project, {"CAP_GPUI_AUTO_EXPORT_PAGE": "advanced", "CAP_GPUI_LOCALE": locale})
    w = app.wait_editor()
    if not w:
        RESULTS["notes"].append(f"{name}: no editor window within {A.timeout:.0f} s (exit code {app.proc.poll()})")
        return app, None
    time.sleep(A.settle)
    reveal_advanced(app)
    return app, app.still(name)


def row_stills(dirs, project):
    kept = {}
    for build in ("base", "head"):
        for theme in ("light", "dark"):
            for locale in ("en", "de"):
                name = f"still-{build}-{theme}-{locale}"
                root = profile(name, theme)
                before = state_of(root, f"{name}-before")
                app, still = open_page(name, dirs[build], root, project, locale)
                entry = {"name": name, "build": build, "theme": theme, "locale": locale, "still": public(still),
                         "state_before_launch": before, "state_after_open": state_of(root, f"{name}-after")}
                if still and still["file"]:
                    words = ocr(STILLS / still["file"])
                    entry["ocr_lines_with_decoder"] = [l for l in (words or []) if re.search(r"FFmpeg|[Dd]ecoder|[Hh]ardware", l)]
                    entry["ocr_line_count"] = len(words or [])
                    entry["ocr_last_lines"] = (words or [])[-10:]
                entry["errors"] = app.lines(r" ERROR |panicked", 6)
                entry["adapter"] = app.lines(r"Using (hardware GPU|software) adapter|adapter_name", 2)
                app.close()
                kept[(build, theme, locale)] = still
                RESULTS["stills"].append(entry)
                save()
                log(name, "|", (still or {}).get("window"), "|", entry.get("ocr_lines_with_decoder"))
                time.sleep(1.5)
    return kept


def row_click(dirs, project, kept):
    c = RESULTS["click"]
    if kept.get(("base", "light", "en")):
        c["base_has_row"] = locate_switch(kept.get(("base", "light", "en"))).get("title")
    root = profile("click", "light")
    c["state_before_launch"] = state_of(root, "click-0-before-launch")
    app, before = open_page("click-1", dirs["head"], root, project)
    if not before:
        c["outcome"] = "NOT RUN: no editor window"
        app.close()
        save()
        return
    found = locate_switch(before)
    c["found_by_ocr"] = found
    if A.click_offset:
        cx, cy = (int(v) for v in A.click_offset.split(","))
        c["point"] = {"cx": cx, "cy": cy, "from": "given offset"}
    elif found.get("cx"):
        c["point"] = {"cx": found["cx"], "cy": found["cy"], "from": "OCR row box + the switch's run on the head still"}
    else:
        c["outcome"] = "NOT RUN: the switch was not located"
        app.close()
        save()
        return
    cx, cy = c["point"]["cx"], c["point"]["cy"]
    x0, x1 = found.get("switch_x") or (cx - 14, cx + 14)
    box = (x0, cy - 8, x1, cy + 8)
    c["still_before"] = public(before)
    c["switch_colour_before"] = mean_colour(before, box)
    c["state_before_click"] = state_of(root, "click-1-before-click")
    c["click_1"] = click(before["window"], cx, cy)
    time.sleep(2.0)
    after = app.still("click-1-after")
    c["still_after_click"] = public(after)
    c["switch_colour_after_click"] = mean_colour(after, box)
    c["state_after_click"] = state_of(root, "click-1-after-click")
    c["closed_itself"] = app.close()
    save()
    time.sleep(2)
    c["state_between_runs"] = state_of(root, "click-2-between-runs")
    app, again = open_page("click-2", dirs["head"], profile("click", fresh=False), project)
    c["still_after_restart"] = public(again)
    c["switch_colour_after_restart"] = mean_colour(again, box)
    c["state_after_restart"] = state_of(root, "click-2-after-restart")
    if again:
        c["click_2"] = click(again["window"], cx, cy)
        time.sleep(2.0)
        off = app.still("click-2-after")
        c["still_after_second_click"] = public(off)
        c["switch_colour_after_second_click"] = mean_colour(off, box)
        c["state_after_second_click"] = state_of(root, "click-2-after-second-click")
    app.close()
    on = c["state_after_click"].get("force_ffmpeg_decoder") is True
    kept_on = c["state_after_restart"].get("force_ffmpeg_decoder") is True
    back = (c.get("state_after_second_click") or {}).get("force_ffmpeg_decoder") is False
    c["outcome"] = f"click saved true: {on}; true after the restart: {kept_on}; second click saved false: {back}"
    save()
    log("click row |", c["outcome"], "| colours", c["switch_colour_before"], c["switch_colour_after_click"], c["switch_colour_after_restart"],
        c.get("switch_colour_after_second_click"))


def row_defaults(dirs, project, point):
    shapes = [
        ("default-no-state", None),
        ("default-older-shape-field-absent", {"export": dict(OLD_SHAPE)}),
        ("default-063-shape-field-false", {"export": {**OLD_SHAPE, "force_ffmpeg_decoder": False}}),
        ("control-field-true", {"export": {**OLD_SHAPE, "force_ffmpeg_decoder": True}}),
    ]
    for name, state in shapes:
        root = profile(name, "light")
        if state is not None:
            (root / "gpui-state.json").write_text(json.dumps(state, indent=2))
        before = state_of(root, f"{name}-before")
        app, still = open_page(name, dirs["head"], root, project)
        entry = {"name": name, "state_before_launch": before, "state_after_open": state_of(root, f"{name}-after"), "still": public(still)}
        here = locate_switch(still)
        entry["located"] = {k: here.get(k) for k in ("title", "description", "cx", "cy", "error")}
        if here.get("cx"):
            entry["switch_colour"] = mean_colour(still, (here["cx"] - 14, here["cy"] - 8, here["cx"] + 14, here["cy"] + 8))
            entry["switch_left_vs_right"] = [mean_colour(still, (here["switch_x"][0] + 2, here["cy"] - 3, here["switch_x"][0] + 8, here["cy"] + 3)),
                                             mean_colour(still, (here["switch_x"][1] - 8, here["cy"] - 3, here["switch_x"][1] - 2, here["cy"] + 3))]
        app.close()
        RESULTS["defaults"].append(entry)
        save()
        log(name, "| before", before.get("force_ffmpeg_decoder"), "| colour", entry.get("switch_colour"))
        time.sleep(1.5)


def stamp_of(line):
    m = STAMP.match(line.strip())
    if not m:
        return None
    try:
        return datetime.fromisoformat(m.group(1)).replace(tzinfo=timezone.utc).timestamp()
    except ValueError:
        return None


def row_exports(dirs, project):
    plan = [("export-head-on", "head", True), ("export-head-off", "head", False), ("export-base-off", "base", False)]
    done = {}
    for name, build, on in plan:
        root = profile(name, "light")
        (root / "gpui-state.json").write_text(json.dumps({"export": {**OLD_SHAPE, "force_ffmpeg_decoder": on}}, indent=2))
        target = EXPORTS / f"{name}.mp4"
        app = App(name, dirs[build], root, project, {"CAP_GPUI_AUTO_EXPORT": str(target)})
        t0 = time.monotonic()
        outcome = "TIMEOUT"
        while time.monotonic() < t0 + 420 and app.proc.poll() is None:
            text = read_log(app.log_path)
            if "editor export completed" in text:
                outcome = "completed"
                break
            if "editor export failed" in text or "export stopped before it started" in text or "ended without a result" in text:
                outcome = "FAILED"
                break
            time.sleep(0.5)
        if app.proc.poll() is not None and outcome == "TIMEOUT":
            outcome = f"APP ENDED, exit code {app.proc.poll()}"
        time.sleep(2)
        lines = read_log(app.log_path).splitlines()
        asked = next((stamp_of(l) for l in lines if "auto editor export requested" in l), None)
        finished = next((stamp_of(l) for l in lines if "editor export completed" in l), None)
        entry = {"name": name, "build": build, "preference": on, "state_before_launch": state_of(root, f"{name}-before"), "outcome": outcome,
                 "seconds_request_to_completed": round(finished - asked, 2) if asked and finished else None,
                 "decoder_lines": app.lines(r"using .* decoder|MediaFoundation decoder|MediaFoundation failed|software decoding|read error", 10),
                 "adapter": app.lines(r"Using (hardware GPU|software) adapter|adapter_name", 2),
                 "errors": app.lines(r" ERROR |panicked", 8, 500), "warnings": app.lines(r" WARN ", 8),
                 "completed_line": app.lines(r"editor export completed|editor export failed", 2, 500)}
        app.close()
        files = [target] if target.exists() else sorted(EXPORTS.glob(f"{name}*"))
        produced = files[0] if files else None
        if not produced:
            m = re.search(r'editor export completed.*?path=("?)(.+?\.mp4)\1', "\n".join(lines))
            if m and Path(m.group(2)).exists():
                produced = target
                shutil.copy2(m.group(2), produced)
        if produced:
            probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-count_frames", "-show_entries",
                                    "stream=width,height,nb_read_frames,pix_fmt,codec_name,r_frame_rate:format=duration,size", "-of", "json",
                                    str(produced)], capture_output=True, text=True, timeout=180)
            try:
                entry["output"] = json.loads(probe.stdout)
            except ValueError:
                entry["output"] = probe.stdout[:300]
            entry["file"] = produced.name
            done[name] = produced
        RESULTS["exports"].append(entry)
        save()
        log(name, "|", outcome, entry["seconds_request_to_completed"], "|", entry["decoder_lines"][:3])
        time.sleep(2)
    pairs = [("export-head-on", "export-head-off"), ("export-head-off", "export-base-off")]
    RESULTS["export_compare"] = []
    for a, b in pairs:
        if a in done and b in done:
            run = subprocess.run(["ffmpeg", "-v", "info", "-i", str(done[a]), "-i", str(done[b]), "-lavfi", "[0:v][1:v]psnr", "-f", "null", "-"],
                                 capture_output=True, text=True, timeout=300)
            line = next((l for l in run.stderr.splitlines() if "PSNR" in l), "no PSNR line")
            entry = {"a": a, "b": b, "psnr": line[-200:], "same_bytes": done[a].read_bytes() == done[b].read_bytes()}
            entry.update(luma_compare(done[a], done[b]))
            RESULTS["export_compare"].append(entry)
    save()


def luma_hashes(path, keyframes_only=False):
    args = ["ffmpeg", "-v", "error"] + (["-skip_frame", "nokey"] if keyframes_only else []) + ["-i", str(path), "-map", "0:v:0",
            "-vf", "extractplanes=y", "-f", "framemd5", "-"]
    run = subprocess.run(args, capture_output=True, text=True, timeout=300)
    return [l.split(",")[-1].strip() for l in run.stdout.splitlines() if l and not l.startswith("#")]


def luma_errors(a, b):
    stats = OUT / "work" / "luma-psnr.txt"
    if stats.exists():
        stats.unlink()
    subprocess.run(["ffmpeg", "-v", "error", "-i", str(a), "-i", str(b), "-lavfi",
                    "[0:v]extractplanes=y[ya];[1:v]extractplanes=y[yb];[ya][yb]psnr=stats_file=luma-psnr.txt",
                    "-f", "null", "-"], capture_output=True, text=True, timeout=300, cwd=str(stats.parent))
    mses = []
    try:
        for l in stats.read_text().splitlines():
            m = re.search(r"mse_avg:([0-9.]+)", l)
            if m:
                mses.append(float(m.group(1)))
    except OSError:
        pass
    return mses


def luma_compare(a, b):
    out = {}
    try:
        ha, hb = luma_hashes(a), luma_hashes(b)
        same = sum(1 for x, y in zip(ha, hb) if x == y)
        out["luma_frames"] = [len(ha), len(hb)]
        out["luma_frames_identical"] = same
        ka, kb = luma_hashes(a, True), luma_hashes(b, True)
        out["keyframes"] = [len(ka), len(kb)]
        out["keyframes_luma_identical"] = sum(1 for x, y in zip(ka, kb) if x == y)
        mses = luma_errors(a, b)
        if mses:
            out["luma_mse_per_frame"] = {"frames": len(mses), "max": round(max(mses), 4), "mean": round(sum(mses) / len(mses), 4),
                                         "frames_over_1": sum(1 for m in mses if m > 1.0)}
    except Exception as error:  # noqa: BLE001
        out["luma_error"] = str(error)[:300]
    return out


def press_frame_to_image(app):
    """Ctrl+Shift+E in the editor: frame to image, saved as a capture (frame_image::Action::Edit)."""
    w = app.editor()
    if not w:
        return False
    raise_window(w["hwnd"])
    user32.SetCursorPos(int(w["x"] + w["w"] // 2), int(w["y"] + 14))
    time.sleep(0.8)
    for vk in (0x11, 0x10):
        user32.keybd_event(vk, 0, 0, 0)
        time.sleep(0.05)
    user32.keybd_event(0x45, 0, 0, 0)
    time.sleep(0.08)
    user32.keybd_event(0x45, 0, 2, 0)
    for vk in (0x10, 0x11):
        time.sleep(0.05)
        user32.keybd_event(vk, 0, 2, 0)
    return True


def luma(path):
    probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0", str(path)],
                           capture_output=True, text=True, timeout=30)
    w, h = (int(v) for v in probe.stdout.strip().split(","))
    run = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"],
                         capture_output=True, timeout=60)
    return w, h, run.stdout


def saved_capture(app):
    text = read_log(app.log_path)
    m = re.search(r'frame saved as a capture.*?path=("?)(.+?\.png)\1', text)
    if m:
        return "saved", Path(m.group(2))
    if "frame to image failed" in text or "saving the frame failed" in text:
        return "failed", None
    return None, None


def row_frames(dirs, project):
    RESULTS["frames"] = []
    got = {}
    for on in (False, True):
        name = f"frame-head-{'on' if on else 'off'}"
        root = profile(name, "light")
        (root / "gpui-state.json").write_text(json.dumps({"export": {**OLD_SHAPE, "force_ffmpeg_decoder": on}}, indent=2))
        app = App(name, dirs["head"], root, project, {})
        entry = {"name": name, "preference": on, "state_before_launch": state_of(root, f"{name}-before")}
        if not app.wait_editor():
            entry["outcome"] = "no editor window"
        else:
            time.sleep(A.settle)
            entry["pressed"] = press_frame_to_image(app)
            end = time.monotonic() + 120
            state, saved = None, None
            for _ in range(240):
                state, saved = saved_capture(app)
                if state or time.monotonic() > end or app.proc.poll() is not None:
                    break
                time.sleep(0.5)
            time.sleep(1.5)
            entry["log"] = app.lines(r"frame to image|frame saved as a capture|saving the frame failed|using .* decoder|MediaFoundation failed", 10, 400)
            if saved and saved.exists():
                dest = EXPORTS / f"{name}.png"
                shutil.copy2(saved, dest)
                got[on] = dest
                entry["outcome"] = "saved"
                entry["file"] = dest.name
                entry["bytes"] = dest.stat().st_size
            else:
                entry["outcome"] = f"NOT SAVED ({state})"
        app.close()
        RESULTS["frames"].append(entry)
        save()
        log(name, "|", entry.get("outcome"), "|", entry.get("log", [])[:4])
        time.sleep(1.5)
    if False in got and True in got:
        cmp = {}
        wa, ha, ya = luma(got[False])
        wb, hb, yb = luma(got[True])
        cmp["size_off"], cmp["size_on"] = [wa, ha], [wb, hb]
        for label, y in (("off", ya), ("on", yb)):
            n = len(y) or 1
            cmp[f"{label}_black_pct"] = round(100 * sum(1 for v in y if v < 20) / n, 2)
            cmp[f"{label}_white_pct"] = round(100 * sum(1 for v in y if v > 240) / n, 2)
            cmp[f"{label}_mean_luma"] = round(sum(y) / n, 2)
        if len(ya) == len(yb) and ya:
            diffs = [abs(a - b) for a, b in zip(ya, yb)]
            cmp["luma_diff_max"] = max(diffs)
            cmp["luma_diff_mean"] = round(sum(diffs) / len(diffs), 4)
            cmp["luma_pixels_over_4"] = sum(1 for d in diffs if d > 4)
            cmp["identical"] = ya == yb
        RESULTS["frames_compare"] = cmp
        save()


def summary():
    s = ["# Export page rows, hosted Windows", "", f"started {RESULTS['started']}", ""]
    for n in RESULTS["notes"]:
        s.append(f"- note: {n}")
    s += ["", "## A stills", "", "| still | window | decoder lines read by OCR | saved state after open |", "|---|---|---|---|"]
    for e in RESULTS["stills"]:
        w = (e.get("still") or {}).get("window") or {}
        s.append(f"| {e['name']} | {w.get('w')}x{w.get('h')} | {'; '.join(e.get('ocr_lines_with_decoder') or []) or 'none (last lines: ' + ' / '.join(e.get('ocr_last_lines') or []) + ')'} | "
                 f"{e['state_after_open'].get('file')}, field {e['state_after_open'].get('force_ffmpeg_decoder')} |")
    c = RESULTS["click"]
    s += ["", "## B click", "", f"- outcome: {c.get('outcome')}", f"- point: {c.get('point')}", f"- base shows a FFmpeg row: {c.get('base_has_row')}",
          f"- found by OCR: {json.dumps(c.get('found_by_ocr'))[:900]}"]
    for k in ("state_before_launch", "state_before_click", "state_after_click", "state_between_runs", "state_after_restart", "state_after_second_click"):
        s.append(f"- {k}: {c.get(k)}")
    for k in ("switch_colour_before", "switch_colour_after_click", "switch_colour_after_restart", "switch_colour_after_second_click"):
        s.append(f"- {k}: {c.get(k)}")
    s += ["", "## E defaults", ""]
    for e in RESULTS["defaults"]:
        s.append(f"- {e['name']}: before launch {e['state_before_launch'].get('file')} field {e['state_before_launch'].get('force_ffmpeg_decoder')}; "
                 f"after open {e['state_after_open'].get('file')} field {e['state_after_open'].get('force_ffmpeg_decoder')}; switch colour {e.get('switch_colour')}; "
                 f"left/right of the switch {e.get('switch_left_vs_right')}; located {e.get('located')}")
    s += ["", "## F frame to image (Ctrl+Shift+E, head app, playhead at 0)", ""]
    for e in RESULTS.get("frames") or []:
        s.append(f"- {e['name']}: preference {e['preference']}, {e.get('outcome')}, {e.get('bytes')} bytes")
        for l in e.get("log") or []:
            s.append(f"    - {l}")
    s.append(f"- compare: {RESULTS.get('frames_compare')}")
    s += ["", "## D exports (runner's software adapter)", ""]
    for e in RESULTS["exports"]:
        s.append(f"- {e['name']}: preference {e['preference']}, {e['outcome']}, {e['seconds_request_to_completed']} s, output {json.dumps(e.get('output'))[:260]}")
        for l in e["decoder_lines"]:
            s.append(f"    - {l}")
        for l in e["errors"]:
            s.append(f"    - ERROR {l}")
    for e in RESULTS.get("export_compare") or []:
        s.append(f"- {e['a']} against {e['b']}: same bytes {e['same_bytes']}; luma frames {e.get('luma_frames')}, identical "
                 f"{e.get('luma_frames_identical')}; keyframes {e.get('keyframes')}, identical {e.get('keyframes_luma_identical')}; "
                 f"luma mse {e.get('luma_mse_per_frame')}; {e['psnr']}")
    (OUT / "summary.md").write_text("\n".join(s) + "\n", encoding="utf-8")


def main():
    dirs = {"base": Path(A.base_dir).resolve(), "head": Path(A.head_dir).resolve()}
    for label, d in dirs.items():
        if not (d / EXE).is_file():
            RESULTS["notes"].append(f"{label} app missing: {d / EXE}")
            return 2
        RESULTS["notes"].append(f"{label}: dxcompiler {(d / 'dxcompiler.dll').exists()}, dxil {(d / 'dxil.dll').exists()}")
    RESULTS["screen"] = [user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)]
    project = record_project(dirs["base"])
    if not project:
        RESULTS["notes"].append("no project to open")
        return 3
    steps = [s.strip() for s in A.steps.split(",") if s.strip()]
    kept = {}
    for step in steps:
        try:
            if step == "stills":
                kept = row_stills(dirs, project)
            elif step == "click":
                row_click(dirs, project, kept)
            elif step == "defaults":
                row_defaults(dirs, project, RESULTS["click"].get("point"))
            elif step == "frames":
                row_frames(dirs, project)
            elif step == "exports" and A.exports:
                row_exports(dirs, project)
        except Exception:  # noqa: BLE001
            RESULTS["notes"].append(f"{step} crashed in the driver: {traceback.format_exc()[-1200:]}")
            for p in list(LIVE):
                kill_tree(p)
            LIVE.clear()
        save()
    return 0


if __name__ == "__main__":
    rc = 1
    try:
        rc = main()
    finally:
        for p in list(LIVE):
            kill_tree(p)
        save()
        try:
            summary()
        except Exception:  # noqa: BLE001
            (OUT / "summary.md").write_text("summary failed:\n" + traceback.format_exc())
    sys.exit(rc)
