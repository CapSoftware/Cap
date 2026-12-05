#!/usr/bin/env python3
"""Report for the encoder-probe A/B run (verify-recording-probe-ab.yml).

Both arms run on one VM, back to back. Each arm directory holds what the
real-capture oracle already writes with CAP_VERIFY_KEEP=1:
- report/*.jsonl: case outcomes;
- dump/<case>-r<N>-screen.csv: the screen pictures in the recording;
- dump/cap-log/<case>-r<N>.log: Cap's own log for the repetition, whose
  `encoder.queue... exceeded ... elapsed_ms=M` lines are Cap's slow encode
  calls (the site prints its first five, then every hundredth);
- dump/sources/<case>-r<N>-a<k>.json: each attempt's recording window;
- scratch/<case>-r<N>/attempt-<k>/stimulus.jsonl: every picture presented;
- dump/encoder-probe.log (probe arm): `slow <submitted> <done>` host ticks.

A hole is a run of HOLE_PICTURES or more presented pictures between the
first and last recorded one that are not in the recording; its length runs
from its first picture to the next recorded one. As in the oracle, a
picture is left out when it stayed on screen for less than one capture
interval plus one refresh: 60 fps capture for the 20 fps stimulus (Studio),
30 fps for the 15 fps one (Instant, Studio with a camera). Such a picture
inside a hole neither counts nor ends it. Losses before the first and after
the last recorded picture are not holes (the oracle reports those as
coverage failures).
Cap's slow calls come from the screen encoder's lines only; the camera
encoder's ("Camera encoder.queue...") have their own counter and are kept
apart. Cap prints the line for its first five slow calls, then every
hundredth, with a floor of 75% of a frame interval, so the logged calls and
those of STALL_SECS or more (the probe's stall floor) are lower bounds; the
end-of-recording "timing summary" line gives the true count (slow_encodes),
reported beside the logged one. Only the fragmented M4S muxer logs these at
the level the oracle keeps, so other paths (an MP4 recording) are not
counted. Probe stalls are encodes over STALL_SECS, merged
when they overlap, counted only when the probe got a hardware encoder: in a
recording window, near one (NEAR_BEFORE_SECS before,
NEAR_AFTER_SECS after: start-up, stop, finalize, export) or idle.

Usage: probe-ab.py --order on,off --exits on=N,off=N --run-id ID
                   --run-number N --runner R --image I --cpu C
                   --jsonl OUT <on dir> <off dir>
Writes one JSON line per case and arm plus one per arm to OUT and prints
the summary (at most ten lines) for the job summary.
"""

import argparse
import glob
import json
import os
import re
import sys

STALL_SECS = 0.2
REFRESH_SECS = 1 / 60
HOLE_PICTURES = 3
NEAR_BEFORE_SECS = 1.0
NEAR_AFTER_SECS = 3.0
SLOW_CALL = re.compile(r"(?P<camera>Camera )?encoder\.queue\S* exceeded \S+ threshold elapsed_ms=(?P<ms>\d+)")
TIMING_SUMMARY = re.compile(r"(?P<label>M4S camera encoder|M4S encoder) timing summary.*?slow_encodes=(?P<n>\d+)")


def json_lines(path):
    out = []
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            for line in f:
                try:
                    out.append(json.loads(line))
                except json.JSONDecodeError:
                    continue
    except OSError:
        pass
    return out


def stimulus_of(scratch, stem):
    paths = glob.glob(os.path.join(scratch, stem, "attempt-*", "stimulus.jsonl"))
    if not paths:
        return None
    return max(paths, key=lambda p: int(re.search(r"attempt-(\d+)", p).group(1)))


def holes_of(csv_path, stimulus_path, ns_per_tick):
    recorded = set()
    with open(csv_path, encoding="utf-8") as f:
        next(f, None)
        for row in f:
            parts = row.strip().split(",")
            if len(parts) >= 2 and parts[1].isdigit():
                recorded.add(int(parts[1]))
    shown = {}
    for event in json_lines(stimulus_path):
        if event.get("event") == "frame" and event.get("index", 0) > 0:
            shown.setdefault(event["index"], event["host"])
    if not recorded or not shown:
        return None
    lo, hi = min(recorded), max(recorded)
    order = sorted(shown)
    on_screen = {a: (shown[b] - shown[a]) * ns_per_tick / 1e9 for a, b in zip(order, order[1:])}
    periods = sorted(on_screen.values())
    capture_fps = 60 if periods and periods[len(periods) // 2] < 0.06 else 30
    guaranteed = 1 / capture_fps + REFRESH_SECS
    holes, run, first = [], 0, None
    for index in order:
        if index <= lo or index > hi:
            continue
        if index in recorded:
            if run >= HOLE_PICTURES:
                holes.append((run, (shown[index] - shown[first]) * ns_per_tick / 1e6))
            run, first = 0, None
        elif on_screen.get(index, 1.0) >= guaranteed:
            run += 1
            first = first if first is not None else index
    return holes


def slow_calls(log_path):
    """Per encoder ("screen", "camera"): the logged slow calls' ms and the
    true count from the end-of-recording timing summaries (None when no
    summary was logged), or None without a log."""
    calls = {"screen": [], "camera": []}
    totals = {"screen": None, "camera": None}
    try:
        with open(log_path, encoding="utf-8", errors="replace") as f:
            for line in f:
                m = SLOW_CALL.search(line)
                if m:
                    calls["camera" if m.group("camera") else "screen"].append(int(m.group("ms")))
                    continue
                m = TIMING_SUMMARY.search(line)
                if m:
                    encoder = "camera" if "camera" in m.group("label") else "screen"
                    totals[encoder] = (totals[encoder] or 0) + int(m.group("n"))
    except OSError:
        return None
    return {encoder: (calls[encoder], totals[encoder]) for encoder in calls}


def windows_of(sources, stem="*"):
    out, ns_per_tick = [], 125 / 3
    for path in glob.glob(os.path.join(sources, f"{stem}-a[0-9]*.json")):
        if not re.search(r"-a\d+\.json$", path):
            continue
        try:
            with open(path, encoding="utf-8") as f:
                meta = json.load(f)
            numer, denom = meta["timebase"]
            ns_per_tick = numer / denom
            a, b = meta["window_secs"]
            out.append((meta["reference"] + a * 1e9 / ns_per_tick, meta["reference"] + b * 1e9 / ns_per_tick))
        except (OSError, ValueError, KeyError, TypeError):
            continue
    return out, ns_per_tick


def probe_stalls(log_path, ns_per_tick):
    """None unless the probe got a hardware encoder ("ready")."""
    try:
        with open(log_path, encoding="utf-8", errors="replace") as f:
            lines = [line.split() for line in f]
    except OSError:
        return None
    if ["ready"] not in lines:
        return None
    floor = STALL_SECS * 1e9 / ns_per_tick
    spans = sorted(
        (int(parts[1]), int(parts[2]))
        for parts in lines
        if len(parts) == 3 and parts[0] == "slow" and int(parts[2]) - int(parts[1]) > floor
    )
    merged = []
    for start, end in spans:
        if merged and start <= merged[-1][1]:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    return merged


def probe_state(log_path):
    try:
        with open(log_path, encoding="utf-8", errors="replace") as f:
            return "ready" if any(line.strip() == "ready" for line in f) else "unavailable"
    except OSError:
        return "unavailable"


def tally(values):
    return {"n": len(values), "longest_ms": round(max(values)) if values else 0}


def case_records(report_dir):
    """Outcome per (case, repetition)."""
    out = {}
    for path in glob.glob(os.path.join(report_dir, "*.jsonl")):
        for r in json_lines(path):
            case = str(r.get("case", ""))
            if not case.startswith("recording/"):
                continue
            repetition = 1
            for note in r.get("notes") or []:
                m = re.match(r"repeat (\d+)/\d+", str(note))
                if m:
                    repetition = int(m.group(1))
            out[(case, repetition)] = r.get("outcome")
    return out


def arm_report(arm, directory, meta):
    dump = os.path.join(directory, "dump")
    sources = os.path.join(dump, "sources")
    outcomes = case_records(os.path.join(directory, "report"))
    names = {case.replace("/", "-"): case for case, _ in outcomes}
    stems = sorted(os.path.basename(p)[: -len("-screen.csv")] for p in glob.glob(os.path.join(dump, "*-screen.csv")))
    # Every attempt's window, also of cases that ended before writing a
    # screen CSV (an inconclusive or harness failure).
    all_windows, ns_per_tick = windows_of(sources)
    cases = []
    for stem in stems:
        wins, _ = windows_of(sources, stem)
        stimulus = stimulus_of(os.path.join(directory, "scratch"), stem)
        holes = holes_of(os.path.join(dump, f"{stem}-screen.csv"), stimulus, ns_per_tick) if stimulus else None
        calls = slow_calls(os.path.join(dump, "cap-log", f"{stem}.log"))
        screen = calls["screen"][0] if calls is not None else []
        m = re.match(r"(.*)-r(\d+)$", stem)
        case_id, repetition = (m.group(1), int(m.group(2))) if m else (stem, 1)
        case = names.get(case_id, case_id)
        cases.append(
            {
                "type": "case",
                **meta,
                "arm": arm,
                "case": case,
                "repetition": repetition,
                "outcome": outcomes.get((case, repetition)),
                "holes": len(holes) if holes is not None else None,
                "longest_hole_ms": round(max((h[1] for h in holes), default=0)) if holes is not None else None,
                "pictures_lost": sum(h[0] for h in holes) if holes is not None else None,
                "cap_slow_calls": len(screen) if calls is not None else None,
                "cap_longest_call_ms": max(screen, default=0) if calls is not None else None,
                "cap_stall_calls": sum(1 for c in screen if c >= STALL_SECS * 1000) if calls is not None else None,
                "cap_slow_logged": len(screen) if calls is not None else None,
                "cap_slow_total": calls["screen"][1] if calls is not None else None,
                "cap_camera_slow_logged": len(calls["camera"][0]) if calls is not None else None,
                "cap_camera_slow_total": calls["camera"][1] if calls is not None else None,
                "windows": wins,
            }
        )
    stalls = probe_stalls(os.path.join(dump, "encoder-probe.log"), ns_per_tick) if arm == "on" else None
    groups = None
    if stalls is not None:
        near_before = NEAR_BEFORE_SECS * 1e9 / ns_per_tick
        near_after = NEAR_AFTER_SECS * 1e9 / ns_per_tick
        groups = {"recording": [], "near": [], "idle": []}
        for s, e in stalls:
            ms = (e - s) * ns_per_tick / 1e6
            if any(s <= b and e >= a for a, b in all_windows):
                groups["recording"].append(ms)
            elif any(s <= b + near_after and e >= a - near_before for a, b in all_windows):
                groups["near"].append(ms)
            else:
                groups["idle"].append(ms)
        for case in cases:
            case["probe_in_recording"] = tally(
                [(e - s) * ns_per_tick / 1e6 for s, e in stalls if any(s <= b and e >= a for a, b in case["windows"])]
            )
    for case in cases:
        del case["windows"]
    arm_line = {
        "type": "arm",
        **meta,
        "arm": arm,
        "case_runs": len(outcomes),
        "failed": sum(1 for o in outcomes.values() if o == "fail"),
        "probe": {k: tally(v) for k, v in groups.items()} if groups is not None else None,
    }
    return arm_line, cases


def row(arm_line, cases):
    known = [c for c in cases if c["holes"] is not None]
    holes = sum(c["holes"] for c in known)
    longest = max((c["longest_hole_ms"] for c in known), default=0)
    lost = sum(c["pictures_lost"] for c in known)
    with_hole = sum(1 for c in known if c["holes"])
    calls = [c for c in cases if c["cap_slow_calls"] is not None]
    slow = sum(c["cap_slow_calls"] for c in calls)
    slow_ms = max((c["cap_longest_call_ms"] for c in calls), default=0)
    stall_calls = sum(c["cap_stall_calls"] for c in calls)
    counted = [c for c in calls if c["cap_slow_total"] is not None]
    logged = f"{sum(c['cap_slow_logged'] for c in counted)} of {sum(c['cap_slow_total'] for c in counted)}"
    if len(counted) < len(cases):
        logged += f" ({len(cases) - len(counted)} cases not counted)"
    probe = arm_line["probe"]
    stalls = (
        " | ".join(f"{probe[k]['n']}, {probe[k]['longest_ms']}" for k in ("recording", "near", "idle"))
        if probe
        else " | ".join(["off" if arm_line["arm"] == "off" else "probe unavailable"] * 3)
    )
    unread = len(cases) - len(known)
    return (
        f"| {arm_line['arm']} | {arm_line['oracle_exit']} | {arm_line['case_runs']} | {arm_line['failed']} | "
        f"{with_hole}{f' ({unread} unread)' if unread else ''} | {holes} | {longest} | {lost} | {slow}, {slow_ms} | {logged} | {stall_calls} | {stalls} |"
    )


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--order", required=True)
    parser.add_argument("--exits", required=True, help="on=N,off=N")
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--run-number", required=True, type=int)
    parser.add_argument("--runner", required=True)
    parser.add_argument("--image", required=True)
    parser.add_argument("--cpu", required=True, help="processor, cores, model")
    parser.add_argument("--jsonl", required=True)
    parser.add_argument("on_dir")
    parser.add_argument("off_dir")
    args = parser.parse_args()
    order = args.order.split(",")
    exits = dict(item.split("=") for item in args.exits.split(","))
    base = {
        "run_id": args.run_id,
        "run_number": args.run_number,
        "runner": args.runner,
        "image": args.image,
        "cpu": args.cpu,
        "order": args.order,
        "probe_state": probe_state(os.path.join(args.on_dir, "dump", "encoder-probe.log")),
    }
    lines, rows = [], {}
    for arm, directory in (("on", args.on_dir), ("off", args.off_dir)):
        meta = dict(base, position=order.index(arm) + 1)
        arm_line, cases = arm_report(arm, directory, meta)
        arm_line["oracle_exit"] = int(exits.get(arm, -1))
        lines += [arm_line] + cases
        rows[arm] = row(arm_line, cases)
    with open(args.jsonl, "w", encoding="utf-8") as f:
        for line in lines:
            f.write(json.dumps(line) + "\n")
    first = "probe first" if order[0] == "on" else "probe off first"
    print(
        "About 21 paired runs a week on macOS 26 VMs; most VMs never stall, so few runs are informative; "
        "'no effect shown at this sample' is a valid result."
    )
    print("")
    print(
        f"Run {args.run_number} on {args.runner}, {args.image}, {args.cpu}: {first}, both arms on this VM; "
        f"probe {base['probe_state']}. Cap logs its first five slow encode calls, then every hundredth; 'logged L of N' sets the lines it printed against the calls it counted, so the 200 ms column is a lower bound."
    )
    print("")
    print("| arm | oracle exit | case runs | failed | runs with a hole | holes | longest hole ms | pictures lost | Cap slow calls (n, longest ms) | logged L of N | Cap calls of 200 ms or more | probe stalls in recording (n, longest ms) | near a recording | idle |")
    print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
    for arm in order:
        print(rows[arm])
    return 0


if __name__ == "__main__":
    sys.exit(main())
