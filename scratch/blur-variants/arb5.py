"""arb4.py <T4 out dir> <M4 picture dir> <crops dir> <label>: each T4 build (base, reference, b8h) of the
padded draws against the M4 picture at 8 levels, split into pixels within 4 px of the card edge and the
rest, per draw and in total; PNG crops of the worst edge spot for b8h."""
import collections, os, shlex, struct, sys, zlib

t4, m4_dir, crops, label = sys.argv[1:5]
BUILDS = tuple(sys.argv[5].split(","))
os.makedirs(crops, exist_ok=True)
rows = [shlex.split(l) for l in open(os.path.join(m4_dir, "index.txt")) if l.strip()]
LIMIT = 8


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


def crop(img, w, h, x0, y0, cw, ch):
    out = []
    for y in range(y0, y0 + ch):
        for x in range(x0, x0 + cw):
            i = (y * w + x) * 4
            out += list(img[i:i + 4]) if 0 <= x < w and 0 <= y < h else [0, 0, 0, 0]
    return out


total = {b: collections.defaultdict(lambda: [0, 0]) for b in BUILDS}
worst = (0, None)
for name, w, h, kind, ratio, pa, bx, by in rows:
    w, h = int(w), int(h)
    tb = [w * 0.35, h * 0.35, w * 0.65, h * 0.65]
    m4 = open(os.path.join(m4_dir, name + ".rgba"), "rb").read()
    line = []
    for build in BUILDS:
        img = open(os.path.join(t4, f"padded-{build}", name + ".rgba"), "rb").read()
        per = collections.defaultdict(lambda: [0, 0])
        if img != m4:
            for i in range(0, len(img), 4):
                m = max(abs(img[i + c] - m4[i + c]) for c in range(4))
                if m <= LIMIT:
                    continue
                px, py = (i // 4) % w, (i // 4) // w
                d = max(tb[0] - px - 0.5, px + 0.5 - tb[2], tb[1] - py - 0.5, py + 0.5 - tb[3])
                cat = "edge" if abs(d) <= 4 else "rest"
                for s in (per[cat], total[build][cat]):
                    s[0] += 1
                    s[1] = max(s[1], m)
                if build == BUILDS[-1] and cat == "edge" and m > worst[0]:
                    worst = (m, (name, kind, w, h, px, py))
        line.append(f"{build} edge={per['edge'][0]}/{per['edge'][1]} rest={per['rest'][0]}/{per['rest'][1]}")
    print(f"ARB4 {label} {name} {kind} blur {bx},{by}: " + "; ".join(line))
for build in BUILDS:
    for cat in ("edge", "rest"):
        n, mx = total[build][cat]
        print(f"ARB4 {label} TOTAL {build}-vs-M4 {cat}: px_over_{LIMIT}={n} max={mx}")
if worst[1]:
    m, (name, kind, w, h, px, py) = worst
    x0, y0, cw, ch = px - 8, py - 4, 17, 9
    for tag, path in (("M4", os.path.join(m4_dir, name + ".rgba")),
                      ("T4-base", os.path.join(t4, "padded-base", name + ".rgba")),
                      ("T4-reference", os.path.join(t4, "padded-reference", name + ".rgba")),
                      ("T4-" + BUILDS[-1], os.path.join(t4, "padded-" + BUILDS[-1], name + ".rgba"))):
        img = open(path, "rb").read()
        png(os.path.join(crops, f"worst-{tag}.png"), crop(img, w, h, x0, y0, cw, ch), cw, ch, 16)
    print(f"ARB4 {label} worst last-build edge spot: draw {name} {kind} pixel ({px},{py}) diff {m}; crop x {x0}-{x0 + cw - 1} y {y0}-{y0 + ch - 1}")
