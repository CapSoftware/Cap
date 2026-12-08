#!/usr/bin/env python3
"""N7 scratch probe (never on a PR branch): the macOS meeting indicator, base vs head.

Stands in for scripts/gpui-app-bench.py on a scratch branch so gpui-app-bench.yml builds the head
app on a hosted Mac and runs this. Builds a true base app from BASE_SHA next to it, then for each
build: open the indicator with the debug tour, read its frame, drag it near the left edge with
synthetic mouse events, sample the settle glide, relaunch and read where it came back, and read its
alpha while Cap is the active app (the debug tour keeps it up on macOS by design).
"""

import argparse
import hashlib
import json
import os
import platform
import socket
import subprocess
import sys
import time
from pathlib import Path

BASE_SHA = "54e7511f57dc3e858607556cf7299006403c737c"
TARGET = os.environ.get("TARGET", "aarch64-apple-darwin")


def sh(cmd, **kw):
    print("+", cmd if isinstance(cmd, str) else " ".join(cmd), flush=True)
    return subprocess.run(cmd, shell=isinstance(cmd, str), check=True, **kw)


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def build_base(head_bin: Path) -> Path:
    ws = Path(os.environ["GITHUB_WORKSPACE"])
    tmp = Path(os.environ.get("RUNNER_TEMP", "/tmp"))
    tree = tmp / "n7base" / "cap"
    if not tree.exists():
        sh(["git", "-C", str(ws), "worktree", "add", "--detach", str(tree), BASE_SHA])
    zed_link = tree.parent / "zed-cap"
    if not zed_link.exists():
        zed_link.symlink_to(ws.parent / "zed-cap")
    # Native deps and frameworks the build links against come from the head checkout.
    for rel in ("target",):
        dst = tree / rel
        if not dst.exists():
            dst.symlink_to(ws / rel)
    env = dict(os.environ, CARGO_TARGET_DIR=str(ws / "apps/desktop-gpui/target"), CARGO_PROFILE_DEV_DEBUG="0")
    sh(["cargo", "+1.95.0", "build", "--manifest-path", str(tree / "apps/desktop-gpui/Cargo.toml"),
        "--locked", "--target", TARGET, "--bin", "cap-gpui"], env=env, cwd=tree)
    built = ws / "apps/desktop-gpui/target" / TARGET / "debug" / "cap-gpui"
    out = head_bin.parent / "cap-gpui-n7base"
    sh(["cp", str(built), str(out)])
    return out


def quartz():
    sh([sys.executable, "-m", "pip", "install", "-q", "--break-system-packages",
        "pyobjc-core", "pyobjc-framework-Quartz", "pyobjc-framework-Cocoa"])
    import Quartz  # noqa: F401
    return Quartz


def windows_of(Q, pid):
    opts = Q.kCGWindowListOptionAll
    rows = []
    for w in Q.CGWindowListCopyWindowInfo(opts, Q.kCGNullWindowID) or []:
        if int(w.get("kCGWindowOwnerPID", -1)) != pid:
            continue
        b = w.get("kCGWindowBounds", {})
        rows.append({
            "name": str(w.get("kCGWindowName", "") or ""),
            "x": round(float(b.get("X", 0))), "y": round(float(b.get("Y", 0))),
            "w": round(float(b.get("Width", 0))), "h": round(float(b.get("Height", 0))),
            "alpha": round(float(w.get("kCGWindowAlpha", 1)), 3),
            "onscreen": bool(w.get("kCGWindowIsOnscreen", False)),
            "layer": int(w.get("kCGWindowLayer", 0)),
        })
    return rows


def indicator(Q, pid):
    for w in windows_of(Q, pid):
        if w["name"] == "Cap Meeting Indicator" or (w["w"] in (160, 340) and w["h"] == 48):
            return w
    return None


def mouse(Q, kind, x, y):
    ev = Q.CGEventCreateMouseEvent(None, kind, (x, y), Q.kCGMouseButtonLeft)
    Q.CGEventPost(Q.kCGHIDEventTap, ev)


def pointer(Q):
    return tuple(round(v) for v in Q.CGEventGetLocation(Q.CGEventCreate(None)))


def launch(binary: Path, profile: Path, log: Path):
    profile.mkdir(parents=True, exist_ok=True)
    store = profile / "store"
    if not store.exists():
        store.write_text(json.dumps({"general_settings": {
            "serverUrl": "http://127.0.0.1:9", "hasCompletedOnboarding": True,
            "hasCompletedStartup": True, "enableNotifications": False, "enableTelemetry": False}}))
    server = json.loads(store.read_text())["general_settings"]["serverUrl"]
    if server != "http://127.0.0.1:9":
        raise SystemExit(f"REFUSED: serverUrl {server}")
    env = dict(os.environ, CAP_GPUI_APP_DATA_DIR=str(profile), CAP_GPUI_RECORDINGS_DIR=str(profile / "recordings"),
               CAP_GPUI_LOG_DIR=str(profile / "logs"), CAP_GPUI_NO_TRAY="1", CAP_GPUI_MEETING_UI="recording",
               RUST_LOG="info")
    return subprocess.Popen([str(binary)], env=env, stdout=open(log, "w"), stderr=subprocess.STDOUT,
                            stdin=subprocess.DEVNULL)


def activate(pid):
    from AppKit import NSRunningApplication, NSApplicationActivateIgnoringOtherApps
    app = NSRunningApplication.runningApplicationWithProcessIdentifier_(pid)
    return bool(app and app.activateWithOptions_(NSApplicationActivateIgnoringOtherApps))


def row(Q, name, binary: Path, out: Path):
    lines = [f"== {name}: {binary} sha256 {sha256(binary)}"]
    note = lambda s: (lines.append(s), print(s, flush=True))
    profile = out / name / "profile"
    (out / name).mkdir(parents=True, exist_ok=True)
    p = launch(binary, profile, out / name / "cap.log")
    time.sleep(18)
    ind = indicator(Q, p.pid)
    note(f"opened: {ind}")
    if ind:
        cx, cy = ind["x"] + ind["w"] / 2, ind["y"] + ind["h"] / 2
        mouse(Q, Q.kCGEventMouseMoved, cx, cy); time.sleep(0.4)
        note(f"pointer at {pointer(Q)} (asked {round(cx)},{round(cy)})")
        mouse(Q, Q.kCGEventLeftMouseDown, cx, cy); time.sleep(0.2)
        for i in range(1, 31):
            mouse(Q, Q.kCGEventLeftMouseDragged, cx + (110 - cx) * i / 30, cy + (300 - cy) * i / 30)
            time.sleep(0.03)
        time.sleep(0.4)
        note(f"held at 110,300: {indicator(Q, p.pid)}")
        mouse(Q, Q.kCGEventLeftMouseUp, 110, 300)
        for i in range(12):
            note(f"settling {i}: {indicator(Q, p.pid)}")
            time.sleep(0.03)
        time.sleep(1)
        note(f"after drop: {indicator(Q, p.pid)}")
        note(f"activate Cap: {activate(p.pid)}"); time.sleep(1.5)
        note(f"Cap active: {indicator(Q, p.pid)}")
    p.terminate(); time.sleep(3); p.kill()
    p = launch(binary, profile, out / name / "cap-2.log")
    time.sleep(18)
    note(f"relaunched: {indicator(Q, p.pid)}")
    p.terminate(); time.sleep(3); p.kill()
    return lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--base"); ap.add_argument("--head", required=True); ap.add_argument("--out", required=True)
    ap.add_argument("--summary"); ap.add_argument("--fixture"); ap.add_argument("--rounds"); ap.add_argument("--label")
    a = ap.parse_args()
    out = Path(a.out); out.mkdir(parents=True, exist_ok=True)
    head = Path(a.head)
    header = [
        "== proof header (hosted macOS probe, scratch branch only)",
        f"hostname: {socket.gethostname()} {platform.platform()}",
        f"run: {os.environ.get('GITHUB_RUN_ID')} attempt {os.environ.get('GITHUB_RUN_ATTEMPT')}",
        f"HEAD: {subprocess.run(['git', 'rev-parse', 'HEAD'], capture_output=True, text=True).stdout.strip()}",
        f"status --porcelain: {subprocess.run(['git', 'status', '--porcelain', '--untracked-files=no'], capture_output=True, text=True).stdout.strip() or '<clean>'}",
    ]
    base = build_base(head)
    header.append(f"base built from {BASE_SHA}")
    Q = quartz()
    lines = header[:]
    for r in (1, 2):
        lines += row(Q, f"base-{r}", base, out)
        lines += row(Q, f"head-{r}", head, out)
    text = "\n".join(lines)
    (out / "n7-mac.txt").write_text(text + "\n")
    if a.summary:
        with open(a.summary, "a") as f:
            f.write("## N7 macOS indicator probe\n```\n" + text + "\n```\n")


if __name__ == "__main__":
    main()
