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


def gpu_busy_pct():
    """Device Utilization % of the busiest IOAccelerator, or None where there is none."""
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
    """ps cputime ([[dd-]hh:]mm:ss[.ff]) in seconds."""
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
    """CPU seconds and resident MB of root and its descendants."""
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
    """Run a command; return (exit code, wall s, CPU s of the process and its children)."""
    started = now()
    process = subprocess.Popen(args, env=env, cwd=cwd, stdout=stdout or subprocess.DEVNULL, stderr=subprocess.STDOUT,
                               stdin=subprocess.DEVNULL)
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
