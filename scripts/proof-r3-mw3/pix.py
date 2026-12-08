"""Fixtures and pixel checks for the round 3 overlay proofs.

wallpaper <kind> <w> <h> <out>       white | black | photo (busy, procedural)
pair <base.png> <head.png> <out> <title>   side by side, labelled, for review
crop <in> <x> <y> <w> <h> <scale> <out>    region in screen points
offcolor <png> <hex> <x> <y> <w> <h> <scale>  share of pixels far from hex
mean <png> <x> <y> <w> <h> <scale>          mean RGB of a region
"""

import math
import random
import sys
import warnings

warnings.filterwarnings("ignore")

from PIL import Image, ImageDraw, ImageFilter, ImageFont


def wallpaper(kind, w, h, out):
    w, h = int(w), int(h)
    if kind == "white":
        Image.new("RGB", (w, h), (255, 255, 255)).save(out)
        return
    if kind == "black":
        Image.new("RGB", (w, h), (0, 0, 0)).save(out)
        return
    # Busy "photo": sky gradient, sun, layered hills, trees and fine grain.
    # Deterministic so base and head see the same pixels.
    rnd = random.Random(5247)
    img = Image.new("RGB", (w, h))
    px = img.load()
    for y in range(h):
        t = y / h
        r = int(40 + 180 * t)
        g = int(110 + 90 * (1 - abs(t - 0.4)))
        b = int(220 - 120 * t)
        for x in range(w):
            px[x, y] = (r, g, b)
    d = ImageDraw.Draw(img)
    d.ellipse((w * 0.68, h * 0.08, w * 0.68 + h * 0.22, h * 0.30), fill=(255, 214, 120))
    for layer, (col, base) in enumerate([((70, 120, 80), 0.55), ((40, 90, 60), 0.68), ((25, 60, 40), 0.8)]):
        pts = [(0, h)]
        for i in range(0, 41):
            x = w * i / 40
            y = h * base + math.sin(i * 0.7 + layer) * h * 0.05 + rnd.uniform(-h * 0.02, h * 0.02)
            pts.append((x, y))
        pts.append((w, h))
        d.polygon(pts, fill=col)
    for _ in range(140):
        x = rnd.uniform(0, w)
        y = rnd.uniform(h * 0.6, h)
        s = rnd.uniform(10, 46)
        d.polygon([(x, y - s * 2), (x - s, y + s * 0.4), (x + s, y + s * 0.4)],
                  fill=(rnd.randint(10, 60), rnd.randint(70, 130), rnd.randint(30, 70)))
    for _ in range(60):
        x = rnd.uniform(0, w)
        y = rnd.uniform(0, h * 0.45)
        d.ellipse((x, y, x + rnd.uniform(60, 220), y + rnd.uniform(16, 50)), fill=(245, 245, 250))
    img = img.filter(ImageFilter.GaussianBlur(0.6))
    noise = Image.effect_noise((w, h), 28).convert("RGB")
    img = Image.blend(img, noise, 0.10)
    img.save(out)


def load_font(size):
    for path in ("/System/Library/Fonts/Supplemental/Arial.ttf", "C:/Windows/Fonts/arial.ttf",
                 "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"):
        try:
            return ImageFont.truetype(path, size)
        except OSError:
            continue
    return ImageFont.load_default()


def pair(base, head, out, title):
    a = Image.open(base).convert("RGB")
    b = Image.open(head).convert("RGB")
    h = max(a.height, b.height)
    bar = 44
    canvas = Image.new("RGB", (a.width + b.width + 12, h + bar), (24, 24, 24))
    canvas.paste(a, (0, bar))
    canvas.paste(b, (a.width + 12, bar))
    d = ImageDraw.Draw(canvas)
    f = load_font(24)
    d.text((10, 8), f"BASE  {title}", fill=(255, 255, 255), font=f)
    d.text((a.width + 22, 8), f"HEAD  {title}", fill=(255, 255, 255), font=f)
    canvas.save(out)


def region(img, x, y, w, h, scale):
    s = float(scale)
    box = (int(float(x) * s), int(float(y) * s), int((float(x) + float(w)) * s), int((float(y) + float(h)) * s))
    return img.crop(box)


def offcolor(png, hexcol, x, y, w, h, scale):
    img = Image.open(png).convert("RGB")
    r = region(img, x, y, w, h, scale)
    hexcol = hexcol.lstrip("#")
    target = tuple(int(hexcol[i:i + 2], 16) for i in (0, 2, 4))
    data = list(r.getdata())
    far = sum(1 for p in data if max(abs(p[i] - target[i]) for i in range(3)) > 24)
    print(f"{far / max(1, len(data)):.4f}")


def mean(png, x, y, w, h, scale):
    img = Image.open(png).convert("RGB")
    r = region(img, x, y, w, h, scale)
    data = list(r.getdata())
    n = max(1, len(data))
    print(" ".join(str(int(sum(p[i] for p in data) / n)) for i in range(3)))


def main():
    cmd = sys.argv[1]
    a = sys.argv[2:]
    if cmd == "wallpaper":
        wallpaper(*a)
    elif cmd == "pair":
        pair(*a)
    elif cmd == "crop":
        img = Image.open(a[0]).convert("RGB")
        region(img, *a[1:6]).save(a[6])
    elif cmd == "offcolor":
        offcolor(*a)
    elif cmd == "mean":
        mean(*a)
    else:
        raise SystemExit(f"unknown {cmd}")


if __name__ == "__main__":
    main()
