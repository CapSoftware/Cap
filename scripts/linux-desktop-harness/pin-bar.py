#!/usr/bin/env python3
"""Usage: pin-bar.py <screen.png> <pin x> <pin y> <pin width> <pin height> <control>

Finds a pin's hover bar on a screenshot of the desktop (the dark rounded row
just above or below the pin) and prints where to click a control on it, as
`x y`, or `none`. Controls: `bar` (the row itself, as `x y width height`),
`copy`, `edit` and `click-through` (read with tesseract), `close` (the row's
right end) and `opacity` (near the low end of its slider)."""
import subprocess
import sys
import tempfile

from PIL import Image

screen = Image.open(sys.argv[1]).convert("RGB")
pin_x, pin_y, pin_w, pin_h = (int(value) for value in sys.argv[2:6])
control = sys.argv[6]
width, height = screen.size


def dark(pixel):
    r, g, b = pixel
    return r < 60 and g < 60 and b < 70 and max(r, g, b) - min(r, g, b) < 16


def row_run(y):
    """The longest run of the bar's dark grey on row y, near the pin."""
    left = max(0, pin_x - 200)
    right = min(width, pin_x + pin_w + 200)
    best, start = (0, 0), None
    for x in range(left, right):
        if dark(screen.getpixel((x, y))):
            start = x if start is None else start
            if x - start > best[1] - best[0]:
                best = (start, x)
        else:
            start = None
    return best


bar = None
for ys in (range(max(0, pin_y - 60), pin_y), range(pin_y + pin_h, min(height, pin_y + pin_h + 60))):
    rows = [(y, row_run(y)) for y in ys]
    rows = [(y, run) for y, run in rows if run[1] - run[0] > 120]
    if rows:
        top, bottom = rows[0][0], rows[-1][0]
        left = min(run[0] for _, run in rows)
        right = max(run[1] for _, run in rows)
        bar = (left, top, right - left + 1, bottom - top + 1)
        break
if bar is None:
    print("none")
    sys.exit(0)
bx, by, bw, bh = bar
middle = by + bh // 2
if control == "bar":
    print(bx, by, bw, bh)
    sys.exit(0)
if control == "close":
    print(bx + bw - 4 - 12, middle)
    sys.exit(0)

crop = screen.crop((bx, by, bx + bw, by + bh)).resize((bw * 4, bh * 4))
# White text on a dark row reads better inverted.
crop = Image.eval(crop.convert("L"), lambda value: 255 - value)
with tempfile.NamedTemporaryFile(suffix=".png") as file:
    crop.save(file.name)
    tsv = subprocess.run(["tesseract", file.name, "-", "--psm", "7", "tsv"],
                         capture_output=True, text=True).stdout
words = []
for line in tsv.splitlines()[1:]:
    parts = line.split("\t")
    if len(parts) == 12 and parts[11].strip():
        left, _, w = int(parts[6]), int(parts[7]), int(parts[8])
        words.append((parts[11].strip().lower(), bx + left // 4, bx + (left + w) // 4))
wanted = {"copy": "copy", "edit": "edit", "click-through": "click", "opacity": "pacity"}[control]
for word, start, end in words:
    if wanted in word:
        if control == "opacity":
            # The slider starts 8 points after the label and is 84 wide.
            print(end + 8 + 10, middle)
        else:
            print((start + end) // 2, middle)
        sys.exit(0)
print("none", " ".join(word for word, _, _ in words))
