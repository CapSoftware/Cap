#!/usr/bin/env python3
"""item3_edit.py <kind> <project> <config in> <config out>

Adds what a user would have made in 0.6.3 to a fixture project:
  all      gradient background, padding, rounding, shadow
  zoom     cursor track (moves + clicks, one cursor image) and two zoom
           segments (one auto, one manual)
  captions caption data with word timings, captions on, caption track
The config is written to <config out>; the caller passes it through the
0.6.3 CLI (`project config set`), so 0.6.3's serializer writes the file.
"""
import json
import math
import sys
from pathlib import Path

kind, project, cfg_in, cfg_out = sys.argv[1], Path(sys.argv[2]), sys.argv[3], sys.argv[4]
cfg = json.loads(Path(cfg_in).read_text())

bg = cfg.setdefault("background", {})
bg["source"] = {"type": "gradient", "from": [71, 133, 255], "to": [163, 95, 255], "angle": 135}
for key, value in (("padding", 10.0), ("rounding", 30.0), ("shadow", 60.0)):
    if key in bg:
        bg[key] = value

timeline = cfg.get("timeline") or {}


def find_segments(node):
    if isinstance(node, dict):
        segs = node.get("segments")
        if isinstance(segs, list) and segs and isinstance(segs[0], dict) and "display" in segs[0]:
            return node
        for value in node.values():
            found = find_segments(value)
            if found is not None:
                return found
    return None


if kind in ("zoom", "zoompan"):
    meta_path = project / "recording-meta.json"
    meta = json.loads(meta_path.read_text())
    holder = find_segments(meta)
    assert holder is not None, "no segments in recording-meta.json"
    seg_dir = "content/segments/segment-0"
    holder["segments"][0]["cursor"] = f"{seg_dir}/cursor.json"
    holder["cursors"] = {"0": {"imagePath": "content/cursors/cursor_0.png", "hotspot": {"x": 0.0, "y": 0.0}}}
    meta_path.write_text(json.dumps(meta, indent=2))
    moves, clicks = [], []
    duration_ms = 10_000
    for i in range(0, duration_ms, 16):
        t = i / 1000.0
        x = 0.5 + 0.32 * math.cos(t * 0.9)
        y = 0.5 + 0.28 * math.sin(t * 1.3)
        moves.append({"active_modifiers": [], "cursor_id": "0", "time_ms": float(i), "x": x, "y": y})
    click_times = (2.0, 5.0, 7.5) if kind == "zoom" else tuple(float(t) for t in range(1, 10))
    for t in click_times:
        for down, dt in ((True, 0.0), (False, 0.08)):
            clicks.append({"active_modifiers": [], "cursor_num": 0, "cursor_id": "0", "time_ms": (t + dt) * 1000.0, "down": down})
    (project / seg_dir / "cursor.json").write_text(json.dumps({"clicks": clicks, "moves": moves}))
    if kind == "zoom":
        timeline["zoomSegments"] = [
            {"start": 1.5, "end": 4.5, "amount": 2.0, "mode": "auto"},
            {"start": 6.0, "end": 8.5, "amount": 1.6, "mode": {"manual": {"x": 0.3, "y": 0.7}}},
        ]
    else:
        # One long auto zoom: the view pans after the sweeping cursor while it clicks every second.
        timeline["zoomSegments"] = [{"start": 1.0, "end": 8.5, "amount": 2.0, "mode": "auto"}]

if kind == "captions":
    words = "today we look at how the export settings work and why this timeline makes editing faster".split()
    segments, track, t, idx = [], [], 0.5, 0
    for chunk_start in range(0, len(words), 5):
        chunk = words[chunk_start:chunk_start + 5]
        ws = []
        for w in chunk:
            ws.append({"text": w, "start": round(t, 3), "end": round(t + 0.32, 3)})
            t += 0.4
        seg = {"id": f"segment-{idx}", "start": ws[0]["start"], "end": ws[-1]["end"], "text": " ".join(chunk), "words": ws}
        segments.append(seg)
        track.append(dict(seg))
        idx += 1
        t += 0.3
    cfg["captions"] = {"segments": segments, "settings": {"enabled": True}, "sourceTimed": True}
    timeline["captionSegments"] = track

cfg["timeline"] = timeline
Path(cfg_out).write_text(json.dumps(cfg))
print(f"{kind}: wrote {cfg_out}")
