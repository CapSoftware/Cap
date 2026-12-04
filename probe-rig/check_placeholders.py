#!/usr/bin/env python3
"""check_placeholders.py PNG: rows of the lazy page's grey placeholder (204,204,204) in a saved capture.
A row counts as placeholder when at least 90% of its pixels are within 3 of 204 on every channel.
Prints the image size, every placeholder run, and the bottom rows' colours."""
import sys
import numpy as np
from PIL import Image

img = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(int)
h, w, _ = img.shape
grey = (np.abs(img - 204) <= 3).all(axis=2).mean(axis=1) >= 0.9
runs, start = [], None
for y, g in enumerate(list(grey) + [False]):
    if g and start is None:
        start = y
    if not g and start is not None:
        runs.append((start, y - 1))
        start = None
print(f"image {w}x{h}; placeholder rows: {int(grey.sum())} in {len(runs)} runs {runs[:10]}")
tail = runs and runs[-1][1] >= h - 41
print("bottom edge:", "PLACEHOLDER (half-drawn)" if tail else "drawn")
for y in (h - 40, h - 20, h - 1):
    print(f"  row {y}: mid pixel {tuple(img[y, w // 2])}")
sys.exit(1 if grey.any() else 0)
