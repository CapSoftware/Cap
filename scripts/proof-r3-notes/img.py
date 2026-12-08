"""Image helpers for the round-3 Notes proofs.

diff <a.png> <b.png> <out.png> [mask x,y,w,h ...]
    Pixels whose max channel delta > 8. Prints total, outside the masks,
    and the bounding box of the changed pixels outside the masks.
distinct <png...>
    How many different images (exact pixel equality) in the list.
crop <in.png> <out.png> x,y,w,h
"""
import hashlib
import sys

from PIL import Image, ImageChops


def load(p):
    return Image.open(p).convert("RGB")


def cmd_diff(a, b, out, masks):
    A, B = load(a), load(b)
    if A.size != B.size:
        w, h = min(A.width, B.width), min(A.height, B.height)
        print(f"size_mismatch a={A.size} b={B.size} comparing {w}x{h}")
        A, B = A.crop((0, 0, w, h)), B.crop((0, 0, w, h))
    d = ImageChops.difference(A, B)
    px = d.load()
    W, H = d.size
    rects = []
    for m in masks:
        x, y, w, h = [int(float(v)) for v in m.split(",")]
        rects.append((x, y, x + w, y + h))
    total = outside = 0
    bx0, by0, bx1, by1 = W, H, -1, -1
    vis = Image.new("RGB", (W, H), (0, 0, 0))
    vp = vis.load()
    for y in range(H):
        for x in range(W):
            r, g, bb = px[x, y]
            if max(r, g, bb) > 8:
                total += 1
                masked = any(x0 <= x < x1 and y0 <= y < y1 for x0, y0, x1, y1 in rects)
                if masked:
                    vp[x, y] = (0, 90, 255)
                else:
                    outside += 1
                    vp[x, y] = (255, 40, 40)
                    bx0, by0 = min(bx0, x), min(by0, y)
                    bx1, by1 = max(bx1, x), max(by1, y)
    vis.save(out)
    bbox = f"{bx0},{by0},{bx1 - bx0 + 1},{by1 - by0 + 1}" if bx1 >= 0 else "none"
    print(f"diff_px={total} diff_px_outside_mask={outside} outside_bbox={bbox} size={W}x{H}")


def cmd_distinct(paths):
    seen = set()
    for p in paths:
        seen.add(hashlib.sha256(load(p).tobytes()).hexdigest())
    print(f"distinct={len(seen)} of {len(paths)}")


def cmd_crop(src, out, rect):
    x, y, w, h = [int(float(v)) for v in rect.split(",")]
    load(src).crop((x, y, x + w, y + h)).save(out)


if __name__ == "__main__":
    c = sys.argv[1]
    if c == "diff":
        cmd_diff(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5:])
    elif c == "distinct":
        cmd_distinct(sys.argv[2:])
    elif c == "crop":
        cmd_crop(sys.argv[2], sys.argv[3], sys.argv[4])
