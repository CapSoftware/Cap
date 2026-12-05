"""pickall.py <test dump> <padded dump> <out dir>: copy every motion-blurred test draw and padded
card, with their index lines, into one directory."""
import os, shlex, shutil, sys

test, padded, out = sys.argv[1], sys.argv[2], sys.argv[3]
os.makedirs(out, exist_ok=True)
index = []
for src, prefix in ((test, "t"), (padded, "p")):
    for line in open(os.path.join(src, "index.txt")):
        if not line.strip():
            continue
        n, w, h, kind, ratio, pa, bx, by = shlex.split(line)
        if kind == "zoom blur" or float(bx) or float(by):
            name = f"{prefix}{n}"
            shutil.copy(os.path.join(src, n + ".rgba"), os.path.join(out, name + ".rgba"))
            index.append(" ".join([name, w, h, shlex.quote(kind), ratio, pa, bx, by]))
open(os.path.join(out, "index.txt"), "w").write("\n".join(index))
print(f"PICK {out}: {len(index)} draws")
