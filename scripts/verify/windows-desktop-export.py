import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from fractions import Fraction
from pathlib import Path


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def digest(path):
    with path.open("rb") as source:
        return hashlib.file_digest(source, "sha256").hexdigest()


def verify_payload(folder):
    manifest = json.loads((folder / "payload-manifest.json").read_bytes())
    require(
        manifest["schemaVersion"] == 1
        and manifest["target"] == "x86_64-pc-windows-msvc",
        "Unexpected Windows signing schema or target",
    )
    entries = manifest["entries"]
    names = {"Cap.exe", "cap-cli.exe", "cap-muxer.exe"}
    require(
        len(entries) == len(names) and {entry["name"] for entry in entries} == names,
        "Unexpected Windows signing manifest",
    )
    require(
        {path.name for path in (folder / "payload").iterdir()} == names,
        "Unexpected payload",
    )
    hashes = {}
    for entry in entries:
        name = entry["name"]
        path = folder / "payload" / name
        hashes[name] = digest(path)
        require(
            hashes[name] == entry["preSignSha256"]
            and path.stat().st_size == entry["bytes"],
            f"{name} changed after staging",
        )
    return hashes


def create_project(folder, ffmpeg):
    project = folder / "recordings" / "Test.cap"
    segments = []
    clips = []
    sources = {}
    for index, colors in enumerate([("red", "lime"), ("blue", "yellow")]):
        path = project / "content" / "segments" / f"segment-{index}" / "display.mp4"
        path.parent.mkdir(parents=True)
        inputs = []
        for color in colors:
            inputs.extend(["-f", "lavfi", "-i", f"color={color}:s=640x360:r=30:d=1"])
        subprocess.run(
            [
                ffmpeg,
                "-nostdin",
                "-v",
                "error",
                *inputs,
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                path,
            ],
            check=True,
            timeout=30,
        )
        sources[path] = digest(path)
        segments.append(
            {
                "display": {
                    "path": path.relative_to(project).as_posix(),
                    "fps": 30,
                    "start_time": 0.0,
                }
            }
        )
        clips.append({"recordingSegment": index, "start": 0, "end": 2, "timescale": 1})
    meta = {
        "platform": "Windows",
        "pretty_name": "Test",
        "sharing": None,
        "segments": segments,
        "status": {"status": "Complete"},
    }
    (project / "recording-meta.json").write_text(json.dumps(meta))
    (project / "project-config.json").write_text(
        json.dumps({"timeline": {"segments": clips, "zoomSegments": []}})
    )
    return project, sources


def editor_env(folder):
    env = {
        key: value
        for key, value in os.environ.items()
        if key.upper()
        in {
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "PATHEXT",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "PROGRAMDATA",
            "COMPUTERNAME",
            "USERNAME",
            "SYSTEMDRIVE",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
            "SESSIONNAME",
            "USERDOMAIN",
        }
    }
    for key, subdir in {
        "USERPROFILE": "home",
        "HOME": "home",
        "APPDATA": "roaming",
        "LOCALAPPDATA": "local",
        "TEMP": "tmp",
        "TMP": "tmp",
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
        "enableNotifications": False,
        "enableTelemetry": False,
        "autoCheckForUpdates": False,
        "updateDownloadPolicy": "never",
        "serverUrl": server,
        "hasCompletedOnboarding": True,
        "hasCompletedStartup": True,
    }
    store.write_text(json.dumps({"general_settings": settings}))
    env.update(
        CAP_GPUI_TAURI_STORE=str(store),
        CAP_SERVER_URL=server,
        CAP_DISABLE_STORED_AUTH="1",
        CAP_GPUI_NO_TRAY="1",
        CAP_GPUI_NO_MENUS="1",
        CAP_GPUI_MUTE_AUDIO="1",
        RUST_LOG="cap_gpui=info,cap_rendering=info,cap_video_decode=info",
        NO_COLOR="1",
    )
    return env


def check_output(path, ffmpeg, ffprobe):
    raw = subprocess.check_output(
        [
            ffprobe,
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=avg_frame_rate,duration,nb_frames",
            "-of",
            "json",
            path,
        ],
        timeout=20,
    )
    (stream,) = json.loads(raw)["streams"]
    fps = Fraction(stream["avg_frame_rate"])
    frames = int(stream["nb_frames"])
    require(
        fps in (30, 60) and abs(frames - 4 * fps) <= 1,
        f"Unexpected frame count or rate: {stream}",
    )
    require(
        abs(float(stream["duration"]) - 4) <= 1 / fps + 0.001,
        f"Unexpected duration: {stream}",
    )
    pixels = subprocess.check_output(
        [
            ffmpeg,
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-i",
            path,
            "-map",
            "0:v:0",
            "-vf",
            "crop=iw/4:ih/4,scale=1:1:flags=area",
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ],
        timeout=60,
    )
    require(len(pixels) == frames * 3, "Not all exported frames decoded")
    expected = [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 255, 0)]
    for index, color in enumerate(expected):
        for frame in range(int((index + 0.15) * fps), int((index + 0.85) * fps)):
            rgb = pixels[frame * 3 : frame * 3 + 3]
            require(
                all(abs(a - b) < 55 for a, b in zip(rgb, color)),
                f"Wrong color at frame {frame}: {list(rgb)}",
            )
    print(
        f"Verified {frames} frames at {fps} fps and all four color changes", flush=True
    )


def exercise(folder, exe, ffmpeg, ffprobe):
    folder.mkdir()
    env = editor_env(folder)
    project, sources = create_project(folder, ffmpeg)
    output = folder / "result.mp4"
    log = folder / "editor.log"
    env.update(
        CAP_GPUI_AUTO_EDITOR=str(project),
        CAP_GPUI_AUTO_PLAYBACK="2",
        CAP_GPUI_AUTO_EXPORT=str(output),
    )
    with log.open("xb") as stream:
        process = subprocess.Popen(
            [exe],
            env=env,
            cwd=folder,
            stdin=subprocess.DEVNULL,
            stdout=stream,
            stderr=subprocess.STDOUT,
        )
        try:
            deadline = time.monotonic() + 150
            while True:
                require(
                    process.poll() is None,
                    f"Editor exited with code {process.returncode}",
                )
                data = log.read_text(errors="replace")
                require(
                    not re.search(
                        r"panicked at|editor export failed|MediaFoundation read error:|"
                        r"decoder unhealthy|Stream error|DX12 with bundled DXC failed",
                        data,
                    ),
                    "Editor or decoder failed",
                )
                if "editor export completed path=" in data:
                    break
                require(time.monotonic() < deadline, "Editor export timed out")
                time.sleep(0.25)
            require(
                re.search(r"editor timeline model .*clip=2\b", data),
                "Editor did not load both clips",
            )
            require(
                re.search(
                    r"playback fps=[\d.]+ frames=[1-9]\d* .*?auto editor export requested",
                    data,
                    re.DOTALL,
                ),
                "Expected playback before export",
            )
            require("Using bundled DXC" in data, "Bundled shader compiler was not used")
            check_output(output, ffmpeg, ffprobe)
            require(
                all(digest(path) == sha for path, sha in sources.items()),
                "Original recording changed",
            )
            require(
                process.poll() is None,
                f"Editor exited after export with code {process.returncode}",
            )
        except Exception:
            print(log.read_text(errors="replace")[-5000:], file=sys.stderr)
            raise
        finally:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=15)


def main(signing):
    expected = verify_payload(signing)
    target = Path("target").resolve()
    ffmpeg_bin = target / "ffmpeg" / "bin"
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch).resolve()
        app = root / "app"
        shutil.copytree(signing / "payload", app)
        for directory in [
            ffmpeg_bin,
            *(
                target / "native-deps" / name
                for name in ("dxc", "onnxruntime/lib", "vcruntime")
            ),
        ]:
            libraries = list(directory.glob("*.dll"))
            require(libraries, f"No runtime libraries in {directory}")
            for library in libraries:
                shutil.copyfile(library, app / library.name)
        for index in range(4):
            require(
                all(digest(app / name) == sha for name, sha in expected.items()),
                "Test executable changed",
            )
            print(
                f"Windows editor trial {index + 1} of 4, Cap.exe {expected['Cap.exe']}",
                flush=True,
            )
            exercise(
                root / f"trial-{index}",
                app / "Cap.exe",
                ffmpeg_bin / "ffmpeg.exe",
                ffmpeg_bin / "ffprobe.exe",
            )
    require(verify_payload(signing) == expected, "Payload changed during testing")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(strict=True))
