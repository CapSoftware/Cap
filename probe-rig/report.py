#!/usr/bin/env python3
"""report.py <out dir> <label>: one seam run's rows.

- stats: the stitcher's own line (frames, lost, stitch_ms p50/p95).
- seams: check_seams.py on the saved image.
- prompts: every prompt the app logged ("scrolling capture prompt status=..."), on the trace's clock
  (ms since the capture started), and whether a lost stretch of frames explains it. A SlowDown or
  ScrollBack with no Lost frame between 300 ms before it and its end is a false prompt.
"""
import datetime
import re
import subprocess
import sys

out, label = sys.argv[1], sys.argv[2]
try:
    stats = open(f"{out}/stats.txt").read().strip()
except OSError:
    stats = "(no stats)"
here = sys.argv[0].rsplit('/', 1)[0]
late = len(sys.argv) > 3 and sys.argv[3] == "late"
check = "check_placeholders.py" if late else "check_seams.py"
seams = subprocess.run([sys.executable, f"{here}/{check}", f"{out}/result.png"], capture_output=True, text=True)
lost = []
slowest = []
for line in open(f"{out}/trace.txt"):
    parts = line.split()
    if len(parts) >= 2 and parts[1] == "Lost":
        lost.append(int(parts[0]))
    m = re.search(r"stitch_ms=([0-9.]+)", line)
    if m:
        slowest.append((float(m.group(1)), line.split(" stitch_ms=")[0][:90]))
slowest.sort(reverse=True)
ansi = re.compile(r"\x1b\[[0-9;]*m")
start = None
prompts = []
for line in open(f"{out}/app.log"):
    line = ansi.sub("", line)
    if "scrolling capture started" in line:
        start = datetime.datetime.fromisoformat(line.split()[0].rstrip("Z"))
    m = re.search(r"scrolling capture prompt status=(\w+)", line)
    if m and start:
        at = datetime.datetime.fromisoformat(line.split()[0].rstrip("Z"))
        prompts.append((int((at - start).total_seconds() * 1000), m.group(1)))
spans = []
for i, (at, status) in enumerate(prompts):
    end = prompts[i + 1][0] if i + 1 < len(prompts) else at + 1
    if status in ("SlowDown", "ScrollBack"):
        explained = any(at - 300 <= t <= end for t in lost)
        spans.append((at, end, status, explained))
false = [s for s in spans if not s[3]]
print(f"## {label}")
print(f"stats: {stats}")
print(f"{'placeholders' if late else 'seams'}: {seams.stdout.strip()} {seams.stderr.strip()}".strip())
print(f"lost frames: {len(lost)}" + (f", {min(lost)}..{max(lost)} ms" if lost else ""))
for at, end, status, explained in spans:
    print(f"prompt {status} {at}..{end} ms {'(lost frames)' if explained else 'FALSE (no lost frame)'}")
print(f"false prompts: {len(false)}")
for ms, where in slowest[:5]:
    print(f"slow frame {ms:.2f} ms: {where}")
