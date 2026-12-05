#!/usr/bin/env python3
"""i6check.py <scenario dir>: the I6 pass checks, from what run_I6 left behind.

- Stitched image: size; expected height = the region's height + the page's own scrolled distance
  (window.scrollY at Return minus at Start, logged by tw every 100 ms), times the image's px/pt;
  check_seams.py decode (row range, seams); the expected row range from scrollY, the web view's
  content top and the region (page.html: rows of 24 px from document y 56).
- The bar: its rect (found on screen before the page opened), the region rect, overlap. Bar pixels
  = the timer's pink-red (about 255,71,102), which page.html never draws. Counted in the stitched
  image (all of it), in each still taken while the capture ran (positive control: the bar is on
  screen over the region), and in the recording's frame at each of those moments (bar rect only).
- Recording: validate result, gaps.py's longest gap and gaps over 200 ms, full decode.
Last line: VERDICT."""
import glob
import math
import os
import re
import subprocess
import sys

import numpy as np
from PIL import Image

S = sys.argv[1]
here = os.path.dirname(os.path.abspath(__file__))
geom = {}
for line in open(f"{S}/geom.txt"):
    if "=" in line:
        k, v = line.rstrip("\n").split("=", 1)
        geom[k] = v
num = lambda k: [float(x) for x in geom[k].split()]
why, pre = [], []

bx, by, bw, bh = num("BAR")
X0, Y0, X1, Y1 = num("REGION")
cx0, ct = num("CONTENT")
DW = num("DISPLAY")[0] if "DISPLAY" in geom else 1920.0
rec_t0 = num("REC_T0")[0]
start_t = num("START_T")[0] if "START_T" in geom else None
done_t = num("DONE_T")[0] if "DONE_T" in geom else None

log = open(f"{S}/app.log", errors="replace").read()
m = re.findall(r"scrolling capture region chosen.*?x=(-?[\d.]+) y=(-?[\d.]+) width=([\d.]+) height=([\d.]+) panels_in_region=(\w+)", log)
if not m:
    m = re.findall(r"x=(-?[\d.]+) y=(-?[\d.]+) width=([\d.]+) height=([\d.]+) panels_in_region=(\w+).*?scrolling capture region chosen", log)
if m:
    rx, ry, rw, rh = (float(v) for v in m[-1][:4])
    panels = m[-1][4]
    region_src = "app log 'scrolling capture region chosen'"
else:
    rx, ry, rw, rh, panels = X0, Y0, X1 - X0, Y1 - Y0, "?"
    region_src = "requested drag (no region line in the app log)"
print(f"region (global pt, display 1 at 0,0): {rx:g},{ry:g} {rw:g}x{rh:g} from {region_src}; panels_in_region={panels}")
print(f"requested drag: {X0:g},{Y0:g} -> {X1:g},{Y1:g}")
print(f"controls bar (global pt): {bx:g},{by:g} {bw:g}x{bh:g}")
inside = bx >= rx and by >= ry and bx + bw <= rx + rw and by + bh <= ry + rh
print(f"bar wholly inside the region: {'yes' if inside else 'no'}")
cells = (cx0, cx0 + 156)
print(f"page content left {cx0:g}, top {ct:g}; barcode cells (marker + 12) at x {cells[0]:g}..{cells[1]:g}; "
      f"bar overlaps them by {max(0, min(cells[1], bx + bw) - max(cells[0], bx)):g} pt")
if not inside:
    pre.append("bar not wholly inside the region")

# scrollY
sy = []
for line in open(f"{S}/tw.log"):
    p = line.split()
    if len(p) >= 3 and p[1] == "scrollY":
        try:
            sy.append((float(p[0]), float(p[2])))
        except ValueError:
            pass
def scroll_at(t):
    v = 0.0
    for at, val in sy:
        if at <= t:
            v = val
    return v
s0 = scroll_at(start_t) if start_t else float("nan")
s1 = scroll_at(done_t) if done_t else float("nan")
print(f"page scrollY at Start {s0:g}, at Return {s1:g}: scrolled {s1 - s0:g} px = {(s1 - s0) / rh:.2f} region heights")
if s1 - s0 < 3 * rh:
    pre.append(f"scrolled under 3 screens ({s1 - s0:g} px)")

# stitched image
png = f"{S}/stitched.png"
red_stitched = None
if not os.path.exists(png):
    why.append("no saved stitched image")
    print("stitched image: none")
else:
    im = Image.open(png).convert("RGB")
    w, h = im.size
    scale = w / rw
    exp_h = (rh + (s1 - s0)) * scale
    tol = max(24 * scale, 0.02 * exp_h)
    print(f"stitched image: {w}x{h} px ({scale:g} px/pt); expected height (region {rh:g} + scrolled {s1 - s0:g}) x {scale:g} = {exp_h:g} px; "
          f"actual - expected = {h - exp_h:+g} px (tolerance {tol:g})")
    if abs(h - exp_h) > tol:
        why.append(f"height {h} vs expected {exp_h:g}")
    a = np.asarray(im).astype(int)
    red = (a[:, :, 0] > 200) & (a[:, :, 1] < 140) & (a[:, :, 2] < 170) & (a[:, :, 0] - a[:, :, 1] > 80)
    red_stitched = int(red.sum())
    white = (a.min(axis=2) >= 248)
    print(f"stitched: bar-red px {red_stitched}" + (f" (bbox x {np.nonzero(red)[1].min()}..{np.nonzero(red)[1].max()} y {np.nonzero(red)[0].min()}..{np.nonzero(red)[0].max()})" if red_stitched else ""))
    if red_stitched > 5:
        why.append(f"bar-red px in the stitched image ({red_stitched})")
    cs = subprocess.run([sys.executable, f"{here}/check_seams.py", png], capture_output=True, text=True)
    print("check_seams: " + cs.stdout.strip().replace("\n", " | "))
    mm = re.search(r"rows (\d+)\.\.(\d+) \((\d+) decoded\)", cs.stdout)
    # Expected rows: document y of the region's top / bottom line at Start / Return.
    r_first = math.floor((s0 + (ry - ct) - 56) / 24)
    r_last = math.floor((s1 + (ry + rh - 1 - ct) - 56) / 24)
    print(f"expected barcode rows {r_first}..{r_last} (doc y = scrollY + screen y - content top; rows 24 px from doc y 56)")
    if cs.returncode != 0:
        lines = cs.stdout.strip().splitlines()
        why.append("barcode decode not continuous (" + " ".join(l.strip() for l in lines[1:4]) + ")")
    if mm:
        d0, d1 = int(mm.group(1)), int(mm.group(2))
        print(f"decoded rows {d0}..{d1}: first {d0 - r_first:+d}, last {d1 - r_last:+d} rows off")
        if abs(d0 - r_first) > 1 or abs(d1 - r_last) > 1:
            why.append(f"rows {d0}..{d1} vs expected {r_first}..{r_last}")
    else:
        why.append("no barcode decoded")

def red_white(arr):
    a = arr.astype(int)
    red = (a[:, :, 0] > 200) & (a[:, :, 1] < 140) & (a[:, :, 2] < 170) & (a[:, :, 0] - a[:, :, 1] > 80)
    return int(red.sum()), int((a.min(axis=2) >= 248).sum())

# stills and recording frames at the same moments
stills = []
for line in open(f"{S}/stills.txt"):
    p = line.split()
    if len(p) == 2:
        stills.append((p[0], float(p[1])))
video = None
for line in open(f"{S}/validate.txt", errors="replace"):
    mv = re.match(r"\s*\[ok\]\s+displayVideo\s+\(required\):\s+(.*)$", line.rstrip("\n"))
    if mv:
        video = mv.group(1)
vw = vh = None
if video and os.path.exists(video):
    pr = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0", video], capture_output=True, text=True)
    try:
        vw, vh = (int(x) for x in pr.stdout.strip().split(",")[:2])
    except ValueError:
        pass
os.makedirs(f"{S}/rec_frames", exist_ok=True)
pos_max = 0
rec_red_max = 0
print("moment | t after rec start | still: bar-rect red px / white px | recording frame: bar-rect red px / white px")
for name, t in stills:
    sp = f"{S}/stills/{name}.png"
    if not os.path.exists(sp):
        continue
    si = Image.open(sp).convert("RGB")
    ss = si.size[0] / DW
    crop = (int(bx * ss), int(by * ss), int((bx + bw) * ss), int((by + bh) * ss))
    sr, swh = red_white(np.asarray(si.crop(crop)))
    during = start_t is not None and done_t is not None and start_t <= t <= done_t
    if during:
        pos_max = max(pos_max, sr)
    rr = rw_ = "-"
    if video and vw:
        off = t - rec_t0
        fp = f"{S}/rec_frames/{name}.png"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-ss", f"{max(off, 0):.3f}", "-i", video, "-frames:v", "1", fp], capture_output=True)
        if os.path.exists(fp):
            fi = Image.open(fp).convert("RGB")
            fs = fi.size[0] / DW
            fc = (int(bx * fs), int(by * fs), int((bx + bw) * fs), int((by + bh) * fs))
            rr, rw_ = red_white(np.asarray(fi.crop(fc)))
            fi.crop((max(0, fc[0] - 60), max(0, fc[1] - 60), fc[2] + 60, fc[3] + 60)).save(f"{S}/rec_frames/{name}-bar-area.png")
            if name not in ("controls_probe",) and t >= rec_t0:
                rec_red_max = max(rec_red_max, rr)
    si.crop((max(0, crop[0] - 60), max(0, crop[1] - 60), crop[2] + 60, crop[3] + 60)).save(f"{S}/stills/{name}-bar-area.png")
    print(f"{name}{' (during capture)' if during else ''} | {t - rec_t0:.2f}s | {sr} / {swh} | {rr} / {rw_}")
print(f"recording video: {video} {vw}x{vh}")
if pos_max < 30:
    pre.append(f"bar not seen on screen during the capture (max {pos_max} red px in the stills)")
if rec_red_max > 5:
    why.append(f"bar-red px in the recording ({rec_red_max})")

# validate and gaps
vt = open(f"{S}/validate.txt", errors="replace").read()
valid = "valid: true" in vt and "exit: 0" in vt
print("validate: " + " ".join(l.strip() for l in vt.splitlines() if re.match(r"(valid|duration|exit|error|problem):", l.strip())))
if not valid:
    why.append("recording did not validate")
gt = open(f"{S}/gaps.txt", errors="replace").read() if os.path.exists(f"{S}/gaps.txt") else ""
lg = re.search(r"longest gap: ([\d.]+) ms at pts ([\d.]+)", gt)
over = re.search(r"gaps over 200 ms: (\d+)", gt)
dec = re.search(r"full decode: exit (\d+)", gt)
fr = re.search(r"frames: (\d+)\s+first pts ([\d.]+)\s+last pts ([\d.]+)\s+span ([\d.]+)s\s+avg fps ([\d.]+)", gt)
print(f"gaps: " + " | ".join(l for l in gt.splitlines() if re.match(r"(frames|longest gap|gaps over|full decode|container)", l)))
if not lg:
    why.append("no gap measurement")
if over and int(over.group(1)) > 0:
    why.append(f"{over.group(1)} gaps over 200 ms (hole)")
if dec and dec.group(1) != "0":
    why.append("recording does not decode to the end")

if pre:
    print("VERDICT: INCONCLUSIVE " + "; ".join(pre + why))
elif why:
    print("VERDICT: FAIL " + "; ".join(why))
else:
    print(f"VERDICT: PASS longest gap {lg.group(1)} ms, stitched {w}x{h} (expected height {exp_h:g}), rows {mm.group(1)}..{mm.group(2)}, bar-red px stitched {red_stitched} / recording {rec_red_max} / on-screen max {pos_max}")
