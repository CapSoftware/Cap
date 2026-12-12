"""Record the primary display with an installed Cap build (Studio mode, no
mic), then open the recording in the same build's editor and export it, and
check the export with ffprobe.

usage: release_record.py <Cap executable> <work dir> [seconds]
"""

import json
import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path

FFPROBE = shutil.which("ffprobe")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def sandbox(folder):
    env = dict(os.environ)
    for key, sub in {
        "CAP_GPUI_APP_DATA_DIR": "data",
        "CAP_GPUI_LOG_DIR": "logs",
        "CAP_GPUI_RECORDINGS_DIR": "recordings",
        "CAP_GPUI_UPDATE_STAGING_DIR": "updates",
    }.items():
        (folder / sub).mkdir(parents=True, exist_ok=True)
        env[key] = str(folder / sub)
    server = "http://127.0.0.1:9"
    store = {
        "general_settings": {
            "enableNotifications": False, "enableTelemetry": False,
            "autoCheckForUpdates": False, "updateDownloadPolicy": "never",
            "serverUrl": server, "hasCompletedOnboarding": True,
            "hasCompletedStartup": True, "recordingCountdown": 0,
        },
        "recording_start_safety": {"confirmBeforeRecordingWithoutMicrophone": False},
    }
    (folder / "data" / "store").write_text(json.dumps(store))
    env.update(
        CAP_GPUI_TAURI_STORE=str(folder / "data" / "store"), CAP_SERVER_URL=server,
        CAP_DISABLE_STORED_AUTH="1", CAP_GPUI_NO_TRAY="1", CAP_GPUI_NO_MENUS="1",
        CAP_GPUI_AUTO_NO_MIC="1", CAP_GPUI_MUTE_AUDIO="1", NO_COLOR="1",
        RUST_LOG="cap_gpui=info,cap_recording=info,cap_rendering=info",
    )
    return env


def run_until(exe, env, folder, log_name, done, deadline_secs):
    log = folder / log_name
    with log.open("wb") as stream:
        process = subprocess.Popen([exe], env=env, cwd=folder, stdin=subprocess.DEVNULL,
                                   stdout=stream, stderr=subprocess.STDOUT)
    try:
        deadline = time.monotonic() + deadline_secs
        while True:
            data = log.read_text(errors="replace")
            for extra in (folder / "logs").glob("cap-gpui.log*"):
                data += extra.read_text(errors="replace")
            bad = re.search(r"panicked at|recording failed to start.*|editor export failed.*", data)
            require(not bad, f"Cap failed: {bad.group(0) if bad else ''}")
            match = re.search(done, data)
            if match:
                return match, data
            require(process.poll() is None, f"Cap exited with code {process.returncode}")
            require(time.monotonic() < deadline, f"Timed out waiting for /{done}/")
            time.sleep(0.5)
    except Exception:
        print(log.read_text(errors="replace")[-6000:], file=sys.stderr)
        raise
    finally:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                process.kill()


def main():
    exe = Path(sys.argv[1]).resolve(strict=True)
    work = Path(sys.argv[2]).resolve()
    seconds = int(sys.argv[3]) if len(sys.argv) > 3 else 6
    require(FFPROBE, "ffprobe must be on PATH")

    rec = work / "record"
    env = sandbox(rec)
    env["CAP_GPUI_AUTO_RECORD"] = f"studio:{seconds}"
    match, data = run_until(exe, env, rec, "record.log", r'recording finished dir=("?)([^\n"]+)\1', 120 + seconds)
    project = Path(match.group(2).strip())
    if not project.is_absolute() or not project.exists():
        project = next((rec / "recordings").glob("*.cap"))
    print(f"Recorded {project}", flush=True)
    meta = json.loads((project / "recording-meta.json").read_text())
    print("recording-meta status:", json.dumps(meta.get("status")), flush=True)
    files = sorted(p for p in project.rglob("*") if p.is_file())
    for p in files:
        print(f"  {p.relative_to(project)}  {p.stat().st_size}", flush=True)
    require(any(p.suffix in (".mp4", ".m4s") and p.stat().st_size > 10_000 for p in files), "No video in the recording")

    edit = work / "edit"
    env = sandbox(edit)
    output = work / "export.mp4"
    env.update(CAP_GPUI_AUTO_EDITOR=str(project), CAP_GPUI_AUTO_PLAYBACK="2", CAP_GPUI_AUTO_EXPORT=str(output))
    run_until(exe, env, edit, "edit.log", r"editor export completed path=", 300)
    raw = subprocess.check_output([FFPROBE, "-v", "error", "-select_streams", "v:0", "-show_entries",
                                   "stream=width,height,avg_frame_rate,duration,nb_frames", "-of", "json", output])
    (stream,) = json.loads(raw)["streams"]
    print("export:", stream, flush=True)
    duration = float(stream["duration"])
    require(abs(duration - seconds) <= 2.0, f"Export is {duration}s for a {seconds}s recording")
    require(int(stream["nb_frames"]) >= 15 * seconds, "Too few exported frames")
    print("RECORD AND EXPORT PASS", flush=True)


if __name__ == "__main__":
    main()
