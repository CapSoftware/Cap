#!/usr/bin/env python3
"""Measure proof rows, store baselines, and compare a head against them.

    proof.py rows
        list the rows and what each needs

    proof.py baseline --bins DIR --fixtures DIR --machine CLASS --out FILE
                      [--rows a,b] [--reps 5] [--key K --sha S]
        measure the base build as two interleaved arms (A/B, same binaries
        from two folders) and write each row's results and noise envelope

    proof.py compare --base-bins DIR --head-bins DIR --fixtures DIR --machine CLASS
                     [--baseline FILE] [--rows a,b] [--reps 5] [--control 2]
                     [--expect-change ROW.METRIC,...] [--out DIR]
        measure the head against a stored baseline: a few control reps of the
        base check the machine still matches the baseline's envelope; when it
        drifted (or there is no baseline for this machine), the base is
        measured again beside the head. Writes a PASS/FAIL table.

Python 3.9 compatible, standard library only.
"""

import argparse
import datetime
import json
import os
import platform
import random
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import fixtures  # noqa: E402
import measure  # noqa: E402
import rows as rowlib  # noqa: E402
import stats  # noqa: E402

SCHEMA = 1


def log(message):
    print(time.strftime("%H:%M:%S"), message, file=sys.stderr, flush=True)


def sh(*args):
    try:
        return subprocess.run(args, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=30).stdout.strip()
    except (OSError, subprocess.TimeoutExpired):
        return ""


def fingerprint():
    fp = {"system": platform.system(), "machine": platform.machine(), "cpus": os.cpu_count()}
    if sys.platform == "darwin":
        fp["os"] = sh("sw_vers", "-productVersion")
        fp["model"] = sh("sysctl", "-n", "hw.model")
        fp["cpu"] = sh("sysctl", "-n", "machdep.cpu.brand_string")
        fp["mem_gb"] = round(int(sh("sysctl", "-n", "hw.memsize") or 0) / 2**30)
        displays = sh("system_profiler", "SPDisplaysDataType")
        fp["gpu"] = next((l.split(":", 1)[1].strip() for l in displays.splitlines() if "Chipset Model" in l), "")
        # Resolution and refresh rate of the main display: a 60 Hz and a
        # 120 Hz box are different machines for every timing row.
        fp["display"] = measure.display_tag()
    else:
        fp["os"] = platform.release()
        fp["cpu"] = platform.processor()
    return fp


COMPARABLE_KEYS = ("system", "machine", "cpus", "os", "model", "cpu", "gpu", "display")


def comparable(a, b):
    return all(a.get(k) == b.get(k) for k in COMPARABLE_KEYS)


class Context:
    def __init__(self, fixtures_map, work, keep=False):
        self.fixtures = fixtures_map
        self.work = Path(work)
        self.keep = keep
        self.ffmpeg = shutil.which("ffmpeg")
        self.sequential = False
        self.max_reps = 8
        self.keep_outputs = False
        self.machine = ""
        self.current_rep = 0
        self.gpu_counter = measure.gpu_busy_pct() is not None

    def env(self, rep_dir, extra=None):
        # The binaries under test never see the CI token.
        env = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "GITHUB_TOKEN")}
        env.update(extra or {})
        return env


def available(ctx, have):
    caps = set(have)
    if ctx.ffmpeg:
        caps.add("ffmpeg")
    if ctx.gpu_counter:
        caps.add("gpu-counter")
    if sys.platform == "darwin" and shutil.which("swiftc"):
        caps.add("high-refresh")  # a real 120 Hz main display, or a virtual one
    return caps


def select_rows(names, caps):
    chosen, skipped = [], {}
    for name in names:
        row = rowlib.ROWS.get(name)
        if row is None:
            raise SystemExit("unknown row {} (proof.py rows lists them)".format(name))
        missing = row.needs - caps
        if missing:
            skipped[name] = "machine lacks " + ", ".join(sorted(missing))
        else:
            chosen.append(row)
    return chosen, skipped


def run_rep(ctx, row, bins, label, rep):
    rep_dir = ctx.work / "runs" / row.id / "{}-{}".format(label, rep)
    if rep_dir.exists():
        shutil.rmtree(rep_dir)
    rep_dir.mkdir(parents=True)
    started = time.time()
    ctx.current_rep = rep
    try:
        result = row.run(ctx, bins, rep_dir)
    except Exception as error:  # a crashed rep is a result, not a crash of the proof
        result = {"error": "{}: {}".format(type(error).__name__, error)}
    log("{} {} rep {}: {} ({:.0f} s)".format(row.id, label, rep, json.dumps(result, sort_keys=True), time.time() - started))
    if not ctx.keep and not ctx.keep_outputs and not result.get("error"):
        shutil.rmtree(rep_dir, ignore_errors=True)
    return result


def interleave(ctx, row, arms, reps, seed, first=0):
    """arms: {label: bins}. Each rep runs every arm once, in a random order.
    Rep numbers start at `first` (rep 0 of an arm may do extra work, such as
    hashing every exported frame, and its timings are then not used)."""
    rng = random.Random(seed)
    results = {label: [] for label in arms}
    for rep in range(first, first + reps):
        order = list(arms)
        rng.shuffle(order)
        for label in order:
            results[label].append(run_rep(ctx, row, arms[label], label, rep))
    return results


def aa_copy(bins, work):
    copy = Path(work) / "bins-aa"
    if copy.exists():
        shutil.rmtree(copy)
    shutil.copytree(bins, copy, symlinks=True)
    return copy


def prepare(args):
    work = Path(args.work)
    work.mkdir(parents=True, exist_ok=True)
    ctx = Context(fixtures.prepare(args.fixtures, work), work, keep=args.keep)
    ctx.sequential = getattr(args, "sequential", False)
    ctx.machine = getattr(args, "machine", "")
    ctx.max_reps = max(getattr(args, "max_reps", 8), args.reps)
    caps = available(ctx, [c for c in (args.have or "").split(",") if c])
    names = [n for n in (args.rows or "").split(",") if n] or list(rowlib.ROWS)
    chosen, skipped = select_rows(names, caps)
    log("machine has {}; rows {}; skipped {}".format(sorted(caps), [r.id for r in chosen], skipped))
    return ctx, chosen, skipped


def cmd_rows(args):
    for row in rowlib.ROWS.values():
        print("{:22} needs {:32} {}".format(row.id, ",".join(sorted(row.needs)) or "-", row.summary))
    return 0


def cmd_baseline(args):
    ctx, chosen, skipped = prepare(args)
    bins_b = aa_copy(args.bins, ctx.work)
    out = {
        "schema": SCHEMA, "key": args.key, "sha": args.sha, "machine": args.machine,
        "fingerprint": fingerprint(), "reps": args.reps, "definitions": fixtures.definitions(args.fixtures),
        "created": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "skipped": skipped, "rows": {},
    }
    for row in chosen:
        results = interleave(ctx, row, {"A": args.bins, "B": str(bins_b)}, args.reps, seed=row.id)
        out["rows"][row.id] = {
            "summary": row.summary,
            "metrics": stats.summarize_row(row.metrics, results["A"], results["B"]),
            "errors": [r["error"] for r in results["A"] + results["B"] if r.get("error")],
        }
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(json.dumps(out, indent=1, sort_keys=True) + "\n")
    print(baseline_table(out))
    broken = sorted(row_id for row_id, row in out["rows"].items() if row["errors"] or not row["metrics"])
    if broken or not out["rows"]:
        print("baseline not usable: {}".format(", ".join(broken) or "no rows ran"), file=sys.stderr)
        return 1
    return 0


def baseline_table(baseline):
    lines = ["| row | metric | median | envelope | A/B gap | deterministic |", "|---|---|---|---|---|---|"]
    for row_id, row in baseline["rows"].items():
        for name, m in row["metrics"].items():
            if m["kind"] == "equal":
                lines.append("| {} | {} | {} | exact | | {} |".format(row_id, name, m["value"], "yes" if m["deterministic"] else "NO"))
            else:
                lines.append("| {} | {} | {} | {}% | {}% | |".format(row_id, name, m["median"], m["envelope_pct"], m["aa_pct"]))
        for error in row.get("errors", []):
            lines.append("| {} | error | {} | | | |".format(row_id, error))
    for row_id, why in baseline.get("skipped", {}).items():
        lines.append("| {} | not run | {} | | | |".format(row_id, why))
    return "\n".join(lines)


def golden_ready(row, stored):
    exact = [n for n, k in row.metrics.items() if k == "equal"]
    if not exact or stored is None:
        return False
    return all(n in stored["metrics"] and stored["metrics"][n].get("deterministic") for n in exact)


def judge_golden(row, stored, head, expect):
    """Bit-identical outputs from one head rep show no behaviour change on the
    row, with no reps and no noise."""
    lines, failed = [], []
    for name, kind in row.metrics.items():
        if kind != "equal":
            continue
        values = [r[name] for r in head if r.get(name) is not None]
        verdict = stats.verdict_exact(stored["metrics"][name], values)
        if verdict == "CHANGED" and "{}.{}".format(row.id, name) in expect:
            verdict = "CHANGED (expected)"
        if verdict != "SAME" and not verdict.startswith("CHANGED (expected"):
            failed.append(name)
        lines.append((name, str(stored["metrics"][name]["value"]), fmt(values), "exact", verdict))
    require_incomplete(row, lines, failed)
    errors = [r["error"] for r in head if r.get("error")]
    if errors:
        failed.append("error")
    return lines, failed, errors


def require_incomplete(row, lines, failed):
    if not row.require_any:
        return
    compared = {line[0] for line in lines if line[4] == "SAME" or line[4].startswith("CHANGED")}
    if not compared & set(row.require_any):
        failed.append("frames")
        lines.append(("frames", "-", "-", "", "INCOMPLETE: no frame check was possible ({})".format(
            " or ".join(row.require_any))))


def drift_moved(row, stored, base_now, machine=""):
    """Metrics whose control reps of main disagree with the stored baseline.
    Report-only metrics never send main to be measured again."""
    moved = [n for n, k in row.metrics.items() if k != "equal" and n in stored["metrics"]
             and stats.precise(stored["metrics"][n]) and not stats.report_only(n, machine)
             and stats.drifted([r[n] for r in base_now if r.get(n) is not None], stored["metrics"][n])]
    for n, m in stored["metrics"].items():
        if m["kind"] == "equal" and m.get("deterministic"):
            now = [r[n] for r in base_now if r.get(n) is not None]
            if now and any(v != m["value"] for v in now):
                moved.append(n)
    return moved


def disagree(row, stored, base_now, head_vals, machine=""):
    """Metrics the head moves against stored main but not against main's
    control reps now: main is measured again beside the head to decide."""
    out = []
    for n, kind in row.metrics.items():
        m = stored["metrics"].get(n)
        if kind == "equal" or m is None or not stats.precise(m) or stats.report_only(n, machine):
            continue
        head = [r[n] for r in head_vals if r.get(n) is not None]
        now = [r[n] for r in base_now if r.get(n) is not None]
        if not head or not now:
            continue
        verdict = stats.verdict_perf(kind, m["median"], head, m["envelope_pct"])[0]
        if verdict in ("REGRESSION", "IMPROVED") and \
                stats.verdict_perf(kind, statistics.median(now), head, m["envelope_pct"])[0] != verdict:
            out.append(n)
    return out


def fresh_summary(row, base_reps, aa_reps, head_vals, stored):
    """Main measured beside the head. Without an A/A run on this machine, the
    noise is at least the base's own range and the head's spread."""
    envelopes = (stored or {}).get("metrics", {})
    base_summary = stats.summarize_row(row.metrics, base_reps, aa_reps)
    head_summary = stats.summarize_row(row.metrics, head_vals, [])
    for n, m in base_summary.items():
        if m["kind"] == "equal":
            continue
        values = m["a"] or m["b"]
        scale = abs(m["median"]) or 1.0
        m["envelope_pct"] = round(max(m["envelope_pct"], (max(values) - min(values)) / scale * 100,
                                      (head_summary.get(n) or {}).get("iqr_pct", 0.0),
                                      envelopes[n]["envelope_pct"] if n in envelopes else 0.0), 2)
    return base_summary


def judge(row, base_summary, head_vals, control_reps, base_runs, expect, machine=""):
    """Verdict lines for one row from measured data. Anything main measured that
    the head did not, or a main that produced nothing, fails the row."""
    lines, failed = [], []
    base_errors = [r["error"] for r in base_runs if r.get("error")]
    if not base_summary or (base_runs and len(base_errors) == len(base_runs)):
        failed.append("base")
        lines.append(("base", "-", "-", "", "INCOMPLETE: main produced no result"))
    for name, kind in row.metrics.items():
        head_values = [r[name] for r in head_vals if r.get(name) is not None]
        base = base_summary.get(name)
        if base is None and not head_values:
            continue
        if base is None:
            lines.append((name, "n/a", fmt(head_values), "", "NEW"))
            continue
        if not head_values:
            failed.append(name)
            lines.append((name, str(base.get("value", base.get("median"))), "-", "", "INCOMPLETE: head did not measure it"))
            continue
        if kind == "equal":
            verdict = stats.verdict_exact(base, head_values)
            if verdict == "CHANGED" and "{}.{}".format(row.id, name) in expect:
                verdict = "CHANGED (expected)"
            if verdict == "CHANGED":
                failed.append(name)
            lines.append((name, str(base.get("value")), fmt(head_values), "exact", verdict))
            continue
        verdict, change = stats.verdict_perf(kind, base["median"], head_values, base["envelope_pct"])
        note = ""
        control = [r[name] for r in control_reps if r.get(name) is not None]
        if stats.report_only(name, machine):
            # Hosted resource use: reported within the measured drift, against
            # stored main and main measured now alike; past it, a regression
            # whatever the noise.
            now_change = None
            if control:
                # The best main rep, so one slow (cold) rep cannot widen the room.
                best = min(control) if kind == "lower" else max(control)
                now_change = stats.verdict_perf(kind, best, head_values, base["envelope_pct"])[1]
                note = "; vs main now {:+.1f}%".format(now_change) if now_change is not None else ""
            # Main measured on this runner now is the truer reference when
            # there is one; stored main otherwise.
            if stats.past_bound(name, kind, [now_change if now_change is not None else change]):
                verdict = "REGRESSION"
                note += "; past the hosted bound of {:.0f}%".format(stats.REPORT_ONLY_HOSTED[name])
            elif verdict in ("REGRESSION", "IMPROVED"):
                verdict = "WATCH"
                note += "; resource use is reported, not gated, on hosted runners"
            if verdict == "REGRESSION":
                failed.append(name)
            lines.append((name, "{:.4g}".format(base["median"]), "{:.4g}".format(statistics.median(head_values)),
                          "{:+.1f}% (env {}%){}".format(change, base["envelope_pct"], note) if change is not None else "",
                          verdict))
            continue
        if verdict in ("REGRESSION", "IMPROVED") and control:
            # The stored main can sit at one edge of this machine's noise today;
            # main measured beside the head must agree before a change is called.
            now_verdict, now_change = stats.verdict_perf(kind, statistics.median(control), head_values,
                                                         base["envelope_pct"])
            note = "; vs main now {:+.1f}%".format(now_change) if now_change is not None else ""
            if now_verdict != verdict:
                verdict = "WATCH"
        if verdict in ("REGRESSION", "IMPROVED") and base["envelope_pct"] > stats.NOISY_PCT:
            verdict = "WATCH"
            note += "; too noisy on this machine to gate"
        if verdict == "REGRESSION":
            failed.append(name)
        lines.append((name, "{:.4g}".format(base["median"]), "{:.4g}".format(statistics.median(head_values)),
                      "{:+.1f}% (env {}%){}".format(change, base["envelope_pct"], note) if change is not None else "",
                      verdict))
    errors = [r["error"] for r in head_vals if r.get("error")] + ["main: " + e for e in base_errors]
    if errors:
        failed.append("error")
    return lines, failed, errors


def compare_row(ctx, row, base_bins, head_bins, stored, reps, control, expect, golden=False):
    if golden and golden_ready(row, stored):
        head = interleave(ctx, row, {"head": head_bins}, 1, "golden-" + row.id)["head"]
        lines, failed, errors = judge_golden(row, stored, head, expect)
        return {"mode": "golden", "failed": failed, "errors": errors, "lines": lines, "head": head}
    seed = "compare-" + row.id
    perf = [n for n, k in row.metrics.items() if k != "equal"]
    base_now, base_reps, aa_reps = [], [], []
    # Export rows keep their files so the head's encoded export can be
    # compared with main's (PSNR), the encoder-dependent secondary check.
    ctx.keep_outputs = row.id.startswith("export.") and bool(ctx.ffmpeg)
    mode = "stored" if stored is not None else "no baseline"
    if stored is not None:
        first = interleave(ctx, row, {"base": base_bins, "head": head_bins}, max(1, control), seed)
        base_now, head_vals = first["base"], first["head"]
        if ctx.sequential:
            rep = 0
            while len(head_vals) < ctx.max_reps:
                decided = True
                for n in perf:
                    if n not in stored["metrics"] or stats.report_only(n, ctx.machine):
                        continue
                    m = stored["metrics"][n]
                    values = [r[n] for r in head_vals if r.get(n) is not None]
                    if stats.sequential_decision(row.metrics[n], m["median"], values, m["envelope_pct"],
                                                 max_reps=ctx.max_reps)[0] is None:
                        decided = False
                if decided and len(head_vals) >= 3:
                    break
                head_vals = head_vals + interleave(ctx, row, {"head": head_bins}, 1, "{}-seq{}".format(seed, rep),
                                                   first=len(head_vals))["head"]
                rep += 1
        else:
            rest = interleave(ctx, row, {"head": head_bins}, max(0, reps - control), seed + "-rest", first=control)["head"]
            head_vals = head_vals + rest
        moved = drift_moved(row, stored, base_now, ctx.machine)
        moved += [n for n in disagree(row, stored, base_now, head_vals, ctx.machine) if n not in moved]
        if moved:
            mode = "drifted ({})".format(", ".join(moved))
    if mode != "stored":
        arms = {"base": base_bins, "head": head_bins}
        if stored is None:
            arms["base-aa"] = str(aa_copy(base_bins, ctx.work / "compare-aa"))
        fresh = interleave(ctx, row, arms, reps, seed + "-full")
        base_reps, head_vals, aa_reps = fresh["base"], fresh["head"], fresh.get("base-aa", [])
        base_summary = fresh_summary(row, base_reps, aa_reps, head_vals, stored)
    else:
        base_summary = stored["metrics"]
    control_reps = base_now if mode == "stored" else []
    lines, failed, errors = judge(row, base_summary, head_vals, control_reps, base_now + base_reps + aa_reps, expect,
                                  ctx.machine)
    if ctx.keep_outputs:
        head_out = next((r["_output"] for r in head_vals if r.get("_output")), None)
        base_out = next((r["_output"] for r in (base_now or base_reps) if r.get("_output")), None)
        if head_out and base_out:
            value = rowlib.psnr_db(ctx.ffmpeg, head_out, base_out)
            verdict = "SAME" if value is not None and value >= rowlib.PSNR_FLOOR_DB else "CHANGED"
            if verdict == "CHANGED" and "{}.psnr_vs_main_db".format(row.id) in expect:
                verdict = "CHANGED (expected)"
            if verdict == "CHANGED":
                failed.append("psnr_vs_main_db")
            lines.append(("psnr_vs_main_db", ">= {:.0f}".format(rowlib.PSNR_FLOOR_DB),
                          "{:.1f}".format(value) if value is not None else "-", "worst frame", verdict))
        if not ctx.keep:
            for r in head_vals + base_now + base_reps:
                if r.get("_output"):
                    shutil.rmtree(Path(r["_output"]).parent, ignore_errors=True)
        ctx.keep_outputs = False
    # After the PSNR line, which can be the row's frame check.
    require_incomplete(row, lines, failed)
    return {"mode": mode, "failed": failed, "errors": errors, "lines": lines, "head": head_vals}


def fmt(values):
    distinct = sorted({str(v) for v in values})
    return distinct[0] if len(distinct) == 1 else "/".join(distinct[:3])


def base_build_key(bins):
    """The inputs key of a fetched build (its manifest), or None."""
    manifest = Path(bins) / "manifest.json"
    if not manifest.is_file():
        return None
    return json.loads(manifest.read_text()).get("key")


def cmd_compare(args):
    ctx, chosen, skipped = prepare(args)
    baseline = json.loads(Path(args.baseline).read_text()) if args.baseline and Path(args.baseline).exists() else None
    usable = baseline is not None and baseline.get("machine") == args.machine and comparable(baseline.get("fingerprint", {}), fingerprint())
    if baseline is not None and not usable:
        log("stored baseline is from another machine ({}); measuring the base beside the head".format(baseline.get("fingerprint")))
    elif usable and baseline.get("definitions") != fixtures.definitions(args.fixtures):
        usable = False
        log("stored baseline measured other rows or fixtures; measuring the base beside the head")
    elif usable and base_build_key(args.base_bins) not in (None, baseline.get("key")):
        usable = False
        log("stored baseline is for inputs {}, not the base build {}; measuring the base beside the head".format(
            baseline.get("key"), base_build_key(args.base_bins)))
    expect = set(e for e in (args.expect_change or "").split(",") if e)
    timing_rows = set(r for r in (args.timing_rows or "").split(",") if r)
    started = time.time()
    report = {"machine": args.machine, "fingerprint": fingerprint(), "baseline": (baseline or {}).get("sha"),
              "rows": {}, "skipped": skipped}
    for row in chosen:
        stored = baseline["rows"].get(row.id) if usable else None
        golden = args.golden and not (row.id in timing_rows)
        report["rows"][row.id] = compare_row(ctx, row, args.base_bins, args.head_bins, stored, args.reps, args.control,
                                             expect, golden=golden)
    report["minutes"] = round((time.time() - started) / 60, 1)
    if any(r["failed"] for r in report["rows"].values()):
        report["verdict"] = "FAIL"
    elif report["skipped"] or not report["rows"]:
        report["verdict"] = "INCOMPLETE"
    else:
        report["verdict"] = "PASS"
    table = compare_table(report)
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)
    (out / "report.json").write_text(json.dumps(report, indent=1, sort_keys=True, default=str) + "\n")
    (out / "report.md").write_text(table + "\n")
    print(table)
    return {"PASS": 0, "FAIL": 1}.get(report["verdict"], 2)


def compare_table(report):
    lines = ["**{}** on {} ({} min)".format(report["verdict"], report["machine"], report["minutes"]), "",
             "| row | base from | metric | base | head | change | verdict |", "|---|---|---|---|---|---|---|"]
    for row_id, row in report["rows"].items():
        for name, base, head, change, verdict in row["lines"]:
            lines.append("| {} | {} | {} | {} | {} | {} | {} |".format(row_id, row["mode"], name, base, head, change, verdict))
        for error in row["errors"]:
            lines.append("| {} | | error | | {} | | FAIL |".format(row_id, error))
    for row_id, why in report["skipped"].items():
        lines.append("| {} | | | | | | NOT RUN: {} |".format(row_id, why))
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("rows")
    for name in ("baseline", "compare"):
        p = sub.add_parser(name)
        p.add_argument("--fixtures", required=True, help="folder holding reference-recording.cap")
        p.add_argument("--machine", required=True, help="machine class, e.g. blacksmith-macos-15 or mini-m4")
        p.add_argument("--rows", default="")
        p.add_argument("--reps", type=int, default=5)
        p.add_argument("--have", default="", help="capabilities: display,screen-capture,audio-device")
        p.add_argument("--work", default=str(Path.home() / "cap-proof" / "work"))
        p.add_argument("--keep", action="store_true", help="keep each rep's media and logs")
        if name == "baseline":
            p.add_argument("--bins", required=True)
            p.add_argument("--out", required=True)
            p.add_argument("--key", default=None)
            p.add_argument("--sha", default=None)
        else:
            p.add_argument("--base-bins", required=True)
            p.add_argument("--head-bins", required=True)
            p.add_argument("--baseline", default=None)
            p.add_argument("--control", type=int, default=2, help="base reps that check the machine against the baseline (at least 1)")
            p.add_argument("--expect-change", default="")
            p.add_argument("--golden", action="store_true",
                           help="rows with deterministic stored outputs: one head rep, exact outputs only")
            p.add_argument("--timing-rows", default="", help="rows that still need timing statistics under --golden")
            p.add_argument("--sequential", action="store_true",
                           help="stop head reps as soon as the evidence is clear (stats.sequential_decision)")
            p.add_argument("--max-reps", type=int, default=8)
            p.add_argument("--out", default=str(Path.home() / "cap-proof" / "report"))
    args = parser.parse_args(argv)
    return {"rows": cmd_rows, "baseline": cmd_baseline, "compare": cmd_compare}[args.command](args)


if __name__ == "__main__":
    sys.exit(main())
