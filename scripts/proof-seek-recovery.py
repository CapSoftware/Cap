import hashlib
import json
import os
import runpy
import socket
import statistics
import subprocess
import sys
import time
from pathlib import Path

root = Path(os.environ["RUNNER_TEMP"]) / "perf"
benchmark = runpy.run_path("scripts/verify/perf-ab.py")
_, target, case, tier, _ = next(w for w in benchmark["WORKLOADS"] if w[0] == "seek-storm")
commits = {"base": "54e7511f57dc3e858607556cf7299006403c737c", "head": "d53b4b37b10d58c0014479945267c8f0204c5dd3"}
sides = {label: json.loads((root / label / "binaries.json").read_text()) for label in commits}
host = socket.gethostname()
box = os.environ["RUNNER_NAME"] + "-" + os.environ["GITHUB_RUN_ID"]
digests = {}
results = []
outcomes = None


def measure(label, pair):
    global outcomes
    side = sides[label]
    work = Path(side["worktree"])
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=work, text=True).strip()
    status = subprocess.check_output(["git", "status", "--porcelain"], cwd=work, text=True).strip()
    assert not status and sha == commits[label] and socket.gethostname() == host, (sha, status)
    with open(side["binaries"][target], "rb") as f:
        digest = hashlib.sha256(f.read()).hexdigest()
    assert digest == digests.setdefault(label, digest)
    print(f"ROW host={host} box={box} HEAD={sha} status=clean binary_sha256={digest} arm={label} pair={pair}")
    log = root / "runs" / f"{pair}-{label}"
    start = time.monotonic()
    row = benchmark["run_once"](side, target, case, tier, root / "fixtures", log)
    row.update(arm=label, pair=pair, midpoint=start + row["wall"] / 2, binary=digest, commit=sha, host=host, box=box)
    print(json.dumps(row, sort_keys=True))
    with (root / "measurements.jsonl").open("a") as f:
        f.write(json.dumps(row) + "\n")
    if outcomes is None:
        outcomes = row["outcomes"]
    assert row["exit"] == 0 and outcomes and row["outcomes"] == outcomes
    if pair != "warm":
        results.append(row)


order = [sys.argv[1], "head" if sys.argv[1] == "base" else "base"]
for arm in order:
    measure(arm, "warm")
measure("base", "before")
for pair in range(8):
    for arm in (order if pair % 2 == 0 else reversed(order)):
        measure(arm, pair)
measure("base", "after")
controls = [r for r in results if r["arm"] == "base"]
heads = [r for r in results if r["arm"] == "head"]
for key in ("cpu", "wall"):
    paired = []
    adjusted = []
    for h in heads:
        before = max((r for r in controls if r["midpoint"] < h["midpoint"]), key=lambda r: r["midpoint"])
        after = min((r for r in controls if r["midpoint"] > h["midpoint"]), key=lambda r: r["midpoint"])
        fraction = (h["midpoint"] - before["midpoint"]) / (after["midpoint"] - before["midpoint"])
        estimate = before[key] + (after[key] - before[key]) * fraction
        adjusted.append(h[key] / estimate - 1)
        paired.append(h[key] / next(r[key] for r in controls if r["pair"] == h["pair"]) - 1)
    base = [r[key] for r in controls]
    head = [r[key] for r in heads]
    print(f"{key} base={base} head={head}")
    print(f"{key} median base={statistics.median(base):.3f} head={statistics.median(head):.3f} paired={statistics.median(paired):+.2%} drift_adjusted={statistics.median(adjusted):+.2%} within_range={sum(min(base) <= x <= max(base) for x in head)}/8")
