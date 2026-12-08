"""r2editor.py: round 2 row for PR 5044, what the app's editor does on a machine with no GPU when dxcompiler.dll
and dxil.dll are missing beside the app, on two builds (the frozen head and the PR head).

python -I -u r2editor.py --frozen-dir <bin folder> --pr-dir <bin folder> --out <dir> [--project <.cap folder>]
                         [--tries 3] [--timeout 180] [--record-first 0] [--ocr <r2ocr.ps1>] [--stop-rule 1]

The two given folders are the rig's OWN copies of the two apps and are only read. For each, a copy without the two
DLLs is made under <out>\\apps. Cases, in order:
  1   frozen, intact folder: open the recording in the editor (control)
  2   frozen, without the two files, <tries> opens
      (stop rule: if every one of them draws the editor like case 1, the job stops here and says so)
  3   PR, intact folder
  3L  PR, intact folder, with the Library window on its Recordings page (control for 4L)
  4   PR, without the two files, <tries> opens
  4L  PR, without the two files, with the Library window: is the recording still listed after the editor refused
  5   PR, recovery: the two files copied back into that same folder, open again
Each open: a fresh copy of the project in a throwaway profile, the release hooks CAP_GPUI_AUTO_EDITOR and
CAP_GPUI_AUTO_PLAYBACK, a hard timeout. Recorded: editor window up or not, playback reached or not, the editor's
own failure line, crash (exit code) or hang, the renderer lines of the log, and for every window the app shows at
the end a still (kept in <out>\\stills, never pulled) reduced on the box to numbers and to the text the rig's OCR
reads, with the difference of the editor window from the control's.
Writes <out>\\results.json after every open and <out>\\driver.pid; stops between opens when <out>\\STOP exists.
Console session only."""
import argparse
import ctypes
import hashlib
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
ap.add_argument("--frozen-dir", required=True)
ap.add_argument("--pr-dir", required=True)
ap.add_argument("--out", required=True)
ap.add_argument("--project", default="")
ap.add_argument("--tries", type=int, default=3)
ap.add_argument("--timeout", type=float, default=180.0)
ap.add_argument("--play-secs", type=int, default=10)
ap.add_argument("--after-error", type=float, default=30.0)
ap.add_argument("--record-first", type=int, default=0)
ap.add_argument("--ocr", default="")
ap.add_argument("--stop-rule", type=int, default=1)
A = ap.parse_args()

OUT = Path(A.out).resolve()
WORK = OUT / "work"
STILLS = OUT / "stills"
LOGS = OUT / "logs"
APPS = OUT / "apps"
for d in (WORK, STILLS, LOGS, APPS):
    d.mkdir(parents=True, exist_ok=True)
(OUT / "driver.pid").write_text(str(os.getpid()))
WIN = sys.platform == "win32"
EXE = "cap-gpui.exe" if WIN else "cap-gpui"
DLLS = ("dxcompiler.dll", "dxil.dll")
STAMP = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)Z")
SW, SH = 160, 90
PREVIEW = (0.15, 0.08, 0.85, 0.62)
FAILED = "editor project failed to open"


def utcnow():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


RESULTS = {"started": utcnow(), "args": vars(A), "opens": [], "notes": [], "folders": {}}
LIVE = []
CONTROL = {}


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


def sha16(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()[:16].upper()


def folder_facts(d):
    d = Path(d)
    return {"dir": str(d), "exe_sha256": sha16(d / EXE) if (d / EXE).is_file() else None,
            "dlls": {x: (d / x).exists() for x in DLLS}, "files": len([p for p in d.iterdir() if p.is_file()]) if d.is_dir() else 0}


def windows_of(pid):
    if not WIN:
        return []
    user32 = ctypes.windll.user32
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
                found.append({"hwnd": hwnd, "title": buf.value, "x": rect.left, "y": rect.top, "w": w, "h": h,
                              "hung": bool(user32.IsHungAppWindow(hwnd))})
        return True

    user32.EnumWindows(top, 0)
    return found


def raise_window(hwnd):
    if WIN:
        ctypes.windll.user32.SetWindowPos(wintypes.HWND(hwnd), wintypes.HWND(0), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0010)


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
    path = STILLS / f"{name}.png"
    try:
        subprocess.run(["ffmpeg", "-loglevel", "error", "-y", "-f", "gdigrab", "-framerate", "1", "-i", "desktop", "-frames:v", "1", str(path)],
                       capture_output=True, timeout=40)
    except Exception:  # noqa: BLE001
        return None
    return path if path.exists() else None


def cut(path, rect, name):
    """The window's part of a still as its own file (for the OCR) and as SW x SH rgb bytes."""
    x, y = max(0, rect["x"]), max(0, rect["y"])
    w, h = rect["w"] - (x - rect["x"]), rect["h"] - (y - rect["y"])
    crop = f"crop='min({w},iw-{x})':'min({h},ih-{y})':{x}:{y}"
    part = STILLS / f"{name}.png"
    raw = None
    try:
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", str(path), "-vf", crop, "-frames:v", "1", str(part)], capture_output=True, timeout=60)
        run = subprocess.run(["ffmpeg", "-v", "error", "-i", str(path), "-vf", crop + f",scale={SW}:{SH}:flags=area", "-frames:v", "1",
                              "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True, timeout=60)
        raw = run.stdout if len(run.stdout) == SW * SH * 3 else None
    except Exception:  # noqa: BLE001
        pass
    return (part if part.exists() else None), raw


def describe(raw, box=None):
    x0, y0, x1, y1 = box or (0.0, 0.0, 1.0, 1.0)
    n = white = black = grey = colour = 0
    sums = [0, 0, 0]
    for yy in range(int(y0 * SH), int(y1 * SH)):
        for xx in range(int(x0 * SW), int(x1 * SW)):
            i = (yy * SW + xx) * 3
            r, g, b = raw[i], raw[i + 1], raw[i + 2]
            n += 1
            sums[0] += r
            sums[1] += g
            sums[2] += b
            if min(r, g, b) > 235:
                white += 1
            elif max(r, g, b) < 24:
                black += 1
            elif max(r, g, b) - min(r, g, b) > 40:
                colour += 1
            else:
                grey += 1
    if not n:
        return None
    return {"mean": [round(s / n) for s in sums], "white_pct": round(100 * white / n, 1), "black_pct": round(100 * black / n, 1),
            "coloured_pct": round(100 * colour / n, 1), "grey_pct": round(100 * grey / n, 1)}


def difference(a, b, box=None):
    x0, y0, x1, y1 = box or (0.0, 0.0, 1.0, 1.0)
    total = n = far = 0
    for yy in range(int(y0 * SH), int(y1 * SH)):
        for xx in range(int(x0 * SW), int(x1 * SW)):
            i = (yy * SW + xx) * 3
            d = abs(a[i] - b[i]) + abs(a[i + 1] - b[i + 1]) + abs(a[i + 2] - b[i + 2])
            total += d
            n += 1
            if d > 60:
                far += 1
    return {"mean_abs_per_channel": round(total / (3 * n), 2), "pixels_far_pct": round(100 * far / n, 1)} if n else None


def ocr(path):
    if not A.ocr or not path or not Path(path).exists():
        return None
    try:
        run = subprocess.run(["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", A.ocr, "-Path", str(path)],
                             capture_output=True, text=True, timeout=90)
        return {"rc": run.returncode, "lines": [l.strip() for l in run.stdout.splitlines() if l.strip()][:80]}
    except Exception as error:  # noqa: BLE001
        return {"rc": -1, "lines": [], "err": str(error)[:200]}


def base_env(root):
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": str(root),
        "CAP_GPUI_RECORDINGS_DIR": str(root / "recordings"),
        "CAP_GPUI_LOG_DIR": str(root / "logs"),
        "CAP_GPUI_NO_MENUS": "1",
        "CAP_GPUI_NO_TRAY": "1",
        "RUST_LOG": "cap_gpui=info,cap_recording=info,cap_editor=info,cap_rendering=debug",
        "NO_COLOR": "1",
    })
    return env


def profile(name):
    root = WORK / name
    if root.exists():
        shutil.rmtree(root)
    (root / "recordings").mkdir(parents=True)
    (root / "logs").mkdir()
    (root / "store").write_text(json.dumps({
        "general_settings": {"serverUrl": "http://127.0.0.1:9", "enableNotifications": False, "hasCompletedOnboarding": True,
                             "hasCompletedStartup": True, "recordingCountdown": 0, "enableTelemetry": False, "theme": "light",
                             "postStudioRecordingBehaviour": "doNothing"},
        "recording_start_safety": {"confirmBeforeRecordingWithoutMicrophone": False},
    }))
    return root


def record_project(bin_dir):
    """A short Studio take of the screen with an intact app, for a rig that has no project at hand."""
    root = profile("source")
    env = base_env(root)
    env.update({"CAP_GPUI_AUTO_RECORD": "studio:8", "CAP_GPUI_AUTO_NO_MIC": "1"})
    path = root / "app.log"
    handle = open(path, "wb")
    proc = subprocess.Popen([str(bin_dir / EXE)], env=env, stdout=handle, stderr=subprocess.STDOUT)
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
    projects = sorted(p for p in (root / "recordings").glob("*.cap") if p.is_dir())
    RESULTS["notes"].append(f"source take: finished={done}, projects={[p.name for p in projects]}")
    return projects[-1] if projects else None


def one(case, label, bin_dir, index, project, library=False, plain=False):
    name = f"case{case}-{index:02d}"
    root = profile(name)
    dest = root / "recordings" / project.name
    shutil.copytree(project, dest)
    env = base_env(root)
    if not plain:
        env.update({"CAP_GPUI_AUTO_EDITOR": str(dest), "CAP_GPUI_AUTO_PLAYBACK": str(A.play_secs)})
    if library:
        env["CAP_GPUI_AUTO_LIBRARY"] = "recordings"
    path = root / "app.log"
    handle = open(path, "wb")
    e = {"name": name, "case": case, "label": label, "index": index, "library": library, "exe": str(bin_dir / EXE),
         "dlls_beside": {d: (bin_dir / d).exists() for d in DLLS}, "launched_utc": utcnow()}
    proc = subprocess.Popen([str(bin_dir / EXE)], env=env, stdout=handle, stderr=subprocess.STDOUT, cwd=str(bin_dir))
    LIVE.append(proc)
    (OUT / "app.pid").write_text(str(proc.pid))
    t0 = time.monotonic()
    t_window = t_play = t_report = t_error = None
    hung_seen = 0
    until = t0 + 20 if plain else None
    e["plain_start"] = plain
    while time.monotonic() < t0 + A.timeout and proc.poll() is None:
        now = time.monotonic()
        wins = windows_of(proc.pid)
        if t_window is None and any("Editor" in w["title"] and w["w"] >= 400 for w in wins):
            t_window = now
        if any(w["hung"] for w in wins):
            hung_seen += 1
        text = read_log(path)
        if t_play is None and "auto playback: playing" in text:
            t_play = now
        if t_report is None and "playback fps=" in text:
            t_report = now
            until = now + 3
        if t_error is None and FAILED in text:
            t_error = now
            until = now + A.after_error
        if until is not None and now >= until:
            break
        time.sleep(0.2)
    e["seconds"] = round(time.monotonic() - t0, 1)
    e["editor_window_s"] = round(t_window - t0, 2) if t_window else None
    e["playing_s"] = round(t_play - t0, 2) if t_play else None
    e["playback_report_s"] = round(t_report - t0, 2) if t_report else None
    e["editor_failed_s"] = round(t_error - t0, 2) if t_error else None
    e["hung_polls"] = hung_seen
    e["exit_code"] = proc.poll()
    e["alive_at_end"] = proc.poll() is None
    if e["exit_code"] is not None:
        e["outcome"] = f"CRASH or exit: the app ended by itself after {e['seconds']} s, exit code {e['exit_code']} (0x{e['exit_code'] & 0xFFFFFFFF:08X})"
    elif plain:
        wins = windows_of(proc.pid)
        e["outcome"] = (f"plain start: app running after {e['seconds']:.0f} s, {len(wins)} window(s) up, "
                        + ("a window HUNG" if any(w["hung"] for w in wins) else "none hung"))
    elif t_report is not None:
        e["outcome"] = "editor up, playback ran to its report"
    elif t_error is not None:
        e["outcome"] = f"the editor refused the recording with a message; app still running {A.after_error:.0f} s later"
    elif t_window is None:
        e["outcome"] = f"HANG: no editor window within {A.timeout:.0f} s, app still running"
    elif t_play is None:
        e["outcome"] = f"HANG: editor window up, playback never started within {A.timeout:.0f} s"
    else:
        e["outcome"] = f"HANG: playback started, no report within {A.timeout:.0f} s"

    e["windows"] = []
    if proc.poll() is None:
        for i, w in enumerate(sorted(windows_of(proc.pid), key=lambda w: -w["w"] * w["h"])):
            if w["w"] < 200 or w["h"] < 100:
                continue
            raise_window(w["hwnd"])
            time.sleep(0.6)
            shot = grab(f"{name}-win{i}-screen")
            entry = {"title": w["title"], "x": w["x"], "y": w["y"], "w": w["w"], "h": w["h"], "hung": w["hung"], "still": str(shot) if shot else None}
            if shot:
                part, raw = cut(shot, w, f"{name}-win{i}")
                entry["part"] = str(part) if part else None
                if raw is not None:
                    entry["whole"] = describe(raw)
                    if "Editor" in w["title"]:
                        entry["preview_area"] = describe(raw, PREVIEW)
                        build = "frozen" if label.startswith("frozen") else "pr"
                        if case in ("1", "3"):
                            CONTROL.setdefault(case, raw)
                        for ref_case in ("1", "3"):
                            ref = CONTROL.get(ref_case)
                            if ref is not None and ref is not raw:
                                entry[f"vs_case{ref_case}_window"] = difference(raw, ref)
                                entry[f"vs_case{ref_case}_preview_area"] = difference(raw, ref, PREVIEW)
                        entry["build"] = build
                entry["ocr"] = ocr(part or shot)
            e["windows"].append(entry)
    e["window_titles_at_end"] = [f"\"{w['title']}\" {w['w']}x{w['h']}" + (" HUNG" if w["hung"] else "") for w in windows_of(proc.pid)] if proc.poll() is None else []
    kill_tree(proc)
    handle.close()
    LIVE.clear()
    try:
        shutil.copy2(path, LOGS / f"{name}.log")
    except OSError:
        pass
    lines = read_log(path).splitlines()

    def pick(pattern, limit=6, width=420):
        rx = re.compile(pattern)
        seen = []
        for l in lines:
            if rx.search(l):
                bare = STAMP.sub("", l.strip()).strip()[:width]
                if bare not in seen:
                    seen.append(bare)
        return seen[:limit]

    e["adapter_lines"] = pick(r"Using (hardware GPU|software) adapter|Could not create a rendering device|No GPU adapter|adapter_name")
    e["compiler_lines"] = pick(r"bundled DXC|Bundled DXC|FXC")
    e["failed_lines"] = pick(FAILED, 3, 700)
    e["decoder_lines"] = pick(r"using .* decoder|MediaFoundation decoder|software decoding", 4)
    e["pipeline_lines"] = pick(r"composite pipeline", 3)
    e["playback_lines"] = pick(r"playback fps=", 2)
    e["errors"] = pick(r" ERROR |panicked", 10, 700)
    e["warnings"] = pick(r" WARN ", 10)
    try:
        meta = json.loads((dest / "recording-meta.json").read_text())
        e["recording_name"] = meta.get("pretty_name") or meta.get("prettyName") or project.stem
    except Exception:  # noqa: BLE001
        e["recording_name"] = project.stem
    if library:
        words = [w for w in re.split(r"[^A-Za-z0-9]+", str(e["recording_name"])) if len(w) >= 4]
        hits = []
        for w in e["windows"]:
            for line in ((w.get("ocr") or {}).get("lines") or []):
                if any(word.lower() in line.lower() for word in words):
                    hits.append(f"{w['title'] or 'untitled window'}: {line}")
        e["recording_listed_lines"] = hits[:8]
        e["recording_name_words"] = words
    RESULTS["opens"].append(e)
    save()
    ed = next((w for w in e["windows"] if "Editor" in w["title"]), {})
    log(name, label, "|", e["outcome"], "| window", e["editor_window_s"], "playing", e["playing_s"], "failed", e["editor_failed_s"],
        "| compiler", (e["compiler_lines"] or ["none"])[0][:80], "| preview", ed.get("preview_area"), "| vs case 1", ed.get("vs_case1_preview_area"))
    return e


def draws_like_control(e):
    ed = next((w for w in e.get("windows") or [] if "Editor" in w["title"]), None)
    d = (ed or {}).get("vs_case1_preview_area")
    return bool(e.get("playback_report_s") and d and d["mean_abs_per_channel"] < 8 and d["pixels_far_pct"] < 10)


def main():
    frozen, pr = Path(A.frozen_dir).resolve(), Path(A.pr_dir).resolve()
    for label, d in (("frozen", frozen), ("pr", pr)):
        if not (d / EXE).is_file():
            RESULTS["notes"].append(f"{label} app missing: {d / EXE}")
            save()
            return 2
        RESULTS["folders"][label] = folder_facts(d)
        if not all(RESULTS["folders"][label]["dlls"].values()):
            RESULTS["notes"].append(f"the {label} folder itself lacks a DLL; its intact case is not a control")
    nodxc = {}
    for label, d in (("frozen", frozen), ("pr", pr)):
        copy = APPS / f"{label}-nodxc" / "bin"
        if copy.parent.exists():
            shutil.rmtree(copy.parent)
        shutil.copytree(d, copy)
        for x in DLLS:
            if (copy / x).exists():
                (copy / x).unlink()
        nodxc[label] = copy
        RESULTS["folders"][f"{label}-nodxc"] = folder_facts(copy)
    save()
    project = Path(A.project) if A.project else None
    if A.record_first or not (project and project.is_dir()):
        if project and not project.is_dir():
            RESULTS["notes"].append(f"project not found: {project}")
        project = record_project(frozen)
    if not project:
        RESULTS["notes"].append("no project to open")
        save()
        return 3
    RESULTS["project"] = {"path": str(project), "files": len([p for p in project.rglob("*") if p.is_file()])}
    save()
    plan = [("1", "frozen, intact folder", frozen, 1, False)]
    plan += [("2", "frozen, without the two files", nodxc["frozen"], A.tries, False), ("stop-rule", "", None, 0, False)]
    plan += [("3", "PR, intact folder", pr, 1, False), ("3L", "PR, intact folder, Library open", pr, 1, True)]
    plan += [("4", "PR, without the two files", nodxc["pr"], A.tries, False), ("4L", "PR, without the two files, Library open", nodxc["pr"], 1, True)]
    plan += [("4M", "PR, without the two files, plain start (main window)", nodxc["pr"], 1, "plain"),
             ("2M", "frozen, without the two files, plain start (main window)", nodxc["frozen"], 1, "plain")]
    plan += [("restore", "", None, 0, False), ("5", "PR, recovery: the two files copied back", nodxc["pr"], 1, False)]
    rc = 0
    try:
        for case, label, d, count, library in plan:
            if case == "stop-rule":
                twos = [e for e in RESULTS["opens"] if e["case"] == "2"]
                RESULTS["case2_draws_like_case1"] = [draws_like_control(e) for e in twos]
                if twos and all(RESULTS["case2_draws_like_case1"]):
                    RESULTS["stop"] = "THE FROZEN HEAD DRAWS THE EDITOR LIKE THE CONTROL WITHOUT THE TWO FILES"
                    save()
                    log(RESULTS["stop"])
                    if A.stop_rule:
                        rc = 10
                        break
                save()
                continue
            if case == "restore":
                for x in DLLS:
                    shutil.copy2(pr / x, nodxc["pr"] / x)
                RESULTS["folders"]["pr-nodxc after the files were copied back"] = folder_facts(nodxc["pr"])
                save()
                continue
            for i in range(count):
                if (OUT / "STOP").exists():
                    RESULTS["notes"].append("stopped by the STOP file")
                    return 4
                try:
                    one(case, label, d, i + 1, project, library is True, library == "plain")
                except Exception:  # noqa: BLE001
                    import traceback
                    RESULTS["notes"].append(f"open {case} {i + 1} crashed in the driver: {traceback.format_exc()[-900:]}")
                    for p in LIVE:
                        kill_tree(p)
                    LIVE.clear()
                    save()
                time.sleep(2)
    finally:
        RESULTS["folders_at_end"] = {"frozen": folder_facts(frozen), "pr": folder_facts(pr)}
        RESULTS["finished"] = utcnow()
        save()
    return rc


if __name__ == "__main__":
    sys.exit(main())
