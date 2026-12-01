#!/usr/bin/env python3
"""Builds the zoom speed A/B projects from the reference fixture.

make_projects.py <reference.cap> <out dir>

ref        the fixture as shipped (one auto zoom across a clip cut, camera on)
many       19 eased zooms: auto and manual, back to back, very short,
           across the clip cut, early starts on (no instant zooms)
instant_legacy  instant zooms written by hand as an older app saved them,
           with cut bounds between 8 ms simulation steps, next to eased zooms
v1         new-project motion (time-weighted follow, quicker spring), zooms
           overlapping camera-only and split scenes
many_speeds / v1_speeds   the same with Slow and Fast set on eased zooms
play_mix   many with Slow, Fast and Instant zooms, for editor playback
"""
import json
import shutil
import sys
from pathlib import Path

src, out = Path(sys.argv[1]), Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)


def zoom(start, end, amount, manual=None, instant=False, speed=None):
    segment = {
        "start": start,
        "end": end,
        "amount": amount,
        "mode": {"manual": {"x": manual[0], "y": manual[1]}} if manual else "auto",
        "glideDirection": "none",
        "glideSpeed": 0.5,
        "instantAnimation": instant,
        "edgeSnapRatio": 0.25,
    }
    if speed is not None:
        segment["transitionSpeed"] = speed
    return segment


def many_zooms():
    # (start, end, amount, manual focus or None for auto, instant)
    plan = [
        (0.4, 1.3, 1.6, None, False),
        (2.2, 3.9, 2.0, (0.2, 0.3), False),
        (3.9, 4.5, 2.4, (0.7, 0.6), False),  # back to back with the previous one
        (5.5, 8.0, 1.4, None, False),
        (8.15, 8.3, 2.0, (0.5, 0.5), False),  # far shorter than any transition
        (8.6, 8.9, 1.8, None, False),
        (8.9, 10.0, 2.2, (0.85, 0.15), False),
        (11.6, 14.6, 1.5, None, False),
        (15.0, 15.9, 1.6, None, False),
        (16.3, 16.9, 1.9, (0.4, 0.4), False),  # across the clip cut at 16.60 s
        (17.4, 18.0, 2.0, None, False),
        (18.0, 19.0, 1.3, None, False),
        (19.0, 21.5, 2.6, (0.1, 0.9), False),
        (22.0, 22.2, 1.7, None, False),
        (22.5, 24.0, 2.0, (0.6, 0.4), False),
        (24.0, 24.4, 1.5, (0.3, 0.3), False),
        (25.0, 27.5, 1.9, None, False),
        (27.5, 28.0, 2.3, None, False),
        (28.6, 30.4, 1.4, (0.5, 0.2), False),
    ]
    return [zoom(start, end, amount, manual, instant) for start, end, amount, manual, instant in plan]


def with_speeds(zooms):
    sped = []
    for index, segment in enumerate(zooms):
        segment = dict(segment)
        if not segment["instantAnimation"]:
            segment["transitionSpeed"] = [0.5, 2.0, 0.25, 4.0][index % 4]
        sped.append(segment)
    return sped


def write(name, edit):
    target = out / f"{name}.cap"
    if target.exists():
        shutil.rmtree(target)
    shutil.copytree(src, target)
    config_path = target / "project-config.json"
    config = json.loads(config_path.read_text())
    edit(config)
    config_path.write_text(json.dumps(config, indent=2))
    zooms = config.get("timeline", {}).get("zoomSegments", [])
    print(f"{name}: {len(zooms)} zooms")


def many(config):
    config["timeline"]["zoomSegments"] = many_zooms()
    config.setdefault("screenMovementSpring", {})["startZoomsEarly"] = True


def v1(config):
    config["screenMotionVersion"] = 1
    config["screenMovementSpring"] = {"stiffness": 286.0, "damping": 42.2, "mass": 1.5}
    config["timeline"]["zoomSegments"] = [
        zoom(1.0, 4.0, 2.0),
        zoom(4.0, 6.5, 1.6, (0.3, 0.7)),
        zoom(8.0, 8.4, 2.2),
        zoom(10.0, 13.0, 1.8, None, True),
        zoom(15.5, 18.0, 2.0),
        zoom(21.0, 25.0, 2.5, (0.8, 0.2)),
    ]
    config["timeline"]["sceneSegments"] = [
        {"start": 3.0, "end": 5.0, "mode": "cameraOnly", "transitionIn": 0.4, "transitionOut": 0.4},
        {"start": 11.0, "end": 14.0, "mode": "splitScreen", "transitionIn": 0.5, "transitionOut": 0.5},
        {"start": 22.0, "end": 24.0, "mode": "hideCamera"},
    ]


write("ref", lambda config: None)
write("many", many)
write("v1", v1)
def instant_legacy(config):
    config["timeline"]["zoomSegments"] = [
        zoom(2.035, 4.0375, 2.0, (0.3, 0.6), True),
        zoom(4.0375, 5.5, 1.5, (0.6, 0.6)),  # eased, straight after an instant cut
        zoom(9.0041, 10.5119, 2.4, None, True),
        zoom(12.0, 14.0, 1.8),
        zoom(16.3, 16.9, 2.0, (0.4, 0.4), True),  # across the clip cut
        zoom(20.0, 23.0, 2.2, (0.7, 0.3), True),  # bounds on simulation steps
        zoom(25.0, 27.0, 1.6, None, True),
    ]


def play_mix(config):
    many(config)
    zooms = with_speeds(config["timeline"]["zoomSegments"])
    for index, segment in enumerate(zooms):
        if index % 4 == 3:
            segment["instantAnimation"] = True
    config["timeline"]["zoomSegments"] = zooms


write("instant_legacy", instant_legacy)
write("play_mix", play_mix)
write("many_speeds", lambda config: (many(config), config["timeline"].__setitem__(
    "zoomSegments", with_speeds(config["timeline"]["zoomSegments"]))))
write("v1_speeds", lambda config: (v1(config), config["timeline"].__setitem__(
    "zoomSegments", with_speeds(config["timeline"]["zoomSegments"]))))
