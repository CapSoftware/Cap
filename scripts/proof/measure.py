"""Process measurement shared by the proof rows.

Samples a process tree every 0.5 s: CPU seconds (from ps), resident memory and,
on macOS, GPU busy as ioreg IOAccelerator "Device Utilization %". A row reads
the samples inside its own window (for example the playback window) so app
start-up does not count. Python 3.9 compatible.
"""

import os
import re
import statistics
import subprocess
import sys
import threading
import time

GPU_RE = re.compile(r'"Device Utilization %"=(\d+)')


def now():
    return time.monotonic()


DISPLAY_RE = re.compile(r"(\d+)\s*x\s*(\d+)(?:.*?@\s*([\d.]+)\s*Hz)?")


def main_display_mode():
    """(width, height, refresh Hz) of the main display, or None. Proof
    numbers from a 60 Hz and a 120 Hz display do not compare, so baselines
    are keyed by this (see display_tag)."""
    if sys.platform != "darwin":
        return None
    try:
        import json
        out = subprocess.run(["system_profiler", "SPDisplaysDataType", "-json"], stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL, text=True, timeout=30).stdout
        displays = [d for gpu in json.loads(out).get("SPDisplaysDataType", []) for d in gpu.get("spdisplays_ndrvs", [])]
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None
    if not displays:
        return None
    main = next((d for d in displays if d.get("spdisplays_main") == "spdisplays_yes"), displays[0])
    text = main.get("_spdisplays_resolution") or main.get("spdisplays_resolution") or ""
    m = DISPLAY_RE.search(text)
    if not m:
        return None
    hz = round(float(m.group(3))) if m.group(3) else None
    return int(m.group(1)), int(m.group(2)), hz


def display_tag():
    """Short name of the main display mode for baseline names, e.g. 1920x1080-120hz.
    CAP_PROOF_DISPLAY_TAG pins it (hosted runners: "nodisplay"), so a runner
    image that starts reporting its virtual display does not rename baselines."""
    pinned = os.environ.get("CAP_PROOF_DISPLAY_TAG")
    if pinned:
        return pinned
    mode = main_display_mode()
    if not mode:
        return "nodisplay"
    w, h, hz = mode
    return "{}x{}-{}hz".format(w, h, hz if hz else "unknown")


def gpu_busy_pct():
    if sys.platform != "darwin":
        return None
    try:
        out = subprocess.run(
            ["ioreg", "-r", "-d", "1", "-w", "0", "-c", "IOAccelerator"],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=5,
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return None
    values = [int(v) for v in GPU_RE.findall(out)]
    return max(values) if values else None


def parse_cputime(text):
    days = 0
    if "-" in text:
        day_text, text = text.split("-", 1)
        days = int(day_text)
    parts = [float(p) for p in text.split(":")]
    seconds = 0.0
    for part in parts:
        seconds = seconds * 60 + part
    return days * 86400 + seconds


def process_tree(root):
    try:
        out = subprocess.run(
            ["ps", "-A", "-o", "pid=,ppid=,rss=,time="],
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=5,
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return None
    children, info = {}, {}
    for line in out.splitlines():
        fields = line.split()
        if len(fields) < 4:
            continue
        pid, ppid = int(fields[0]), int(fields[1])
        children.setdefault(ppid, []).append(pid)
        info[pid] = (int(fields[2]), parse_cputime(fields[3]))
    if root not in info:
        return None
    rss = cpu = 0.0
    stack = [root]
    while stack:
        pid = stack.pop()
        if pid in info:
            rss += info[pid][0]
            cpu += info[pid][1]
        stack.extend(children.get(pid, ()))
    return {"cpu_s": cpu, "rss_mb": rss / 1024.0}


class Sampler:
    def __init__(self, pid, interval=0.5, gpu=True):
        self.pid = pid
        self.interval = interval
        self.gpu = gpu and sys.platform == "darwin"
        self.samples = []
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._loop, daemon=True)

    def __enter__(self):
        self._thread.start()
        return self

    def __exit__(self, *exc):
        self._stop.set()
        self._thread.join(5)

    def _loop(self):
        while not self._stop.is_set():
            t = now()
            sample = {"t": t}
            tree = process_tree(self.pid)
            if tree:
                sample.update(tree)
            if self.gpu:
                sample["gpu_pct"] = gpu_busy_pct()
            self.samples.append(sample)
            self._stop.wait(max(0.0, self.interval - (now() - t)))

    def window(self, start, end):
        """Summary of the samples between two now() times."""
        inside = [s for s in self.samples if start <= s["t"] <= end and "cpu_s" in s]
        if len(inside) < 2:
            return {}
        span = inside[-1]["t"] - inside[0]["t"]
        result = {
            "window_s": round(span, 2),
            "cpu_s_per_s": round((inside[-1]["cpu_s"] - inside[0]["cpu_s"]) / span, 4) if span > 0 else None,
            "rss_mb_median": round(statistics.median(s["rss_mb"] for s in inside), 1),
            "rss_mb_max": round(max(s["rss_mb"] for s in inside), 1),
        }
        gpu = [s["gpu_pct"] for s in inside if s.get("gpu_pct") is not None]
        if gpu:
            result["gpu_busy_pct"] = statistics.median(gpu)
        return result


def run_with_usage(args, env=None, cwd=None, timeout=None, stdout=None):
    started = now()
    process = subprocess.Popen(args, env=env, cwd=cwd, stdout=stdout or subprocess.DEVNULL, stderr=subprocess.STDOUT,
                               stdin=subprocess.DEVNULL)
    if not hasattr(os, "wait4"):
        # Windows has no rusage: wall time only, and the child never outlives us.
        try:
            code = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            process.kill()
            code = process.wait()
        return code, now() - started, None
    if timeout is None:
        _, status, usage = os.wait4(process.pid, 0)
    else:
        deadline = started + timeout
        while True:
            pid, status, usage = os.wait4(process.pid, os.WNOHANG)
            if pid:
                break
            if now() > deadline:
                process.kill()
                _, status, usage = os.wait4(process.pid, 0)
                break
            time.sleep(0.05)
    wall = now() - started
    code = os.waitstatus_to_exitcode(status) if hasattr(os, "waitstatus_to_exitcode") else status
    return code, wall, usage.ru_utime + usage.ru_stime
