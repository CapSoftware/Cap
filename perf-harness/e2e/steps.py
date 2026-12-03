#!/usr/bin/env python3
# steps.py: shared pieces of the Windows/Linux end-to-end screenshot run.
#   steps.py store <out> [section.key=json ...]   write the scratch store (same test shortcuts as macOS)
#   steps.py check <step> <profile dir> <log> [expect...]   verify one step's outputs; prints one TSV row
# Expectations: file:<ext> (newest export file has this extension and magic), size:<w>x<h>[~tol]
#               log:<text> (app log has it), nolog:<text>, border (1 px border pixel), bundle (a new .cap/original.png)
import glob
import json
import os
import sys

from PIL import Image


def hk(code):
    return {"code": code, "meta": False, "ctrl": True, "alt": True, "shift": False}


def store(out, overrides):
    s = {
        "general_settings": {"hasCompletedStartup": True, "hasCompletedOnboarding": True,
                             "enableNotifications": False, "theme": "light"},
        "screenshotCapture": {"defaultsSeeded": True, "freezeScreen": True, "showMagnifier": True},
        "screenshot_after_capture": {"showCard": True, "copy": True, "save": True, "upload": False,
                                     "openEditor": False, "pin": False},
        "screenshot_output": {"migrated": True, "playSounds": False},
        "scrolling_capture": {"guideShown": True},
        "hotkeys": {"hotkeys": {
            "screenshotArea": hk("Digit1"), "screenshotWindow": hk("Digit2"), "screenshotDisplay": hk("Digit3"),
            "screenshotAllInOne": hk("Digit4"), "screenshotPreviousArea": hk("Digit5"),
            "screenshotSelfTimer": hk("Digit6"), "screenshotScrolling": hk("Digit7"), "screenshotText": hk("Digit8"),
            "openCaptureHistory": hk("Digit0"), "pinLastScreenshot": hk("KeyP")}},
    }
    for kv in overrides:
        k, v = kv.split("=", 1)
        sec, key = k.split(".", 1)
        s.setdefault(sec, {})[key] = json.loads(v)
    # Keep what the app wrote in earlier steps (Previous Area, history, migrations); ours wins per key.
    if os.path.exists(out):
        try:
            old = json.load(open(out))
        except Exception:
            old = {}
        for sec, vals in s.items():
            if isinstance(vals, dict) and isinstance(old.get(sec), dict):
                old[sec].update(vals)
            else:
                old[sec] = vals
        # Per-step output overrides must not leak into later steps.
        for key in ("fileFormat", "jpegQuality", "addBorder", "fileNameTemplate"):
            if key not in s.get("screenshot_output", {}):
                old.get("screenshot_output", {}).pop(key, None)
        if "selfTimerSeconds" not in s.get("screenshotCapture", {}):
            old.get("screenshotCapture", {}).pop("selfTimerSeconds", None)
        s = old
    json.dump(s, open(out, "w"), indent=1)


MAGIC = {"png": b"\x89PNG", "jpg": b"\xff\xd8\xff", "webp": b"RIFF"}


def check(step, profile, log, expects):
    text = open(log, errors="replace").read() if os.path.exists(log) else ""
    exports = sorted(glob.glob(os.path.join(profile, "export", "*")), key=os.path.getmtime)
    marker = os.path.join(profile, ".launched")
    if os.path.exists(marker):
        since = os.path.getmtime(marker)
        exports = [e for e in exports if os.path.getmtime(e) >= since - 0.5]
    bundles = sorted(glob.glob(os.path.join(profile, "appdata", "screenshots", "*.cap", "original.png")), key=os.path.getmtime)
    notes, ok = [], True
    newest = exports[-1] if exports else None
    for e in expects:
        kind, _, arg = e.partition(":")
        if kind == "file":
            good = bool(newest) and newest.lower().endswith("." + arg) and open(newest, "rb").read(4).startswith(MAGIC[arg][:3])
            notes.append(f"file.{arg}={'ok' if good else 'MISSING' if not newest else os.path.basename(newest)}")
            ok &= good
        elif kind == "bundle":
            good = bool(bundles)
            notes.append(f"bundles={len(bundles)}")
            ok &= good
        elif kind == "size":
            want, _, tol = arg.partition("~")
            ww, wh = (int(v) for v in want.split("x"))
            tol = int(tol or 4)
            src = newest or (bundles[-1] if bundles else None)
            if src:
                w, h = Image.open(src).size
                good = abs(w - ww) <= tol and abs(h - wh) <= tol
                notes.append(f"size={w}x{h}")
            else:
                good = False
                notes.append("size=nofile")
            ok &= good
        elif kind == "border":
            src = newest
            good = False
            if src:
                im = Image.open(src).convert("RGBA")
                good = im.getpixel((0, 0))[3] > 0 and im.getpixel((0, 0))[:3] == (0, 0, 0)
            notes.append(f"border={'ok' if good else 'no'}")
            ok &= good
        elif kind == "name":
            good = bool(newest) and os.path.basename(newest).startswith(arg) and "%" not in os.path.basename(newest)
            notes.append(f"name={os.path.basename(newest) if newest else 'nofile'}")
            ok &= good
        elif kind == "log":
            good = arg in text
            notes.append(f"log[{arg}]={'yes' if good else 'NO'}")
            ok &= good
        elif kind == "nolog":
            good = arg not in text
            notes.append(f"nolog[{arg}]={'ok' if good else 'FOUND'}")
            ok &= good
    errors = [l.strip()[:160] for l in text.splitlines() if " ERROR " in l or "panicked" in l][:3]
    if any("panicked" in e for e in errors):
        ok = False
    print("\t".join([step, "PASS" if ok else "FAIL", "; ".join(notes), " | ".join(errors)]))


if __name__ == "__main__":
    if sys.argv[1] == "store":
        store(sys.argv[2], sys.argv[3:])
    else:
        check(sys.argv[2], sys.argv[3], sys.argv[4], sys.argv[5:])
