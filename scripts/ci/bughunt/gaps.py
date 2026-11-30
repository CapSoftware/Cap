#!/usr/bin/env python3
"""gaps.py <case dir>: stretches of near-silence in each note microphone track (a tone plays the
whole time, so any of them is audio the note lost), with their place in the note."""
import os
import subprocess
import sys

import struct

case = sys.argv[1]
tracks = []
for root, _, files in os.walk(os.path.join(case, "data")):
    for f in files:
        if f.endswith(".ogg"):
            tracks.append(os.path.join(root, f))
if not tracks:
    print("no audio tracks found")
for path in sorted(tracks):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", path, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"],
        capture_output=True,
    ).stdout
    n = len(raw) // 4
    samples = struct.unpack(f"<{n}f", raw[: n * 4])
    win = 1600  # 100 ms
    quiet = []
    for i in range(0, n, win):
        block = samples[i : i + win]
        peak = max((abs(x) for x in block), default=0.0)
        quiet.append(peak < 0.01)
    runs = []
    start = None
    for i, q in enumerate(quiet + [False]):
        if q and start is None:
            start = i
        elif not q and start is not None:
            if i - start >= 3:
                runs.append((start / 10, i / 10))
            start = None
    total = sum(b - a for a, b in runs)
    print(
        f"{os.path.relpath(path, case)} length={n / 16000:.1f}s quiet_total={total:.1f}s "
        + " ".join(f"[{a:.1f}-{b:.1f}s]" for a, b in runs)
    )
