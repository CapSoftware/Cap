#!/usr/bin/env python3
"""Notes rows from the scripted-meeting runs (meetings-reliability.yml).

The Notes harness already runs a scripted two minute meeting through the
real app on Linux and Windows, nightly on main and on every pull request that
touches the meeting code. This reads those runs as proof rows instead of
running the meeting again:

    notes_rows.py read RUN_DIR PLATFORM        print one run's rows as JSON
    notes_rows.py baseline --runs DIR --out FILE [--key K --sha S]
        DIR/<run id>/<platform>/ holds downloaded artifacts of recent main
        runs (meetings-reliability-linux / -windows); the envelope of each
        metric is its spread across those runs
    notes_rows.py compare --baseline FILE --run DIR --platform P
        a pull request's run against that baseline, as a PASS/FAIL table

Rows are notes.<platform>.<case> (case = a folder with check.txt).
"""

import argparse
import json
import re
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import stats  # noqa: E402

METRICS = {
    "checks_failed": "equal",
    "lost_pct": "lower",
    "speaker_acc": "higher",
    "peak_rss_mb": "lower",
    "cpu_s": "lower",
    "drain_ms": "lower",
}
FACTS_RE = re.compile(r"^facts (\{.*\})$", re.M)


def read_case(case_dir):
    text = (case_dir / "check.txt").read_text(errors="replace")
    failed = sum(1 for line in text.splitlines() if line.startswith("FAIL "))
    # The checkers end with ALL_PASS or SOME_FAILED (a case with too few
    # observations fails with no FAIL line); anything but ALL_PASS failed.
    if "ALL_PASS" not in text.split():
        failed = max(failed, 1)
    result = {"checks_failed": failed}
    facts = FACTS_RE.search(text)
    if facts:
        try:
            data = json.loads(facts.group(1))
        except ValueError:
            data = {}
        result["peak_rss_mb"] = data.get("peakRssMB")
        result["cpu_s"] = data.get("cpuSeconds")
        result["drain_ms"] = data.get("drainMs")
        score = data.get("score") or {}
    else:
        score = {}
    score_file = case_dir / "score.json"
    if not score and score_file.exists():
        try:
            score = json.loads(score_file.read_text() or "{}")
        except ValueError:
            score = {}
    for key in ("lost_pct", "speaker_acc"):
        if score.get(key) is not None:
            result[key] = score[key]
    return {k: v for k, v in result.items() if v is not None}


def read_run(run_dir, platform):
    rows = {}
    for check in sorted(Path(run_dir).rglob("check.txt")):
        rows["notes.{}.{}".format(platform, check.parent.name)] = read_case(check.parent)
    return rows


def read_sources(path):
    """The main runs a baseline pools: [{run, sha, created}], oldest first."""
    if not path or not Path(path).is_file():
        return []
    sources = []
    for line in Path(path).read_text().splitlines():
        parts = line.split("\t")
        if len(parts) == 3:
            sources.append({"run": parts[0], "sha": parts[1], "created": parts[2]})
    return sorted(sources, key=lambda s: s["created"])


def cmd_baseline(args):
    collected = {}
    runs = sorted(p for p in Path(args.runs).iterdir() if p.is_dir())
    for run in runs:
        for platform_dir in sorted(p for p in run.iterdir() if p.is_dir()):
            for row_id, values in read_run(platform_dir, platform_dir.name).items():
                # A case that failed its checks (often an app that never wrote
                # its summary, so zeros) is not a sample of main working.
                if values.get("checks_failed", 0) == 0:
                    collected.setdefault(row_id, []).append(values)
    out = {"schema": 1, "key": args.key, "sha": args.sha, "machine": "meetings-reliability",
           "runs": [r.name for r in runs], "rows": {}, "sources": read_sources(args.sources)}
    if not collected:
        print("no Notes cases found under {}".format(args.runs), file=sys.stderr)
        return 1
    for row_id, reps in collected.items():
        out["rows"][row_id] = {"metrics": stats.summarize_row(METRICS, reps, []), "n": len(reps)}
    Path(args.out).write_text(json.dumps(out, indent=1, sort_keys=True) + "\n")
    print(json.dumps({k: v["n"] for k, v in out["rows"].items()}))
    return 0


def cmd_compare(args):
    baseline = json.loads(Path(args.baseline).read_text())
    head = read_run(args.run, args.platform)
    prefix = "notes.{}.".format(args.platform)
    expected = sorted(r for r in baseline["rows"] if r.startswith(prefix))
    lines = ["| row | metric | base | head | change | verdict |", "|---|---|---|---|---|---|"]
    failed = False
    if not expected:
        failed = True
        lines.append("| notes.{} | | | | | INCOMPLETE: the baseline has no main runs for this platform |".format(args.platform))
    for row_id in expected:
        if row_id not in head:
            failed = True
            lines.append("| {} | | | | | INCOMPLETE: case missing from this run |".format(row_id))
    if not head:
        failed = True
        lines.append("| notes.{} | | | | | INCOMPLETE: the run has no cases |".format(args.platform))
    for row_id, values in sorted(head.items()):
        stored = (baseline["rows"].get(row_id) or {}).get("metrics", {})
        for name, kind in METRICS.items():
            if name not in values:
                if name in stored:
                    failed = True
                    lines.append("| {} | {} | | - | | INCOMPLETE: not measured |".format(row_id, name))
                continue
            base = stored.get(name)
            if kind == "equal":
                verdict = "SAME" if values[name] == 0 else "FAIL ({} checks)".format(values[name])
                failed |= values[name] != 0
                lines.append("| {} | {} | 0 | {} | | {} |".format(row_id, name, values[name], verdict))
            elif base is None:
                lines.append("| {} | {} | n/a | {} | | NEW |".format(row_id, name, values[name]))
            else:
                verdict, change = stats.verdict_perf(kind, base["median"], [values[name]], base["envelope_pct"])
                if stats.report_only(name, "meetings-reliability"):
                    if stats.past_bound(name, kind, [change]):
                        verdict = "REGRESSION"
                    elif verdict in ("REGRESSION", "IMPROVED"):
                        verdict = "WATCH (reported, not gated, on hosted runners)"
                failed |= verdict == "REGRESSION"
                lines.append("| {} | {} | {:.4g} | {:.4g} | {:+.1f}% (env {}%) | {} |".format(
                    row_id, name, base["median"], values[name], change, base["envelope_pct"], verdict))
    verdict = "FAIL" if failed else "PASS"
    sources = baseline.get("sources") or []
    span = " ({} to {}, {} revisions)".format(sources[0]["created"][:10], sources[-1]["created"][:10],
                                             len({s["sha"] for s in sources})) if sources else ""
    print("**{}** Notes {} against {} main runs{}\n".format(verdict, args.platform, len(baseline.get("runs", [])), span))
    print("\n".join(lines))
    return 1 if failed else 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)
    read = sub.add_parser("read")
    read.add_argument("run")
    read.add_argument("platform")
    base = sub.add_parser("baseline")
    base.add_argument("--runs", required=True)
    base.add_argument("--out", required=True)
    base.add_argument("--key")
    base.add_argument("--sha")
    base.add_argument("--sources", help="run id, head sha and time per main run (tsv), kept as provenance")
    comp = sub.add_parser("compare")
    comp.add_argument("--baseline", required=True)
    comp.add_argument("--run", required=True)
    comp.add_argument("--platform", required=True)
    args = parser.parse_args(argv)
    if args.command == "read":
        print(json.dumps(read_run(args.run, args.platform), indent=1, sort_keys=True))
        return 0
    return cmd_baseline(args) if args.command == "baseline" else cmd_compare(args)


if __name__ == "__main__":
    sys.exit(main())
