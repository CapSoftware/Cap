#!/usr/bin/env python3
"""g070sum.py [--ref v063,cap063] [--head head] [--title TEXT] DIR...

ONE table from the gate's pulled text results (Windows boxes: res/<box>/latest; Linux: the unpacked
results artifact). It walks every DIR and reads what it finds:

  r0.txt                      R0  DLL and log check (printed above the table, verdict from its last line)
  <row>/runs.jsonl            R1  recordings (xbench): unique fps, missed, CPU, memory, stop, validate
  <row>/exptime7.json         R2  exports (exptime7): seconds, exit codes, and from compare.json whether
     + compare.json               the frame hashes or the picture bounds differ between 0.6.3 and head
  past/exits.txt + judge.txt  R3  past-the-end exports (exit, bytes, frames, mean level)
  sl070/table.md              R4  stop loop (stoploop.py read)

Arms: --ref is the 0.6.3 arm (first name that exists in a file wins), --head the frozen head.
Rules (printed under the table):
  recordings  FAIL  head exit code not 0, head project does not validate, or head unique fps more than
                    2% under 0.6.3; WATCH when CPU or memory is more than 10% up or stop more than 20% up
  exports     FAIL  head exit code not 0 where 0.6.3 exits 0, or head more than 5% slower (median of the
                    paired per-rep ratios); a damaged input is CHECK, never PASS or FAIL
  pictures    reported, not judged: 0.6.3 and head are different renderers on purpose in some rows
When the same row folder shows up twice (two pulls), the copy with more rows is used.
"""
import argparse
import json
import os
import re
import statistics as st
import sys

ap = argparse.ArgumentParser()
ap.add_argument("dirs", nargs="+")
ap.add_argument("--ref", default="v063,cap063")
ap.add_argument("--head", default="head")
ap.add_argument("--title", default="")
a = ap.parse_args()
REFS = a.ref.split(",")
HEAD = a.head
UFPS_TOL, WATCH_CPU, WATCH_MEM, WATCH_STOP, EXPORT_BAR = 0.02, 0.10, 0.10, 0.20, 0.05


def g(d, *ks):
    for k in ks:
        d = d.get(k) if isinstance(d, dict) else None
    return d


def nums(v):
    return [x for x in v if isinstance(x, (int, float)) and not isinstance(x, bool)]


def med(v):
    v = nums(v)
    return st.median(v) if v else None


def f(v, p=2, unit=""):
    return "-" if v is None else f"{v:.{p}f}{unit}"


def pct(new, old):
    if new is None or old is None or old == 0:
        return None
    return new / old - 1


def fp(v):
    return "-" if v is None else f"{v * 100:+.1f}%"


def pick_ref(names):
    for r in REFS:
        if r in names:
            return r
    return None


found = {"runs": {}, "exp": {}, "r0": None, "exits": None, "judge": None, "stop": None}
for top in a.dirs:
    for dp, dn, fn in os.walk(top):
        dn.sort()
        row = os.path.basename(dp)
        if "runs.jsonl" in fn:
            rows = [json.loads(l) for l in open(os.path.join(dp, "runs.jsonl"), encoding="utf-8", errors="replace") if l.strip()]
            if len(rows) > len(found["runs"].get(row, [])):
                found["runs"][row] = rows
        if "exptime7.json" in fn:
            try:
                rows = json.load(open(os.path.join(dp, "exptime7.json"), encoding="utf-8", errors="replace"))
            except ValueError:
                rows = []
            cmpf = os.path.join(dp, "compare.json")
            cmp = json.load(open(cmpf, encoding="utf-8", errors="replace")) if os.path.exists(cmpf) else None
            old = found["exp"].get(row)
            if old is None or len(rows) > len(old[0]) or (len(rows) == len(old[0]) and cmp and not old[1]):
                found["exp"][row] = (rows, cmp)
        for name, key in (("r0.txt", "r0"), ("exits.txt", "exits"), ("judge.txt", "judge")):
            if name in fn and (key == "r0" or row == "past"):
                found[key] = os.path.join(dp, name)
        if "table.md" in fn and row.startswith("sl"):
            found["stop"] = os.path.join(dp, "table.md")

out = []
fails, watches, checks = [], [], []
out.append("| row | case | n 0.6.3 / head | 0.6.3 | head | change | exit codes 0.6.3 / head | detail | result |")
out.append("|---|---|---|---|---|---|---|---|---|")

ORDER = ["s60", "s30", "still", "inst", "win", "av"]
for row in sorted(found["runs"], key=lambda r: (ORDER.index(r) if r in ORDER else 99, r)):
    groups = {}
    for r in found["runs"][row]:
        groups.setdefault((r.get("scene"), r.get("fps")), {}).setdefault(r.get("recorder"), []).append(r)
    for (scene, fps), recs in groups.items():
        ref = pick_ref(recs)
        case = f"{row} {scene} {fps}"
        if ref is None or HEAD not in recs:
            out.append(f"| R1 rec | {case} | - | - | - | - | - | arms present: {', '.join(sorted(recs))} | MISSING ARM |")
            fails.append(f"R1 {case}: arm missing")
            continue

        def figs(rs):
            w = [g(r, "analysis", "window") or {} for r in rs]
            ufps = [x["unique"] / x["stimulus_span_s"] for x in w if x.get("unique") and x.get("stimulus_span_s")]
            return {"n": len(rs), "ufps": med(ufps), "missed": med([x.get("missed") for x in w]),
                    "cpu": med([g(r, "resources", "cpu_s_per_s") for r in rs]),
                    "mem": med([g(r, "resources", "mem_steady_mb") for r in rs]),
                    "stop": med([g(r, "recorder_result", "finalize_ms") for r in rs]),
                    "av": med([g(r, "analysis", "av", "offset_ms_median") for r in rs]),
                    "rc": sorted({str(g(r, "recorder_result", "rc")) for r in rs}),
                    "val": sorted({str(g(r, "validate", "rc")) for r in rs if r.get("validate")})}

        A, B = figs(recs[ref]), figs(recs[HEAD])
        d = pct(B["ufps"], A["ufps"])
        why = []
        if B["rc"] != ["0"]:
            why.append("head exit " + ",".join(B["rc"]))
        if B["val"] and B["val"] != ["0"]:
            why.append("head validate " + ",".join(B["val"]))
        if d is not None and d < -UFPS_TOL:
            why.append(f"unique fps {fp(d)}")
        if B["n"] < A["n"]:
            why.append(f"head has {B['n']} of {A['n']} runs")
        watch = []
        for key, bar, label in (("cpu", WATCH_CPU, "CPU"), ("mem", WATCH_MEM, "memory"), ("stop", WATCH_STOP, "stop")):
            x = pct(B[key], A[key])
            if x is not None and x > bar:
                watch.append(f"{label} {fp(x)}")
        detail = (f"missed {f(A['missed'], 0)} / {f(B['missed'], 0)}; CPU s/s {f(A['cpu'], 3)} / {f(B['cpu'], 3)} ({fp(pct(B['cpu'], A['cpu']))}); "
                  f"memory MB {f(A['mem'], 0)} / {f(B['mem'], 0)}; stop ms {f(A['stop'], 0)} / {f(B['stop'], 0)}"
                  + (f"; A/V ms {f(A['av'], 1)} / {f(B['av'], 1)}" if A["av"] is not None or B["av"] is not None else ""))
        res = "FAIL: " + "; ".join(why) if why else ("WATCH: " + "; ".join(watch) if watch else "PASS")
        if why:
            fails.append(f"R1 {case}: {'; '.join(why)}")
        elif watch:
            watches.append(f"R1 {case}: {'; '.join(watch)}")
        codes = f"{','.join(A['rc'])} val {','.join(A['val']) or 'n/a'} / {','.join(B['rc'])} val {','.join(B['val']) or 'n/a'}"
        out.append(f"| R1 rec | {case} | {A['n']} / {B['n']} | {f(A['ufps'], 2, ' fps')} | {f(B['ufps'], 2, ' fps')} | {fp(d)} | {codes} | {detail} | {res} |")

EORDER = ["plain", "exp10", "exp60", "deco", "a4", "oldzoom", "a3new", "a3new4k"]
for row in sorted(found["exp"], key=lambda r: (EORDER.index(r) if r in EORDER else 99, r)):
    rows, cmp = found["exp"][row]
    groups = {}
    for r in rows:
        groups.setdefault((r["project"], r["kind"]), {}).setdefault(r["side"], []).append(r)
    for (proj, kind), arms in groups.items():
        ref = pick_ref(arms)
        case = f"{row} {proj} {kind}"
        if ref is None or HEAD not in arms:
            out.append(f"| R2 exp | {case} | - | - | - | - | - | arms present: {', '.join(sorted(arms))} | MISSING ARM |")
            fails.append(f"R2 {case}: arm missing")
            continue
        ra = sorted(arms[ref], key=lambda r: r["rep"])
        rb = sorted(arms[HEAD], key=lambda r: r["rep"])
        sa, sb = med([r["s"] for r in ra if r["rc"] == 0]), med([r["s"] for r in rb if r["rc"] == 0])
        amap = {r["rep"]: r["s"] for r in ra if r["rc"] == 0}
        ratios = [r["s"] / amap[r["rep"]] - 1 for r in rb if r["rc"] == 0 and r["rep"] in amap]
        d = st.median(ratios) if ratios else None
        ca, cb = [str(r["rc"]) for r in ra], [str(r["rc"]) for r in rb]

        def shape(rs):
            o = [r.get("out") or {} for r in rs]
            return sorted({f"{x.get('w')}x{x.get('h')} {x.get('frames')} frames" for x in o})

        pic = "no compare.json"
        if cmp is not None:
            c = [x for x in cmp if x["project"] == proj and x["kind"] == kind and {x["a"], x["b"]} == {ref, HEAD}]
            if not c:
                pic = "not compared (an output is missing)"
            elif c[0]["bytes_identical"]:
                pic = "bytes identical"
            else:
                c = c[0]
                fr = c.get("frames") or ["?", "?"]
                nd = c.get("frames_differing")
                bb = c.get("diff_bbox_frames")
                if nd == 0:
                    pic = f"frame hashes equal ({fr[0]} frames), container bytes differ"
                else:
                    box = (c.get("diff_bbox_samples") or [""])[len(c.get("diff_bbox_samples") or [""]) // 2].split(" crop=")[0]
                    pic = f"frame hashes differ on {nd} of {fr[0]}/{fr[1]} frames; picture bounds differ on {bb} frames" + (f" ({box})" if bb else "")
        shapes = f"{'; '.join(shape(ra))} / {'; '.join(shape(rb))}"
        why = []
        damaged = proj.startswith("dmg")
        if set(cb) != {"0"} and set(ca) == {"0"}:
            why.append("head exit " + ",".join(sorted(set(cb))))
        if d is not None and d > EXPORT_BAR:
            why.append(f"time {fp(d)} ({sb - sa:+.2f} s)")
        own = proj == "new"
        if shape(ra) != shape(rb) and not damaged and not own:
            why.append("output size or frame count differs")
        crash_after = [r for r in rb if r["rc"] == 3221225477 and (r.get("out") or {}).get("frames")]
        if crash_after and len(crash_after) == len([r for r in rb if r["rc"] != 0]) and len({(r.get("out") or {}).get("frames") for r in rb}) == 1:
            why = [w for w in why if not w.startswith("head exit")]
            checks.append(f"R2 {case}: head exit 0xC0000005 after a complete file on {len(crash_after)} of {len(rb)} (known at process exit on GPU-less boxes; judge by the file)")
        if damaged:
            res = "CHECK: damaged input, read the exit codes and frames"
            checks.append(f"R2 {case}: exit {','.join(ca)} / {','.join(cb)}, {shapes}")
        elif set(ca) != {"0"} and set(cb) != {"0"}:
            res = "CHECK: both arms fail"
            checks.append(f"R2 {case}: both arms fail")
        elif why:
            res = "FAIL: " + "; ".join(why)
            fails.append(f"R2 {case}: {'; '.join(why)}")
        else:
            res = "PASS"
        if own:
            pic += "; each build's own new-recording settings, so size and picture differ on purpose"
        out.append(f"| R2 exp | {case} | {len(ra)} / {len(rb)} | {f(sa, 2, ' s')} | {f(sb, 2, ' s')} | {fp(d)} | {','.join(ca)} / {','.join(cb)} | {shapes}; {pic} | {res} |")

if found["exits"]:
    ex = {}
    for l in open(found["exits"], encoding="utf-8", errors="replace"):
        m = re.match(r"\s*(\S+) (\S+) exit (\S+) bytes (\S*)", l.replace("﻿", ""))
        if m:
            ex[(m.group(1), m.group(2))] = (m.group(3), m.group(4) or "0")
    jd = {}
    if found["judge"]:
        for l in open(found["judge"], encoding="utf-8", errors="replace"):
            m = re.match(r"\s*(\S+) (\S+): ref frames (\d+), export frames (\d+).*mean level ([0-9.]+)", l)
            if m:
                jd[(m.group(1), m.group(2))] = (m.group(4), float(m.group(5)))
    builds = sorted({b for b, _ in ex})
    ref = pick_ref(builds)
    for p in ("full15", "startpast", "start30"):
        A, B = ex.get((ref, p)), ex.get((HEAD, p))
        ja, jb = jd.get((ref, p)), jd.get((HEAD, p))

        def cell(e, j):
            if not e:
                return "missing"
            return f"exit {e[0]}, {e[1]} bytes" + (f", {j[0]} frames, mean level {j[1]:.1f}" if j else "")

        def word(e, j):
            if not e:
                return "missing"
            if e[0] != "0":
                return "fails"
            if j is None:
                return "exit 0, not judged"
            return "black" if j[1] < 2.0 else "picture"

        wa, wb = word(A, ja), word(B, jb)
        if p == "full15":
            res = "PASS" if wa == wb == "picture" else "FAIL: the reference export itself is wrong"
        elif "missing" in (wa, wb) or "not judged" in wa + wb:
            res = "CHECK: " + wa + " / " + wb
        elif wa == wb:
            res = f"SAME as 0.6.3 ({wb})"
        else:
            res = f"DIFFERS from 0.6.3 ({wa} / {wb})"
        if res.startswith("FAIL"):
            fails.append(f"R3 {p}: {res}")
        elif res.startswith(("CHECK", "DIFFERS")):
            checks.append(f"R3 {p}: {res}")
        out.append(f"| R3 past the end | {p} | 1 / 1 | {cell(A, ja)} | {cell(B, jb)} | - | {A[0] if A else '-'} / {B[0] if B else '-'} | timeline starts past the end of the display track | {res} |")

if found["stop"]:
    text = open(found["stop"], encoding="utf-8", errors="replace").read()
    bad = re.search(r"does not validate: (\d+)", text)
    recs = re.search(r"recordings (\d+)", text)
    section = None
    for l in text.splitlines():
        if l.startswith("### "):
            section = l[4:].split(" (")[0]
        m = re.match(r"\| both \| (\S+ of \d+) \| (\S+ of \d+) \| ([0-9.]+) \| (.*) \|", l)
        if m and section:
            ok = m.group(4).startswith("no difference shown") and bad and bad.group(1) == "0"
            res = "PASS" if ok else "FAIL: " + (m.group(4) if not m.group(4).startswith("no difference") else f"{bad.group(1) if bad else '?'} bad recordings")
            if not ok:
                fails.append(f"R4 {section}: {res}")
            out.append(f"| R4 stop loop | {section} | {recs.group(1) if recs else '?'} recordings | {m.group(1)} | {m.group(2)} | p {m.group(3)} | bad recordings (exit, hang, error, validate): {bad.group(1) if bad else '?'} | {m.group(4)} | {res} |")
    for l in text.splitlines():
        m = re.match(r"\| (gap ms|exit after stop ms) \| (studio|instant) \| \d+ / ([0-9.]+) / ([0-9.]+) \| \d+ / ([0-9.]+) / ([0-9.]+) \|", l)
        if m:
            x = pct(float(m.group(5)), float(m.group(3)))
            out.append(f"| R4 stop loop | {m.group(1)} {m.group(2)} | median, worst | {m.group(3)}, {m.group(4)} | {m.group(5)}, {m.group(6)} | {fp(x)} | - | medians of every stop | figure |")

if a.title:
    print(f"## {a.title}\n")
if found["r0"]:
    print("R0 (DLL and log check):\n")
    print("```")
    print(open(found["r0"], encoding="utf-8", errors="replace").read().replace("﻿", "").rstrip())
    print("```\n")
print("\n".join(out))
print()
missing = [n for n, k in (("R0 r0.txt", "r0"), ("R3 past/exits.txt", "exits"), ("R4 stop loop table", "stop")) if not found[k]]
print(f"Rows read: R1 {len(found['runs'])} folders, R2 {len(found['exp'])} folders."
      + (f" Not found (not pulled yet, or not run on this machine): {', '.join(missing)}." if missing else ""))
print(f"Rules: recordings FAIL on a head exit code or validate failure or unique fps more than {UFPS_TOL * 100:.0f}% under 0.6.3 "
      f"(WATCH: CPU or memory over +{WATCH_CPU * 100:.0f}%, stop over +{WATCH_STOP * 100:.0f}%); exports FAIL on a head exit code where 0.6.3 "
      f"exits 0, or time over +{EXPORT_BAR * 100:.0f}% (median of paired reps); pictures are reported, not judged.")
print()
print(f"VERDICT: {'FAIL' if fails else 'PASS'} ({len(fails)} failing, {len(watches)} watch, {len(checks)} to read)")
for title, items in (("failing", fails), ("watch", watches), ("to read", checks)):
    for x in items:
        print(f"- {title}: {x}")
sys.exit(0)
