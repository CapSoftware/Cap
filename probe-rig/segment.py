#!/usr/bin/env python3
"""segment.py <run dir> [<run dir> ...]: the fling and scroll-back segment of each seam run, frame by frame.

The trace clock is ms since the capture started; the input log is the host clock. They are aligned on the
first slow wheel step: its burst is taken to land with the first Moved frame after it (one frame of slack).
Prints, per run, every wheel burst on the trace clock, then each frame from 300 ms before the fling to
1,500 ms after the scroll back: time, interval since the previous grab, step, shift, and stitch time."""
import re
import sys


def load(run):
    events = []
    for line in open(f"{run}/events.ev"):
        parts = line.split()
        if len(parts) >= 2 and parts[1] == "gscroll":
            events.append((float(parts[0]), int(parts[3]), int(parts[4]), parts[-1]))
    frames = []
    for line in open(f"{run}/trace.txt"):
        parts = line.split()
        if not parts or not parts[0].isdigit():
            continue
        at = int(parts[0])
        step = parts[1]
        shift = re.search(r"shift: (-?\d+)", line)
        ms = re.search(r"stitch_ms=([0-9.]+)", line)
        frames.append((at, step, int(shift.group(1)) if shift else None, float(ms.group(1)) if ms else None))
    return events, frames


after_big = "--after-big" in sys.argv
runs = [a for a in sys.argv[1:] if a != "--after-big"]

if after_big:
    for run in runs:
        rows = []
        for line in open(f"{run}/trace.txt"):
            parts = line.split()
            if not parts or not parts[0].isdigit():
                continue
            shift = re.search(r"shift: (-?\d+)", line)
            grab = re.search(r"grab_ms=([0-9.]+)", line)
            rows.append((int(parts[0]), parts[1], int(shift.group(1)) if shift else 0,
                         float(grab.group(1)) if grab else None))
        gaps = []
        for (a, step, shift, _), (b, _, _, grab) in zip(rows, rows[1:]):
            if step == "Moved" and abs(shift) >= 100:
                gaps.append((b - a, grab))
        all_gaps = sorted(b - a for (a, *_), (b, *_) in zip(rows, rows[1:]))
        median = all_gaps[len(all_gaps) // 2] if all_gaps else 0
        text = ", ".join(f"+{g} ms" + (f" (grab {gr:.1f})" if gr is not None else "") for g, gr in gaps)
        print(f"   {run.rsplit('/', 1)[-1]}: all-frame interval median {median} ms; after each move of 100+ lines: {text}")
    sys.exit(0)

for run in runs:
    events, frames = load(run)
    first_host = events[0][0]
    first_move = next(at for at, step, _, _ in frames if step == "Moved")
    to_trace = lambda host: int(round((host - first_host) * 1000)) + first_move
    fling = next(e for e in events if e[3] == "fling")
    back = next(e for e in events if e[3] == "back")
    lo, hi = to_trace(fling[0]) - 300, to_trace(back[0]) + 1500
    print(f"== {run}")
    for host, dy, n, label in events:
        at = to_trace(host)
        if lo <= at <= hi:
            print(f"   wheel {label}: {n} x {dy} px over {16 * (n - 1)} ms, posted at ~{at} ms (trace clock)")
    prev = None
    lost_run = 0
    for at, step, shift, ms in frames:
        if at < lo or at > hi:
            prev = at
            continue
        interval = at - prev if prev is not None else 0
        prev = at
        if step == "Lost":
            lost_run += 1
            if lost_run > 3:
                continue
        else:
            if lost_run > 3:
                print(f"   ... {lost_run - 3} more Lost frames")
            lost_run = 0
        extra = f" shift {shift}" if shift is not None else ""
        timing = f" stitch {ms:.2f} ms" if ms is not None else ""
        print(f"   {at:>7} ms  +{interval:>3} ms  {step}{extra}{timing}")
    if lost_run > 3:
        print(f"   ... {lost_run - 3} more Lost frames")
    gaps = [b - a for (a, *_), (b, *_) in zip(frames, frames[1:]) if lo <= a <= hi]
    if gaps:
        gaps.sort()
        print(f"   grab interval in the segment: median {gaps[len(gaps) // 2]} ms, max {gaps[-1]} ms")
