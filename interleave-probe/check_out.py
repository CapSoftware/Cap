#!/usr/bin/env python3
# check_out.py <image> [expect_x expect_y expect_w expect_h scale]
# Checks one capture against the coordinate-coded fixture (pw fixture): every fixture pixel encodes
# its own global backing-store position as (x & 255, y & 255, (x>>8)<<4 | (y>>8)).
# Codes are 12 bits per axis, so a display with a negative origin decodes modulo 4096: the expected
# origin is compared modulo 4096 too.
# Prints: verdict w h origin_x origin_y match_frac nonfixture_px
#   verdict: ok | empty (0 px or unreadable) | black (>= 98% near-black) | flat (one colour) |
#            region (decoded origin differs from the expected rect by > 2 px) | size (w/h off by > 2 px) |
#            nofixture (under 50% of pixels decode consistently; e.g. a window shot with padding)
import sys

import numpy as np
from PIL import Image

try:
    im = Image.open(sys.argv[1])
    im.load()
except Exception:
    print("empty 0 0 - - 0 -")
    sys.exit(0)
a = np.asarray(im.convert("RGB")).astype(np.int32)
h, w = a.shape[:2]
if w == 0 or h == 0:
    print("empty 0 0 - - 0 -")
    sys.exit(0)
if (a.max(axis=2) < 12).mean() >= 0.98:
    print(f"black {w} {h} - - 0 -")
    sys.exit(0)
if a.reshape(-1, 3).std(axis=0).max() < 0.5:
    print(f"flat {w} {h} - - 0 -")
    sys.exit(0)

# Decode each pixel's claimed position and compare with its place in the image.
gx = ((a[..., 2] >> 4) << 8) | a[..., 0]
gy = ((a[..., 2] & 15) << 8) | a[..., 1]
yy, xx = np.mgrid[0:h, 0:w]
ox, oy = gx - xx, gy - yy
# Most common offset = the capture's origin in global backing pixels.
key = (ox.astype(np.int64) + 10000) * 100000 + (oy.astype(np.int64) + 10000)
vals, counts = np.unique(key, return_counts=True)
best = vals[np.argmax(counts)]
frac = counts.max() / key.size
bx, by = int(best // 100000 - 10000), int(best % 100000 - 10000)
nonfix = int(key.size - counts.max())
verdict = "ok"


def off(got, want):
    return abs((got - want + 2048) % 4096 - 2048)


if frac < 0.5:
    verdict = "nofixture"
elif len(sys.argv) >= 7:
    ex, ey, ew, eh, sc = (float(v) for v in sys.argv[2:7])
    if off(bx, ex * sc) > 2 or off(by, ey * sc) > 2:
        verdict = "region"
    elif abs(w - ew * sc) > 2 or abs(h - eh * sc) > 2:
        verdict = "size"
print(f"{verdict} {w} {h} {bx} {by} {frac:.3f} {nonfix}")
