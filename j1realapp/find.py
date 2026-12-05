"""find.py <png> <hex> <scale> <min_y_pt> [x_min_pt x_max_pt]: centre (in screen points) of the pixels near a colour.

Prints "x y n" (n = matching pixels) or "0 0 0" when nothing matches. Channels within 40 of the target count.
"""
import sys
from PIL import Image

path, hexv, scale, min_y = sys.argv[1], sys.argv[2].lstrip("#"), float(sys.argv[3]), float(sys.argv[4])
x_min = float(sys.argv[5]) if len(sys.argv) > 5 else 0.0
x_max = float(sys.argv[6]) if len(sys.argv) > 6 else 1e9
target = tuple(int(hexv[i:i + 2], 16) for i in (0, 2, 4))
im = Image.open(path).convert("RGB")
w, h = im.size
px = im.load()
xs, ys = [], []
y0 = int(min_y * scale)
for y in range(max(0, y0), h, 1):
    for x in range(int(x_min * scale), min(w, int(x_max * scale) + 1)):
        p = px[x, y]
        if all(abs(p[i] - target[i]) <= 40 for i in range(3)):
            xs.append(x)
            ys.append(y)
if not xs:
    print("0 0 0")
else:
    # keep the largest blob roughly: the median point, then pixels within 20 pt of it
    xs_sorted, ys_sorted = sorted(xs), sorted(ys)
    mx, my = xs_sorted[len(xs) // 2], ys_sorted[len(ys) // 2]
    near = [(x, y) for x, y in zip(xs, ys) if abs(x - mx) <= 20 * scale and abs(y - my) <= 20 * scale]
    cx = sum(x for x, _ in near) / len(near) / scale
    cy = sum(y for _, y in near) / len(near) / scale
    print(f"{cx:.0f} {cy:.0f} {len(near)}")
