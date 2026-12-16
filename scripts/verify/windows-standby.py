"""Kill isolated Windows Graphics Capture processes while one Cap encoder keeps running."""

import ctypes
import itertools
import json
import statistics
import struct
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def fixture(period):
    import tkinter as tk
    from ctypes import wintypes

    user = ctypes.windll.user32
    user.SetProcessDPIAware()
    user.GetAncestor.restype = wintypes.HWND
    root = tk.Tk()
    root.title("Cap standby fixture")
    root.geometry("512x288+80+80")
    root.attributes("-topmost", True)
    canvas = tk.Canvas(root, highlightthickness=0, borderwidth=0)
    canvas.pack(fill="both", expand=True)
    bars = [canvas.create_rectangle(i * 64, 0, (i + 1) * 64, 288, outline="") for i in range(8)]
    for number in itertools.count():
        gray = number ^ (number >> 1)
        for bit, bar in enumerate(bars):
            canvas.itemconfigure(bar, fill="white" if gray & (1 << bit) else "black")
        root.update()
        if not number:
            print(user.GetAncestor(wintypes.HWND(root.winfo_id()), 2), flush=True)
        time.sleep(period)


def read_counter(raw, width, height, channels):
    gray = 0
    for bit in range(8):
        x = (2 * bit + 1) * width // 16
        value = raw[(height // 2 * width + x) * channels]
        require(value < 65 or value > 190, "Invalid marker")
        gray |= (value > 127) << bit
    number = 0
    while gray:
        number ^= gray
        gray >>= 1
    return number


def stop(process):
    if process.poll() is None:
        process.kill()
    process.wait(timeout=5)


def validate(movie, width, height, expected, stamps):
    probe = subprocess.check_output(
        [
            "ffprobe",
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "frame=best_effort_timestamp_time",
            "-of",
            "json",
            movie,
        ],
        timeout=20,
    )
    times = [float(frame["best_effort_timestamp_time"]) for frame in json.loads(probe)["frames"]]
    require(len(times) == len(stamps), f"Frame count {len(times)} != {len(stamps)}")
    require(all(a < b for a, b in itertools.pairwise(times)), "Timestamps reversed")
    error = max(abs(actual - (tick - stamps[0]) / 1e7) for actual, tick in zip(times, stamps))
    print(f"Verified {len(times)} timestamps, worst error {error * 1000:.3f} ms")
    require(error < 0.001, "Source timing changed")
    raw = subprocess.check_output(
        [
            "ffmpeg",
            "-v",
            "error",
            "-xerror",
            "-i",
            movie,
            "-fps_mode",
            "passthrough",
            "-pix_fmt",
            "gray",
            "-f",
            "rawvideo",
            "-",
        ],
        timeout=30,
    )
    size = width * height
    require(len(raw) == size * len(expected), "Wrong decoded length")
    decoded = [
        read_counter(memoryview(raw)[offset : offset + size], width, height, 1)
        for offset in range(0, len(raw), size)
    ]
    require(expected == decoded, "Decoded marker sequence changed")


def run(binary, mode):
    import psutil
    from windows_writer import cycles

    depth = {
        "ordinary": 0,
        "cold": 0,
        "warm1": 1,
        "warm2": 2,
        "lean": 2,
        "fastOrdinary": 0,
        "fastCold": 0,
        "fastLean": 2,
    }[mode]
    capture = (
        binary.with_name("windows-source.exe")
        if mode in ("lean", "fastOrdinary", "fastCold", "fastLean")
        else binary
    )
    period = 0.048 if mode.startswith("fast") else 0.08
    schedule = (
        [] if mode in ("ordinary", "fastOrdinary") else [1.091, 1.223, 1.337, 1.048, 1.162, 1.279]
    )
    owned = []
    timers = []

    def launch(args, **options):
        process = subprocess.Popen(args, **options)
        owned.append(process)
        return process

    def source():
        process = launch(
            [capture, "capture", handle, str(max(depth, 1))],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )
        return process

    def activate(process):
        require(process.stdout.read(1) == b"R", "Missing first WGC frame")
        process.stdin.write(b"\x01")
        process.stdin.flush()

    with tempfile.TemporaryDirectory(prefix="cap-wgc-") as directory:
        try:
            fixture_process = launch(
                [sys.executable, __file__, "fixture", str(period)], stdout=subprocess.PIPE
            )
            handle = fixture_process.stdout.readline().decode().strip()
            require(handle.isdigit(), "No fixture")
            standby = source() if depth else None
            primary = source()
            activate(primary)
            stamps, markers, switches = [], [], []
            encoder = None
            timer = None
            sampled = []
            worker = None
            start_cycles = 0
            start_sample = 0
            started = time.monotonic()
            end = time.monotonic() + (1.5 if schedule else 6)
            while len(switches) < len(schedule) or time.monotonic() < end:
                header = primary.stdout.read(16)
                if len(header) == 16:
                    stamp, width, height = struct.unpack("<qII", header)
                    require(0 < width <= 2048 and 0 < height <= 2048, "Invalid frame size")
                    raw = primary.stdout.read(width * height * 4)
                if len(header) != 16 or len(raw) != width * height * 4:
                    require(timer and primary.wait(timeout=3) != 0, "Unexpected capture exit")
                    timer.join()
                    timer = None
                    require(len(switches) < len(schedule), "Unexpected extra exit")
                    if standby:
                        require(len(sampled) == len(switches) + 1, "Missing standby sample")
                    worker = None
                    switches.append(len(stamps))
                    primary = standby or source()
                    activate(primary)
                    standby = source() if depth else None
                    end = time.monotonic() + 1.5
                    continue
                if stamps and stamp <= stamps[-1]:
                    continue
                if encoder is None:
                    dims = (width, height)
                    encoder = launch(
                        [binary, "encode", directory, str(width), str(height)],
                        stdin=subprocess.PIPE,
                    )
                require((width, height) == dims, "Unexpected resize")
                stamps.append(stamp)
                markers.append(read_counter(raw, width, height, 4))
                encoder.stdin.write(struct.pack("<Q", stamp - stamps[0]))
                encoder.stdin.write(raw)
                if timer is None and len(switches) < len(schedule):
                    started = time.monotonic()
                    timer = threading.Timer(schedule[len(switches)], primary.kill)
                    timers.append(timer)
                    timer.start()
                if standby and timer and worker is None and time.monotonic() - started > 0.3:
                    worker = psutil.Process(standby.pid)
                    worker.cpu_percent()
                    start_sample = time.monotonic()
                    start_cycles = cycles(standby.pid)
                if worker and len(sampled) == len(switches) and time.monotonic() - started > 0.9:
                    cycle_count = cycles(worker.pid) - start_cycles
                    interval = time.monotonic() - start_sample
                    memory = worker.memory_full_info()
                    sampled.append(
                        (
                            worker.cpu_percent(),
                            memory.private / 1e6,
                            memory.uss / 1e6,
                            cycle_count / interval / 1e6,
                        )
                    )
            require(
                fixture_process.poll() is None and primary.poll() is None, "Source stopped early"
            )
            require(len(stamps) > 30 and markers[-1] > markers[0] + 30, "Insufficient motion")
            require(len(switches) == len(schedule), "Missing capture death")
            encoder.stdin.write(struct.pack("<Q", 2**64 - 1))
            encoder.stdin.close()
            require(encoder.wait(timeout=20) == 0, "Cap did not finalize")
            steps = [b - a for a, b in itertools.pairwise(markers)]
            missing = sum(max(0, d - 1) for d in steps)
            backwards = sum(d < 0 for d in steps)
            print(
                f"CAPTURE {mode} frames={len(stamps)} range={markers[0]}..{markers[-1]} missed={missing} reversed={backwards}"
            )
            for i in switches:
                print(
                    f"SWITCH {mode} gap={(stamps[i] - stamps[i - 1]) / 1e4:.3f}ms markers={markers[i - 1]}->{markers[i]}"
                )
            if sampled:
                print(
                    f"STANDBY {mode} CPU={statistics.median(m[0] for m in sampled):.2f}% private={statistics.median(m[1] for m in sampled):.2f}MB unique={statistics.median(m[2] for m in sampled):.2f}MB McyclesPerSec={statistics.median(m[3] for m in sampled):.2f}"
                )
            validate(Path(directory) / "result.mp4", width, height, markers, stamps)
            require(backwards == 0, "Counter reversed")
            if depth:
                require(all(0 <= steps[i - 1] <= 1 for i in switches), "Lost marker on takeover")
                require(missing == 0, "Missed window changes while recording")
        finally:
            for timer in timers:
                timer.cancel()
                timer.join()
            for process in reversed(owned):
                stop(process)


if __name__ == "__main__":
    if sys.argv[1] == "fixture":
        fixture(float(sys.argv[2]))
    else:
        run(Path(sys.argv[1]).resolve(strict=True), sys.argv[2])
