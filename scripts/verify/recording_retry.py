#!/usr/bin/env python3
"""Decides whether a failed real-capture run may re-run its failed jobs once.

Every case that failed must have failed only as `environment`: the oracle
(crates/verify/tests/recording.rs) proved twice, on that VM, that the input
was faulty (the stimulus starved, the machine froze, or the machine's video
encoder stalled for an independent client too). A re-run gets new VMs.

Anything else blocks: a failed job that is not a real-capture job or the
gate, a real-capture job without a report or without a failing case (a
build error, crash or timeout), or any case that failed with another class.

Usage: recording_retry.py <failed job names file> <reports dir>
       recording_retry.py test
Exits 0 when the run may be re-run, 1 when it may not, and prints why.
"""

import glob
import json
import os
import re
import sys
import tempfile

GATE = "Verify recording"
SETTLED = {"pass", "xfail", "unsupported"}


def artifact_dirs(job, reports):
    m = re.fullmatch(r"real-capture \(windows-2022, (\d+)/\d+\)", job)
    if m:
        return glob.glob(os.path.join(reports, f"verify-recording-windows-2022-*-{m.group(1)}"))
    m = re.fullmatch(r"real-capture \(([^,()]+)\)", job)
    if m:
        return glob.glob(os.path.join(reports, f"verify-recording-{m.group(1)}"))
    return []


def records(dirs):
    out = []
    for d in dirs:
        for path in glob.glob(os.path.join(d, "**", "*.jsonl"), recursive=True):
            with open(path, encoding="utf-8") as f:
                for line in f:
                    try:
                        record = json.loads(line)
                    except json.JSONDecodeError:
                        continue
                    if record.get("case"):
                        out.append(record)
    return out


def decide(failed_jobs, reports):
    """(retry, reasons)"""
    reasons = []
    capture = [j for j in failed_jobs if j.startswith("real-capture")]
    other = [j for j in failed_jobs if j not in capture and j != GATE]
    if other:
        reasons.append(f"failed jobs that are not real capture: {other}")
    if not capture:
        reasons.append("no real-capture job failed")
    for job in capture:
        rows = records(artifact_dirs(job, reports))
        failing = [r for r in rows if r.get("outcome") not in SETTLED]
        if not failing:
            reasons.append(f"{job}: failed without a failing case in its report")
        for r in failing:
            classes = set((r.get("failures") or {}).keys())
            if r.get("outcome") != "fail" or classes != {"environment"}:
                reasons.append(f"{job}: {r['case']} {r.get('outcome')} {sorted(classes)}")
    return not reasons, reasons


def self_test():
    with tempfile.TemporaryDirectory() as d:
        def write(artifact, rows):
            path = os.path.join(d, artifact, "verify-report")
            os.makedirs(path, exist_ok=True)
            with open(os.path.join(path, "cap-verify-1.jsonl"), "a", encoding="utf-8") as f:
                for case, outcome, failures in rows:
                    f.write(json.dumps({"case": case, "outcome": outcome, "failures": failures}) + "\n")

        env = ("recording/studio-screen/gated", "fail", {"environment": []})
        ok = ("recording/instant/gated", "pass", {})
        write("verify-recording-blacksmith-6vcpu-macos-26", [env, ok])
        mac = "real-capture (blacksmith-6vcpu-macos-26)"
        assert decide([mac, GATE], d)[0]
        assert not decide([mac, "Scope"], d)[0]
        assert not decide([GATE], d)[0]
        win = "real-capture (windows-2022, 2/3)"
        assert not decide([mac, win, GATE], d)[0], "a failed job needs its own report"
        write("verify-recording-windows-2022-fast-2", [("recording/instant/late-mic", "fail", {"sync-screen-mic": []})])
        assert not decide([mac, win, GATE], d)[0]
        write("verify-recording-blacksmith-6vcpu-macos-15", [("recording/studio-screen/fragmented", "fail", {"environment": [], "missing": []})])
        assert not decide(["real-capture (blacksmith-6vcpu-macos-15)", GATE], d)[0]
        write("verify-recording-macos-26", [("recording/instant/gated", "xpass", {})])
        assert not decide(["real-capture (macos-26)", GATE], d)[0]
    print("recording_retry.py self-test ok")


def main():
    if sys.argv[1:] == ["test"]:
        self_test()
        return 0
    with open(sys.argv[1], encoding="utf-8") as f:
        failed = [line.strip() for line in f if line.strip()]
    retry, reasons = decide(failed, sys.argv[2])
    if retry:
        print(f"re-run: every failed case failed as environment ({', '.join(failed)})")
        return 0
    print("no re-run:")
    for reason in reasons:
        print(f"  {reason}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
