#!/usr/bin/env python3
# analyze.py speed <work dir>      per-capture timings from speed.sh logs -> trials.csv + markdown summary
# analyze.py reliab <work dir>     reliability loop summary from reliab.sh's results.tsv + samples.tsv
# analyze.py idle <work dir>       idle CPU / memory summary from idle.sh's samples
#
# Clocks: inp events are on the mach host clock; pw logs carry mach + wall; the app's tracing log
# is wall clock (RFC 3339). Everything is converted to wall seconds.
import csv
import datetime as dt
import glob
import os
import re
import statistics
import sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
TS = re.compile(r"^(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d)(\.\d+)?(Z|[+-]\d\d:?\d\d)?")


def wall_of_iso(line):
    m = TS.match(line)
    if not m:
        return None
    base = dt.datetime.strptime(m.group(1), "%Y-%m-%dT%H:%M:%S")
    frac = float(m.group(2) or 0)
    tz = m.group(3) or "Z"
    if tz == "Z":
        off = 0
    else:
        sign = 1 if tz[0] == "+" else -1
        hh, mm = tz[1:3], tz[-2:]
        off = sign * (int(hh) * 3600 + int(mm) * 60)
    return base.replace(tzinfo=dt.timezone.utc).timestamp() + frac - off


APP_EVENTS = [
    ("hotkey_rx", "global hotkey"),
    ("frozen", "screen frozen for the screenshot picker"),
    ("backdrop", "screen grabbed for the screenshot picker"),
    ("overlay_start", "overlay start pressed"),
    ("timer_fired", "self-timer fired"),
    ("taking", "taking a screenshot"),
    ("captured", "screenshot captured"),
    ("finished", "screenshot finished"),
    ("saved", "screenshot saved"),
    ("cards_shown", "screenshot cards shown"),
    ("capture_failed", "screenshot capture failed"),
    ("text_none", "capture text found no text"),
    ("text_failed", "capture text failed"),
    ("copy_failed", "copying the screenshot to the clipboard failed"),
]


def read_app_log(path):
    out = []
    if not os.path.exists(path):
        return out
    for raw in open(path, errors="replace"):
        line = ANSI.sub("", raw)
        t = wall_of_iso(line)
        if t is None:
            continue
        for key, needle in APP_EVENTS:
            if needle in line:
                extra = {}
                m = re.search(r"elapsed_ms=(\d+)", line)
                if m:
                    extra["elapsed_ms"] = int(m.group(1))
                out.append((t, key, extra))
                break
    return out


def read_pw_log(path):
    out = []
    if not os.path.exists(path):
        return out
    for line in open(path, errors="replace"):
        p = line.split()
        if len(p) < 3:
            continue
        try:
            out.append((float(p[1]), p[2], " ".join(p[3:])))
        except ValueError:
            pass
    return out


def read_evlog(path):
    rows, cals = [], []
    for line in open(path, errors="replace"):
        p = line.rstrip("\n").split(" ")
        if len(p) < 2:
            continue
        try:
            mach = float(p[0])
        except ValueError:
            continue
        if p[1] == "CAL":
            cals.append((mach, float(p[2]) - mach))
        else:
            rows.append((mach, " ".join(p[1:])))
    if not cals:
        raise SystemExit("no CAL lines in ev.log")

    def to_wall(m):
        return m + min(cals, key=lambda c: abs(c[0] - m))[1]

    return [(to_wall(m), label) for m, label in rows]


def kv(desc):
    return dict(x.split("=", 1) for x in desc.split() if "=" in x)


def pct(vals, q):
    vals = sorted(vals)
    if not vals:
        return None
    k = (len(vals) - 1) * q
    lo = int(k)
    hi = min(lo + 1, len(vals) - 1)
    return vals[lo] + (vals[hi] - vals[lo]) * (k - lo)


def ms(a, b):
    return None if a is None or b is None else round((b - a) * 1000, 1)


def first(events, key, after, before):
    for t, k, extra in events:
        if k == key and after <= t < before:
            return t, extra
    return None, {}


PAINT_BLOCK = 10   # a 16x10 block changed when its gray moves by more than this (0-255)
PAINT_LIT = 8      # a block shows the app when its gray is above this (paint captures only the app's windows)


def read_paint(path):
    """paint.log -> [(unix time, [160 gray values])], one per painted frame."""
    out = []
    if not os.path.exists(path):
        return out
    for line in open(path, errors="replace"):
        p = line.split()
        if len(p) == 4 and p[2] == "PAINT" and len(p[3]) == 320:
            try:
                out.append((float(p[1]), bytes.fromhex(p[3])))
            except ValueError:
                pass
    return out


def changed_share(a, b):
    return sum(1 for x, y in zip(a, b) if abs(x - y) > PAINT_BLOCK) / len(a)


def lit_share(g):
    return sum(1 for x in g if x > PAINT_LIT) / len(g)


def frame_before(paint, t):
    """The last painted frame at or before t (what was on screen then)."""
    last = None
    for ft, g in paint:
        if ft > t:
            break
        last = g
    return last


BLANK = bytes(160)  # nothing of the app on screen yet: ScreenCaptureKit sends no frame until it paints


def risen_blocks(g, ref):
    """Blocks that got brighter: new pixels from the app (windows hiding only get darker)."""
    return sum(1 for x, y in zip(g, ref) if x - y > PAINT_BLOCK)


def picker_first_paint(paint, trig, before):
    """First frame after the shortcut where the app drew something new (at least 2 blocks brighter than the
    screen before it). A frozen still lights the whole display; a clear picker only its toolbar, so a share
    of the display would miss it. Cards stepping away only darken blocks, so they don't count."""
    base = frame_before(paint, trig - 0.001) or BLANK
    for ft, g in paint:
        if ft < trig:
            continue
        if ft >= before:
            return None
        if risen_blocks(g, base) >= 2:
            return ft
    return None


def editor_first_paint(paint, trig, taking, captured, before):
    """After the capture: once the picker is gone (under 40% of the display lit), the first frame where at
    least 15% of the display changed from the screen before the shortcut: the editor drew."""
    base = frame_before(paint, trig - 0.001) or BLANK
    gone = False
    for ft, g in paint:
        if ft < (taking or captured):
            continue
        if ft >= before:
            return None
        if not gone:
            gone = lit_share(g) < 0.4
            if not gone:
                continue
        if ft >= captured and changed_share(g, base) >= 0.15:
            return ft
    return None


def speed(work):
    ev = read_evlog(os.path.join(work, "ev.log"))
    disp_w = None
    readme = os.path.join(work, "README.txt")
    if os.path.exists(readme):
        m = re.search(r"display (\d+)x(\d+)", open(readme).read())
        if m:
            disp_w = int(m.group(1))
    marks = [(t, lab.split()) for t, lab in ev if lab.startswith("mark trial ")]
    cache = {}
    trials = []
    for idx, (t0, parts) in enumerate(marks):
        _, _, v, mode, rnd, i, tag = parts[:7]
        t_end = marks[idx + 1][0] if idx + 1 < len(marks) and marks[idx + 1][1][6] == tag else t0 + 60
        if tag not in cache:
            cache[tag] = (
                read_app_log(os.path.join(work, f"{tag}.app.log")),
                read_pw_log(os.path.join(work, f"{tag}.win.log")),
                read_pw_log(os.path.join(work, f"{tag}.clip.log")),
                read_paint(os.path.join(work, f"{tag}.paint.log")),
            )
        app, win, clip, paint = cache[tag]
        evs = [(t, lab) for t, lab in ev if t0 <= t < t_end]
        trig = next((t for t, lab in evs if lab.startswith("key ") and " hk" in lab), None)
        rels = [t for t, lab in evs if lab.endswith("release") or "release (down)" in lab]
        rel = (rels[-1] if mode == "aio" else rels[0]) if rels else None
        conf = next((t for t, lab in evs if "confirm" in lab), None)
        save_key = next((t for t, lab in evs if lab.endswith("save_key")), None)
        a = {k: first(app, k, t0, t_end) for k, _ in APP_EVENTS}
        at = {k: v_[0] for k, v_ in a.items()}
        act = conf or rel or trig
        if mode == "timer" and at["timer_fired"]:
            act = at["timer_fired"]
        picker_win = None
        card_win = None
        editor_win = None
        for t, kind, desc in win:
            if not (t0 <= t < t_end) or kind != "win+":
                continue
            d = kv(desc)
            w, h = float(d.get("w", 0)), float(d.get("h", 0))
            if picker_win is None and trig and t >= trig and (disp_w is None or w >= disp_w - 1) and (
                    at["taking"] is None or t <= at["taking"]):
                picker_win = t
            if at["captured"] and t >= at["captured"] - 0.05:
                if card_win is None and 0 < w <= 600 and 0 < h <= 600:
                    card_win = t
                if editor_win is None and w >= 700 and h >= 450 and (disp_w is None or w < disp_w - 1):
                    editor_win = t
        clip_t = next((t for t, kind, _ in clip if kind == "clip" and act and t >= act and t < t_end), None)
        # First painted frames, from this block's paint log (only Cap's own windows are captured).
        picker_paint = editor_paint = None
        if paint and trig:
            picker_paint = picker_first_paint(paint, trig, at["taking"] or t_end)
            if at["captured"] and mode == "editor":
                editor_paint = editor_first_paint(paint, trig, at["taking"], at["captured"], t_end)
        row = {
            "tag": tag, "variant": v, "mode": mode, "round": int(rnd), "i": int(i),
            "shortcut_to_hotkey_rx": ms(trig, at["hotkey_rx"]),
            "shortcut_to_picker_window": ms(trig, picker_win),
            "shortcut_to_picker_first_paint": ms(trig, picker_paint),
            "freeze_grab_ms": a["frozen"][1].get("elapsed_ms") if at["frozen"] else None,
            "release_to_capture_start": ms(act, at["taking"]),
            "release_to_bundle_file": ms(act, at["captured"]),
            "release_to_export_file": ms(act, at["saved"]),
            "release_to_clipboard": ms(act, clip_t),
            "release_to_cards_log": ms(act, at["cards_shown"]),
            "release_to_card_window": ms(act, card_win),
            "captured_to_editor_window": ms(at["captured"], editor_win),
            "captured_to_editor_first_paint": ms(at["captured"], editor_paint) if mode == "editor" else None,
            "save_key_to_saved": ms(save_key, at["saved"] if at["saved"] and save_key and at["saved"] > save_key else None),
            "failed": int(bool(at["capture_failed"] or at["text_failed"] or at["copy_failed"])),
            "base_confirm_click": int(conf is not None),
        }
        trials.append(row)
    if not trials:
        raise SystemExit("no trials found")
    keys = list(trials[0].keys())
    with open(os.path.join(work, "trials.csv"), "w", newline="") as f:
        wr = csv.DictWriter(f, fieldnames=keys)
        wr.writeheader()
        wr.writerows(trials)
    metrics = [k for k in keys if k not in ("tag", "variant", "mode", "round", "i", "failed", "base_confirm_click")]
    print(f"# Screenshot speed: {work}\n")
    print("Median (p90) ms, warm captures (i>1); cold = first capture after launch. n = warm samples.\n")
    modes = sorted({t["mode"] for t in trials}, key=lambda m: "area window full prev timer aio text editor scroll".split().index(m) if m in "area window full prev timer aio text editor scroll".split() else 99)
    regress = []
    for mode in modes:
        print(f"## {mode}\n")
        print("| metric | base warm | combined warm | base cold | combined cold | delta warm |")
        print("|---|---|---|---|---|---|")
        for k in metrics:
            cells, med = [], {}
            for v in ("base", "all"):
                for cold in (False, True):
                    vals = [t[k] for t in trials if t["variant"] == v and t["mode"] == mode and (t["i"] == 1) == cold and t[k] is not None]
                    if vals:
                        m50, m90 = statistics.median(vals), pct(vals, 0.9)
                        cells.append(f"{m50:.0f} ({m90:.0f}) n={len(vals)}")
                        if not cold:
                            med[v] = m50
                    else:
                        cells.append("")
            if not any(cells):
                continue
            delta = ""
            if "base" in med and "all" in med:
                d = med["all"] - med["base"]
                delta = f"{d:+.0f}"
                if d > max(16, 0.10 * med["base"]):
                    delta += " **REGRESSION?**"
                    regress.append((mode, k, med["base"], med["all"]))
            b_w, b_c, a_w, a_c = cells[0], cells[1], cells[2], cells[3]
            print(f"| {k} | {b_w} | {a_w} | {b_c} | {a_c} | {delta} |")
        fails = [t for t in trials if t["mode"] == mode and t["failed"]]
        if fails:
            print(f"\nFailures: {len(fails)} ({', '.join(sorted({t['variant'] for t in fails}))})")
        print()
    print("## Flags\n")
    if regress:
        for mode, k, b, a in regress:
            print(f"- {mode} {k}: base {b:.0f} ms -> combined {a:.0f} ms")
    else:
        print("- none over max(16 ms, 10%)")


def reliab(work):
    rows = list(csv.DictReader(open(os.path.join(work, "results.tsv")), delimiter="\t"))
    print(f"# Screenshot reliability: {work}\n")
    print("| variant | mode | captures | ok | no file | empty/black | wrong region | wrong size | clipboard miss | failed log |")
    print("|---|---|---|---|---|---|---|---|---|---|")
    groups = {}
    for r in rows:
        groups.setdefault((r["variant"], r["mode"]), []).append(r)
    for (v, m), rs in sorted(groups.items()):
        c = lambda key, val: sum(1 for r in rs if r[key] == val)
        print(f"| {v} | {m} | {len(rs)} | {c('verdict', 'ok')} | {c('verdict', 'nofile')} | "
              f"{sum(1 for r in rs if r['verdict'] in ('empty', 'black'))} | {c('verdict', 'region')} | {c('verdict', 'size')} | "
              f"{c('clip', 'miss')} | {c('faillog', '1')} |")
    sp = os.path.join(work, "samples.tsv")
    if os.path.exists(sp):
        s = list(csv.DictReader(open(sp), delimiter="\t"))
        print("\n## Growth per 100 captures (least squares over the loop)\n")
        print("| variant | mode | samples | rss MB start -> end | rss MB peak | rss MB/100 | footprint MB start -> end | footprint MB peak | footprint last quarter vs third quarter | fds start -> end | windows start -> end | threads start -> end | screen probe not ok |")
        print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
        by = {}
        for r in s:
            by.setdefault((r["variant"], r["mode"]), []).append(r)
        for (v, m), rs in sorted(by.items()):
            xs = [float(r["n"]) for r in rs]
            ys = [float(r["rss_kb"]) / 1024 for r in rs]
            slope = 0.0
            if len(xs) > 2 and max(xs) > min(xs):
                mx, my = statistics.mean(xs), statistics.mean(ys)
                slope = sum((x - mx) * (y - my) for x, y in zip(xs, ys)) / sum((x - mx) ** 2 for x in xs) * 100
            f = lambda k: f"{rs[0][k]} -> {rs[-1][k]}"
            bad = [r["n"] for r in rs if r.get("screen") not in (None, "", "ok")]
            fps = [float(r["footprint_mb"]) for r in rs if r.get("footprint_mb") not in (None, "", "-")]
            if len(fps) >= 8:
                q = len(fps) // 4
                q3, q4 = statistics.mean(fps[2 * q:3 * q]), statistics.mean(fps[3 * q:])
                fp_cols = f"{fps[0]:.0f} -> {fps[-1]:.0f} | {max(fps):.0f} | {q4:.0f} vs {q3:.0f} ({q4 - q3:+.0f})"
            else:
                fp_cols = "- | - | -"
            print(f"| {v} | {m} | {len(rs)} | {ys[0]:.0f} -> {ys[-1]:.0f} | {max(ys):.0f} | {slope:+.2f} | {fp_cols} | {f('fds')} | {f('wins')} | {f('threads')} | "
                  + (f"{len(bad)} (first at {bad[0]})" if bad else "0") + " |")


def idle(work):
    print(f"# Screenshot idle cost: {work}\n")
    print("| variant | state | samples | CPU % mean | CPU % p90 | RSS MB mean | footprint MB mean | windows |")
    print("|---|---|---|---|---|---|---|---|")
    for p in sorted(glob.glob(os.path.join(work, "idle-*.tsv"))):
        rs = list(csv.DictReader(open(p), delimiter="\t"))
        if not rs:
            continue
        cpu = [float(r["cpu"]) for r in rs]
        rss = [float(r["rss_kb"]) / 1024 for r in rs]
        name = os.path.basename(p)[5:-4]
        v, state = name.split("-", 1)
        fps = [float(r["footprint_mb"]) for r in rs if r.get("footprint_mb") not in (None, "", "-")]
        fp = f"{statistics.mean(fps):.0f}" if fps else "-"
        print(f"| {v} | {state} | {len(rs)} | {statistics.mean(cpu):.2f} | {pct(cpu, 0.9):.2f} | {statistics.mean(rss):.0f} | {fp} | {rs[-1]['wins']} |")


if __name__ == "__main__":
    {"speed": speed, "reliab": reliab, "idle": idle}[sys.argv[1]](sys.argv[2])
