"""where.py <T4 out dir> <M4 dir>: where T4 b8h and T4 base differ by more than 8 on each padded draw: card edge band
(4 px) vs rest, how many differing pixels have no differing 8-neighbour (isolated), and at those pixels which build
is nearer the M4 picture."""
import os, shlex, sys

t4, m4_dir = sys.argv[1:3]
rows = [shlex.split(l) for l in open(os.path.join(m4_dir, "index.txt")) if l.strip()]
for name, w, h, kind, ratio, pa, bx, by in rows:
    w, h = int(w), int(h)
    a = open(os.path.join(t4, "padded-base", name + ".rgba"), "rb").read()
    b = open(os.path.join(t4, "padded-b8h", name + ".rgba"), "rb").read()
    if a == b:
        continue
    m4 = open(os.path.join(m4_dir, name + ".rgba"), "rb").read()
    tb = [w * 0.35, h * 0.35, w * 0.65, h * 0.65]
    diff = set()
    for i in range(0, len(a), 4):
        if max(abs(a[i + c] - b[i + c]) for c in range(4)) > 8:
            diff.add(i // 4)
    edge = rest = isolated = base_nearer = b8h_nearer = tie = 0
    inside = 0
    for k in diff:
        px, py = k % w, k // w
        d = max(tb[0] - px - 0.5, px + 0.5 - tb[2], tb[1] - py - 0.5, py + 0.5 - tb[3])
        if abs(d) <= 4:
            edge += 1
        else:
            rest += 1
            if d < 0:
                inside += 1
        if not any((k + dy * w + dx) in diff for dx in (-1, 0, 1) for dy in (-1, 0, 1) if dx or dy):
            isolated += 1
        i = k * 4
        da = max(abs(a[i + c] - m4[i + c]) for c in range(4))
        db = max(abs(b[i + c] - m4[i + c]) for c in range(4))
        if da < db:
            base_nearer += 1
        elif db < da:
            b8h_nearer += 1
        else:
            tie += 1
    print(f"WHERE {name} {kind}: base-vs-b8h px_over_8={len(diff)} edge={edge} rest={rest} (inside card {inside}) isolated={isolated}; nearer M4: base={base_nearer} b8h={b8h_nearer} tie={tie}")
