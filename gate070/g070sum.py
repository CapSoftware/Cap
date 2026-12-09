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
ap.add_argument("--hosted", action="store_true",
                help="a hosted runner: export seconds are reported with each build's spread and NOT judged; "
                     "pictures, library identity, exit codes and fixtures are judged")
a = ap.parse_args()
REFS = a.ref.split(",")
HEAD = a.head
UFPS_TOL, WATCH_CPU, WATCH_MEM, WATCH_STOP, EXPORT_BAR = 0.02, 0.05, 0.05, 0.05, 0.05
EXPORT_ABS_S = 0.5  # over the bar but within this many seconds = WATCH (a fixed start-up on a short export)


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


def av_takes(rs):
    """Sound against picture per take: xbench's av.tracks[].sync_median_ms (audio minus video, ms), per track."""
    out = {}
    for r in rs:
        for t in (r.get("av") or {}).get("tracks") or []:
            if isinstance(t.get("sync_median_ms"), (int, float)):
                out.setdefault(t.get("track"), []).append(t["sync_median_ms"])
    return out


def av_text(a, b):
    parts = []
    for track in sorted(set(a) | set(b)):
        x, y = a.get(track, []), b.get(track, [])
        fx = f"median {st.median(x):.1f} max {max(x):.1f} takes {x}" if x else "none"
        fy = f"median {st.median(y):.1f} max {max(y):.1f} takes {y}" if y else "none"
        parts.append(f"sound minus picture ms, {track}: 0.6.3 {fx} / head {fy}")
    return "; ".join(parts)


def pick_ref(names):
    for r in REFS:
        if r in names:
            return r
    return None


found = {"runs": {}, "exp": {}, "fx": {}, "r0": None, "exits": None, "judge": None, "stop": None, "enc": None}
markers = set()
for top in a.dirs:
    for dp, dn, fn in os.walk(top):
        dn.sort()
        row = os.path.basename(dp)
        markers.update(x for x in fn if x in ("r0.done", "r1.done", "r1b.done", "r2.done", "r3.done", "r4.done", "r6.done", "all.done", "p0.done", "p1.done", "p3.done"))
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
                fxf = os.path.join(dp, "fixture.json")
                try:
                    found["fx"][row] = json.load(open(fxf, encoding="utf-8", errors="replace")) if os.path.exists(fxf) else None
                except ValueError:
                    found["fx"][row] = None
        if "encoder.txt" in fn:
            found["enc"] = os.path.join(dp, "encoder.txt")
        for name, key in (("r0.txt", "r0"), ("exits.txt", "exits"), ("judge.txt", "judge")):
            if name in fn and (key == "r0" or row == "past"):
                found[key] = os.path.join(dp, name)
        if "table.md" in fn and row.startswith("sl"):
            found["stop"] = os.path.join(dp, "table.md")

# On a box pull the row markers say what is finished: a row whose marker is not there yet is still running, and
# an arm missing from it is not a failure yet.
RUNNING = {"R1": bool(markers) and "r1.done" not in markers, "R2": bool(markers) and "r2.done" not in markers}
if "p0.done" in markers:
    # the pointer rehearsal's own markers (g070ptr.cmd): p1 = recordings done, p3 = exports done
    RUNNING = {"R1": "p1.done" not in markers, "R2": "p3.done" not in markers}
out = []
fails, watches, checks, notrun, torule = [], [], [], [], []
PICTURES = []  # (row case, picture against 0.6.3 in a few words) for the lines under the table
EXIT_FAULTS = {"0.6.3": [0, 0], "head": [0, 0]}
EXIT_ROWS = []
out.append("| row | case | n 0.6.3 / head | 0.6.3 | head | change | exit codes 0.6.3 / head | detail | result |")
out.append("|---|---|---|---|---|---|---|---|---|")

ORDER = ["s60", "s30", "still", "inst", "instmic", "win", "av"]
for row in sorted(found["runs"], key=lambda r: (ORDER.index(r) if r in ORDER else 99, r)):
    groups = {}
    for r in found["runs"][row]:
        groups.setdefault((r.get("scene"), r.get("fps")), {}).setdefault(r.get("recorder"), []).append(r)
    for (scene, fps), recs in groups.items():
        ref = pick_ref(recs)
        case = f"{row} {scene} {fps}"
        if ref is None or HEAD not in recs:
            # R1b (instmic) has its own marker: until r1b.done is there its second arm is simply not recorded yet
            if RUNNING["R1"] or (row == "instmic" and bool(markers) and "r1b.done" not in markers):
                out.append(f"| R1 rec | {case} | - | - | - | - | - | arms so far: {', '.join(sorted(recs))} | RUNNING |")
                continue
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
                    "av": av_takes(rs),
                    "rc": sorted({str(g(r, "recorder_result", "rc")) for r in rs}),
                    "val": sorted({str(g(r, "validate", "rc")) for r in rs if r.get("validate")})}

        # Pointer rows (XB_POINTER=1: the bench moved the pointer in every take and stored the take's cursor file
        # counts): a take whose cursor file has no moves is NOT RUN and is left out of the figures.
        ptr_note = ""
        if any(g(r, "recorder_result", "pointer") for r in recs[ref] + recs[HEAD]):
            def ptxt(rs):
                c = [g(r, "recorder_result", "pointer") or {} for r in rs]
                mv = [x.get("moves") or 0 for x in c]
                one = lambda k: ",".join(str(v) for v in sorted({str(x.get(k)) for x in c}))  # noqa: E731
                return (f"moves {min(mv)} to {max(mv)} (median {st.median(mv):.0f}), click events {one('click_events')}, held clicks {one('held_clicks')}, "
                        f"shapes {one('shapes')}, takes with moves {sum(1 for m in mv if m > 0)} of {len(rs)}")
            ptr_note = f"; fixture, the pointer in each take's cursor file: 0.6.3 {ptxt(recs[ref])} / head {ptxt(recs[HEAD])}"
            # an Instant recording keeps no cursor file at all: its takes are counted, and the row says so
            nofile = all(not (g(r, "recorder_result", "pointer") or {}).get("cursor_files") for r in recs[ref] + recs[HEAD])
            if nofile:
                ptr_note += "; no cursor file is kept by this recording mode, so the pointer is not asserted from data here"
            keep = lambda rs: [r for r in rs if nofile or (g(r, "recorder_result", "pointer") or {}).get("moves")]  # noqa: E731
            ka, kb = keep(recs[ref]), keep(recs[HEAD])
            if len(ka) < len(recs[ref]) or len(kb) < len(recs[HEAD]):
                ptr_note += f"; takes NOT RUN for lack of pointer moves: {len(recs[ref]) - len(ka)} / {len(recs[HEAD]) - len(kb)}"
            if not ka or not kb:
                out.append(f"| R1 rec | {case} | {len(recs[ref])} / {len(recs[HEAD])} | - | - | - | - | {ptr_note[2:]} | NOT RUN: no take holds pointer moves on {'0.6.3' if not ka else 'head'} |")
                notrun.append(f"R1 {case}: no take with pointer moves")
                continue
            recs = dict(recs)
            recs[ref], recs[HEAD] = ka, kb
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
        def per_frame(X):
            return X["cpu"] / X["ufps"] * 1000 if X.get("cpu") and X.get("ufps") else None
        pfa, pfb = per_frame(A), per_frame(B)
        detail = (f"CPU ms per unique frame {f(pfa, 2)} / {f(pfb, 2)} ({fp(pct(pfb, pfa))}); "
                  f"missed {f(A['missed'], 0)} / {f(B['missed'], 0)}; CPU s/s {f(A['cpu'], 3)} / {f(B['cpu'], 3)} ({fp(pct(B['cpu'], A['cpu']))}); "
                  f"memory MB {f(A['mem'], 0)} / {f(B['mem'], 0)}; stop ms {f(A['stop'], 0)} / {f(B['stop'], 0)}"
                  + (f"; {av_text(A['av'], B['av'])}" if A["av"] or B["av"] else "")) + ptr_note
        res = "FAIL: " + "; ".join(why) if why else ("WATCH: " + "; ".join(watch) if watch else "PASS")
        # The fixture assert for sound rows (a row recorded with --audio claims sound against picture): a take holds
        # its subject when it has at least one audio track and the beep was found in every track.
        lack = None
        if any(r.get("audio") for r in recs[ref] + recs[HEAD]):
            def sound(rs):
                ok = [r for r in rs if ((r.get("av") or {}).get("tracks")) and all((t.get("matched") or 0) > 0 for t in r["av"]["tracks"])]
                tr = sorted({t.get("track") for r in rs for t in ((r.get("av") or {}).get("tracks") or [])})
                return len(ok), len(rs), tr
            oa, na_, tra = sound(recs[ref])
            ob, nb_, trb = sound(recs[HEAD])
            detail += f"; fixture: takes with an audio track and the beep found in every track {oa} of {na_} / {ob} of {nb_} (tracks {', '.join(tra) or 'none'} / {', '.join(trb) or 'none'})"
            if oa == 0 or ob == 0:
                lack = f"no take with sound found on {'0.6.3' if oa == 0 else ''}{' and ' if oa == 0 and ob == 0 else ''}{'head' if ob == 0 else ''}"
        if lack:
            notrun.append(f"R1 {case}: {lack}" + (f" (as recorded without its subject: {res})" if res != "PASS" else ""))
            res = "NOT RUN: the recordings lack the row's subject, " + lack
        elif why:
            fails.append(f"R1 {case}: {'; '.join(why)}")
        elif watch:
            watches.append(f"R1 {case}: {'; '.join(watch)}")
        codes = f"{','.join(A['rc'])} val {','.join(A['val']) or 'n/a'} / {','.join(B['rc'])} val {','.join(B['val']) or 'n/a'}"
        out.append(f"| R1 rec | {case} | {A['n']} / {B['n']} | {f(A['ufps'], 2, ' fps')} | {f(B['ufps'], 2, ' fps')} | {fp(d)} | {codes} | {detail} | {res} |")

EORDER = ["plain", "exp10", "exp60", "deco", "a4", "oldzoom", "oldnbx", "a3new", "a3new4k"]
for row in sorted(found["exp"], key=lambda r: (EORDER.index(r) if r in EORDER else 99, r)):
    rows, cmp = found["exp"][row]
    groups = {}
    for r in rows:
        groups.setdefault((r["project"], r["kind"]), {}).setdefault(r["side"], []).append(r)
    for (proj, kind), arms in groups.items():
        ref = pick_ref(arms)
        case = f"{row} {proj} {kind}"
        if ref is None or HEAD not in arms:
            if RUNNING["R2"]:
                out.append(f"| R2 exp | {case} | - | - | - | - | - | arms so far: {', '.join(sorted(arms))} | RUNNING |")
                continue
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

        def mpf(r):
            """Milliseconds per megapixel-frame of output: seconds / (width x height x frames / 1e6) x 1000."""
            o = r.get("out") or {}
            try:
                return r["s"] / (int(o["w"]) * int(o["h"]) * int(o["frames"]) / 1e6) * 1000
            except (KeyError, TypeError, ValueError, ZeroDivisionError):
                return None
        ma, mb = med([mpf(r) for r in ra if r["rc"] == 0]), med([mpf(r) for r in rb if r["rc"] == 0])
        mmap = {r["rep"]: mpf(r) for r in ra if r["rc"] == 0}
        mr = [mpf(r) / mmap[r["rep"]] - 1 for r in rb if r["rc"] == 0 and mmap.get(r["rep"]) and mpf(r)]
        d2 = st.median(mr) if mr else None
        if row == "r6":
            # R6, the exit-fault count (no-GPU rig): per build, exits with 0xC0000005 over the runs, any other
            # non-zero exit, and whether every output file was whole (frame count equal to the 0.6.3 reference in
            # every run, the faulting runs included). Kept apart from the R2 rows and their exit totals.
            AVX = (3221225477, -1073741819)

            def frames_of(r):
                return str((r.get("out") or {}).get("frames"))

            good = [frames_of(r) for r in ra if r["rc"] == 0 and r.get("out")] or [frames_of(r) for r in ra if r.get("out")]
            ref_frames = max(set(good), key=good.count) if good else "?"

            def r6cell(rs):
                fault = [r for r in rs if r["rc"] in AVX]
                other = sorted({str(r["rc"]) for r in rs if r["rc"] != 0 and r["rc"] not in AVX})
                whole = sum(1 for r in rs if frames_of(r) == ref_frames)
                fw = sum(1 for r in fault if frames_of(r) == ref_frames)
                text = (f"0xC0000005 exits {len(fault)} of {len(rs)}; other non-zero exits {('none' if not other else ', '.join(other))}; "
                        f"files whole {whole} of {len(rs)}" + (f" (faulting runs whole {fw} of {len(fault)})" if fault else ""))
                return text, len(fault), other, whole == len(rs)

            ta, na, oa, wa_ = r6cell(ra)
            tb, nb, ob, wb_ = r6cell(rb)
            why6 = []
            if not wb_:
                why6.append("a head output file is not whole")
            if not wa_:
                why6.append("a 0.6.3 output file is not whole")
            if ob:
                why6.append("head exits " + ", ".join(ob))
            res6 = "FAIL: " + "; ".join(why6) if why6 else f"COUNT: 0.6.3 {na} of {len(ra)}, head {nb} of {len(rb)}; every file whole"
            if why6:
                fails.append(f"R6 {case}: {'; '.join(why6)}")
            else:
                checks.append(f"R6 {case}: exit 0xC0000005 on 0.6.3 {na} of {len(ra)}, on head {nb} of {len(rb)}; every file whole ({ref_frames} frames)")
            out.append(f"| R6 exit faults | {proj} {kind} | {len(ra)} / {len(rb)} | {ta} | {tb} | time {fp(d)} | {','.join(sorted(set(ca)))} / {','.join(sorted(set(cb)))} | "
                       f"0.6.3 reference {ref_frames} frames; seconds median {f(sa, 2)} / {f(sb, 2)} (runs that exited 0) | {res6} |")
            continue
        AV = (3221225477, -1073741819)
        fa, fb = sum(1 for r in ra if r["rc"] in AV), sum(1 for r in rb if r["rc"] in AV)
        EXIT_FAULTS["0.6.3"][0] += fa; EXIT_FAULTS["0.6.3"][1] += len(ra)
        EXIT_FAULTS["head"][0] += fb; EXIT_FAULTS["head"][1] += len(rb)
        EXIT_ROWS.append((f"{proj} {kind}", fa, len(ra), fb, len(rb)))

        def shape(rs):
            o = [r.get("out") or {} for r in rs]
            return sorted({f"{x.get('w')}x{x.get('h')} {x.get('frames')} frames" for x in o})

        pic = "no compare.json"
        short = None
        if cmp is not None:
            c = [x for x in cmp if x["project"] == proj and x["kind"] == kind and {x["a"], x["b"]} == {ref, HEAD}]
            if not c:
                pic = "not compared (an output is missing)"
            elif c[0]["bytes_identical"]:
                pic = "bytes identical"
                short = "identical"
            else:
                c = c[0]
                fr = c.get("frames") or ["?", "?"]
                nd = c.get("frames_differing")
                bb = c.get("diff_bbox_frames")
                if nd == 0:
                    pic = f"frame hashes equal ({fr[0]} frames), container bytes differ"
                    short = "identical pictures (container bytes differ)"
                else:
                    def _area(s):
                        m = re.search(r"w:(\d+) h:(\d+)", s)
                        return int(m.group(1)) * int(m.group(2)) if m else 0
                    samples = c.get("diff_bbox_samples") or [""]
                    box = max(samples, key=_area).split(" crop=")[0]
                    pic = f"frame hashes differ on {nd} of {fr[0]}/{fr[1]} frames; picture bounds differ on {bb} frames" + (f" (largest of {len(samples)} sampled boxes: {box})" if bb else "")
                    lu = c.get("luma") or {}
                    if c.get("luma_text"):
                        pic += "; " + c["luma_text"]
                        short = c["luma_text"]
                    elif lu.get("note"):
                        pic += "; " + lu["note"]
                        short = lu["note"]
                    else:
                        short = f"frame hashes differ on {nd} of {fr[0]} frames (no luma compare in this run)"
        shapes = f"{'; '.join(shape(ra))} / {'; '.join(shape(rb))}"
        why = []
        damaged = proj.startswith("dmg")
        own = proj == "new"
        hung = lambda rs: [r for r in rs if r.get("hang") and r["hang"].get("file_complete")]  # noqa: E731
        if hung(rb) or hung(ra):
            why.append(f"HANG AT EXIT (output file complete, process still alive at the limit and ended by the script): head {len(hung(rb))} of {len(rb)}, 0.6.3 {len(hung(ra))} of {len(ra)}"
                       + "".join(f"; dump {r['hang'].get('dump')}" for r in hung(rb) + hung(ra) if r["hang"].get("dump")))
        elif set(cb) != {"0"} and set(ca) == {"0"}:
            why.append("head exit " + ",".join(sorted(set(cb))))
        slow_watch = None
        # Two statistics of the time change: the median of the paired per-repeat ratios (the judged one) and the
        # ratio of the two medians. When one is over the bar (and over the seconds floor) and the other is not, the
        # row is TO RULE: not PASS, not FAIL. The same pair is printed for the per-megapixel-frame figure.
        dm = pct(sb, sa)
        d2m = pct(mb, ma)
        floor_ok = sa is not None and sb is not None and sb - sa > EXPORT_ABS_S
        over = lambda v: v is not None and v > EXPORT_BAR and floor_ok  # noqa: E731
        to_rule = []
        if over(d) != over(dm):
            to_rule.append(f"seconds: paired {fp(d)}, by medians {fp(dm)} ({sb - sa:+.2f} s)")
        if over(d2) != over(d2m) and (proj == "new" or shape(ra) != shape(rb)):
            to_rule.append(f"per megapixel-frame: paired {fp(d2)}, by medians {fp(d2m)}")
        if d is not None and d > EXPORT_BAR and not to_rule:
            if sb - sa > EXPORT_ABS_S:
                why.append(f"time {fp(d)} ({sb - sa:+.2f} s)")
            else:
                slow_watch = f"time {fp(d)} but only {sb - sa:+.2f} s"
        if shape(ra) != shape(rb) and not damaged and not own:
            why.append("output size or frame count differs")
        crash_after = [r for r in rb if r["rc"] == 3221225477 and (r.get("out") or {}).get("frames")]
        if crash_after and len(crash_after) == len([r for r in rb if r["rc"] != 0]) and len({(r.get("out") or {}).get("frames") for r in rb}) == 1:
            why = [w for w in why if not w.startswith("head exit")]
            checks.append(f"R2 {case}: head exit 0xC0000005 after a complete file on {len(crash_after)} of {len(rb)} (known at process exit on GPU-less boxes; judge by the file)")
        hosted_note = ""
        if a.hosted:
            # A hosted runner: one build's export time wanders too much between repeats to judge a 5% line. The
            # seconds are reported with both statistics and each build's spread; nothing about time is judged here.
            why = [w for w in why if not w.startswith("time ")]
            slow_watch, to_rule = None, []
            xa, xb = [r["s"] for r in ra if r["rc"] == 0], [r["s"] for r in rb if r["rc"] == 0]

            def spread(v):
                return f"{(max(v) / min(v) - 1) * 100:.1f}%" if len(v) > 1 and min(v) > 0 else "-"

            def halves(v):
                h = len(v) // 2
                return fp(med(v[h:]) / med(v[:h]) - 1) if h >= 1 and len(v) >= 2 and med(v[:h]) else "-"
            hosted_note = (f"SECONDS REPORTED, NOT JUDGED (hosted runner): paired {fp(d)}, by medians {fp(dm)}"
                           + (f" ({sb - sa:+.2f} s)" if sa is not None and sb is not None else "")
                           + f"; spread inside a build (max / min - 1): 0.6.3 {spread(xa)}, head {spread(xb)}; last half of its repeats against the first half: 0.6.3 {halves(xa)}, head {halves(xb)}")
        fxl = [x for x in (found["fx"].get(row) or []) if x.get("project") == proj and x.get("side") in (None, ref, HEAD)]
        lacks = sorted({l for x in fxl for l in (x.get("lacks") or [])})
        claims = sorted({l for x in fxl for l in (x.get("claims") or [])})
        fxtext = ""
        if fxl:
            fxtext = ("; fixture claims " + ("+".join(claims) or "nothing") + ": "
                      + " | ".join((f"{x['side']}: " if x.get("side") else "") + str(x.get("counts")) for x in fxl))
        if short is not None and not damaged:
            PICTURES.append((case, proj, short + ("; each build's own settings" if own else "")))
        cc = [x for x in (cmp or []) if x["project"] == proj and x["kind"] == kind and {x["a"], x["b"]} == {ref, HEAD}]
        lum = (cc[0].get("luma") or {}) if cc else {}
        if "noclick" in claims and not lacks and short is not None:
            # the no-click fixture is JUDGED: every frame and every keyframe identical to 0.6.3
            same_pic = short.startswith("identical") or (lum.get("frames_differing") == 0 and lum.get("frames_a") == lum.get("frames_b"))
            if not same_pic:
                why.append("the no-click fixture's picture differs from 0.6.3: " + short)
        if "oneclick" in claims and not lacks and lum:
            # The one-click fixture (the named click change), judged on keyframes OUTSIDE the click window.
            # Software export encoder (no-GPU rig, hosted Linux; its keyframes are not bit-exact once two encodes
            # have diverged): a keyframe whose largest luma difference is 60 or more is a FAIL; 31 to 59 is TO READ
            # with its crop; the bit-exact count is printed. Hardware encoder (T4): the bit-exact count is the figure.
            kout, kall = lum.get("keyframes_differing_outside_click_windows"), lum.get("keyframes_outside_click_windows")
            big, mid = lum.get("keyframes_outside_window_60_or_more"), lum.get("keyframes_outside_window_31_to_59")
            if cc[0].get("encoder_judge") == "software":
                if big is None:
                    checks.append(f"R2 {case}: software encoder, but the keyframe sizes were not measured (no numpy): bit-exact count {kout} of {kall}")
                elif big:
                    why.append(f"keyframes outside the click window with a luma difference of 60 or more: {len(big)} (frames {[x[0] for x in big][:8]})")
                if mid:
                    checks.append(f"R2 {case}: keyframes outside the click window with a largest luma difference of 31 to 59: {len(mid)} {mid[:8]}, crops {lum.get('keyframe_crops')}")
                pic += f"; JUDGED (software encoder): keyframes outside the click window at 60 or more: {len(big) if big is not None else '?'}; bit for bit {kout} of {kall} differ"
            else:
                pic += f"; JUDGED (bit for bit): keyframes outside the click window that differ: {kout} of {kall}"
                if kout:
                    checks.append(f"R2 {case}: keyframes differing OUTSIDE the click window {kout} of {kall} (largest luma difference among them {lum.get('keyframes_outside_window_largest')}; a number to read, not a fail)")
        if lacks and not damaged:
            asrun = "FAIL: " + "; ".join(why) if why else ("WATCH: " + slow_watch if slow_watch else "PASS")
            res = "NOT RUN: the fixture lacks " + "+".join(lacks) + f" (the exports ran on a project without that subject and are not counted; as run: {asrun})"
            notrun.append(f"R2 {case}: fixture lacks {'+'.join(lacks)}" + (f"; as run without it: {asrun}" if asrun != "PASS" else ""))
        elif damaged:
            res = "CHECK: damaged input, read the exit codes and frames"
            checks.append(f"R2 {case}: exit {','.join(ca)} / {','.join(cb)}, {shapes}")
        elif set(ca) != {"0"} and set(cb) != {"0"}:
            res = "CHECK: both arms fail"
            checks.append(f"R2 {case}: both arms fail")
        elif why:
            res = "FAIL: " + "; ".join(why)
            fails.append(f"R2 {case}: {'; '.join(why)}")
        elif to_rule:
            res = "TO RULE: statistics disagree across 5%: " + "; ".join(to_rule)
            torule.append(f"R2 {case}: statistics disagree across 5%: {'; '.join(to_rule)}")
        elif slow_watch:
            res = "WATCH: " + slow_watch
            watches.append(f"R2 {case}: {slow_watch}")
        else:
            res = "PASS"
        if a.hosted and hosted_note:
            if res == "PASS":
                res = "JUDGED PARTS PASS (every export exits 0, the fixture holds its subject, the picture test where there is one); " + hosted_note
            else:
                res += "; " + hosted_note
        if own:
            pic += "; each build's own new-recording settings, so size and picture differ on purpose"
        if own or shape(ra) != shape(rb):
            # the two builds write different amounts of picture: the time is also given per megapixel-frame of output,
            # and the over-5% test is printed for both (the row's result still follows the seconds, as ruled)
            yn = lambda v: "-" if v is None else ("YES" if v > EXPORT_BAR else "no")  # noqa: E731
            pic += (f"; per megapixel-frame of output {f(ma, 3)} / {f(mb, 3)} ms (paired {fp(d2)}, by medians {fp(d2m)}); over +{EXPORT_BAR * 100:.0f}%: in seconds {yn(d)}, per megapixel-frame {yn(d2)}")
        pic += f"; time change: paired {fp(d)}, by medians {fp(dm)}"
        # what else was alive: one 5 s process sample taken during the first repeat of each build
        pl = []
        for nm, rs_ in (("0.6.3", ra), ("head", rb)):
            pp = next((r.get("procs") for r in rs_ if r.get("procs")), None)
            if pp and pp.get("top") is not None:
                pl.append(f"{nm}: " + ", ".join(f"{x['name']} {x['cores']:.2f}" for x in pp["top"][:5]) + f" (all {pp.get('processes')} processes {pp.get('total_cores')} cores)")
            elif pp and pp.get("error"):
                pl.append(f"{nm}: not sampled ({pp['error'][:60]})")
        if pl:
            pic += "; processes by CPU during the first export of each build (5 s sample, cores): " + " | ".join(pl)
        out.append(f"| R2 exp | {case} | {len(ra)} / {len(rb)} | {f(sa, 2, ' s')} | {f(sb, 2, ' s')} | {fp(d)} | {','.join(ca)} / {','.join(cb)} | {shapes}; {pic}{fxtext} | {res} |")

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
            # mean level of the 64x36 gray frames on a 0..255 scale: black exports read 0.2 to 6.4 depending on the
            # ffmpeg that decodes them (video-range black), a real picture of the fixture reads about 230
            return "black" if j[1] < 16.0 else "picture"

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

# Sound against picture, per take (xbench av.tracks: the beep against the frame it was played on; audio minus video)
av_lines = []
for row in sorted(found["runs"], key=lambda r: (ORDER.index(r) if r in ORDER else 99, r)):
    takes = [r for r in found["runs"][row] if (r.get("av") or {}).get("tracks")]
    if not takes:
        continue
    tracks = sorted({t.get("track") for r in takes for t in r["av"]["tracks"]})
    for track in tracks:
        av_lines.append(f"\n{row} ({takes[0].get('scene')} {takes[0].get('fps')}, {'Instant' if 'inst' in row else 'Studio'}), track {track}: sound minus picture, ms\n")
        av_lines.append("| arm | take | median | spread | drift per minute | first to last | beeps matched |")
        av_lines.append("|---|---|---|---|---|---|---|")
        per = {}
        for r in sorted(takes, key=lambda r: (r.get("recorder"), r.get("rep"))):
            t = next((t for t in r["av"]["tracks"] if t.get("track") == track), None)
            if not t:
                continue
            arm = "0.6.3" if r.get("recorder") in REFS else ("head" if r.get("recorder") == HEAD else r.get("recorder"))
            m = t.get("sync_median_ms")
            if isinstance(m, (int, float)):
                per.setdefault(arm, []).append(m)
            fl = t.get("first_last_ms") or ["-", "-"]
            av_lines.append(f"| {arm} | {r.get('rep')} | {m if m is not None else '-'} | {t.get('sync_spread_ms', '-')} | {t.get('drift_ms_per_min', '-')} | {fl[0]} to {fl[1]} | {t.get('matched')} of {r['av'].get('beeps_played')} |")
        x, y = per.get("0.6.3", []), per.get("head", [])
        if x and y:
            av_lines.append(f"\n{row} {track}: 0.6.3 median of takes {st.median(x):.1f} ms, worst take {max(x):.1f} ms (n={len(x)}); "
                            f"head median of takes {st.median(y):.1f} ms, worst take {max(y):.1f} ms (n={len(y)}); "
                            f"head minus 0.6.3: median {st.median(y) - st.median(x):+.1f} ms, worst take {max(y) - max(x):+.1f} ms")

if a.title:
    print(f"## {a.title}\n")
if found["r0"]:
    print("R0 (DLL and log check):\n")
    print("```")
    print(open(found["r0"], encoding="utf-8", errors="replace").read().replace("﻿", "").rstrip())
    print("```\n")
print("\n".join(out))
if av_lines:
    print("\n### Sound against picture, per take")
    print("\n".join(av_lines))
print()
missing = [n for n, k in (("R0 r0.txt", "r0"), ("R3 past/exits.txt", "exits"), ("R4 stop loop table", "stop")) if not found[k]]
if EXIT_ROWS:
    print()
    print("Exit 0xC0000005 per export row (exits / runs), 0.6.3 then head: "
          + "; ".join(f"{n}: {a}/{b} | {c}/{d}" for n, a, b, c, d in EXIT_ROWS))
    print(f"Exit 0xC0000005, all export rows: 0.6.3 {EXIT_FAULTS['0.6.3'][0]} of {EXIT_FAULTS['0.6.3'][1]}, "
          f"head {EXIT_FAULTS['head'][0]} of {EXIT_FAULTS['head'][1]}")
print(f"Rows read: R1 {len(found['runs'])} folders, R2 {len(found['exp'])} folders."
      + (f" Not found (not pulled yet, or not run on this machine): {', '.join(missing)}." if missing else ""))
print(f"Rules: recordings FAIL on a head exit code or validate failure or unique fps more than {UFPS_TOL * 100:.0f}% under 0.6.3 "
      f"(WATCH: CPU or memory over +{WATCH_CPU * 100:.0f}%, stop over +{WATCH_STOP * 100:.0f}%); exports FAIL on a head exit code where 0.6.3 "
      f"exits 0, or time over +{EXPORT_BAR * 100:.0f}% AND more than {EXPORT_ABS_S} s (median of paired reps; over the percentage but within {EXPORT_ABS_S} s = WATCH); pictures are reported, not judged.")
print()
still = [r for r in ("R1", "R2") if RUNNING[r]]
if found["enc"]:
    libs = {}
    for l in open(found["enc"], encoding="utf-8", errors="replace"):
        m = re.match(r"(v063|head) (lib\S+?\.so\.\d+) ([0-9a-f]{16})$", l.strip())
        if m:
            libs.setdefault(m.group(2), {})[m.group(1)] = m.group(3)
    if libs:
        diff = sorted(n for n, v in libs.items() if v.get("v063") != v.get("head"))
        print("FFmpeg libraries, sha256 (first 16) in the 0.6.3 build and in the head: "
              + "; ".join(f"{n} {v.get('v063')} / {v.get('head')}" for n, v in sorted(libs.items()))
              + (" : IDENTICAL in both builds" if not diff else f" : DIFFERENT: {', '.join(diff)}"))
        if diff and a.hosted:
            fails.append("FFmpeg libraries differ between the builds: " + ", ".join(diff))
        print()
if PICTURES:
    print("Pictures against 0.6.3, per export row (first kept export of each build; luma plane as coded):")
    for case, proj, text in PICTURES:
        print(f"- {case}: {text}")
    print()
print("Fixture rule: a row is counted only when its fixture holds what the row claims to exercise (counts in the detail column); "
      "a row whose fixture lacks its subject is NOT RUN, whatever its timings.")
if a.hosted:
    print("Hosted runner: JUDGED here are the pictures (no click identical; the click-window keyframe test), the FFmpeg libraries' identity, "
          "every export's exit code and every fixture's contents. Export seconds are REPORTED with each build's spread and NOT judged.")
print(f"VERDICT{' (hosted: seconds not judged)' if a.hosted else ''}: {'FAIL' if fails else 'PASS'} ({len(fails)} failing, {len(watches)} watch, {len(checks)} to read, {len(notrun)} not run, {len(torule)} to rule)"
      + (f"; NOT FINAL, still running: {', '.join(still)}" if still else ""))
for title, items in (("failing", fails), ("watch", watches), ("to read", checks), ("NOT RUN", notrun), ("TO RULE", torule)):
    for x in items:
        print(f"- {title}: {x}")
sys.exit(0)
