#!/usr/bin/env python3
# cmp.py <shot.png> <reference.png> [bar_x bar_y bar_w bar_h]
# Pixel compare of the app's saved Area screenshot against a non-recording capture of the same rect.
# Both are read as raw RGB values (any embedded colour profile is ignored, as check_out.py does; the
# fixture is drawn in the display's own colour space, so the raw values are the display's).
# The optional box is where the recording controls bar sat, in shot pixels; differing pixels outside
# it are counted on their own, so a pre-fix shot shows "only the bar differs".
# Prints one line of key=value fields:
#   shot=WxH ref=WxH same_size=yes|no maxdiff=N diffpx=N diffpx_outside_bar=N diff_bbox=x,y,w,h|- white_shot=N white_ref=N
#   (white = pixels with every channel >= 248: the bar's pill; the coordinate fixture has none in these layouts)
import sys

import numpy as np
from PIL import Image


def load(p):
    try:
        im = Image.open(p)
        im.load()
        return np.asarray(im.convert("RGB")).astype(np.int32)
    except Exception:
        return None


a, b = load(sys.argv[1]), load(sys.argv[2])
if a is None or b is None:
    print(f"shot={'-' if a is None else 'ok'} ref={'-' if b is None else 'ok'} same_size=no maxdiff=- diffpx=- "
          "diffpx_outside_bar=- diff_bbox=- white_shot=- white_ref=-")
    sys.exit(0)
white = lambda x: int((x.min(axis=2) >= 248).sum())
sa = f"{a.shape[1]}x{a.shape[0]}"
sb = f"{b.shape[1]}x{b.shape[0]}"
if a.shape != b.shape:
    print(f"shot={sa} ref={sb} same_size=no maxdiff=- diffpx=- diffpx_outside_bar=- diff_bbox=- "
          f"white_shot={white(a)} white_ref={white(b)}")
    sys.exit(0)
d = np.abs(a - b).max(axis=2)
mask = d > 0
outside = mask.copy()
if len(sys.argv) >= 7:
    x, y, w, h = (int(round(float(v))) for v in sys.argv[3:7])
    x0, y0 = max(0, x - 4), max(0, y - 4)
    outside[y0:max(0, y + h + 4), x0:max(0, x + w + 4)] = False
ys, xs = np.nonzero(mask)
bbox = f"{xs.min()},{ys.min()},{xs.max() - xs.min() + 1},{ys.max() - ys.min() + 1}" if len(xs) else "-"
print(f"shot={sa} ref={sb} same_size=yes maxdiff={int(d.max())} diffpx={int(mask.sum())} "
      f"diffpx_outside_bar={int(outside.sum())} diff_bbox={bbox} white_shot={white(a)} white_ref={white(b)}")
