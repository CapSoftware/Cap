#!/usr/bin/env python3
"""linset_sum.py LABEL OUTDIR [OUTDIR...]: the settling table. For every export row found under each OUTDIR
(<row>/exptime7.json): each repeat's seconds per build, both statistics of head against 0.6.3 (median of the paired
ratios, ratio of the two medians), the difference in seconds, each build's spread against itself (median of its last
half of repeats against its first half, as a noise figure), the worst pair-to-pair swing, and the load average the
runner showed just before each export. With several OUTDIRs (several runners) a pooled line per row follows."""
import glob, json, os, statistics as st, sys

label, outs = sys.argv[1], sys.argv[2:]
NAMES = {"old": "old zoom, TONIGHT's fixture (pointer, one held click, blur as saved)",
         "oldam": "old zoom, THIS MORNING's fixture (jump-back sweep, no recorded click)",
         "oldnb": "blur off, one held click", "oldnbn": "blur off, no click"}


def fp(v):
    return "-" if v is None else f"{v * 100:+.1f}%"


def stats(a, b):
    pr = [y / x - 1 for x, y in zip(a, b)]
    h = len(a) // 2

    def self_spread(v):
        return st.median(v[h:]) / st.median(v[:h]) - 1 if h >= 1 and len(v) >= 2 else None
    return {"paired": st.median(pr) if pr else None, "medians": st.median(b) / st.median(a) - 1 if a and b else None,
            "ds": st.median(b) - st.median(a) if a and b else None, "pairs": pr, "self_a": self_spread(a), "self_b": self_spread(b)}


pool = {}
print(f"## Linux settling run, {label}\n")
for out in outs:
    name = os.path.basename(os.path.dirname(out.rstrip("/"))) if len(outs) > 1 else label
    for f in sorted(glob.glob(os.path.join(out, "*", "exptime7.json"))):
        rows = json.load(open(f))
        for proj in sorted({r["project"] for r in rows}, key=lambda p: list(NAMES).index(p) if p in NAMES else 9):
            rs = sorted([r for r in rows if r["project"] == proj], key=lambda r: r["rep"])
            a = [r["s"] for r in rs if r["side"] == "v063" and r["rc"] == 0]
            b = [r["s"] for r in rs if r["side"] == "head" and r["rc"] == 0]
            la = [r.get("load1") for r in rs if r["side"] == "v063"]
            lb = [r.get("load1") for r in rs if r["side"] == "head"]
            n = min(len(a), len(b))
            a, b = a[:n], b[:n]
            if not n:
                continue
            s = stats(a, b)
            pool.setdefault(proj, {"a": [], "b": []})
            pool[proj]["a"] += a
            pool[proj]["b"] += b
            over = lambda v: v is not None and v > 0.05 and s["ds"] > 0.5  # noqa: E731
            word = "over the line by both" if over(s["paired"]) and over(s["medians"]) else ("TO RULE (the statistics disagree)" if over(s["paired"]) != over(s["medians"]) else "inside the line")
            print(f"### {name}: {NAMES.get(proj, proj)} ({n} per build)\n")
            print(f"- 0.6.3 seconds per repeat: {a}  (median {st.median(a):.2f})")
            print(f"- head seconds per repeat:  {b}  (median {st.median(b):.2f})")
            print(f"- head against 0.6.3: paired {fp(s['paired'])}, by medians {fp(s['medians'])}, {s['ds']:+.2f} s: {word}")
            print(f"- pairs: {[fp(x) for x in s['pairs']]}")
            print(f"- NOISE: each build against itself, last half of its repeats against the first half: 0.6.3 {fp(s['self_a'])}, head {fp(s['self_b'])}; "
                  f"spread inside a build (max / min - 1): 0.6.3 {fp(max(a) / min(a) - 1)}, head {fp(max(b) / min(b) - 1)}")
            if any(x is not None for x in la + lb):
                print(f"- load average (1 min) just before each export: 0.6.3 {[x for x in la]}; head {[x for x in lb]}")
            print()
if len(outs) > 1:
    print("### Pooled over the runners (repeats of every runner in one list; the pairing is lost, so medians only)\n")
    for proj, v in pool.items():
        a, b = v["a"], v["b"]
        print(f"- {NAMES.get(proj, proj)}: 0.6.3 median {st.median(a):.2f} s (n {len(a)}), head median {st.median(b):.2f} s (n {len(b)}), by medians {fp(st.median(b) / st.median(a) - 1)}, {st.median(b) - st.median(a):+.2f} s")
