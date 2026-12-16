import ctypes
import itertools
import json
import subprocess
import time
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


def cycles(pid):
    from ctypes import wintypes

    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.OpenProcess.argtypes = (wintypes.DWORD, wintypes.BOOL, wintypes.DWORD)
    kernel.OpenProcess.restype = wintypes.HANDLE
    kernel.QueryProcessCycleTime.argtypes = (wintypes.HANDLE, ctypes.POINTER(ctypes.c_ulonglong))
    kernel.CloseHandle.argtypes = (wintypes.HANDLE,)
    handle = kernel.OpenProcess(0x1000, False, pid)
    if not handle:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        count = ctypes.c_ulonglong()
        if not kernel.QueryProcessCycleTime(handle, ctypes.byref(count)):
            raise ctypes.WinError(ctypes.get_last_error())
        return count.value
    finally:
        kernel.CloseHandle(handle)


def exercise(cli, session, marker, mode):
    import psutil

    recorder = psutil.Process(session["pid"])
    require(Path(recorder.exe()).samefile(cli), "Unexpected recording executable")
    require(session["recordingId"] in recorder.cmdline(), "Unexpected recording session")
    binary = cli.with_name("cap-muxer.exe")
    if mode == "previous":
        binary = cli.parent / "previous" / binary.name

    def writer():
        found = []
        for child in recorder.children():
            try:
                if child.name().lower() == binary.name and Path(child.exe()).samefile(binary):
                    found.append(child)
            except psutil.NoSuchProcess:
                continue
        require(len(found) <= 1, "Multiple writers for one window")
        return found[0] if found else None

    def replace(child, suspend):
        start = time.monotonic()
        if suspend:
            child.suspend()
        else:
            child.kill()
        try:
            child.wait(timeout=7)
        finally:
            if suspend and child.is_running():
                child.resume()
        while time.monotonic() - start < 8:
            replacement = writer()
            if replacement and replacement != child:
                latency = 1000 * (time.monotonic() - start)
                print(
                    f"{mode} writer {child.pid} replaced by {replacement.pid} in {latency:.1f} ms"
                )
                return replacement
            time.sleep(0.02)
        raise RuntimeError("No replacement writer")

    def counters(process):
        times = process.cpu_times()
        return times.user + times.system, cycles(process.pid)

    begin = time.monotonic()
    time.sleep(1)
    child = writer()
    require(bool(child) == (mode != "ordinary"), f"Unexpected writer for {mode}")
    if mode in ("crash", "stall"):
        child = replace(child, mode == "stall")
        time.sleep(1.4)
        if mode == "crash":
            child = replace(child, False)
        marker.touch()
        time.sleep(2)
    else:
        processes = [recorder, child] if child else [recorder]
        samples = []
        started = time.monotonic()
        initial = [counters(p) for p in processes]
        unique = []
        for index in range(120):
            if index == 60:
                marker.touch()
            if index % 10 == 0:
                unique.append([p.memory_full_info().uss for p in processes])
            samples.append([p.memory_info() for p in processes])
            time.sleep(0.1)
        final = [counters(p) for p in processes]
        elapsed = time.monotonic() - started
        usage = 0
        for i, process in enumerate(processes):
            cpu = 100 * (final[i][0] - initial[i][0]) / elapsed
            usage += cpu
            rate = (final[i][1] - initial[i][1]) / elapsed / 1e6
            peak = max(row[i] for row in unique) / 1e6
            private = max(row[i].private for row in samples) / 1e6
            print(
                f"PROCESS {mode} {process.name()} CPU={cpu:.2f}% McyclesPerSec={rate:.2f} unique={peak:.2f}MB private={private:.2f}MB"
            )
        rss = max(sum(m.rss for m in row) for row in samples) / 1e6
        private = max(sum(m.private for m in row) for row in samples) / 1e6
        print(
            f"METRICS {mode} CPU={usage:.2f}% peakWorkingSet={rss:.2f}MB peakPrivate={private:.2f}MB"
        )
    if child and mode in ("previous", "protected"):
        libraries = sorted(
            Path(region.path).name
            for region in child.memory_maps()
            if Path(region.path)
            .name.lower()
            .startswith(("avformat-", "avfilter-", "avdevice-", "avcodec-"))
        )
        print(f"LIBRARIES {mode} {libraries}")
    require(writer() == child, "Writer changed unexpectedly")
    return time.monotonic() - begin


def verify(source, rgb, measured):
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
            source,
        ],
        timeout=30,
    )
    timestamps = [float(f["best_effort_timestamp_time"]) for f in json.loads(probe)["frames"]]
    pixels = rgb(source, "crop=iw/2:ih/2,scale=8:8:flags=area")
    require(len(pixels) == len(timestamps) * 192 and len(timestamps) > 2, "Missing frames")
    gaps = [b - a for a, b in itertools.pairwise(timestamps)]
    span = timestamps[-1] - timestamps[0]
    print(
        f"TIMING frames={len(timestamps)} measured={measured:.3f}s span={span:.3f}s largestGap={max(gaps) * 1000:.2f}ms"
    )
    require(min(gaps) > 0 and max(gaps) < 0.25, "Invalid or discontinuous video timestamps")
    require(span >= measured - 0.35, "Recording lost time")
    green, blue = [
        [sum(pixels[i + channel : i + 192 : 3]) / 64 for i in range(0, len(pixels), 192)]
        for channel in (1, 2)
    ]
    after = [b < 233 for b in blue]
    require(after == sorted(after) and any(after) and not all(after), "Missing or reordered marker")
    switch = after.index(True)
    for start, end in [(0, switch), (switch, len(green))]:
        require(timestamps[end - 1] - timestamps[start] > 0.6, "Marker phase truncated")
        transitions = [
            timestamps[i] for i in range(start + 1, end) if abs(green[i] - green[i - 1]) > 30
        ]
        require(len(transitions) >= 2, "Missing motion in marker phase")
        changes = [timestamps[start], *transitions, timestamps[end - 1]]
        require(max(b - a for a, b in itertools.pairwise(changes)) < 0.7, "Animation froze")
    print(f"Verified motion before and after marker at {timestamps[switch]:.3f}s")
