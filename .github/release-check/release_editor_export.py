"""Open a two-clip project in an installed Cap build, play it, export it, and
check every exported frame. Adapted from scripts/verify/windows-desktop-export.py
so it runs against the installed, signed release on macOS, Windows and Linux.

usage: release_editor_export.py <Cap executable> <work dir> [trials]
"""

import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import time
from fractions import Fraction
from pathlib import Path

PLATFORM = {"Darwin": "MacOS", "Windows": "Windows", "Linux": "Linux"}[platform.system()]
FFMPEG = shutil.which("ffmpeg")
FFPROBE = shutil.which("ffprobe")


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def create_project(folder, platform_name=None):
    project = folder / "recordings" / "Test.cap"
    segments, clips, sources = [], [], {}
    for index, colors in enumerate([("red", "lime"), ("blue", "yellow")]):
        path = project / "content" / "segments" / f"segment-{index}" / "display.mp4"
        path.parent.mkdir(parents=True)
        inputs = []
        for color in colors:
            inputs += ["-f", "lavfi", "-i", f"color={color}:s=640x360:r=30:d=1"]
        subprocess.run(
            [FFMPEG, "-nostdin", "-v", "error", *inputs, "-filter_complex",
             "[0:v][1:v]concat=n=2:v=1:a=0", "-c:v", "libx264", "-pix_fmt", "yuv420p", path],
            check=True, timeout=60,
        )
        sources[path] = digest(path)
        segments.append({"display": {"path": path.relative_to(project).as_posix(), "fps": 30, "start_time": 0.0}})
        clips.append({"recordingSegment": index, "start": 0, "end": 2, "timescale": 1})
    meta = {"platform": platform_name or PLATFORM, "pretty_name": "Test", "sharing": None,
            "segments": segments, "status": {"status": "Complete"}}
    (project / "recording-meta.json").write_text(json.dumps(meta))
    (project / "project-config.json").write_text(
        json.dumps({"timeline": {"segments": clips, "zoomSegments": []}}))
    return project, sources


def editor_env(folder):
    env = dict(os.environ)
    for key, subdir in {
        "CAP_GPUI_APP_DATA_DIR": "data",
        "CAP_GPUI_LOG_DIR": "logs",
        "CAP_GPUI_RECORDINGS_DIR": "recordings",
        "CAP_GPUI_UPDATE_STAGING_DIR": "updates",
    }.items():
        path = folder / subdir
        path.mkdir(exist_ok=True)
        env[key] = str(path)
    store = folder / "data" / "store"
    server = "http://127.0.0.1:9"
    settings = {
        "enableNotifications": False, "enableTelemetry": False,
        "autoCheckForUpdates": False, "updateDownloadPolicy": "never",
        "serverUrl": server, "hasCompletedOnboarding": True, "hasCompletedStartup": True,
    }
    store.write_text(json.dumps({"general_settings": settings}))
    env.update(
        CAP_GPUI_TAURI_STORE=str(store), CAP_SERVER_URL=server, CAP_DISABLE_STORED_AUTH="1",
        CAP_GPUI_NO_TRAY="1", CAP_GPUI_NO_MENUS="1", CAP_GPUI_MUTE_AUDIO="1",
        RUST_LOG="cap_gpui=info,cap_rendering=info,cap_video_decode=info", NO_COLOR="1",
    )
    return env


def check_output(path):
    raw = subprocess.check_output(
        [FFPROBE, "-v", "error", "-select_streams", "v:0", "-show_entries",
         "stream=avg_frame_rate,duration,nb_frames", "-of", "json", path], timeout=30)
    (stream,) = json.loads(raw)["streams"]
    fps = Fraction(stream["avg_frame_rate"])
    frames = int(stream["nb_frames"])
    require(fps in (30, 60) and abs(frames - 4 * fps) <= 1, f"Unexpected frame count or rate: {stream}")
    require(abs(float(stream["duration"]) - 4) <= 1 / fps + 0.001, f"Unexpected duration: {stream}")
    pixels = subprocess.check_output(
        [FFMPEG, "-nostdin", "-v", "error", "-xerror", "-i", path, "-map", "0:v:0", "-vf",
         "crop=iw/4:ih/4,scale=1:1:flags=area", "-fps_mode", "passthrough",
         "-pix_fmt", "rgb24", "-f", "rawvideo", "-"], timeout=120)
    require(len(pixels) == frames * 3, "Not all exported frames decoded")
    expected = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)]
    for index, color in enumerate(expected):
        for frame in range(int((index + 0.15) * fps), int((index + 0.85) * fps)):
            rgb = pixels[frame * 3: frame * 3 + 3]
            require(all(abs(a - b) < 55 for a, b in zip(rgb, color)), f"Wrong color at frame {frame}: {list(rgb)}")
    print(f"Verified {frames} frames at {fps} fps and all four color changes", flush=True)


def exercise(folder, exe):
    folder.mkdir(parents=True)
    env = editor_env(folder)
    fixture = os.environ.get("FIXTURE_DIR")
    if fixture:
        shutil.copytree(Path(fixture) / "recordings", folder / "recordings", dirs_exist_ok=True)
        project = folder / "recordings" / "Test.cap"
        sources = {p: digest(p) for p in project.rglob("display.mp4")}
    else:
        project, sources = create_project(folder)
    output = folder / "result.mp4"
    log = folder / "editor.log"
    env.update(CAP_GPUI_AUTO_EDITOR=str(project), CAP_GPUI_AUTO_PLAYBACK="2", CAP_GPUI_AUTO_EXPORT=str(output))
    with log.open("xb") as stream:
        process = subprocess.Popen([exe], env=env, cwd=folder, stdin=subprocess.DEVNULL,
                                   stdout=stream, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 240
            while True:
                require(process.poll() is None, f"Editor exited with code {process.returncode}")
                data = log.read_text(errors="replace")
                require(not re.search(
                    r"panicked at|editor export failed|MediaFoundation read error:|"
                    r"decoder unhealthy|Stream error|DX12 with bundled DXC failed", data),
                    "Editor or decoder failed")
                if "editor export completed path=" in data:
                    break
                require(time.monotonic() < deadline, "Editor export timed out")
                time.sleep(0.25)
            require(re.search(r"editor timeline model .*clip=2\b", data), "Editor did not load both clips")
            require(re.search(r"playback fps=[\d.]+ frames=[1-9]\d* .*?auto editor export requested", data, re.DOTALL),
                    "Expected playback before export")
            if PLATFORM == "Windows":
                require("Using bundled DXC" in data, "Bundled shader compiler was not used")
            if FFMPEG and FFPROBE:
                check_output(output)
            else:
                exports = Path(os.environ["EXPORTS_DIR"])
                exports.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(output, exports / f"{folder.name}.mp4")
                print(f"Export saved for checking elsewhere: {folder.name}.mp4", flush=True)
            require(all(digest(p) == sha for p, sha in sources.items()), "Original recording changed")
            require(process.poll() is None, f"Editor exited after export with code {process.returncode}")
            for line in data.splitlines():
                if re.search(r"playback fps=|export completed|timeline model", line):
                    print("  " + line[-220:], flush=True)
        except Exception:
            print(log.read_text(errors="replace")[-6000:], file=sys.stderr)
            raise
        finally:
            if process.poll() is None:
                process.terminate()
            try:
                process.wait(timeout=15)
            except subprocess.TimeoutExpired:
                process.kill()


def main():
    if sys.argv[1] == "fixture":
        out = Path(sys.argv[2]).resolve()
        out.mkdir(parents=True, exist_ok=True)
        create_project(out, sys.argv[3])
        print("fixture written", flush=True)
        return
    if sys.argv[1] == "check":
        files = sorted(Path(sys.argv[2]).glob("*.mp4"))
        require(len(files) >= int(sys.argv[3]), f"Expected {sys.argv[3]} exports, found {len(files)}")
        for f in files:
            print(f.name, flush=True)
            check_output(f)
        print("EXPORT CHECK PASS", flush=True)
        return
    exe = Path(sys.argv[1]).resolve(strict=True)
    work = Path(sys.argv[2]).resolve()
    trials = int(sys.argv[3]) if len(sys.argv) > 3 else 2
    require((FFMPEG and FFPROBE) or (os.environ.get("FIXTURE_DIR") and os.environ.get("EXPORTS_DIR")), "ffmpeg and ffprobe must be on PATH")
    work.mkdir(parents=True, exist_ok=True)
    for index in range(trials):
        print(f"{PLATFORM} editor trial {index + 1} of {trials}: {exe}", flush=True)
        exercise(work / f"trial-{index}-{int(time.time())}", exe)
    print("EDITOR EXPORT PASS", flush=True)


if __name__ == "__main__":
    main()
