"""r2focus.py: round 2 row, what a window recording does when its window closes, per window capture style.

python -I -u r2focus.py --app <cap-gpui.exe> --out <dir> --win <r2win.py> [--harness <harness.exe>] [--ocr <r2ocr.ps1>]
                        [--takes 3] [--modes studio,instant] [--styles focusedWindow,screenRegion]
                        [--close-after 6] [--wait 15] [--hook-secs 25] [--mic-extra 1] [--backdrop 1]

One build only. Each take: a throwaway profile (app data, recordings, logs under <out>\\work\\<take>) with
general_settings.windowCaptureStyle written before launch; the rig's own window (r2win.py, magenta, moving bar) is
picked by its title through the release auto-record hook (CAP_GPUI_AUTO_OVERLAY=window, CAP_GPUI_AUTO_WINDOW);
the window is closed <close-after> s after "recording started"; the hook presses Stop <hook-secs> s after its start
request if the take is still running. Instant takes talk to the gate's local mock server (the harness), never to
a real account. Reads the app's log for how the take ended, lists the app's windows, keeps stills on the rig
(<out>\\stills, never pulled) and reads them with Windows OCR if the rig has it, then counts the frames after
the close by what they show: window (magenta), desktop (the green backdrop), black, frozen (same picture as the
frame before).
Writes <out>\\results.json after every take and <out>\\driver.pid; stops between takes when <out>\\STOP exists.
Console session only."""
import argparse
import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import time
from ctypes import wintypes
from datetime import datetime, timezone
from pathlib import Path

import psutil

ap = argparse.ArgumentParser()
ap.add_argument("--app", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--win", required=True)
ap.add_argument("--harness", default="")
ap.add_argument("--ocr", default="")
ap.add_argument("--takes", type=int, default=3)
ap.add_argument("--modes", default="studio,instant")
ap.add_argument("--styles", default="focusedWindow,screenRegion")
ap.add_argument("--close-after", type=float, default=6.0)
ap.add_argument("--wait", type=float, default=15.0)
ap.add_argument("--hook-secs", type=int, default=25)
ap.add_argument("--mic-extra", type=int, default=1)
ap.add_argument("--backdrop", type=int, default=1)
A = ap.parse_args()

OUT = Path(A.out).resolve()
WORK = OUT / "work"
STILLS = OUT / "stills"
LOGS = OUT / "logs"
for d in (WORK, STILLS, LOGS):
    d.mkdir(parents=True, exist_ok=True)
(OUT / "driver.pid").write_text(str(os.getpid()))
APP = Path(A.app)
WIN = sys.platform == "win32"


def utcnow():
    return datetime.now(timezone.utc)


def iso(t):
    return t.strftime("%Y-%m-%dT%H:%M:%S.%fZ") if t else None


LIVE = []
RESULTS = {"started": iso(utcnow()), "args": vars(A), "takes": [], "notes": []}
STAMP = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)Z")
REQ = "auto-record start requested"
STARTED = "recording started"
STOP = "auto-record stop requested"
END_LINES = ("recording finished", "recording failed", "failed recording files preserved", "recording pipeline failed",
             "Capture cleanup is unconfirmed", "recording failed to stop cleanly")
WATCH = re.compile(r"capture closed|capture target lost|device removed|source disappeared|source went away|Screen capture|"
                   r"stall|watchdog|no frames|stopped updating|window closed|window is gone|capture ended|pipeline", re.I)


def log(*a):
    print(time.strftime("%H:%M:%S"), *a, flush=True)


def save():
    tmp = OUT / "results.json.tmp"
    tmp.write_text(json.dumps(RESULTS, indent=1, default=str))
    os.replace(tmp, OUT / "results.json")


def read_log(path):
    try:
        return re.sub(r"\x1b\[[0-9;]*[A-Za-z]", "", path.read_text(errors="replace"))
    except OSError:
        return ""


def stamp_of(line):
    m = STAMP.match(line.strip())
    if not m:
        return None
    s = m.group(1)
    if "." in s:
        head, frac = s.split(".")
        s = head + "." + (frac + "000000")[:6]
    else:
        s += ".000000"
    return datetime.strptime(s, "%Y-%m-%dT%H:%M:%S.%f").replace(tzinfo=timezone.utc)


def first_line(text, needles, after=None):
    seen = after is None
    for line in text.splitlines():
        if not seen:
            seen = after in line
            continue
        if any(n in line for n in needles):
            return line
    return None


def wait_for(path, proc, needle, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if needle in read_log(path):
            return time.monotonic()
        if proc.poll() is not None:
            return time.monotonic() if needle in read_log(path) else None
        time.sleep(0.02)
    return None


# ---------------------------------------------------------------- windows of a process

def windows_of(pid):
    """Visible top-level windows owned by pid: title, class, rect and the text of their child controls."""
    if not WIN:
        return []
    user32 = ctypes.windll.user32
    found = []
    ENUM = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def text_of(hwnd):
        buf = ctypes.create_unicode_buffer(512)
        user32.GetWindowTextW(hwnd, buf, 512)
        return buf.value

    def class_of(hwnd):
        buf = ctypes.create_unicode_buffer(128)
        user32.GetClassNameW(hwnd, buf, 128)
        return buf.value

    @ENUM
    def top(hwnd, _):
        owner = wintypes.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            rect = wintypes.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rect))
            kids = []

            @ENUM
            def child(ch, __):
                t = text_of(ch)
                if t:
                    kids.append(f"{class_of(ch)}: {t[:300]}")
                return True

            user32.EnumChildWindows(hwnd, child, 0)
            w, h = rect.right - rect.left, rect.bottom - rect.top
            if w > 1 and h > 1:
                found.append({"title": text_of(hwnd), "class": class_of(hwnd), "x": rect.left, "y": rect.top, "w": w, "h": h, "children": kids[:12]})
        return True

    user32.EnumWindows(top, 0)
    return found


def is_window(hwnd):
    return bool(ctypes.windll.user32.IsWindow(wintypes.HWND(hwnd))) if WIN else False


PENDING_STILLS = []
BACKDROP = {"hwnd": 0}


def still(name):
    """Starts a still of the whole screen and returns at once (the grab itself can take seconds)."""
    path = STILLS / f"{name}.png"
    try:
        PENDING_STILLS.append(subprocess.Popen(
            ["ffmpeg", "-loglevel", "error", "-y", "-f", "gdigrab", "-framerate", "1", "-i", "desktop", "-frames:v", "1", str(path)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))
    except Exception as error:  # noqa: BLE001
        return {"error": str(error)[:200]}
    return {"file": str(path), "asked_utc": iso(utcnow())}


def finish_stills():
    for p in PENDING_STILLS:
        try:
            p.wait(timeout=30)
        except subprocess.TimeoutExpired:
            p.kill()
    PENDING_STILLS.clear()


def place_backdrop(app_pid, test_hwnd):
    """Keeps the green backdrop directly behind the app's windows and the test window, in front of everything
    else, without activating it: when the test window closes Windows brings some other window forward, and the
    region the take records must show the backdrop, not that window."""
    b = BACKDROP["hwnd"]
    if not (WIN and b):
        return
    user32 = ctypes.windll.user32
    order = []
    ENUM = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    @ENUM
    def top(hwnd, _):
        if user32.IsWindowVisible(hwnd):
            owner = wintypes.DWORD()
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            order.append((hwnd, owner.value))
        return True

    user32.EnumWindows(top, 0)
    lowest = 0
    for hwnd, pid in order:
        if hwnd != b and (pid == app_pid or hwnd == test_hwnd):
            lowest = hwnd
    user32.SetWindowPos(wintypes.HWND(b), wintypes.HWND(lowest), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)


def ocr(path):
    if not A.ocr or not path or not Path(path).exists():
        return None
    try:
        run = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", A.ocr, "-Path", str(path)],
                             capture_output=True, text=True, timeout=60)
        lines = [l.strip() for l in run.stdout.splitlines() if l.strip()]
        return {"rc": run.returncode, "lines": lines[:60], "err": run.stderr.strip()[:300]}
    except Exception as error:  # noqa: BLE001
        return {"rc": -1, "lines": [], "err": str(error)[:300]}


# ---------------------------------------------------------------- mock server (Instant)

class Mock:
    def __init__(self):
        self.dir = WORK / "mock"
        self.dir.mkdir(parents=True, exist_ok=True)
        env = dict(os.environ)
        env["RC064_MOCK_DIR"] = str(self.dir)
        self.log = open(self.dir / "mock.log", "wb")
        self.proc = subprocess.Popen(
            [A.harness, "--ignored", "--exact", "upload::real_app_tests::rc064_mock_server", "--nocapture", "--test-threads=1"],
            env=env, stdout=self.log, stderr=subprocess.STDOUT)
        deadline = time.monotonic() + 60
        while not (self.dir / "server.json").exists():
            if time.monotonic() > deadline or self.proc.poll() is not None:
                raise RuntimeError("mock server did not start: " + (self.dir / "mock.log").read_text(errors="replace")[-1500:])
            time.sleep(0.1)
        info = json.loads((self.dir / "server.json").read_text())
        self.url, self.api_key, self.owner = info["url"], info["api_key"], info["owner"]

    def finish(self):
        (self.dir / "stop").write_text("1")
        deadline = time.monotonic() + 30
        while not (self.dir / "summary.json").exists() and time.monotonic() < deadline:
            time.sleep(0.2)
        time.sleep(0.5)
        kill_tree(self.proc)
        try:
            s = json.loads((self.dir / "summary.json").read_text())
            return {"created": len(s.get("created") or []), "confirmed": len(s.get("confirmations") or []),
                    "deleted": len(s.get("deleted") or []), "objects": len(s.get("objects") or [])}
        except Exception as error:  # noqa: BLE001
            return {"error": str(error)[:200]}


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


# ---------------------------------------------------------------- media

def ffprobe_json(args, path):
    try:
        out = subprocess.run(["ffprobe", "-v", "error", *args, "-of", "json", str(path)], capture_output=True, text=True, timeout=120).stdout
        return json.loads(out or "{}")
    except Exception as error:  # noqa: BLE001
        return {"error": str(error)[:200]}


def videos_of(project):
    """Playable picture files of a project: whole mp4 files, and fragment folders joined into one file."""
    found = []
    content = project
    for mp4 in sorted(content.rglob("*.mp4")):
        if mp4.name.startswith("init"):
            continue
        found.append((str(mp4.relative_to(project)).replace("\\", "/"), mp4))
    for init in sorted(content.rglob("init.mp4")):
        segs = sorted(init.parent.glob("segment_*.m4s")) or sorted(init.parent.glob("*.m4s"))
        if segs:
            joined = WORK / f"joined-{abs(hash(str(init)))}.mp4"
            with open(joined, "wb") as f:
                for p in [init] + segs:
                    f.write(p.read_bytes())
            found.append((str(init.parent.relative_to(project)).replace("\\", "/") + "/(init + " + str(len(segs)) + " fragments joined)", joined))
    return found


W, H = 32, 18


def classify(mean):
    r, g, b = mean
    if max(mean) < 20:
        return "black"
    if r > 90 and b > 90 and g < min(r, b) - 40:
        return "window"
    if g > 55 and g > r + 25 and g > b + 25:
        return "desktop"
    return "other"


def frames_of(path):
    info = ffprobe_json(["-select_streams", "v:0", "-show_entries", "frame=pts_time:stream=width,height,nb_frames,codec_name,duration:format=duration"], path)
    pts = []
    for fr in info.get("frames", []):
        try:
            pts.append(float(fr.get("pts_time")))
        except (TypeError, ValueError):
            pts.append(None)
    raw = b""
    err = ""
    for flag in (["-fps_mode", "passthrough"], ["-vsync", "0"]):
        run = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-map", "0:v:0", "-vf", f"scale={W}:{H}:flags=area", "-pix_fmt", "rgb24",
                              *flag, "-f", "rawvideo", "-"], capture_output=True, timeout=300)
        raw, err = run.stdout, run.stderr.decode(errors="replace")[:300]
        if raw:
            break
    size = W * H * 3
    n = len(raw) // size
    rows = []
    prev = None
    for i in range(n):
        fr = raw[i * size:(i + 1) * size]
        mean = (sum(fr[0::3]) / (W * H), sum(fr[1::3]) / (W * H), sum(fr[2::3]) / (W * H))
        diff = sum(abs(a - b) for a, b in zip(fr, prev)) if prev is not None else None
        rows.append({"pts": pts[i] if i < len(pts) else None, "kind": classify(mean), "mean": [round(x) for x in mean], "diff": diff})
        prev = fr
    stream = (info.get("streams") or [{}])[0]
    return {"frames_decoded": n, "frames_listed": len(pts), "stream": stream, "format_duration": (info.get("format") or {}).get("duration"),
            "decode_error": err if not raw else "", "rows": rows}


def count_after(rows, t_close):
    """Frames later than the close (+0.25 s for the picture to settle), by what they show. Frozen = same picture as
    the frame before (difference sum of 3 or less over the 32x18 picture), counted apart from live frames."""
    out = {"window": 0, "desktop": 0, "black": 0, "other": 0, "frozen_window": 0, "frozen_desktop": 0, "frozen_black": 0, "frozen_other": 0}
    line = {}
    for r in rows:
        if r["pts"] is None or r["pts"] <= t_close + 0.25:
            continue
        frozen = r["diff"] is not None and r["diff"] <= 3
        key = ("frozen_" if frozen else "") + r["kind"]
        out[key] += 1
        bucket = int(r["pts"] - t_close)
        line.setdefault(bucket, {}).setdefault(key, 0)
        line[bucket][key] += 1
    letters = {"window": "W", "desktop": "D", "black": "B", "other": "O", "frozen_window": "w", "frozen_desktop": "d", "frozen_black": "b", "frozen_other": "o"}
    per_second = "".join(letters[max(v, key=v.get)] if (v := line.get(s)) else "." for s in range(0, max(line) + 1)) if line else ""
    before = {}
    for r in rows:
        if r["pts"] is not None and r["pts"] <= t_close - 0.25:
            before[r["kind"]] = before.get(r["kind"], 0) + 1
    last = max((r["pts"] for r in rows if r["pts"] is not None), default=None)
    return {"after": out, "after_total": sum(out.values()), "per_second_after_close": per_second, "before": before,
            "last_frame_s_after_close": round(last - t_close, 2) if last is not None else None,
            "other_means_after": [r["mean"] for r in rows if r["pts"] is not None and r["pts"] > t_close + 0.25 and r["kind"] == "other"][:5],
            "means_before": [r["mean"] for r in rows if r["pts"] is not None and r["pts"] <= t_close - 0.25][::60][:5],
            "means_after": [r["mean"] for r in rows if r["pts"] is not None and r["pts"] > t_close + 0.25][::120][:6]}


def editor_check(root, project, name):
    """Does the saved Studio recording open: the app's editor on that project, in the take's own profile."""
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": str(root),
        "CAP_GPUI_RECORDINGS_DIR": str(root / "recordings"),
        "CAP_GPUI_LOG_DIR": str(root / "logs"),
        "CAP_GPUI_NO_MENUS": "1",
        "CAP_GPUI_NO_TRAY": "1",
        "RUST_LOG": "cap_gpui=info,cap_recording=info,cap_editor=info",
        "NO_COLOR": "1",
        "CAP_GPUI_AUTO_EDITOR": str(project),
    })
    path = root / "editor.log"
    handle = open(path, "wb")
    proc = subprocess.Popen([str(APP)], env=env, stdout=handle, stderr=subprocess.STDOUT)
    LIVE.append(proc)
    (OUT / "app.pid").write_text(str(proc.pid))
    out = {"opened": False, "window": None, "seconds": None}
    t0 = time.monotonic()
    while time.monotonic() < t0 + 45 and proc.poll() is None:
        wins = [w for w in windows_of(proc.pid) if "Editor" in w["title"] and w["w"] >= 400]
        if wins:
            out.update({"opened": True, "window": f"\"{wins[0]['title']}\" {wins[0]['w']}x{wins[0]['h']}", "seconds": round(time.monotonic() - t0, 2)})
            break
        time.sleep(0.1)
    time.sleep(5)
    out["alive_after_5s"] = proc.poll() is None
    out["windows"] = [f"\"{w['title']}\" {w['w']}x{w['h']}" for w in windows_of(proc.pid)] if proc.poll() is None else []
    kill_tree(proc)
    handle.close()
    LIVE.clear()
    text = read_log(path)
    out["errors"] = [STAMP.sub("", l.strip()).strip()[:300] for l in text.splitlines() if " ERROR " in l or "panicked" in l][:6]
    out["warnings"] = [STAMP.sub("", l.strip()).strip()[:300] for l in text.splitlines() if " WARN " in l][:6]
    try:
        shutil.copy2(path, LOGS / f"{name}-editor.log")
    except OSError:
        pass
    return out


# ---------------------------------------------------------------- one take

def take(style, mode, index, mic, mock):
    short = "focused" if style == "focusedWindow" else "region"
    name = f"{short}-{mode}-{index:02d}" + ("-mic" if mic else "")
    root = WORK / name
    if root.exists():
        shutil.rmtree(root)
    (root / "recordings").mkdir(parents=True)
    (root / "logs").mkdir()
    general = {
        "serverUrl": mock.url if (mode == "instant" and mock) else "http://127.0.0.1:9",
        "hasCompletedOnboarding": True,
        "hasCompletedStartup": True,
        "recordingCountdown": 0,
        "enableTelemetry": False,
        "theme": "light",
        "postStudioRecordingBehaviour": "showOverlay",
        "windowCaptureStyle": style,
    }
    doc = {"general_settings": general, "recording_start_safety": {"confirmBeforeRecordingWithoutMicrophone": False}}
    if mode == "instant" and mock:
        doc["auth"] = {"secret": {"api_key": mock.api_key}, "user_id": mock.owner, "plan": {"upgraded": True, "manual": True}, "organizations": []}
    (root / "store").write_text(json.dumps(doc))
    title = f"r2win-{name}"
    e = {"name": name, "style": style, "mode": mode, "index": index, "mic": mic, "title": title, "problems": []}
    closef = root / "close-window"
    wproc = subprocess.Popen([sys.executable, A.win, "window", "--title", title, "--close-file", str(closef)],
                             cwd=str(Path(A.win).resolve().parent), stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    LIVE.append(wproc)
    ready = wproc.stdout.readline().strip()
    hwnd = int(ready.split()[1]) if ready.startswith("ready") and len(ready.split()) > 1 else 0
    e["test_window"] = {"ready": ready, "windows": windows_of(wproc.pid)}
    if not hwnd:
        e["problems"].append(f"test window did not come up: {ready[:200]}")
    time.sleep(1.5)
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": str(root),
        "CAP_GPUI_RECORDINGS_DIR": str(root / "recordings"),
        "CAP_GPUI_LOG_DIR": str(root / "logs"),
        "CAP_GPUI_NO_MENUS": "1",
        "CAP_GPUI_NO_TRAY": "1",
        "RUST_LOG": "cap_gpui=info,cap_recording=info,cap_editor=info",
        "NO_COLOR": "1",
        "CAP_GPUI_AUTO_RECORD": f"{mode}:{A.hook_secs}",
        "CAP_GPUI_AUTO_OVERLAY": "window",
        "CAP_GPUI_AUTO_WINDOW": title,
    })
    if not mic:
        env["CAP_GPUI_AUTO_NO_MIC"] = "1"
    path = root / "app.log"
    handle = open(path, "wb")
    proc = subprocess.Popen([str(APP)], env=env, stdout=handle, stderr=subprocess.STDOUT)
    LIVE.append(proc)
    (OUT / "app.pid").write_text(str(proc.pid))
    (OUT / "window.pid").write_text(str(wproc.pid))
    e["launched_utc"] = iso(utcnow())
    m_req = wait_for(path, proc, REQ, 120)
    m_started = wait_for(path, proc, STARTED, 90) if m_req else None
    snaps = {}
    close_utc = None
    if m_started:
        pre_done = False
        placed = 0.0
        while time.monotonic() < m_started + A.close_after:
            now = time.monotonic()
            if not pre_done and now >= m_started + min(2.5, A.close_after / 2):
                e["still_pre"] = still(f"{name}-pre")
                pre_done = True
            if now >= placed + 0.1:
                place_backdrop(proc.pid, hwnd)
                placed = now
            time.sleep(0.02)
        snaps["before_close"] = windows_of(proc.pid)
        closef.write_text("close")
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and (is_window(hwnd) if hwnd else wproc.poll() is None):
            time.sleep(0.005)
        close_utc = utcnow()
        m_close = time.monotonic()
        place_backdrop(proc.pid, 0)
        e["window_gone"] = not is_window(hwnd) if hwnd else wproc.poll() is not None
        if not e["window_gone"]:
            e["problems"].append("the test window did not close within 5 s")
        shots = [(3.0, "3s"), (min(13.0, A.wait - 2), "13s")]
        end_seen = None
        stop_seen = None
        while time.monotonic() < m_close + A.wait:
            now = time.monotonic()
            if shots and now >= m_close + shots[0][0]:
                tag = shots.pop(0)[1]
                snaps[f"after_{tag}"] = windows_of(proc.pid)
                e[f"still_{tag}"] = still(f"{name}-{tag}")
            text = read_log(path)
            if end_seen is None and any(n in text for n in END_LINES):
                end_seen = now
            if stop_seen is None and STOP in text.split(STARTED, 1)[-1]:
                stop_seen = now
            if proc.poll() is not None:
                break
            place_backdrop(proc.pid, 0)
            time.sleep(0.1)
        if end_seen is None:
            wait_for(path, proc, STOP, A.hook_secs + 30)
            deadline = time.monotonic() + 90
            while time.monotonic() < deadline:
                if any(n in read_log(path) for n in END_LINES) or proc.poll() is not None:
                    break
                time.sleep(0.1)
        time.sleep(3)
        snaps["at_end"] = windows_of(proc.pid) if proc.poll() is None else []
        e["still_end"] = still(f"{name}-end")
    else:
        e["problems"].append("the take never started" if m_req else "the hook never asked for a start")
    e["exit_before_kill"] = proc.poll()
    e["alive_at_end"] = proc.poll() is None
    finish_stills()
    kill_tree(proc)
    handle.close()
    if wproc.poll() is None:
        closef.write_text("close")
        try:
            wproc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            kill_tree(wproc)
    LIVE.clear()
    try:
        shutil.copy2(path, LOGS / f"{name}.log")
        for f in (root / "logs").rglob("*"):
            if f.is_file():
                shutil.copy2(f, LOGS / f"{name}-{f.name}")
    except OSError:
        pass

    text = read_log(path)
    l_req = first_line(text, [REQ])
    l_started = first_line(text, [STARTED], after=REQ)
    l_stop = first_line(text, [STOP], after=REQ)
    l_end = first_line(text, END_LINES, after=STARTED) if l_started else None
    t_started = stamp_of(l_started) if l_started else None
    t_stop = stamp_of(l_stop) if l_stop else None
    t_end = stamp_of(l_end) if l_end else None
    e["lines"] = {"req": l_req and l_req.strip()[:300], "started": l_started and l_started.strip()[:300],
                  "stop": l_stop and l_stop.strip()[:300], "end": l_end and l_end.strip()[:400]}
    e["close_utc"] = iso(close_utc)
    if close_utc and t_started:
        e["close_s_after_started"] = round((close_utc - t_started).total_seconds(), 2)
    if close_utc and t_stop:
        e["stop_request_s_after_close"] = round((t_stop - close_utc).total_seconds(), 2)
    if close_utc and t_end:
        e["end_s_after_close"] = round((t_end - close_utc).total_seconds(), 2)
    e["ended_by_itself"] = bool(t_end and (t_stop is None or t_end < t_stop))
    e["end_kind"] = next((n for n in END_LINES if l_end and n in l_end), None)
    after_close = []
    for line in text.splitlines():
        t = stamp_of(line)
        if t and close_utc and t >= close_utc and (" WARN " in line or " ERROR " in line or WATCH.search(line) or any(n in line for n in END_LINES)):
            after_close.append(f"+{(t - close_utc).total_seconds():.2f}s " + STAMP.sub("", line.strip()).strip()[:330])
    e["log_after_close"] = after_close[:40]
    e["errors_before_close"] = [STAMP.sub("", l.strip()).strip()[:300] for l in text.splitlines()
                                if (" ERROR " in l or "panicked" in l) and (not close_utc or (stamp_of(l) and stamp_of(l) < close_utc))][:8]
    e["capture_lines"] = [STAMP.sub("", l.strip()).strip()[:260] for l in text.splitlines() if "window_only" in l or "Screen capture configured" in l or "window capture" in l.lower()][:6]
    e["windows"] = snaps
    finish_stills()
    for tag in ("pre", "3s", "13s", "end"):
        s = e.get(f"still_{tag}") or {}
        e[f"ocr_{tag}"] = ocr(s.get("file"))

    projects = sorted(p for p in (root / "recordings").glob("*") if p.is_dir())
    e["projects"] = [p.name for p in projects]
    if projects:
        project = projects[-1]
        try:
            meta = json.loads((project / "recording-meta.json").read_text())
        except Exception:  # noqa: BLE001
            meta = None
        status = None
        if isinstance(meta, dict):
            status = meta.get("status")
            if status is None and isinstance(meta.get("studio"), dict):
                status = meta["studio"].get("status")
        e["status"] = status
        e["meta_keys"] = sorted(meta.keys()) if isinstance(meta, dict) else None
        try:
            e["instant_upload"] = json.loads((project / "instant-upload.json").read_text())
        except Exception:  # noqa: BLE001
            e["instant_upload"] = None
        files = {}
        for f in sorted(project.rglob("*")):
            if f.is_file():
                files[str(f.relative_to(project)).replace("\\", "/")] = f.stat().st_size
        e["files"] = dict(list(files.items())[:80])
        e["file_count"] = len(files)
        e["video"] = []
        for label, vpath in videos_of(project):
            fr = frames_of(vpath)
            rows = fr.pop("rows")
            v = {"file": label, **fr}
            if close_utc and t_started:
                first = next((r["pts"] for r in rows if r["pts"] is not None), 0.0) or 0.0
                v["first_pts"] = first
                v.update(count_after(rows, first + (close_utc - t_started).total_seconds()))
            e["video"].append(v)
        if mode == "studio" and (WIN or os.environ.get("R2_EDITOR_TEST") == "1"):
            try:
                e["editor"] = editor_check(root, project, name)
            except Exception as error:  # noqa: BLE001
                e["editor"] = {"opened": False, "error": str(error)[:300]}
        e["audio"] = {}
        for a in sorted(project.rglob("*.ogg")) + sorted(project.rglob("*.m4a")):
            d = ffprobe_json(["-show_entries", "format=duration"], a)
            e["audio"][str(a.relative_to(project)).replace("\\", "/")] = (d.get("format") or {}).get("duration")
    else:
        e["problems"].append("no project folder")
    RESULTS["takes"].append(e)
    save()
    v0 = (e.get("video") or [{}])[0]
    log(name, "started" if l_started else "NOT STARTED", "| ended by itself" if e["ended_by_itself"] else "| ran until Stop",
        f"end +{e.get('end_s_after_close')}s {e.get('end_kind')}", "| status", json.dumps(e.get("status")),
        "| after close", json.dumps(v0.get("after")), v0.get("per_second_after_close"), "| problems", e["problems"])
    return e


def main():
    if not APP.is_file():
        RESULTS["notes"].append(f"app missing: {APP}")
        save()
        return 2
    modes = [m for m in A.modes.split(",") if m]
    mock = None
    if "instant" in modes:
        if A.harness and Path(A.harness).is_file():
            try:
                mock = Mock()
                RESULTS["notes"].append(f"mock server up at {mock.url}")
            except Exception as error:  # noqa: BLE001
                RESULTS["notes"].append(f"Instant NOT RUN: {str(error)[:600]}")
                modes = [m for m in modes if m != "instant"]
        else:
            RESULTS["notes"].append("Instant NOT RUN: no harness given (Instant needs a signed-in profile; the rig only has the local mock server)")
            modes = [m for m in modes if m != "instant"]
    save()
    backdrop = None
    if A.backdrop:
        stopf = OUT / "backdrop-stop"
        if stopf.exists():
            stopf.unlink()
        backdrop = subprocess.Popen([sys.executable, A.win, "backdrop", "--stop-file", str(stopf)], cwd=str(Path(A.win).resolve().parent),
                                    stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        ready = backdrop.stdout.readline().strip()
        RESULTS["notes"].append("backdrop: " + ready[:200])
        if ready.startswith("ready") and len(ready.split()) > 1 and ready.split()[1].isdigit():
            BACKDROP["hwnd"] = int(ready.split()[1])
        (OUT / "backdrop.pid").write_text(str(backdrop.pid))
        time.sleep(1.5)
    try:
        plan = [(style, mode, i + 1, False) for style in A.styles.split(",") for mode in modes for i in range(A.takes)]
        plan += [(style, "studio", 90 + i + 1, True) for style in A.styles.split(",") for i in range(A.mic_extra) if "studio" in modes]
        for style, mode, index, mic in plan:
            if (OUT / "STOP").exists():
                RESULTS["notes"].append("stopped by the STOP file")
                break
            try:
                take(style, mode, index, mic, mock)
            except Exception as error:  # noqa: BLE001
                import traceback
                RESULTS["notes"].append(f"take {style} {mode} {index} crashed in the driver: {traceback.format_exc()[-900:]}")
                for p in LIVE:
                    kill_tree(p)
                LIVE.clear()
                save()
            time.sleep(2)
    finally:
        if backdrop:
            (OUT / "backdrop-stop").write_text("stop")
            try:
                backdrop.wait(timeout=10)
            except subprocess.TimeoutExpired:
                kill_tree(backdrop)
        if mock:
            RESULTS["mock"] = mock.finish()
        RESULTS["finished"] = iso(utcnow())
        save()
    return 0


if __name__ == "__main__":
    sys.exit(main())
