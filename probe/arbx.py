"""arbx.py <label> <dir:m4dir:name> ...: each build's padded draws against an M4 picture at 8 levels, split into
pixels within 4 px of the card edge and the rest, per draw and in total."""
import collections, os, shlex, sys

label = sys.argv[1]
LIMIT = 8
for spec in sys.argv[2:]:
    d, m4_dir, name = spec.split("|") if "|" in spec else spec.split(":")
    rows = [shlex.split(l) for l in open(os.path.join(m4_dir, "index.txt")) if l.strip()]
    total = collections.defaultdict(lambda: [0, 0])
    for n, w, h, kind, ratio, pa, bx, by in rows:
        w, h = int(w), int(h)
        tb = [w * 0.35, h * 0.35, w * 0.65, h * 0.65]
        a = open(os.path.join(d, n + ".rgba"), "rb").read()
        m = open(os.path.join(m4_dir, n + ".rgba"), "rb").read()
        per = collections.defaultdict(lambda: [0, 0])
        if a != m:
            for i in range(0, len(a), 4):
                v = max(abs(a[i + c] - m[i + c]) for c in range(4))
                if v <= LIMIT:
                    continue
                px, py = (i // 4) % w, (i // 4) // w
                dd = max(tb[0] - px - 0.5, px + 0.5 - tb[2], tb[1] - py - 0.5, py + 0.5 - tb[3])
                cat = "edge" if abs(dd) <= 4 else "rest"
                for s in (per[cat], total[cat]):
                    s[0] += 1
                    s[1] = max(s[1], v)
        print(f"ARBX {label} {name} {n} {kind}: edge={per['edge'][0]}/{per['edge'][1]} rest={per['rest'][0]}/{per['rest'][1]}")
    print(f"ARBX {label} TOTAL {name}: edge px_over_{LIMIT}={total['edge'][0]} max={total['edge'][1]}; rest px_over_{LIMIT}={total['rest'][0]} max={total['rest'][1]}")
