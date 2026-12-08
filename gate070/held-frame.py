#!/usr/bin/env python3
# usage: held-frame.py <reference.mp4> <export.mp4> [first_tail_frame]
# Decodes both files to 64x36 gray frames with ffmpeg and prints, for the frames of the export
# from first_tail_frame on (default 0), which reference frame is nearest (mean absolute
# difference on a 0..255 scale) and how far the reference's last frame is.
import subprocess, sys

W, H = 64, 36


def frames(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", path, "-vf", f"scale={W}:{H}", "-pix_fmt", "gray",
         "-f", "rawvideo", "-"],
        capture_output=True, check=True).stdout
    n = W * H
    return [raw[i:i + n] for i in range(0, len(raw) - n + 1, n)]


def mad(a, b):
    return sum(abs(x - y) for x, y in zip(a, b)) / len(a)


ref = frames(sys.argv[1])
exp = frames(sys.argv[2])
start = int(sys.argv[3]) if len(sys.argv) > 3 else 0
nearest = {}
worst_to_nearest = 0.0
to_last = []
for f in exp[start:]:
    d = [mad(f, r) for r in ref]
    i = min(range(len(d)), key=d.__getitem__)
    nearest[i] = nearest.get(i, 0) + 1
    worst_to_nearest = max(worst_to_nearest, d[i])
    to_last.append(d[-1])
mean = sum(sum(f) for f in exp[start:]) / max(1, len(exp[start:]) * W * H)
print(f"ref frames {len(ref)}, export frames {len(exp)}, tail from {start}: {len(exp) - start} frames, "
      f"mean level {mean:.1f}")
print("nearest reference frame -> count:", dict(sorted(nearest.items())),
      f"worst distance to its nearest {worst_to_nearest:.2f}")
if to_last:
    print(f"distance to the reference's LAST frame ({len(ref) - 1}): min {min(to_last):.2f} max {max(to_last):.2f}")
