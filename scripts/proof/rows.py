"""Standard proof rows.

A row measures one behaviour of one build once. Each metric declares how it
is compared:

    lower / higher  a performance number, compared against the base with the
                    row's noise envelope (the base measured against itself)
    equal           an exact result (frame checksums, frame counts, exit
                    codes): the head must match the base exactly

`needs` says what the machine must have. A row whose needs a machine lacks
is not run there: display (a logged-in GUI session), screen-capture (Screen
Recording granted to the runner), gpu-counter (ioreg Device Utilization),
audio-device (a real or loopback input), ffmpeg (for frame checksums).

Rows run against a binaries folder from fetch_binaries.py (bin/cap,
bin/cap-gpui) and the fixtures folder from fixtures.py.
"""

import glob
import hashlib
import json
import os
import queue
import re
import shutil
import signal
import subprocess
import threading
import time
from pathlib import Path

import cap_profile
import fixtures
import measure

EXPORT_ARGS = ["--format", "mp4", "--fps", "60", "--resolution", "1920x1080", "--quality", "social"]


class Row:
    def __init__(self, row_id, summary, needs, metrics, run, fixture=None, timeout=240, require_any=()):
        self.id = row_id
        self.summary = summary
        self.needs = set(needs)
        self.metrics = metrics
        self.run = run
        self.fixture = fixture
        self.timeout = timeout
        # At least one of these exact metrics must be compared (deterministic on
        # main) or the row is incomplete.
        self.require_any = tuple(require_any)


def binary(bins, name):
    path = Path(bins) / "bin" / (name + (".exe" if os.name == "nt" else ""))
    if not path.exists():
        raise RuntimeError("missing " + str(path))
    return str(path)


def frame_checksums(ffmpeg, media):
    out = subprocess.run(
        [ffmpeg, "-v", "error", "-i", str(media), "-map", "0:v:0", "-f", "framemd5", "-"],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, check=True,
    ).stdout
    frames = [line.rsplit(",", 1)[-1].strip() for line in out.splitlines() if line and not line.startswith("#")]
    return len(frames), hashlib.sha256("\n".join(frames).encode()).hexdigest()[:16]



def encoder_input(path):
    """(frames, sha) of the per-frame hashes an export wrote before encoding
    (CAP_EXPORT_FRAME_HASHES), or (None, None) on a build without the hook."""
    if not path.exists():
        return None, None
    lines = [l.strip() for l in path.read_text().splitlines() if l.strip()]
    return len(lines), hashlib.sha256("\n".join(lines).encode()).hexdigest()[:16]


def stream_sha(ffmpeg, media, streams="0"):
    """sha256 over every encoded packet of the chosen streams, without the
    container: two files with the same encoded bytes match even when the MP4
    metadata (creation time and the like) differs."""
    out = subprocess.run([ffmpeg, "-v", "error", "-i", str(media), "-map", streams, "-c", "copy", "-f", "streamhash",
                          "-hash", "sha256", "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout
    return hashlib.sha256(out.encode()).hexdigest()[:16] if out.strip() else None


def decoded_audio_sha(ffmpeg, media):
    out = subprocess.run([ffmpeg, "-v", "error", "-i", str(media), "-map", "0:a", "-f", "framemd5", "-"],
                         stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True).stdout
    lines = [l.rsplit(",", 1)[-1].strip() for l in out.splitlines() if l and not l.startswith("#")]
    return hashlib.sha256("\n".join(lines).encode()).hexdigest()[:16] if lines else None


def psnr_db(ffmpeg, a, b):
    """PSNR of the worst frame, not the average: a short change in a long
    export would average away."""
    out = subprocess.run([ffmpeg, "-v", "info", "-i", str(a), "-i", str(b), "-lavfi", "[0:v][1:v]psnr", "-f", "null", "-"],
                         stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True).stdout
    m = re.search(r" min:(inf|[\d.]+)", out)
    if not m:
        return None
    return 999.0 if m.group(1) == "inf" else float(m.group(1))


def export_row(fixture_name):
    def run(ctx, bins, rep_dir):
        project = fixtures.fresh_copy(ctx.fixtures[fixture_name], rep_dir / "project.cap")
        out = rep_dir / "out.mp4"
        hashes = rep_dir / "encoder-input.txt"
        # The frames handed to the encoder, hashed by the exporter itself: the
        # renderer's exact output, whatever the encoder then does with it.
        # Hashing slows the export, so only each arm's first rep hashes, and
        # that rep's timings are not used.
        hashing = getattr(ctx, "current_rep", 0) == 0 or os.environ.get("CAP_PROOF_HASH_EVERY_REP") == "1"
        if os.environ.get("CAP_PROOF_NO_HASH") == "1":
            hashing = False  # export exactly as a user does (the hook's no-op path)
        env = ctx.env(rep_dir, {"CAP_EXPORT_FRAME_HASHES": str(hashes)} if hashing else {})
        with open(rep_dir / "export.log", "w") as log:
            code, wall, cpu = measure.run_with_usage(
                [binary(bins, "cap"), "--log-level", "info", "export", str(project), "-o", str(out)] + EXPORT_ARGS,
                env=env, timeout=600, stdout=log,
            )
        result = {"exit": code}
        if code != 0:
            result["error"] = "cap export exited {}".format(code)
        if not hashing or not hashes.exists():
            result["wall_s"] = round(wall, 3)
            if cpu is not None:
                result["cpu_s"] = round(cpu, 3)
        frames_in, input_sha = encoder_input(hashes)
        if input_sha:
            result["frames_in"], result["encoder_input_sha"] = frames_in, input_sha
        if code == 0 and out.exists() and ctx.ffmpeg:
            # Secondary: the encoded file. Its bytes depend on the encoder
            # (hardware encoders differ run to run), so only its frame count
            # is exact; its picture is compared with main's by PSNR.
            result["frames"], result["encoded_sha"] = frame_checksums(ctx.ffmpeg, out)
            result["file_sha"] = hashlib.sha256(out.read_bytes()).hexdigest()[:16]
            result["stream_sha"] = stream_sha(ctx.ffmpeg, out)
            result["video_stream_sha"] = stream_sha(ctx.ffmpeg, out, "0:v")
            result["audio_stream_sha"] = stream_sha(ctx.ffmpeg, out, "0:a")
            result["audio_decoded_sha"] = decoded_audio_sha(ctx.ffmpeg, out)
        if ctx.keep_outputs and out.exists():
            result["_output"] = str(out)
        elif not ctx.keep and out.exists():
            out.unlink()
        if not ctx.keep:
            shutil.rmtree(project, ignore_errors=True)
            if hashes.exists():
                hashes.unlink()
        return result
    return run


EXPORT_METRICS = {
    "exit": "equal",
    "frames_in": "equal",
    "encoder_input_sha": "equal",
    "encoded_sha": "equal",
    "frames": "equal",
    "wall_s": "lower",
    "cpu_s": "lower",
}
if os.environ.get("CAP_PROOF_ENCODED_EXACT") == "1":
    EXPORT_METRICS = dict(EXPORT_METRICS, audio_decoded_sha="equal", video_stream_sha="equal",
                          audio_stream_sha="equal", stream_sha="equal", file_sha="equal")
PSNR_FLOOR_DB = 40.0
# Exact hashes where the build and machine give them; otherwise the export
# matched main's from the same run within the PSNR floor (a VM's encoder is
# not reproducible, and golden.frames checks the renderer exactly).
FRAME_CHECKS = ("encoder_input_sha", "encoded_sha", "psnr_vs_main_db")


PLAY_RE = re.compile(r"playback fps=([\d.]+) frames=(\d+) dropped=(\d+)[^\r\n]*")
PAINT_RE = re.compile(r"\bpaint_submitted_fps=([\d.]+)")
STATS_RE = re.compile(r"frame stats frames=(\d+) p50_ms=\"?([\d.]+)\"? p99_ms=\"?([\d.]+)\"?")
ANSI = re.compile(r"\x1b\[[0-9;]*m")


def app_log(logs):
    text = ""
    for path in sorted(glob.glob(str(Path(logs) / "cap-gpui.log*"))):
        if not path.endswith((".jsonl", ".session")):
            text += Path(path).read_text(errors="replace")
    return ANSI.sub("", text)


def playback_metrics(text):
    play = PLAY_RE.search(text)
    if not play:
        return {}
    result = {"fps": float(play.group(1)), "dropped": int(play.group(3))}
    paint = PAINT_RE.search(play.group(0))
    if paint:
        result["paint_submitted_fps"] = float(paint.group(1))
    return result


def playback_row(fixture_name, seconds=12):
    def run(ctx, bins, rep_dir):
        project = fixtures.fresh_copy(ctx.fixtures[fixture_name], rep_dir / "project.cap")
        data, logs = rep_dir / "appdata", rep_dir / "logs"
        data.mkdir(parents=True, exist_ok=True)
        logs.mkdir(parents=True, exist_ok=True)
        cap_profile.guard(data)
        env = ctx.env(rep_dir, {
            "CAP_GPUI_APP_DATA_DIR": str(data), "CAP_GPUI_LOG_DIR": str(logs), "CAP_GPUI_NO_TRAY": "1",
            "CAP_GPUI_MUTE_AUDIO": "1", "CAP_GPUI_AUTO_EDITOR": str(project), "RUST_LOG": "info",
            "CAP_GPUI_AUTO_PLAYBACK": str(seconds), "CAP_GPUI_AUTO_FRAME_STATS": str(seconds),
        })
        result = {"finished": 0}
        with open(rep_dir / "app.out", "w") as out:
            app = subprocess.Popen([binary(bins, "cap-gpui")], stdout=out, stderr=subprocess.STDOUT,
                                   stdin=subprocess.DEVNULL, env=env)
            play_start = play_end = None
            with measure.Sampler(app.pid, gpu=ctx.gpu_counter) as sampler:
                deadline = measure.now() + seconds + 60
                while measure.now() < deadline and app.poll() is None:
                    time.sleep(0.5)
                    text = app_log(logs)
                    if play_start is None and "auto playback: playing" in text:
                        play_start = measure.now()
                    if PLAY_RE.search(text):
                        play_end = measure.now()
                        result["finished"] = 1
                        break
            if app.poll() is None:
                app.send_signal(signal.SIGTERM)
                try:
                    app.wait(15)
                except subprocess.TimeoutExpired:
                    app.kill()
                    app.wait()
        text = app_log(logs)
        result.update(playback_metrics(text))
        stats = STATS_RE.search(text)
        if stats:
            result["frame_p99_ms"] = float(stats.group(3))
        result["errors"] = sum(1 for line in text.splitlines() if " ERROR " in line or re.search(r"panicked|panic thread=|native crash:", line))
        if not result["finished"]:
            result["error"] = "playback did not finish"
        if play_start and play_end:
            window = sampler.window(play_start, play_end)
            for key in ("cpu_s_per_s", "rss_mb_median", "gpu_busy_pct"):
                if window.get(key) is not None:
                    result[key] = window[key]
        if not ctx.keep:
            shutil.rmtree(project, ignore_errors=True)
            shutil.rmtree(data, ignore_errors=True)
        return result
    return run


PLAYBACK_METRICS = {
    "finished": "equal",
    "errors": "equal",
    "fps": "higher",
    "paint_submitted_fps": "higher",
    "dropped": "lower",
    "frame_p99_ms": "lower",
    "cpu_s_per_s": "lower",
    "rss_mb_median": "lower",
    "gpu_busy_pct": "lower",
}



def primary_screen(cap, env):
    """`cap record start` needs --screen; the id comes from `cap targets screens`."""
    out = subprocess.run([cap, "targets", "screens", "--format", "json"], stdout=subprocess.PIPE,
                         stderr=subprocess.DEVNULL, text=True, env=env, timeout=60).stdout
    screens = json.loads(out or "[]")
    if isinstance(screens, dict):
        screens = screens.get("screens") or []
    if not screens:
        raise RuntimeError("cap targets screens listed no screen")
    chosen = next((s for s in screens if s.get("primary")), screens[0])
    return str(chosen["id"])


def screen_frames(event):
    """(written, lost in capture) from a `stopped` event. The CLI reports
    screenFrames as a breakdown; older builds gave a single count."""
    frames = (event or {}).get("screenFrames")
    if isinstance(frames, dict):
        return frames.get("written"), frames.get("lostInCapture")
    return frames, None


def segment_order(paths):
    """Fragments in recording order: segment_1000 after segment_999."""
    def index(path):
        digits = re.sub(r"\D", "", Path(path).stem)
        return int(digits) if digits else -1
    return sorted(paths, key=index)


def recorded_frames(ffmpeg, path):
    """Frames in a recording's video: its output.mp4, or its fragmented
    display stream (init.mp4 then each segment) joined in order."""
    outputs = sorted(Path(path).glob("**/output.mp4"))
    if outputs:
        return frame_checksums(ffmpeg, outputs[0])[0]
    inits = sorted(Path(path).glob("**/init.mp4"))
    if not inits:
        return None
    folder = inits[0].parent
    joined = folder.parent / "frames-joined.mp4"
    with open(joined, "wb") as out:
        for part in [inits[0]] + segment_order(folder.glob("segment_*.m4s")):
            out.write(part.read_bytes())
    return frame_checksums(ffmpeg, joined)[0]


def recording_row(mode, seconds=10, fps=60):
    def run(ctx, bins, rep_dir):
        path = rep_dir / "rec.cap"
        cap = binary(bins, "cap")
        args = [cap, "record", "start", "--mode", mode, "--duration", str(seconds), "--screen", primary_screen(cap, ctx.env(rep_dir)),
                "--fps", str(fps), "--path", str(path), "--format", "json"]
        # A still screen delivers only the frames that change; animate it so
        # the recording has a frame to capture at every tick.
        flicker = None
        if shutil.which("swiftc"):
            flicker = subprocess.Popen([vdisplay_tool(ctx), "main", str(seconds + 30)], stdout=subprocess.PIPE,
                                       stderr=subprocess.STDOUT, text=True)
            flicker.stdout.readline()
            time.sleep(1.0)
        launched = measure.now()
        started = stopped = None
        events = []
        with open(rep_dir / "record.stderr", "w") as err:
            process = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=err, stdin=subprocess.DEVNULL,
                                       env=ctx.env(rep_dir), text=True)
            lines = queue.Queue()
            reader = threading.Thread(target=lambda: [lines.put(l) for l in process.stdout] + [lines.put(None)],
                                      daemon=True)
            reader.start()
            deadline = measure.now() + seconds + 90
            timed_out = False
            while True:
                try:
                    line = lines.get(timeout=max(0.1, deadline - measure.now()))
                except queue.Empty:
                    timed_out = True
                    break
                if line is None:
                    break
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                events.append(event)
                if event.get("type") == "started" and started is None:
                    started = measure.now()
                if event.get("type") == "stopped":
                    stopped = event
            if timed_out:
                process.kill()
            try:
                code = process.wait(timeout=max(1.0, deadline - measure.now()))
            except subprocess.TimeoutExpired:
                process.kill()
                code = process.wait()
            if timed_out:
                code = "timeout"
        ended = measure.now()
        if flicker is not None:
            flicker.terminate()
        result = {"exit": code}
        if code != 0:
            result["error"] = "cap record exited {}".format(code)
        if started is not None:
            result["start_ms"] = round((started - launched) * 1000, 1)
            result["stop_ms"] = round((ended - started - seconds) * 1000, 1)
        written, lost = screen_frames(stopped)
        if written is None and code == 0:
            # Instant recordings report no frame breakdown: count the file's.
            try:
                written = recorded_frames(ctx.ffmpeg, path) if ctx.ffmpeg else None
            except subprocess.CalledProcessError as error:
                written = None
                result["error"] = "could not count the recording's frames: {}".format(error.stderr or error)
            if written is None and "error" not in result:
                result["error"] = "no frame count for the recording"
        if written is not None:
            result["frames"] = written
        if lost is not None:
            result["lost_in_capture"] = lost
        if not ctx.keep:
            shutil.rmtree(path, ignore_errors=True)
        return result
    return run


RECORDING_METRICS = {
    "exit": "equal",
    "frames": "higher",
    "lost_in_capture": "lower",
    "start_ms": "lower",
    "stop_ms": "lower",
}


GOLDEN_TIMES = (0.5, 2.0, 4.5, 7.25, 10.0, 14.0)
GOLDEN_FIXTURES = ("reference", "zoom", "edited")
GOLDEN_SETTINGS = json.dumps({"fps": 60, "resolution_base": {"x": 1920, "y": 1080}, "compression_bpp": 0.3})


def golden_frames_row():
    def run(ctx, bins, rep_dir):
        import base64
        cap = binary(bins, "cap")
        digests, result, failures = [], {}, 0
        for name in GOLDEN_FIXTURES:
            project = fixtures.fresh_copy(ctx.fixtures[name], rep_dir / (name + ".cap"))
            per_fixture = []
            length = fixtures.output_seconds(project)
            for t in [t for t in GOLDEN_TIMES if length is None or t < length - 0.1]:
                out = subprocess.run([cap, "export-preview", str(project), "--frame-time", str(t),
                                      "--settings-json", GOLDEN_SETTINGS],
                                     stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True,
                                     env=ctx.env(rep_dir), timeout=120)
                try:
                    data = json.loads(out.stdout.strip().splitlines()[-1])
                    image = base64.b64decode(data["jpeg_base64"])
                    per_fixture.append(hashlib.sha256(image).hexdigest()[:16])
                except (ValueError, KeyError, IndexError):
                    failures += 1
                    per_fixture.append("error")
            result["frames_" + name] = hashlib.sha256("|".join(per_fixture).encode()).hexdigest()[:16]
            digests.extend(per_fixture)
            if not ctx.keep:
                shutil.rmtree(project, ignore_errors=True)
        result["frames_all"] = hashlib.sha256("|".join(digests).encode()).hexdigest()[:16]
        if failures:
            result["error"] = "{} golden frames did not render".format(failures)
        return result
    return run


GOLDEN_FRAME_METRICS = dict({"frames_all": "equal"},
                            **{"frames_" + n: "equal" for n in GOLDEN_FIXTURES})

PATH_KEYS = {"path", "projectPath", "project_path", "recordingsDir", "prettyName", "modified", "created"}


def normalized(value, root):
    if isinstance(value, dict):
        return {k: normalized(v, root) for k, v in sorted(value.items()) if k not in PATH_KEYS}
    if isinstance(value, list):
        return [normalized(v, root) for v in value]
    if isinstance(value, str):
        return value.replace(str(root), "<project>")
    return value


def golden_project_row():
    def run(ctx, bins, rep_dir):
        cap = binary(bins, "cap")
        result = {}
        for name in GOLDEN_FIXTURES:
            project = fixtures.fresh_copy(ctx.fixtures[name], rep_dir / (name + ".cap"))
            parts = []
            for args in (["project", "inspect"], ["project", "config", "get"], ["project", "validate"]):
                out = subprocess.run([cap] + args + [str(project), "--format", "json"], stdout=subprocess.PIPE,
                                     stderr=subprocess.DEVNULL, text=True, env=ctx.env(rep_dir), timeout=60)
                try:
                    parts.append(json.dumps(normalized(json.loads(out.stdout), project), sort_keys=True))
                except ValueError:
                    result["error"] = "cap {} gave no result for {} (exit {})".format(" ".join(args), name, out.returncode)
                    continue
                parts.append("exit {}".format(out.returncode))
            result["project_" + name] = hashlib.sha256("\n".join(parts).encode()).hexdigest()[:16]
            if not ctx.keep:
                shutil.rmtree(project, ignore_errors=True)
        return result
    return run


GOLDEN_PROJECT_METRICS = {"project_" + n: "equal" for n in GOLDEN_FIXTURES}


HERE = Path(__file__).resolve().parent


def vdisplay_tool(ctx):
    tool = ctx.work / "vdisplay-bin"
    if not tool.exists():
        src = HERE / "vdisplay"
        subprocess.run(["swiftc", "-O", "-import-objc-header", str(src / "CGVirtualDisplay.h"), str(src / "main.swift"),
                        "-o", str(tool)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.STDOUT)
    return str(tool)


def high_fps_row(fps=120, seconds=8):
    """Record a screen that changes every display frame at --fps 120. On a
    120 Hz main display (the minis since 12-01) that display is recorded; on
    a slower one a 120 Hz virtual display is created for the row."""
    def run(ctx, bins, rep_dir):
        cap = binary(bins, "cap")
        mode = measure.main_display_mode()
        real = bool(mode and mode[2] and mode[2] >= fps - 5)
        args = [vdisplay_tool(ctx), "main", str(seconds + 20)] if real else \
            [vdisplay_tool(ctx), "1920", "1080", str(fps), str(seconds + 20)]
        screen = subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        try:
            line = screen.stdout.readline().strip()
            if not line.startswith("display "):
                return {"error": "vdisplay: " + line}
            display_id = line.split()[1]
            time.sleep(1.5)
            path = rep_dir / "rec.cap"
            out = subprocess.run([cap, "record", "start", "--mode", "studio", "--screen", display_id, "--fps", str(fps),
                                  "--duration", str(seconds), "--path", str(path), "--format", "json"],
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, env=ctx.env(rep_dir),
                                 timeout=seconds + 90)
        finally:
            screen.terminate()
        stopped = [json.loads(l) for l in out.stdout.splitlines() if '"stopped"' in l]
        written, lost = screen_frames(stopped[-1] if stopped else None)
        result = {"exit": out.returncode, "source": 1 if real else 0}
        if out.returncode != 0:
            result["error"] = "cap record exited {}".format(out.returncode)
        if written is not None:
            result["fps_written"] = round(written / seconds, 1)
        if lost is not None:
            result["lost_in_capture"] = lost
        if not ctx.keep:
            shutil.rmtree(path, ignore_errors=True)
        return result
    return run


HIGH_FPS_METRICS = {"exit": "equal", "source": "equal", "fps_written": "higher", "lost_in_capture": "lower"}

ROWS = {}


def register(row):
    ROWS[row.id] = row


register(Row("export.reference", "cap export of the reference (old) project, 1080p60 mp4: time, CPU, frame checksums",
             ["ffmpeg"], EXPORT_METRICS, export_row("reference"), fixture="reference",
             require_any=FRAME_CHECKS))
register(Row("export.zoom", "cap export of the reference project with zoom segments every ~3 s",
             ["ffmpeg"], EXPORT_METRICS, export_row("zoom"), fixture="zoom",
             require_any=FRAME_CHECKS))
register(Row("export.edited", "cap export with cuts, speed changes, zooms and captions together",
             ["ffmpeg"], EXPORT_METRICS, export_row("edited"), fixture="edited",
             require_any=FRAME_CHECKS))
register(Row("playback.reference", "12 s editor playback of the reference project: fps, drops, p99, CPU, memory, GPU busy",
             ["display"], PLAYBACK_METRICS, playback_row("reference"), fixture="reference"))
register(Row("playback.zoom", "12 s editor playback inside zoom segments",
             ["display"], PLAYBACK_METRICS, playback_row("zoom"), fixture="zoom"))
register(Row("golden.frames", "rendered export frames (cap export-preview) at fixed times on every fixture, compared bit for bit",
             [], GOLDEN_FRAME_METRICS, golden_frames_row(), timeout=300, require_any=("frames_all",)))
register(Row("golden.project", "each fixture's project as the app reads it (inspect + editor configuration), compared exactly",
             [], GOLDEN_PROJECT_METRICS, golden_project_row()))
register(Row("recording.studio", "10 s Studio recording of the main display through the CLI: start, stop, frames",
             ["display", "screen-capture"], RECORDING_METRICS, recording_row("studio")))
register(Row("recording.120fps", "8 s Studio recording at --fps 120 of a screen changing every frame: a real 120 Hz main "
             "display where there is one, a 120 Hz virtual display otherwise", ["display", "screen-capture", "high-refresh"],
             HIGH_FPS_METRICS, high_fps_row()))
register(Row("recording.instant", "10 s Instant recording through the CLI: start, stop, frames",
             ["display", "screen-capture", "ffmpeg"], RECORDING_METRICS, recording_row("instant")))
