#!/usr/bin/env python3
"""Summarises one arm of the encoder-probe A/B run (verify-recording-probe-ab.yml).

Reads the arm's directory: report/*.jsonl (case outcomes), dump/*-screen.csv
(recorded screen pictures), scratch/<case>-r<N>/attempt-<k>/stimulus.jsonl
(every picture the stimulus presented), dump/sources/*-a<k>.json (recording
windows) and, for the probe arm, dump/encoder-probe.log (`slow <submitted>
<done>` in host ticks).

A hole is a run of 3 or more presented pictures, between the first and last
recorded one, that are not in the recording; pictures on screen for less
than SHORT_SECS are left out, as the oracle leaves out pictures the capture
rate cannot guarantee. Probe stalls are encodes over STALL_SECS, merged when
they overlap, and split into those overlapping a recording window, those
within NEAR_BEFORE_SECS / NEAR_AFTER_SECS of one (start-up, stop, finalize,
export), and the rest (idle).

Usage: probe_ab.py --lane L --arm on|off --order N --status S <arm dir>
Prints one markdown table row; writes <arm dir>/summary.json with the
per-case rows. probe_ab.py --header prints the table header.
"""

import argparse
import glob
import json
import os
import re
import sys

STALL_SECS = 0.2
SHORT_SECS = 0.05
HOLE_PICTURES = 3
NEAR_BEFORE_SECS = 1.0
NEAR_AFTER_SECS = 3.0
HEADER = (
    "| lane | arm | order | oracle exit | case runs | failed | runs with a hole | holes | longest hole (pictures) | pictures lost in holes | probe stalls in recording (n, longest ms) | near a recording | idle |\n"
    "|---|---|---|---|---|---|---|---|---|---|---|---|---|"
)


def read_json_lines(path):
    out = []
    with open(path, encoding="utf-8", errors="replace") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return out


def last_attempt(scratch, stem):
    attempts = glob.glob(os.path.join(scratch, stem, "attempt-*", "stimulus.jsonl"))
    if not attempts:
        return None
    return max(attempts, key=lambda p: int(re.search(r"attempt-(\d+)", p).group(1)))


def case_holes(csv_path, stimulus_path, timebase):
    recorded = set()
    with open(csv_path, encoding="utf-8") as f:
        next(f, None)
        for row in f:
            parts = row.strip().split(",")
            if len(parts) >= 2 and parts[1].isdigit():
                recorded.add(int(parts[1]))
    shown = {}
    for event in read_json_lines(stimulus_path):
        if event.get("event") == "frame" and event.get("index", 0) > 0:
            shown.setdefault(event["index"], event["host"])
    if not recorded or not shown:
        return None
    lo, hi = min(recorded), max(recorded)
    order = sorted(shown)
    on_screen = {}
    for a, b in zip(order, order[1:]):
        on_screen[a] = (shown[b] - shown[a]) * timebase / 1e9
    holes, run = [], 0
    for index in order:
        if index <= lo or index >= hi:
            continue
        if index in recorded:
            if run >= HOLE_PICTURES:
                holes.append(run)
            run = 0
        elif on_screen.get(index, 1.0) >= SHORT_SECS:
            run += 1
    if run >= HOLE_PICTURES:
        holes.append(run)
    return holes


def merged_stalls(log_path):
    if not log_path or not os.path.exists(log_path):
        return None
    spans = []
    with open(log_path, encoding="utf-8", errors="replace") as f:
        for line in f:
            parts = line.split()
            if len(parts) == 3 and parts[0] == "slow":
                spans.append((int(parts[1]), int(parts[2])))
    spans.sort()
    merged = []
    for start, end in spans:
        if merged and start <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    return merged


def windows(sources):
    out, timebase = [], 125 / 3
    for path in glob.glob(os.path.join(sources, "*-a[0-9]*.json")):
        try:
            meta = json.load(open(path, encoding="utf-8"))
            numer, denom = meta["timebase"]
            timebase = numer / denom
            a, b = meta["window_secs"]
        except (OSError, ValueError, KeyError, TypeError):
            continue
        out.append((meta["reference"] + a * 1e9 / timebase, meta["reference"] + b * 1e9 / timebase))
    return out, timebase


def classify(stalls, wins, timebase):
    ticks = 1e9 / timebase
    groups = {"recording": [], "near": [], "idle": []}
    for start, end in stalls:
        ms = (end - start) / ticks * 1000
        if ms <= STALL_SECS * 1000:
            continue
        if any(start <= b and end >= a for a, b in wins):
            groups["recording"].append(ms)
        elif any(start <= b + NEAR_AFTER_SECS * ticks and end >= a - NEAR_BEFORE_SECS * ticks for a, b in wins):
            groups["near"].append(ms)
        else:
            groups["idle"].append(ms)
    return groups


def fmt(values):
    return f"{len(values)}, {max(values):.0f}" if values else "0, -"


def main():
    if sys.argv[1:] == ["--header"]:
        print(HEADER)
        return 0
    parser = argparse.ArgumentParser()
    parser.add_argument("--lane", required=True)
    parser.add_argument("--arm", required=True)
    parser.add_argument("--order", required=True)
    parser.add_argument("--status", required=True)
    parser.add_argument("dir")
    args = parser.parse_args()
    report = os.path.join(args.dir, "report")
    dump = os.path.join(args.dir, "dump")
    scratch = os.path.join(args.dir, "scratch")

    records = []
    for path in glob.glob(os.path.join(report, "*.jsonl")):
        records += [r for r in read_json_lines(path) if str(r.get("case", "")).startswith("recording/")]
    failed = sum(1 for r in records if r.get("outcome") == "fail")

    wins, timebase = windows(os.path.join(dump, "sources"))
    cases = []
    for csv_path in sorted(glob.glob(os.path.join(dump, "*-screen.csv"))):
        stem = os.path.basename(csv_path)[: -len("-screen.csv")]
        stimulus = last_attempt(scratch, stem)
        holes = case_holes(csv_path, stimulus, timebase) if stimulus else None
        cases.append({"case": stem, "holes": holes})
    known = [c for c in cases if c["holes"] is not None]
    holes = [h for c in known for h in c["holes"]]

    stalls = merged_stalls(os.path.join(dump, "encoder-probe.log")) if args.arm == "on" else None
    groups = classify(stalls, wins, timebase) if stalls is not None else None

    with open(os.path.join(args.dir, "summary.json"), "w", encoding="utf-8") as f:
        json.dump(
            {
                "lane": args.lane,
                "arm": args.arm,
                "order": int(args.order),
                "oracle_exit": int(args.status),
                "case_runs": len(records),
                "failed": failed,
                "cases": cases,
                "probe_stalls_ms": groups,
            },
            f,
            indent=1,
        )
    probe = (
        (fmt(groups["recording"]), fmt(groups["near"]), fmt(groups["idle"]))
        if groups is not None
        else ("probe off" if args.arm == "off" else "no probe log",) * 3
    )
    unread = len(cases) - len(known)
    runs = f"{sum(1 for c in known if c['holes'])}" + (f" ({unread} unread)" if unread else "")
    print(
        f"| {args.lane} | {args.arm} | {args.order} | {args.status} | {len(records)} | {failed} | {runs} | "
        f"{len(holes)} | {max(holes) if holes else 0} | {sum(holes)} | {probe[0]} | {probe[1]} | {probe[2]} |"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
