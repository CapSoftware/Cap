#!/usr/bin/env python3
"""Experiment only: lines up holes in each recorded screen track with an
independent VideoToolbox probe (vtprobe.log, mach host ticks) and with Cap's
slow encoder-call lines. Usage: vtprobe-correlate.py <dump dir> <probe log>"""
import glob
import json
import os
import re
import sys

dump, probe_path = sys.argv[1], sys.argv[2]

probe = []
numer, denom = 125, 3
status = "missing"
clock = None
if os.path.exists(probe_path):
    for line in open(probe_path):
        parts = line.split()
        if not parts:
            continue
        if parts[0] == "timebase":
            numer, denom = int(parts[1]), int(parts[2])
        elif parts[0] == "clock":
            clock = (int(parts[1]), int(parts[2]))
        elif parts[0] in ("ready", "unavailable"):
            status = line.strip()
        elif parts[0] == "out" and len(parts) >= 5:
            probe.append((int(parts[2]), int(parts[3]) * numer / denom / 1e6))
probe.sort()
print(f"probe: {status}, {len(probe)} encoded frames")
if probe:
    lat = sorted(p[1] for p in probe)
    print(
        f"probe latency ms: p50 {lat[len(lat) // 2]:.1f}, p99 {lat[int(len(lat) * 0.99)]:.1f}, "
        f"max {lat[-1]:.1f}, over 150 ms: {sum(1 for l in lat if l > 150)}"
    )


def probe_worst(start_tick, end_tick):
    worst = 0.0
    n = 0
    for submitted, ms in probe:
        done = submitted + ms * 1e6 * denom / numer
        if done >= start_tick and submitted <= end_tick:
            worst = max(worst, ms)
            n += 1
    return worst, n


for csv in sorted(glob.glob(os.path.join(dump, "*-screen.csv"))):
    stem = os.path.basename(csv)[: -len("-screen.csv")]
    sources = sorted(glob.glob(os.path.join(dump, "sources", f"{stem}-a*.json")))
    sources = [s for s in sources if re.search(r"-a\d+\.json$", s)]
    if not sources:
        continue
    meta = json.load(open(sources[-1]))
    reference = meta["reference"]
    tb = meta.get("timebase") or [numer, denom]
    secs_to_ticks = 1e9 * tb[1] / tb[0]
    seen = {}
    for row in open(csv).read().split("\n")[1:]:
        if not row:
            continue
        pts, index, truth, _ = row.split(",")
        seen.setdefault(int(index), float(truth))
    indices = sorted(seen)
    holes = []
    for a, b in zip(indices, indices[1:]):
        if b - a >= 4:
            holes.append((a, b, seen[a], seen[b]))
    window = meta.get("window_secs") or [0, 0]
    w0, w1 = reference + window[0] * secs_to_ticks, reference + window[1] * secs_to_ticks
    case_worst, case_n = probe_worst(w0, w1)
    print(
        f"{stem}: {len(indices)} pictures, {len(holes)} holes of 3+ pictures; "
        f"probe in recording: worst {case_worst:.0f} ms over {case_n} frames"
    )
    for a, b, ta, tb_ in holes:
        start = reference + ta * secs_to_ticks
        end = reference + tb_ * secs_to_ticks
        worst, n = probe_worst(start, end)
        print(
            f"  hole {a}->{b} ({b - a - 1} missing) {ta - window[0]:.2f}s..{tb_ - window[0]:.2f}s "
            f"({(tb_ - ta) * 1000:.0f} ms): probe worst {worst:.0f} ms over {n} frames"
        )

for log in sorted(glob.glob(os.path.join(dump, "cap-log", "*.log"))):
    slow = [
        line.strip()[:200]
        for line in open(log, errors="replace")
        if "exceeded" in line and "queue_hw_pixel_buffer" in line
    ]
    big = [s for s in slow if int(re.search(r"elapsed_ms=(\d+)", s).group(1)) >= 150]
    if big:
        print(f"{os.path.basename(log)}: {len(big)} encoder calls of 150 ms or more")
        for s in big:
            note = ""
            if clock:
                import datetime
                at = datetime.datetime.strptime(s[:26], "%Y-%m-%dT%H:%M:%S.%f").replace(tzinfo=datetime.timezone.utc)
                ms = int(re.search(r"elapsed_ms=(\d+)", s).group(1))
                end_ns = int(at.timestamp() * 1e9)
                end_tick = clock[0] + (end_ns - clock[1]) * denom / numer
                start_tick = end_tick - ms * 1e6 * denom / numer
                worst, n = probe_worst(start_tick, end_tick)
                note = f" | probe worst {worst:.0f} ms over {n} frames"
            print("  " + s[:26] + " elapsed_ms=" + re.search(r"elapsed_ms=(\d+)", s).group(1) + note)
