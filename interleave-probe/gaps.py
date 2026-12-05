# gaps.py <validate text output> <project dir> <seconds from recording start to screenshot or -1>
# For every video file the validate report lists (a fragment directory is joined init + segments
# first), reads the video packet pts with ffprobe and prints frames, first/last pts, the longest gap
# between consecutive pts (sorted), where it sits, gaps over 200 ms, and the longest gap within 2 s
# of the screenshot moment. Also decodes the whole file (ffmpeg -f null) to show it plays to the end.
import glob
import os
import re
import subprocess
import sys
import tempfile

vt, proj, shot_t = sys.argv[1], sys.argv[2], float(sys.argv[3])
paths = []
for line in open(vt, errors="replace"):
    m = re.match(r"\s*\[(ok|missing)\]\s+(\S+)\s+\((required|optional)\):\s+(.*)$", line.rstrip("\n"))
    if m and m.group(1) == "ok":
        paths.append((m.group(2), m.group(4)))
cands = []
for role, p in paths:
    if os.path.isdir(p):
        inits = glob.glob(os.path.join(p, "init.mp4"))
        segs = sorted(glob.glob(os.path.join(p, "*.m4s")))
        if inits and segs:
            cands.append((role, p, inits[0], segs))
    elif re.search(r"\.(mp4|mov|m4s|mkv)$", p) and "audio" not in role.lower() and "audio" not in os.path.basename(p):
        cands.append((role, p, None, None))
if not cands:
    for p in sorted(glob.glob(os.path.join(proj, "**", "*.mp4"), recursive=True)):
        if "audio" not in os.path.basename(p):
            cands.append(("found", p, None, None))
print(f"video files: {len(cands)}")
for role, p, init, segs in cands:
    src = p
    if init:
        fd, src = tempfile.mkstemp(suffix=".mp4"); os.close(fd)
        with open(src, "wb") as o:
            for f in [init] + segs:
                o.write(open(f, "rb").read())
    pr = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                         "packet=pts_time", "-of", "csv=p=0", src], capture_output=True, text=True)
    pts = sorted(float(x.split(",")[0]) for x in pr.stdout.split() if x.strip() and x.split(",")[0] not in ("N/A", ""))
    print(f"== {role}: {p}" + (f" (init + {len(segs)} fragments)" if init else ""))
    if pr.stderr.strip():
        print("ffprobe stderr: " + pr.stderr.strip()[:400])
    if len(pts) < 2:
        print("frames: %d (too few to measure)" % len(pts)); continue
    d = [(pts[i + 1] - pts[i], pts[i]) for i in range(len(pts) - 1)]
    g, at = max(d)
    over = [(round(x * 1000), round(t, 3)) for x, t in d if x > 0.2]
    print(f"frames: {len(pts)}  first pts {pts[0]:.3f}  last pts {pts[-1]:.3f}  span {pts[-1] - pts[0]:.3f}s  avg fps {(len(pts) - 1) / max(pts[-1] - pts[0], 1e-9):.1f}")
    print(f"longest gap: {g * 1000:.1f} ms at pts {at:.3f}")
    print(f"gaps over 200 ms: {len(over)} {over[:10]}")
    if shot_t >= 0:
        near = [x for x, t in d if abs(t - (pts[0] + shot_t)) <= 2.0]
        print(f"longest gap within 2 s of the screenshot (t={shot_t:.2f}s after start): {max(near) * 1000 if near else float('nan'):.1f} ms")
    fr = subprocess.run(["ffmpeg", "-v", "error", "-i", src, "-map", "0:v:0", "-f", "null", "-"], capture_output=True, text=True)
    print(f"full decode: exit {fr.returncode}" + (f" errors: {fr.stderr.strip()[:400]}" if fr.stderr.strip() else " no errors"))
    du = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", src], capture_output=True, text=True)
    print(f"container duration: {du.stdout.strip()}s")
