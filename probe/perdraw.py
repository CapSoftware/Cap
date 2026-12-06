import os, shlex, sys

a, b, label = sys.argv[1], sys.argv[2], sys.argv[3]
rows = [shlex.split(l) for l in open(os.path.join(a, "index.txt")) if l.strip()]
for n, w, h, kind, ratio, pa, bx, by in rows:
    x = open(os.path.join(a, n + ".rgba"), "rb").read()
    y = open(os.path.join(b, n + ".rgba"), "rb").read()
    over = worst = 0
    if x != y:
        for i in range(0, len(x), 4):
            d = max(abs(x[i + k] - y[i + k]) for k in range(4))
            worst = max(worst, d)
            if d > 2:
                over += 1
    print(f"PERDRAW {label} {n} {kind} blur {bx},{by}: px_over_2={over} max={worst}")
