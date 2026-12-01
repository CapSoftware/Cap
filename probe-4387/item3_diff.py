#!/usr/bin/env python3
"""item3_diff.py <a video> <b video> <out dir> <name>

Decodes both videos to RGB and compares them frame by frame. For every frame
that differs: changed-pixel count, max channel difference, bounding box of
changed pixels and of pixels off by more than 8. Writes <name>.json and, for
the three most different frames, a small side-by-side PNG (a | b | diff x4).
"""
import json
import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image

a_path, b_path, out_dir, name = sys.argv[1], sys.argv[2], Path(sys.argv[3]), sys.argv[4]
out_dir.mkdir(parents=True, exist_ok=True)


def size(path):
    out = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                                   "stream=width,height,r_frame_rate", "-of", "json", path])
    s = json.loads(out)["streams"][0]
    num, den = s["r_frame_rate"].split("/")
    return s["width"], s["height"], float(num) / float(den)


def reader(path):
    return subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v", "-f", "rawvideo",
                             "-pix_fmt", "rgb24", "-"], stdout=subprocess.PIPE)


wa, ha, fps = size(a_path)
wb, hb, _ = size(b_path)
result = {"a": a_path, "b": b_path, "size_a": [wa, ha], "size_b": [wb, hb], "fps": fps}
if (wa, ha) != (wb, hb):
    result["error"] = "sizes differ"
    (out_dir / f"{name}.json").write_text(json.dumps(result, indent=1))
    print(json.dumps(result))
    sys.exit(0)
w, h = wa, ha
n = w * h * 3
pa, pb = reader(a_path), reader(b_path)
frames, identical, diffs, worst = 0, 0, [], []
while True:
    ba, bb = pa.stdout.read(n), pb.stdout.read(n)
    if len(ba) < n or len(bb) < n:
        result["tail"] = {"a_short": len(ba) < n, "b_short": len(bb) < n}
        rest_a = len(ba) // n + sum(len(c) for c in iter(lambda: pa.stdout.read(n), b"")) // n
        rest_b = len(bb) // n + sum(len(c) for c in iter(lambda: pb.stdout.read(n), b"")) // n
        result["frames_a"], result["frames_b"] = frames + rest_a, frames + rest_b
        break
    i = frames
    frames += 1
    if ba == bb:
        identical += 1
        continue
    fa = np.frombuffer(ba, np.uint8).reshape(h, w, 3)
    fb = np.frombuffer(bb, np.uint8).reshape(h, w, 3)
    d = np.abs(fa.astype(np.int16) - fb.astype(np.int16)).max(axis=2)
    changed = d > 0
    big = d > 8

    def bbox(mask):
        ys, xs = np.nonzero(mask)
        if len(xs) == 0:
            return None
        return [int(xs.min()), int(ys.min()), int(xs.max()), int(ys.max())]

    rec = {"frame": i, "t": round(i / fps, 3), "changed": int(changed.sum()), "max": int(d.max()),
           "mean_changed": round(float(d[changed].mean()), 2), "bbox": bbox(changed),
           "big": int(big.sum()), "bbox_big": bbox(big)}
    diffs.append(rec)
    worst.append((rec["big"], rec["changed"], i, fa.copy(), fb.copy(), d))
    worst.sort(key=lambda x: (x[0], x[1]), reverse=True)
    worst = worst[:3]
pa.wait()
pb.wait()
result.update({"frames": frames, "identical": identical, "different": len(diffs),
               "max_diff": max((r["max"] for r in diffs), default=0),
               "frames_with_big": sum(1 for r in diffs if r["big"] > 0)})
if diffs:
    xs0 = min(r["bbox"][0] for r in diffs); ys0 = min(r["bbox"][1] for r in diffs)
    xs1 = max(r["bbox"][2] for r in diffs); ys1 = max(r["bbox"][3] for r in diffs)
    result["union_bbox"] = [xs0, ys0, xs1, ys1]
    bigs = [r for r in diffs if r["bbox_big"]]
    if bigs:
        result["union_bbox_big"] = [min(r["bbox_big"][0] for r in bigs), min(r["bbox_big"][1] for r in bigs),
                                    max(r["bbox_big"][2] for r in bigs), max(r["bbox_big"][3] for r in bigs)]
    ranges, start, prev = [], None, None
    for r in diffs:
        if start is None:
            start = prev = r["frame"]
        elif r["frame"] == prev + 1:
            prev = r["frame"]
        else:
            ranges.append([start, prev]); start = prev = r["frame"]
    ranges.append([start, prev])
    result["ranges"] = ranges
result["per_frame"] = diffs
for _, _, i, fa, fb, d in worst:
    amp = np.clip(d.astype(np.int32) * 4, 0, 255).astype(np.uint8)
    strip = np.concatenate([fa, fb, np.stack([amp] * 3, axis=2)], axis=1)
    img = Image.fromarray(strip)
    img.thumbnail((1440, 300))
    img.save(out_dir / f"{name}-frame{i:04d}.png")
(out_dir / f"{name}.json").write_text(json.dumps(result, indent=1))
summary = {k: v for k, v in result.items() if k != "per_frame"}
print(json.dumps(summary))
