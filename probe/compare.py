import os, shlex, sys

a, b, label = sys.argv[1], sys.argv[2], sys.argv[3]
rows = [shlex.split(l) for l in open(os.path.join(a, "index.txt")) if l.strip()]
stats = {True: [0, 0, 0, 0, 0], False: [0, 0, 0, 0, 0]}
for n, w, h, kind, ratio, pa, bx, by in rows:
    blurred = kind == "zoom blur" or float(bx) != 0 or float(by) != 0
    x = open(os.path.join(a, n + ".rgba"), "rb").read()
    y = open(os.path.join(b, n + ".rgba"), "rb").read()
    s = stats[blurred]
    s[0] += 1
    if x == y:
        continue
    s[1] += 1
    worst = 0
    for i in range(0, len(x), 4):
        d = max(abs(x[i + k] - y[i + k]) for k in range(4))
        if d:
            s[2] += 1
            worst = max(worst, d)
            if d > 2:
                s[4] += 1
    s[3] = max(s[3], worst)
for blurred in (True, False):
    t = stats[blurred]
    print(f"COMPARE {label} {'blurred' if blurred else 'still'}: draws={t[0]} differ={t[1]} pixels={t[2]} pixels_over_2={t[4]} max={t[3]}")
