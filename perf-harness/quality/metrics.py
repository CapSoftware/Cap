#!/usr/bin/env python3
# metrics.py <corpus dir> <enc out dir> <results.jsonl> [--tools DIR]
# Adds SSIMULACRA2 (and Butteraugli at the chosen points) to shotenc's rows, then prints the
# quality-vs-size report as markdown. Uses libjxl's `ssimulacra2` and `butteraugli_main` CLIs
# when found (PATH or --tools); falls back to shotenc's SSIM alone.
import json
import os
import shutil
import struct
import subprocess
import sys
from collections import defaultdict

corpus, encdir, res = sys.argv[1:4]
tools = sys.argv[sys.argv.index("--tools") + 1] if "--tools" in sys.argv else ""


def tool(name):
    p = os.path.join(tools, name) if tools else ""
    return p if p and os.path.exists(p) else shutil.which(name)


S2, BA = tool("ssimulacra2"), tool("butteraugli_main")
rows = [json.loads(l) for l in open(res) if l.startswith("{")]
by_img = defaultdict(list)
for r in rows:
    by_img[r["image"]].append(r)


def ref(img):
    return os.path.join(corpus, img + ".png")


def run(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=600).stdout
    except Exception:
        return ""


if S2:
    for r in rows:
        if r.get("decoded"):
            o = run([S2, ref(r["image"]), os.path.join(encdir, r["decoded"])]).strip().split()
            try:
                r["ssimulacra2"] = float(o[-1])
            except (IndexError, ValueError):
                r["ssimulacra2"] = None
score_key = "ssimulacra2" if S2 else "ssim"


def chunks(path):
    b = open(path, "rb").read()
    i, out = 8, []
    while i + 8 <= len(b):
        n = struct.unpack(">I", b[i:i + 4])[0]
        out.append(b[i + 4:i + 8].decode("latin1"))
        i += 12 + n
    return out


print("# Screenshot quality vs size\n")
print(f"Corpus: {len(by_img)} images in `{corpus}`. Fidelity metric for lossy: **{score_key}**"
      + ("" if S2 else " (libjxl tools not found; SSIM only)") + ". Times are encode-only on the runner, median of 3.\n")

# 1. Lossless.
LL = ["cap-png", "cap-png-rgba-clipboard", "png-image-best-adaptive", "oxipng-o1", "oxipng-o2", "oxipng-o3",
      "oxipng-o4", "oxipng-o6", "oxipng-o2-zopfli15", "cap-webp-lossless", "libwebp-lossless-m4", "libwebp-lossless-m6"]
print("## Lossless (PNG must stay pixel-identical)\n")
print("| image | px | " + " | ".join(LL) + " |")
print("|---|---|" + "---|" * len(LL))
tot = defaultdict(lambda: [0, 0.0, 0])
bad = []
for img, rs in sorted(by_img.items()):
    d = {r["encoder"]: r for r in rs}
    cells = []
    for e in LL:
        r = d.get(e)
        if not r:
            cells.append("")
            continue
        if r["lossless_exact"] is False:
            bad.append((img, e))
        cells.append(f"{r['bytes'] / 1024:.0f} KB / {r['ms']:.0f} ms" + ("" if r["lossless_exact"] else " NOT EXACT"))
        if "cap-png" in d and (e != "oxipng-o2-zopfli15" or "oxipng-o2-zopfli15" in d):
            tot[e][0] += r["bytes"]
            tot[e][1] += r["ms"]
            tot[e][2] += 1
    r0 = d.get("cap-png")
    print(f"| {img} | {r0['w']}x{r0['h']}{' a' if r0['alpha'] else ''} | " + " | ".join(cells) + " |")
base = tot["cap-png"][0]
print("\n| encoder | total KB | vs cap-png | total encode ms | images |")
print("|---|---|---|---|---|")
for e in LL:
    if tot[e][2]:
        b = tot[e][0]
        # zopfli only ran on <= 4.2 MP images; compare it on that subset.
        if e == "oxipng-o2-zopfli15":
            sub = [i for i, rs in by_img.items() if any(r["encoder"] == e for r in rs)]
            b0 = sum(r["bytes"] for i in sub for r in by_img[i] if r["encoder"] == "cap-png")
            print(f"| {e} | {b / 1024:.0f} | {100 * (b / b0 - 1):+.1f}% (on its {len(sub)} images) | {tot[e][1]:.0f} | {tot[e][2]} |")
        else:
            print(f"| {e} | {b / 1024:.0f} | {100 * (b / base - 1):+.1f}% | {tot[e][1]:.0f} | {tot[e][2]} |")
print("\nPalette: oxipng picks an indexed PNG only when it is exact; images that became colour type 3: "
      + (", ".join(sorted({r["image"] for r in rows if r["encoder"].startswith("oxipng") and r.get("png_colour_type") == 3})) or "none") + ".")
print("\nLossless failures: " + (", ".join(f"{i}/{e}" for i, e in bad) if bad else "none (every PNG/WebP-lossless output decodes to the source pixels)."))

# 2. Metadata / colour.
some = next((r for r in rows if r["encoder"] == "cap-png"), None)
if some:
    print(f"\n## Metadata and colour\n\nChunks in Cap's PNG: `{' '.join(chunks(os.path.join(encdir, some['file'])))}`. "
          "No `iCCP`, `sRGB`, `gAMA` or `cHRM` unless Convert to sRGB is on (then `sRGB` only, after converting pixels). "
          "Nothing to strip: Cap writes no text or time chunks, so metadata stripping saves 0 bytes on Cap's own files.\n")

# 3. Lossy at equal quality.
print("## Lossy: fewest bytes at the quality Cap's JPEG q90 gives today\n")
fams = {"cap-jpeg": "cap-jpeg-q", "mozjpeg": "mozjpeg-q", "mozjpeg444": "mozjpeg444-q", "libwebp": "libwebp-q", "libwebpsharp": "libwebpsharp-q"}
print("| image | cap q90 KB | cap q90 " + score_key + " | " + " | ".join(f"{f} (q, KB, ms)" for f in fams) + " |")
print("|---|---|---|" + "---|" * len(fams))
sums = defaultdict(int)
picks = []
for img, rs in sorted(by_img.items()):
    d = {r["encoder"]: r for r in rs}
    ref90 = d.get("cap-jpeg-q90")
    if not ref90 or ref90.get(score_key) is None:
        continue
    target = ref90[score_key]
    cells = []
    sums["cap-q90"] += ref90["bytes"]
    for f, pre in fams.items():
        cands = [r for r in rs if r["encoder"].startswith(pre) and r.get(score_key) is not None and r[score_key] >= target - 1e-9]
        if not cands:
            cells.append("none reaches it")
            continue
        best = min(cands, key=lambda r: r["bytes"])
        sums[f] += best["bytes"]
        picks.append((img, best))
        cells.append(f"q{best['encoder'].split('-q')[-1]}, {best['bytes'] / 1024:.0f}, {best['ms']:.0f}")
    print(f"| {img} | {ref90['bytes'] / 1024:.0f} | {target:.2f} | " + " | ".join(cells) + " |")
reached = defaultdict(set)
for img, b in picks:
    reached[b["encoder"].rsplit("-q", 1)[0]].add(img)
common = set.intersection(*[reached[f] for f in fams if f != "cap-jpeg"]) if all(reached.get(f) for f in fams if f != "cap-jpeg") else set()
if common:
    print(f"\nOn the {len(common)} images every family reaches ({', '.join(sorted(common))}):\n")
    print("| family | KB | vs cap q90 |\n|---|---|---|")
    c90 = sum(r["bytes"] for i in common for r in by_img[i] if r["encoder"] == "cap-jpeg-q90")
    for f in fams:
        tb = sum(b["bytes"] for i, b in picks if i in common and b["encoder"].rsplit("-q", 1)[0] == f)
        print(f"| {f} | {tb / 1024:.0f} | {100 * (tb / c90 - 1):+.1f}% |")
for f in fams:
    if f != "cap-jpeg":
        print(f"\n{f} reaches cap q90 quality on {len(reached.get(f, ()))} of {len(by_img) - sum(1 for rs in by_img.values() if not any(r['encoder'] == 'cap-jpeg-q90' for r in rs))} images.", end="")
print()
if sums["cap-q90"]:
    print("\n| family | total KB at equal quality | vs cap q90 |\n|---|---|---|")
    print(f"| cap-jpeg q90 (today) | {sums['cap-q90'] / 1024:.0f} | |")
    for f in fams:
        if sums[f]:
            print(f"| {f} | {sums[f] / 1024:.0f} | {100 * (sums[f] / sums['cap-q90'] - 1):+.1f}% |")
    print("\n(Images where a family never reaches the target are left out of that family's total.)")

if BA and picks:
    print("\n## Butteraugli at the chosen points (lower is better; max norm / 3-norm)\n")
    print("| image | encoder | butteraugli max | 3-norm |\n|---|---|---|---|")
    for img, r in sorted(picks, key=lambda p: p[0]):
        o = run([BA, ref(img), os.path.join(encdir, r["decoded"])])
        lines = [l for l in o.strip().splitlines() if l.strip()]
        mx = lines[0].strip() if lines else "?"
        pn = next((l.split(":")[-1].strip() for l in lines if "norm" in l), "?")
        print(f"| {img} | {r['encoder']} | {mx} | {pn} |")

json.dump(rows, open(os.path.join(os.path.dirname(res), "results-scored.json"), "w"))
