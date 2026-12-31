#!/usr/bin/env python3
"""Usage: scroll-rows.py <stitched.png>

Reads the row codes of a stitched scrolling capture of scroll-window.js (row
y is coloured (y & 255, y >> 8, 128)) from the middle column, and prints
`first=<code> last=<code> rows=<n> breaks=<n>`, where a break is a row whose
code is not the one before plus one (a gap, a repeat, a seam)."""
import os
import sys

source_path = os.path.join(os.path.dirname(os.path.abspath(__file__)), "region-diff.py")
# region-diff.py runs its comparison at import; only its reader is wanted.
namespace = {}
exec(compile(open(source_path).read().split("\ndef rect(")[0], source_path, "exec"), namespace)
width, height, rows = namespace["read_png"](sys.argv[1])
middle = width // 2
codes = [rows[y][middle * 3] + 256 * rows[y][middle * 3 + 1] for y in range(height)]
breaks = sum(1 for a, b in zip(codes, codes[1:]) if b != a + 1)
print(f"first={codes[0]} last={codes[-1]} rows={height} breaks={breaks}")
