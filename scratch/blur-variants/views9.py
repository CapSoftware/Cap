"""views.py <T4 out dir> <M4 picture dir> <views dir>: for every path-kernel and zoom padded draw, a 1x view of the
card and its surroundings from the M4 picture, T4 base, T4 reference and T4 b8h, plus 16x crops at the pixel
where T4 base and T4 b8h differ most."""
import os, shlex, struct, sys, zlib

t4, m4_dir, out = sys.argv[1:4]
os.makedirs(out, exist_ok=True)
rows = [shlex.split(l) for l in open(os.path.join(m4_dir, "index.txt")) if l.strip()]


def png(path, pixels, w, h, scale):
    raw = bytearray()
    for y in range(h * scale):
        raw += b"\0"
        row = pixels[(y // scale) * w * 4:(y // scale + 1) * w * 4]
        if scale == 1:
            raw += row
        else:
            for x in range(w):
                raw += bytes(row[x * 4:x * 4 + 4]) * scale
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w * scale, h * scale, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")
    open(path, "wb").write(data)


def region(img, w, h, x0, y0, cw, ch):
    out = bytearray()
    for y in range(y0, y0 + ch):
        if 0 <= y < h:
            a, b = max(x0, 0), min(x0 + cw, w)
            out += b"\0\0\0\0" * (a - x0) + img[(y * w + a) * 4:(y * w + b) * 4] + b"\0\0\0\0" * (x0 + cw - b)
        else:
            out += b"\0\0\0\0" * cw
    return out


for name, w, h, kind, ratio, pa, bx, by in rows:
    path_or_zoom = kind == "zoom blur" or "path" in kind
    if not path_or_zoom:
        continue
    w, h = int(w), int(h)
    imgs = {
        "M4": open(os.path.join(m4_dir, name + ".rgba"), "rb").read(),
        "T4-base": open(os.path.join(t4, "padded-base", name + ".rgba"), "rb").read(),
        "T4-reference": open(os.path.join(t4, "padded-reference", name + ".rgba"), "rb").read(),
        "T4-b9h": open(os.path.join(t4, "padded-b9h", name + ".rgba"), "rb").read(),
    }
    x0, y0 = int(w * 0.30), int(h * 0.30)
    cw, ch = int(w * 0.70) - x0, int(h * 0.70) - y0
    for tag, img in imgs.items():
        png(os.path.join(out, f"{name}-1x-{tag}.png"), region(img, w, h, x0, y0, cw, ch), cw, ch, 1)
    a, b = imgs["T4-base"], imgs["T4-b9h"]
    best, at = -1, 0
    for i in range(0, len(a), 4):
        m = max(abs(a[i + c] - b[i + c]) for c in range(4))
        if m > best:
            best, at = m, i // 4
    px, py = at % w, at // w
    for tag, img in imgs.items():
        png(os.path.join(out, f"{name}-16x-{tag}.png"), region(img, w, h, px - 8, py - 4, 17, 9), 17, 9, 16)
    vals = {tag: list(img[at * 4:at * 4 + 4]) for tag, img in imgs.items()}
    print(f"VIEW {name} {kind}: 1x x {x0}-{x0 + cw - 1} y {y0}-{y0 + ch - 1}; 16x at ({px},{py}) base-vs-b9h {best}; values {vals}")
