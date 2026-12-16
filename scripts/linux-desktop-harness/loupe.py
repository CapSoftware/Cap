#!/usr/bin/env python3
"""Usage: loupe.py <screen.png> <x> <y> [reach]

Counts the pixels near (x, y) on a screenshot that show the coded wallpaper
(fixture-png.py) magnified: each such pixel names, in its colour, a desktop
point within `reach` (default 40) of (x, y) other than its own place, and
names the same point as the pixel to its right. A picker's magnifier at
(x, y) draws hundreds of them; the plain wallpaper draws none. Prints
`loupe=<n>`."""
import importlib.machinery
import os
import sys

region_diff = importlib.machinery.SourceFileLoader(
    "region_diff_png", os.path.join(os.path.dirname(os.path.abspath(__file__)), "region-diff.py")
)
# region-diff.py runs its comparison at import; only its reader is wanted.
source = open(region_diff.path).read().split("\ndef rect(")[0]
namespace = {}
exec(compile(source, region_diff.path, "exec"), namespace)
read_png = namespace["read_png"]

path, px, py = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
reach = int(sys.argv[4]) if len(sys.argv) > 4 else 40
width, height, rows = read_png(path)


def decode(row, x):
    r, g, b = row[x * 3], row[x * 3 + 1], row[x * 3 + 2]
    return ((b >> 4) << 8) | r, ((b & 15) << 8) | g


count = 0
for y in range(max(py - 160, 0), min(py + 160, height)):
    row = rows[y]
    for x in range(max(px - 160, 0), min(px + 160, width) - 1):
        sx, sy = decode(row, x)
        if abs(sx - px) >= reach or abs(sy - py) >= reach:
            continue
        if abs(sx - x) + abs(sy - y) <= 4:
            continue
        if decode(row, x + 1) == (sx, sy):
            count += 1
print(f"loupe={count}")
