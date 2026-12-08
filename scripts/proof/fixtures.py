"""Proof fixtures: the reference project and edited variants derived from it.

The reference project is reference-recording.cap from the
CapSoftware/cap-performance-fixtures repository (an old Studio project with a
real auto zoom, cursor motion and a camera). Variants are written next to it
by fixed-seed edit presets, so every machine derives the same projects:

    zoom     zoom segments every ~3 s, half auto, half manual
    edited   cuts, speed changes, zooms and captions together

Every row opens a fresh copy (fresh_copy) because the editor and the exporter
write into the project; media files are hard links, so a copy costs nothing.
"""

import hashlib
import subprocess
import json
import os
import random
import shutil
from pathlib import Path

FIXTURE_REPO = "CapSoftware/cap-performance-fixtures"
REFERENCE = "reference-recording.cap"
SEED = 64
SPEEDS = [0.25, 0.5, 1.0, 1.0, 1.5, 2.0, 3.7, 1.25]


def fresh_copy(src, dst):
    src, dst = Path(src), Path(dst)
    if dst.exists():
        shutil.rmtree(dst)
    for root, dirs, files in os.walk(src):
        rel = os.path.relpath(root, src)
        if rel.startswith(".recovery"):
            dirs[:] = []
            continue
        (dst / rel).mkdir(parents=True, exist_ok=True)
        for name in files:
            source, target = Path(root) / name, dst / rel / name
            if name.endswith((".json", ".lock")):
                shutil.copy2(source, target)
            else:
                try:
                    os.link(source, target)
                except OSError:
                    shutil.copy2(source, target)
    return dst


def apply_preset(config, preset, rng):
    timeline = config.setdefault("timeline", {})
    segments = timeline.get("segments") or []
    if not segments:
        raise ValueError("project has no timeline segments")
    first = segments[0]
    total = first["end"] - first["start"]
    presets = ["cuts", "speed", "zoom", "captions"] if preset == "edited" else [preset]
    if "cuts" in presets:
        bounds = sorted(rng.uniform(0, total) for _ in range(2 * 24))
        new = []
        for i in range(0, len(bounds) - 1, 2):
            start, end = bounds[i], bounds[i + 1]
            if end - start >= 0.3:
                new.append({"recordingSegment": first.get("recordingSegment", 0),
                            "timescale": rng.choice(SPEEDS) if "speed" in presets else 1.0,
                            "start": round(start, 4), "end": round(end, 4), "name": None})
        timeline["segments"] = new
    out_len = sum((s["end"] - s["start"]) / (s.get("timescale") or 1) for s in timeline["segments"])
    if "zoom" in presets:
        zooms, t = [], 1.0
        while t + 1.5 < out_len:
            length = rng.uniform(1.0, 2.5)
            mode = "auto" if rng.random() < 0.5 else {
                "manual": {"x": round(rng.uniform(0.2, 0.8), 3), "y": round(rng.uniform(0.2, 0.8), 3)}}
            zooms.append({"start": round(t, 3), "end": round(min(t + length, out_len - 0.1), 3),
                          "amount": round(rng.uniform(1.3, 2.5), 2), "mode": mode})
            t += length + rng.uniform(0.5, 1.5)
        timeline["zoomSegments"] = zooms
    if "captions" in presets:
        # Source-timed and enabled, as the editor stores them: the app derives
        # the rendered timeline captions from these through the edits.
        captions, t, i = [], first["start"] + 0.2, 0
        while t + 1.0 < first["start"] + total:
            captions.append({"id": "c{}".format(i), "start": round(t, 3), "end": round(t + 1.6, 3),
                             "text": "Caption line number {} for the proof run".format(i), "words": []})
            t += 2.0
            i += 1
        timeline.pop("captionSegments", None)
        config["captions"] = {"segments": captions, "settings": {"enabled": True}, "sourceTimed": True}
    return config


def output_seconds(project):
    """How long the project's export is: its timeline segments at their
    speeds, or None when the project has no timeline."""
    config = json.loads((Path(project) / "project-config.json").read_text())
    segments = (config.get("timeline") or {}).get("segments") or []
    if not segments:
        return None
    return sum((s["end"] - s["start"]) / (s.get("timescale") or 1) for s in segments)


def definitions(fixtures_dir):
    """What a stored baseline measured with: the row and fixture code and the
    fixtures checkout. A baseline from other definitions is not comparable."""
    here = Path(__file__).resolve().parent
    digest = hashlib.sha256()
    for name in ("rows.py", "fixtures.py", "measure.py"):
        digest.update(name.encode() + b"\n" + (here / name).read_bytes())
    head = subprocess.run(["git", "-C", str(fixtures_dir), "rev-parse", "HEAD"], stdout=subprocess.PIPE,
                          stderr=subprocess.DEVNULL, text=True).stdout.strip()
    if not head:
        head = hashlib.sha256((Path(fixtures_dir) / REFERENCE / "project-config.json").read_bytes()).hexdigest()
    digest.update(head.encode())
    return digest.hexdigest()[:16]


def derive(reference, out_dir, preset):
    dst = fresh_copy(reference, Path(out_dir) / "{}.cap".format(preset))
    config_path = dst / "project-config.json"
    config = json.loads(config_path.read_text())
    apply_preset(config, preset, random.Random(SEED))
    config_path.write_text(json.dumps(config, indent=1))
    return dst


def prepare(fixtures_dir, work_dir):
    reference = Path(fixtures_dir) / REFERENCE
    if not (reference / "project-config.json").exists():
        raise SystemExit(
            "no {} in {}: clone https://github.com/{} there".format(REFERENCE, fixtures_dir, FIXTURE_REPO))
    out = Path(work_dir) / "fixtures"
    out.mkdir(parents=True, exist_ok=True)
    return {
        "reference": reference,
        "zoom": derive(reference, out, "zoom"),
        "edited": derive(reference, out, "edited"),
    }
