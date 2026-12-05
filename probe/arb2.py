"""arb2.py <WARP reference> <WARP B2> <M4 picture> <crops dir> <label>: each WARP build against the M4
picture at 8 levels, split into the frame's last row / last column, pixels within 4 px of the card
edge, and the rest; PNG crops of the worst last-row and interior spots."""
import collections, os, shlex, struct, sys, zlib

ref_dir, b2_dir, m4_dir, crops, label = sys.argv[1:6]
os.makedirs(crops, exist_ok=True)
rows = [shlex.split(l) for l in open(os.path.join(m4_dir, "index.txt")) if l.strip()]
W, H = 440.0, 220.0
LIMIT = 8


def card(name, w, h, kind, ratio):
    if name.startswith("p"):
        return [w * 0.35, h * 0.35, w * 0.65, h * 0.65]
    tw, th = W / float(ratio), H / float(ratio)
    if kind == "styled":
        return [6.0, 5.0, tw - 6.0, th - 5.0]
    if kind == "camera":
        return [w * 0.35, h * 0.25, w * 0.95, h * 0.9]
    return [0.0, 0.0, tw, th]


def png(path, pixels, w, h, scale):
    raw = b""
    for y in range(h * scale):
        raw += b"\0"
        for x in range(w * scale):
            i = ((y // scale) * w + x // scale) * 4
            raw += bytes(pixels[i:i + 4])
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    data = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w * scale, h * scale, 8, 6, 0, 0, 0))
    data += chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
    open(path, "wb").write(data)


def crop(img, w, x0, y0, cw, ch):
    out = []
    for y in range(y0, y0 + ch):
        for x in range(x0, x0 + cw):
            i = (y * w + x) * 4
            out += list(img[i:i + 4]) if 0 <= x < w and 0 <= y * w + x < len(img) // 4 else [0, 0, 0, 0]
    return out


stats = {b: collections.defaultdict(lambda: [0, 0]) for b in ("reference", "B2")}
worst_row = (0, None)
worst_interior = (0, None)
col_effect = collections.Counter()
for name, w, h, kind, ratio, pa, bx, by in rows:
    w, h = int(w), int(h)
    m4 = open(os.path.join(m4_dir, name + ".rgba"), "rb").read()
    imgs = {
        "reference": open(os.path.join(ref_dir, name + ".rgba"), "rb").read(),
        "B2": open(os.path.join(b2_dir, name + ".rgba"), "rb").read(),
    }
    tb = card(name, w, h, kind, ratio)
    for build, img in imgs.items():
        for i in range(0, len(img), 4):
            m = max(abs(img[i + c] - m4[i + c]) for c in range(4))
            if m <= LIMIT:
                continue
            px, py = (i // 4) % w, (i // 4) // w
            d = max(tb[0] - px - 0.5, px + 0.5 - tb[2], tb[1] - py - 0.5, py + 0.5 - tb[3])
            if py == h - 1:
                cat = f"last row ({'odd' if h % 2 else 'even'} height)"
            elif px == w - 1:
                cat = f"last column ({'odd' if w % 2 else 'even'} width)"
            elif abs(d) <= 4:
                cat = "within 4 px of the card edge"
            else:
                cat = "rest"
            s = stats[build][cat]
            s[0] += 1
            s[1] = max(s[1], m)
            if build == "B2" and cat.startswith("last row") and m > worst_row[0]:
                worst_row = (m, (name, w, h, kind, ratio, px, py))
            if build == "B2" and cat == "within 4 px of the card edge" and m > worst_interior[0]:
                worst_interior = (m, (name, w, h, kind, ratio, px, py))
            if build == "reference" and cat.startswith("last column"):
                col_effect[(w % 2, kind)] += 1
for build, cats in stats.items():
    for cat, (n, mx) in sorted(cats.items()):
        print(f"ARB2 {label} {build}-vs-M4 {cat}: px_over_{LIMIT}={n} max={mx}")
print(f"ARB2 {label} reference last-column px over {LIMIT} by (width odd, kind): {dict(col_effect)}")
for tag, (m, spot) in (("last-row", worst_row), ("interior", worst_interior)):
    if not spot:
        continue
    name, w, h, kind, ratio, px, py = spot
    x0, y0, cw, ch = max(0, px - 8), max(0, py - 4), 17, 9
    for build, d in (("M4", m4_dir), ("WARP-reference", ref_dir), ("WARP-B2", b2_dir)):
        img = open(os.path.join(d, name + ".rgba"), "rb").read()
        png(os.path.join(crops, f"{tag}-{build}.png"), crop(img, w, x0, y0, cw, ch), cw, ch, 16)
    print(f"ARB2 {label} crop {tag}: draw {name} {kind} ratio {ratio} {w}x{h} pixel ({px},{py}) diff {m}; crop x {x0}-{x0 + cw - 1} y {y0}-{y0 + ch - 1}")
# The case named in the request: plain card, ratio 0.45, 978x489, row 488, x 964-973.
for name in ("t0006",):
    if not os.path.exists(os.path.join(m4_dir, name + ".rgba")):
        continue
    for build, d in (("M4", m4_dir), ("WARP-reference", ref_dir), ("WARP-B2", b2_dir)):
        img = open(os.path.join(d, name + ".rgba"), "rb").read()
        png(os.path.join(crops, f"t0006-row488-{build}.png"), crop(img, 978, 960, 484, 18, 5), 18, 5, 16)
        vals = [list(img[(488 * 978 + x) * 4:(488 * 978 + x) * 4 + 4]) for x in (964, 968, 973)]
        print(f"ARB2 {label} t0006 row 488 {build}: x964,968,973 = {vals}")
