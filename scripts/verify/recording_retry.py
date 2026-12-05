#!/usr/bin/env python3
"""Decides whether a failed real-capture run may re-run its failed jobs once.

Every case that failed must have failed only as `environment`: the oracle
(crates/verify/tests/recording.rs) proved twice, on that VM, that the input
was faulty (the stimulus starved, the machine froze, or the machine's video
encoder stalled for an independent client too). A re-run gets new VMs.

Each failed real-capture job needs both:
- its log: the test binary finished ("test result: FAILED. N passed; 1
  failed"), the one failed test is `real_capture`, and the summary it
  panicked with lists only `environment` cases. A crash, abort or timeout
  never prints that line, so a partial report cannot pass;
- its report: at least one failing case, each failing only as
  `environment` and none after an encoder-probe reclassification (that
  case already had its one automatic retry).

Anything else blocks, including a failed job that is not a real-capture job
or the gate.

Usage: recording_retry.py <failed jobs file> <reports dir> <logs dir>
       recording_retry.py test
The failed jobs file has one "<job id>\t<job name>" line per failed job; the
logs dir holds <job id>.txt for each. Exits 0 when the run may be re-run, 1
when it may not, and prints why.
"""

import glob
import json
import os
import re
import sys
import tempfile

GATE = "Verify recording"
SETTLED = {"pass", "xfail", "unsupported"}
STAMP = re.compile(r"^﻿?\d{4}-\d\d-\d\dT[\d:.]+Z ")
RESULT = re.compile(r"^test result: FAILED\. \d+ passed; 1 failed;")
SUMMARY = re.compile(r"^thread 'real_capture' panicked at crates[/\\]verify[/\\]tests[/\\]recording\.rs:")
CASE = re.compile(r"^case (recording/\S+) failed \(([^)]*)\):$")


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


def log_reasons(job, path):
    """Reasons the job's log does not prove a finished, environment-only run."""
    if not os.path.exists(path):
        return [f"{job}: no log"]
    with open(path, encoding="utf-8", errors="replace") as f:
        lines = [STAMP.sub("", line.rstrip("\r\n")) for line in f]
    reasons = []
    if not any(RESULT.match(line) for line in lines):
        reasons.append(f"{job}: the test did not finish with exactly one failed test")
    if not any(line == "test real_capture ... FAILED" for line in lines):
        reasons.append(f"{job}: the failed test is not real_capture")
    start = next((i for i, line in enumerate(lines) if SUMMARY.match(line)), None)
    if start is None:
        return reasons + [f"{job}: no real-capture failure summary"]
    cases = []
    for line in lines[start + 1:]:
        m = CASE.match(line)
        if m:
            cases.append((m.group(1), m.group(2)))
        elif line.startswith("test real_capture") or RESULT.match(line):
            break
    if not cases:
        reasons.append(f"{job}: the summary lists no failed case")
    for case, classes in cases:
        if classes != "environment":
            reasons.append(f"{job}: {case} failed ({classes})")
    return reasons


def decide(failed_jobs, reports, logs):
    """(retry, reasons) for [(job id, job name)] failed jobs."""
    reasons = []
    capture = [(i, n) for i, n in failed_jobs if n.startswith("real-capture")]
    other = [n for _, n in failed_jobs if not n.startswith("real-capture") and n != GATE]
    if other:
        reasons.append(f"failed jobs that are not real capture: {other}")
    if not capture:
        reasons.append("no real-capture job failed")
    for job_id, job in capture:
        reasons += log_reasons(job, os.path.join(logs, f"{job_id}.txt"))
        rows = records(artifact_dirs(job, reports))
        failing = [r for r in rows if r.get("outcome") not in SETTLED]
        if not failing:
            reasons.append(f"{job}: no failing case in its report")
        for r in failing:
            classes = set((r.get("failures") or {}).keys())
            if r.get("outcome") != "fail" or classes != {"environment"}:
                reasons.append(f"{job}: {r['case']} {r.get('outcome')} {sorted(classes)}")
            elif any(str(n).startswith("reclassified as environment") for n in r.get("notes") or []):
                reasons.append(f"{job}: {r['case']} already had its one automatic retry after an encoder-probe reclassification")
    return not reasons, reasons


def self_test():
    with tempfile.TemporaryDirectory() as d:
        reports = os.path.join(d, "reports")
        logs = os.path.join(d, "logs")
        os.makedirs(logs)

        def report(artifact, rows):
            path = os.path.join(reports, artifact, "verify-report")
            os.makedirs(path, exist_ok=True)
            with open(os.path.join(path, "cap-verify-1.jsonl"), "a", encoding="utf-8") as f:
                for case, outcome, failures, *notes in rows:
                    f.write(json.dumps({"case": case, "outcome": outcome, "failures": failures, "notes": notes}) + "\n")

        def log(job_id, body):
            stamped = "".join(f"2026-12-05T10:00:00.0000000Z {line}\n" for line in body.splitlines())
            with open(os.path.join(logs, f"{job_id}.txt"), "w", encoding="utf-8") as f:
                f.write(stamped)

        finished = """[cap-verify] FAIL recording/studio-screen/gated in 40.1s
thread 'real_capture' panicked at crates/verify/tests/recording.rs:871:5:
case recording/studio-screen/gated failed (environment):
  inconclusive twice: video encoder stalled for every client
test real_capture ... FAILED
test result: FAILED. 17 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 380.1s"""
        env = ("recording/studio-screen/gated", "fail", {"environment": []})
        ok = ("recording/instant/gated", "pass", {})
        report("verify-recording-blacksmith-6vcpu-macos-26", [env, ok])
        mac = ("1", "real-capture (blacksmith-6vcpu-macos-26)")
        gate = ("9", GATE)
        log("1", finished)
        assert decide([mac, gate], reports, logs)[0]
        assert not decide([mac, ("8", "Scope")], reports, logs)[0]
        assert not decide([gate], reports, logs)[0]
        # The process died after an environment case: no summary, no result.
        log("1", "[cap-verify] FAIL recording/studio-screen/gated in 40.1s\nerror: process didn't exit successfully (signal: 6, SIGABRT)")
        assert not decide([mac, gate], reports, logs)[0]
        # A panic elsewhere in the oracle before the summary.
        log("1", "thread 'real_capture' panicked at library/alloc/src/collections/btree/search.rs:121:21:\ntest real_capture ... FAILED\ntest result: FAILED. 17 passed; 1 failed;")
        assert not decide([mac, gate], reports, logs)[0]
        # Another case in the summary failed with a real class.
        log("1", finished.replace(
            "test real_capture ... FAILED",
            "case recording/instant/gated failed (missing):\n  screen: 12 produced frames missing\ntest real_capture ... FAILED",
        ))
        assert not decide([mac, gate], reports, logs)[0]
        # A unit test failed as well.
        log("1", finished.replace("17 passed; 1 failed", "16 passed; 2 failed"))
        assert not decide([mac, gate], reports, logs)[0]
        log("1", finished)
        win = ("2", "real-capture (windows-2022, 2/3)")
        log("2", finished.replace("crates/verify/tests", "crates\\verify\\tests"))
        assert not decide([mac, win, gate], reports, logs)[0], "a failed job needs its own report"
        report("verify-recording-windows-2022-fast-2", [env])
        assert decide([mac, win, gate], reports, logs)[0]
        report("verify-recording-windows-2022-fast-2", [("recording/instant/late-mic", "fail", {"sync-screen-mic": []})])
        assert not decide([mac, win, gate], reports, logs)[0]
        report("verify-recording-macos-15", [(*env, "reclassified as environment: 12 pictures lost in 1 holes")])
        log("4", finished)
        assert not decide([("4", "real-capture (macos-15)"), gate], reports, logs)[0], "one automatic retry per case"
        report("verify-recording-macos-26", [("recording/instant/gated", "xpass", {})])
        log("3", finished)
        assert not decide([("3", "real-capture (macos-26)"), gate], reports, logs)[0]
    print("recording_retry.py self-test ok")


def main():
    if sys.argv[1:] == ["test"]:
        self_test()
        return 0
    with open(sys.argv[1], encoding="utf-8") as f:
        failed = [tuple(line.rstrip("\n").split("\t", 1)) for line in f if "\t" in line]
    retry, reasons = decide(failed, sys.argv[2], sys.argv[3])
    if retry:
        print(f"re-run: every failed case failed as environment ({', '.join(n for _, n in failed)})")
        return 0
    print("no re-run:")
    for reason in reasons:
        print(f"  {reason}")
    return 1


if __name__ == "__main__":
    sys.exit(main())
