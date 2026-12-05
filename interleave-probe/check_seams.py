"""Decode the per-row barcode down a stitched image and report seams.

Each 24pt row of page.html starts with a green marker cell and 12 black or
white cells holding the row number. A seam-free stitch reads every row
number once, in order, each for exactly one row height.
"""
import sys
from PIL import Image

def main(path):
    im = Image.open(path).convert("RGB")
    w, h = im.size
    px = im.load()
    def green(c):
        return c[1] > 150 and c[0] < 80 and c[2] < 80
    # Marker column and cell width from the first line that has one.
    x0 = cell = None
    for y in range(h):
        for x in range(min(w, 400)):
            if green(px[x, y]):
                e = x
                while e < w and green(px[e, y]):
                    e += 1
                # The page draws 12 px cells; a region that starts inside
                # the marker crops it, so anchor on the marker's right edge.
                cell = max(e - x, 12)
                x0 = e - cell
                break
        if x0 is not None:
            break
    if x0 is None:
        print("no marker found"); return 2
    values = []
    for y in range(h):
        if not green(px[x0 + cell - 2, y]):
            values.append(None); continue
        v = 0
        for k in range(12):
            c = px[x0 + cell * (k + 1) + cell // 2, y]
            v = v * 2 + (1 if sum(c) < 384 else 0)
        values.append(v)
    runs = []  # (value, start, length)
    for y, v in enumerate(values):
        if v is None:
            continue
        if runs and runs[-1][0] == v and runs[-1][1] + runs[-1][2] == y:
            runs[-1][2] += 1
        else:
            runs.append([v, y, 1])
    # Ignore a row cut by the header/footer edge: only interior runs count.
    full = [r for r in runs[1:-1]]
    height = max(set(r[2] for r in full), key=[r[2] for r in full].count) if full else 0
    problems = []
    for a, b in zip(runs, runs[1:]):
        if b[0] != a[0] + 1:
            problems.append(f"y={b[1]}: row {a[0]} then row {b[0]}")
    for r in full:
        if abs(r[2] - height) > 1:
            problems.append(f"y={r[1]}: row {r[0]} is {r[2]} px tall, expected {height}")
    print(f"image {w}x{h}, cell {cell}px, rows {runs[0][0]}..{runs[-1][0]} ({len(runs)} decoded), row height {height}px")
    if problems:
        print(f"SEAMS: {len(problems)}")
        for p in problems[:40]:
            print("  " + p)
        return 1
    print("no seams: every row once, in order, full height")
    return 0

sys.exit(main(sys.argv[1]))
