#!/usr/bin/env python3
"""drawbench.py OUT ROUNDS: main before #4506 (apps/pre4506) vs 98fb6a55bc (apps/s2a), interleaved.
(1) Notes window: seeded long notes (CAP_GPUI_DOCS_SEED=12, CAP_GPUI_DOCS_LONG=8 "for typing benches"), note 0 open,
    benches draw (60 full redraws = the cost each keystroke pays), page_scroll, switch; parses "documents-bench:" lines.
(2) Editor: scripts/gpui-app-bench.py (CAP_GPUI_AUTO_TIMELINE_BENCH) on performance-fixtures/reference-recording.cap,
    run per round with --rounds 1 so sides alternate. Rows to OUT/rows.jsonl."""
import json, os, re, shutil, subprocess, sys, tempfile, time
from pathlib import Path

OUT = Path(sys.argv[1]); ROUNDS = int(sys.argv[2])
OUT.mkdir(parents=True, exist_ok=True)
G = Path(os.environ.get("DRAW_ROOT", str(Path.home() / "gate064")))
NAMES = os.environ.get("DRAW_SIDES", "pre4506,s2a").split(",")
SIDES = {n: G / f"apps/{n}/bin/cap-gpui" for n in NAMES}
SRC = Path(os.environ.get("DRAW_SRC", str(G / "src-s2a")))
BENCH_LINE = re.compile(r"documents-bench: (.*)")


def notes_run(side, rnd):
    with tempfile.TemporaryDirectory(prefix="g064-notes-") as d:
        d = Path(d)
        for sub in ("recordings", "logs"):
            (d / sub).mkdir(parents=True)
        (d / "store").write_text(json.dumps({"general_settings": {"hasCompletedOnboarding": True, "hasCompletedStartup": True,
                                                                 "enableNotifications": False, "enableTelemetry": False}}))
        env = dict(os.environ, CAP_GPUI_APP_DATA_DIR=str(d), CAP_GPUI_RECORDINGS_DIR=str(d / "recordings"), CAP_GPUI_LOG_DIR=str(d / "logs"),
                   CAP_GPUI_NO_TRAY="1", CAP_GPUI_NO_MENUS="1", CAP_GPUI_DOCS_SEED="12", CAP_GPUI_DOCS_LONG="8", CAP_GPUI_DOCS_OPEN="home",
                   CAP_GPUI_DOCS_STATE="note:0,wait:1500", CAP_GPUI_DOCS_BENCH="draw,page_scroll,switch", CAP_GPUI_DOCS_QUIT="1",
                   RUST_LOG="warn")
        t0 = time.monotonic()
        try:
            r = subprocess.run([str(SIDES[side])], env=env, capture_output=True, text=True, timeout=240)
            text = r.stdout + r.stderr
        except subprocess.TimeoutExpired as e:
            text = (e.stdout or b"").decode(errors="replace") + (e.stderr or b"").decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        lines = [m.group(1) for m in BENCH_LINE.finditer(text)]
        row = {"kind": "notes", "side": side, "round": rnd, "secs": round(time.monotonic() - t0, 1), "bench": lines,
               "ready": "DOCS READY" in text}
        with (OUT / "rows.jsonl").open("a") as f:
            f.write(json.dumps(row) + "\n")
        print(json.dumps(row)[:400], flush=True)


def editor_run(rnd):
    out = OUT / f"editor-{rnd}"
    base, head = (SIDES["pre4506"], SIDES["s2a"]) if rnd % 2 == 0 else (SIDES["s2a"], SIDES["pre4506"])
    r = subprocess.run([sys.executable, str(SRC / "scripts/gpui-app-bench.py"), "--base", str(base), "--head", str(head),
                        "--fixture", str(SRC / "performance-fixtures/reference-recording.cap"), "--out", str(out), "--rounds", "1",
                        "--label", f"r{rnd}"], capture_output=True, text=True, timeout=900)
    row = {"kind": "editor", "round": rnd, "base_is": "pre4506" if rnd % 2 == 0 else "s2a", "rc": r.returncode,
           "tail": (r.stdout + r.stderr)[-2500:]}
    with (OUT / "rows.jsonl").open("a") as f:
        f.write(json.dumps(row) + "\n")
    print(row["tail"][-600:], flush=True)


MODE = sys.argv[3] if len(sys.argv) > 3 else "both"
if MODE in ("notes", "both"):
    for rnd in range(ROUNDS):
        k = rnd % len(NAMES)
        order = NAMES[k:] + NAMES[:k]
        if rnd % 2 == 1:
            order = order[::-1]
        for side in order:
            notes_run(side, rnd)
if MODE in ("editor", "both"):
    for rnd in range(ROUNDS):
        editor_run(rnd)
print("DRAWBENCH_DONE", flush=True)
