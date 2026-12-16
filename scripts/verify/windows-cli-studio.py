"""Exercise the local Studio MCP tools against two synthetic Win32 windows."""

import base64
import ctypes
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path

TARGET = "Cap test - animated cyan"
COVER = "Cap test - red cover"


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def draw_windows(marker):
    import tkinter as tk
    from ctypes import wintypes

    user = ctypes.windll.user32
    user.GetAncestor.restype = wintypes.HWND
    user.WindowFromPoint.restype = wintypes.HWND
    user.GetForegroundWindow.restype = wintypes.HWND
    user.SetProcessDPIAware()

    def native(handle):
        return user.GetAncestor(wintypes.HWND(handle), 2)

    target = tk.Tk()
    cover = tk.Toplevel(target)
    for window, title, color in [(target, TARGET, "cyan"), (cover, COVER, "red")]:
        window.title(title)
        window.geometry("560x340+70+70")
        window.configure(background=color)
    target.update()
    cover.attributes("-topmost", True)
    cover.lift()
    cover.focus_force()
    target.update()
    target_id, cover_id = (native(w.winfo_id()) for w in (target, cover))
    require(target_id and cover_id and target_id != cover_id, "Missing native HWNDs")
    bounds = wintypes.RECT()
    require(
        user.GetWindowRect(wintypes.HWND(target_id), ctypes.byref(bounds)), "Missing target bounds"
    )
    ready = False
    while True:
        blue = "d4" if marker and marker.exists() else "ff"
        green = ("c0", "ff")[int(time.monotonic() * 4) % 2]
        target.configure(background=f"#00{green}{blue}")
        target.update()
        require(user.GetForegroundWindow() != target_id, "The covered target took focus")
        for fx, fy in [(0.25, 0.25), (0.75, 0.75), (0.5, 0.5)]:
            point = wintypes.POINT(
                int(bounds.left + fx * (bounds.right - bounds.left)),
                int(bounds.top + fy * (bounds.bottom - bounds.top)),
            )
            require(native(user.WindowFromPoint(point)) == cover_id, "Target lost its red cover")
        if not ready:
            print(json.dumps([str(target_id), str(cover_id)]), flush=True)
            ready = True
        time.sleep(0.05)


@contextmanager
def windows(marker):
    command = [sys.executable, __file__, "--fixture"]
    if marker:
        command.append(str(marker))
    child = subprocess.Popen(command, stdout=subprocess.PIPE)
    try:
        ready = child.stdout.readline()
        require(
            ready, "Could not create covered windows. An interactive Windows desktop is required."
        )
        yield child, json.loads(ready)
        require(child.poll() is None, "Synthetic window monitor failed during capture")
    finally:
        if child.poll() is None:
            child.terminate()
        child.wait(timeout=10)


class Studio:
    def __init__(self, cli):
        self.process = subprocess.Popen(
            [cli, "mcp", "serve", "--studio"],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            env={
                **os.environ,
                "CAP_SERVER_URL": "http://127.0.0.1:9",
                "CAP_AGENT_TOKEN": "fixture",
            },
        )
        self.sequence = 0

    def send(self, method, params, notification=False):
        self.sequence += 1
        request = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notification:
            request["id"] = self.sequence
        self.process.stdin.write((json.dumps(request) + "\n").encode())
        self.process.stdin.flush()
        if notification:
            return
        while line := self.process.stdout.readline():
            message = json.loads(line)
            if "id" not in message:
                continue
            require(message["id"] == self.sequence, f"Unexpected MCP response for {method}")
            if "error" in message:
                raise RuntimeError(f"{method} failed: {message['error']}")
            return message["result"]
        raise RuntimeError(f"MCP server closed during {method}")

    def call(self, name, image=None, **args):
        print(f"Calling studio_{name}", flush=True)
        result = self.send("tools/call", {"name": "studio_" + name, "arguments": args})
        if result.get("isError"):
            raise RuntimeError(f"studio_{name} failed: {result.get('structuredContent')}")
        if image:
            png = next(item for item in result["content"] if item["type"] == "image")
            require(png["mimeType"] == "image/png", "Expected an inline PNG")
            image.write_bytes(base64.b64decode(png["data"], validate=True))
        return result["structuredContent"]

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.process.stdin.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()
            self.process.wait()
            raise


def rgb(path, filters):
    return subprocess.check_output(
        [
            "ffmpeg",
            "-v",
            "error",
            "-xerror",
            "-i",
            path,
            "-vf",
            filters,
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ],
        timeout=45,
    )


def check_pixels(path, red=False, animated=False):
    pixels = rgb(path, "crop=iw/2:ih/2,scale=8:8:flags=area")
    require(pixels and len(pixels) % 192 == 0, f"No complete decoded frames in {path.name}")
    r, g, b = (pixels[channel::3] for channel in range(3))
    ranges = [(min(c), max(c)) for c in (r, g, b)]
    print(f"{path.name}: {len(pixels) // 192} decoded frames, central RGB ranges {ranges}")
    if red:
        require(min(r) > 190 and max(g) < 45 and max(b) < 45, "Cover is not red")
    else:
        require(max(r) < 45 and min(g) > 140 and min(b) > 190, "Covered content is not cyan")
    if animated:
        greens = [sum(g[i : i + 64]) / 64 for i in range(0, len(g), 64)]
        require(max(greens) - min(greens) > 30, "Covered-window recording froze")


def record(studio, directory, project, cli, mode):
    marker = directory / "after" if mode else None
    with windows(marker) as (monitor, (target, cover)):
        found = studio.call("targets", kind="windows")["targets"]
        by_id = {item["id"]: item for item in found}
        for handle, title in [(target, TARGET), (cover, COVER)]:
            require(by_id.get(handle, {}).get("name") == title, f"Missing test window {title}")
            require(by_id[handle]["supportsWindowOnly"], "Isolated WGC capture is unavailable")
        require(by_id[target]["bounds"] == by_id[cover]["bounds"], "Window bounds differ")
        for handle, name in [(cover, "cover.png"), (target, "target.png")]:
            require(monitor.poll() is None, "Lost synthetic windows before the screenshot")
            image = directory / name
            studio.call("screenshot", window=handle, image=image)
            check_pixels(image, red=handle == cover)
        require(monitor.poll() is None, "Lost synthetic windows before recording")
        duration = 30 if mode else 12
        start_time = time.monotonic()
        started = studio.call(
            "record_start", window=target, project=project, duration_seconds=duration, fps=30
        )
        start_elapsed = time.monotonic() - start_time
        recording_id = started["recordingId"]
        print(f"Detached start returned in {start_elapsed:.2f}s for a {duration}s recording")
        try:
            sessions = studio.call("record_status")["sessions"]
            current = next((s for s in sessions if s["recordingId"] == recording_id), None)
            require(
                current and current["alive"] and current["status"] == "recording",
                f"Recording was not live after start returned in {start_elapsed:.2f}s: {current}",
            )
            if mode:
                from windows_writer import exercise

                measured = exercise(cli, current, marker, mode)
            else:
                time.sleep(3)
        finally:
            stopped = studio.call("record_stop", recording_id=recording_id)
        require(stopped["recordingMetaExists"], "Missing recording metadata")
        sessions = studio.call("record_status")["sessions"]
        require(
            all(s["recordingId"] != recording_id for s in sessions),
            "Stopped session was not collected",
        )

    if mode:
        from windows_writer import verify

        (source,) = Path(project).rglob("display.mp4")
        verify(source, rgb, measured)


def edit_and_export(studio, directory, project):
    require(studio.call("validate", project=project)["valid"], "Invalid recorded project")
    before = studio.call("inspect", project=project)
    require(before["durationSeconds"] > 1.5, "Source recording was too short")
    (source,) = Path(project).rglob("display.mp4")
    digest = hashlib.sha256(source.read_bytes()).digest()
    changes = {
        "set": {
            "background": {"padding": 12, "rounding": 8},
            "timeline": {
                "segments": [{"recordingSegment": 0, "start": 0.25, "end": 1.25, "timescale": 1}]
            },
        }
    }
    edit = {"project": project, "if_revision": before["revision"], "changes": changes}
    plan = studio.call("edit", dry_run=True, **edit)
    revision = studio.call("edit", **edit)["revision"]
    require(
        plan["proposedRevision"] == revision != before["revision"], "Edit diverged from dry run"
    )
    args = {"project": project, "if_revision": revision, "resolution": "640x360", "fps": 30}
    preview = directory / "preview.png"
    frame = studio.call("frame", frame=10, image=preview, **args)
    require(abs(frame["sourceTime"] - (0.25 + 10 / 30)) < 0.001, "Incorrect frame after cut")
    output = directory / "edited.mp4"
    result = studio.call("export", output=str(output), **args)
    for _ in range(6):
        if result["type"] != "Running":
            break
        result = studio.call("export_status", export_id=result["exportId"], wait_seconds=20)
    require(
        result["type"] == "Completed" and result["revision"] == revision, f"Export failed: {result}"
    )
    probe = subprocess.check_output(
        [
            "ffprobe",
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-count_frames",
            "-show_entries",
            "stream=nb_read_frames,duration",
            "-of",
            "json",
            output,
        ],
        timeout=30,
    )
    video = json.loads(probe)["streams"][0]
    require(
        int(video["nb_read_frames"]) == 30 and abs(float(video["duration"]) - 1) < 0.001,
        f"Expected a one-second, 30-frame edit, got {video}",
    )
    expected = rgb(preview, "scale=64:36:flags=area")
    actual = rgb(output, r"select=eq(n\,10),scale=64:36:flags=area")
    require(len(expected) == len(actual) == 64 * 36 * 3, "Missing preview or export frame")
    error = sum(abs(a - b) for a, b in zip(expected, actual)) / len(expected)
    require(error < 10, f"Frame 10 differs from its preview by {error:.2f} RGB levels")
    require(
        studio.call("undo", project=project, if_revision=revision)["revision"]
        == before["revision"],
        "Undo did not restore the original revision",
    )
    require(hashlib.sha256(source.read_bytes()).digest() == digest, "Editing changed the source")
    print(
        f"Exported 30 frames. Frame 10 mean absolute RGB error {error:.2f}. Undo preserved source."
    )


def reject_damaged_previews(studio, directory):
    project = directory / "Damaged.cap"
    project.mkdir()
    source = directory / "edited.mp4"
    movie = project / "display.mp4"
    data = bytearray(source.read_bytes())
    movie.write_bytes(data)
    metadata = {"pretty_name": "Damaged", "display": {"path": movie.name, "fps": 30}}
    (project / "recording-meta.json").write_text(json.dumps(metadata), encoding="utf-8")
    args = {"project": str(project), "frame": 0, "resolution": "640x360", "fps": 30}
    studio.call("frame", image=directory / "healthy.png", **args)
    packets = json.loads(
        subprocess.check_output(
            [
                "ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                "packet=pos,size", "-of", "json", source,
            ],
            timeout=30,
        )
    )["packets"]
    require(len(packets) == 30, "Missing packets in preview fixture")
    for packet in packets:
        start, size = int(packet["pos"]), int(packet["size"])
        require(0 <= start < start + size <= len(data), "Invalid video packet")
        data[start : start + size] = bytes(size)
    movie.write_bytes(data)
    for force in [False, True]:
        response = studio.send(
            "tools/call",
            {"name": "studio_frame", "arguments": {**args, "force_ffmpeg_decoder": force}},
        )
        require(response.get("isError"), "Damaged footage returned a successful preview")
        require(
            all(item["type"] != "image" for item in response["content"]),
            "Damaged footage returned a substitute image",
        )
    print("Both decoders rejected damaged footage without returning an image.")


def main(cli, mode=None):
    if mode:
        require(mode in ("ordinary", "previous", "protected", "crash", "stall"), "Unknown writer test")
        os.environ["CAP_OUT_OF_PROCESS_MUXER"] = "0" if mode == "ordinary" else "1"
        if mode == "previous":
            os.environ["CAP_MUXER_BIN"] = str(cli.parent / "previous" / "cap-muxer.exe")
    with tempfile.TemporaryDirectory(prefix="cap-studio-") as scratch, Studio(cli) as studio:
        directory = Path(scratch)
        project = str(directory / "Covered window.cap")
        studio.send(
            "initialize",
            {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "cap-windows-studio-test", "version": "1"},
            },
        )
        studio.send("notifications/initialized", {}, notification=True)
        record(studio, directory, project, cli, mode)
        (source,) = Path(project).rglob("display.mp4")
        for filename in ("cursor.json", "keyboard.bin", "keyboard.json"):
            require(
                not any(Path(project).rglob(filename)), f"Unexpected global input track: {filename}"
            )
        check_pixels(source, animated=True)
        if not mode or mode in ("crash", "stall"):
            edit_and_export(studio, directory, project)
            reject_damaged_previews(studio, directory)


if __name__ == "__main__":
    require(sys.platform == "win32", "This fixture requires a Windows desktop")
    if sys.argv[1] == "--fixture":
        draw_windows(Path(sys.argv[2]) if len(sys.argv) > 2 else None)
    else:
        main(Path(sys.argv[1]).resolve(strict=True), *sys.argv[2:])
