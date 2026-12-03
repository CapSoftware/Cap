# findbtn.py <screen.png> [x y w h]: print "x y" (points) of the centre of the largest Cap-blue
# blob on screen (optionally only inside a rect), or nothing. Scale = image px / display points,
# read from `pw displays` is not needed: the main display's width in points is passed via PTS_W.
import os
import sys

import numpy as np
from PIL import Image

im = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(np.int16)
h, w, _ = im.shape
pts_w = float(os.environ.get("PTS_W", w))
scale = w / pts_w
r, g, b = im[..., 0], im[..., 1], im[..., 2]
# Cap's primary blue is roughly (71, 133, 255); accept a band around it.
mask = (b > 200) & (r < 120) & (g > 90) & (g < 175) & (b - r > 110)
if len(sys.argv) >= 6:
    x, y, rw, rh = (int(float(v) * scale) for v in sys.argv[2:6])
    sub = np.zeros_like(mask)
    sub[max(0, y):y + rh, max(0, x):x + rw] = True
    mask &= sub
ys, xs = np.nonzero(mask)
if len(xs) < 40:
    sys.exit(0)
# Largest blob by a coarse grid vote, then the bbox of mask pixels near it.
cell = max(8, int(16 * scale))
gy, gx = ys // cell, xs // cell
keys, counts = np.unique(gy * 100000 + gx, return_counts=True)
best = keys[np.argmax(counts)]
cy, cx = (best // 100000) * cell, (best % 100000) * cell
near = (abs(ys - cy) < 4 * cell) & (abs(xs - cx) < 8 * cell)
print(f"{int(xs[near].mean() / scale)} {int(ys[near].mean() / scale)}")
