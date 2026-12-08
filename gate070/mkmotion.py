#!/usr/bin/env python3
"""mkmotion.py BASE_CAP CAP_EXE CFGDIR OUTDIR SIDE... : A3-NEW fixtures.
1. Record BASE_CAP (12 s Studio, 30 fps, primary screen) with the motion stimulus on screen while the cursor sweeps
   across the screen and clicks every ~1.5 s (user32 SetCursorPos / mouse_event), unless BASE_CAP exists.
2. For each SIDE write OUTDIR\\new-SIDE.cap = BASE_CAP with project-config.json replaced by that build's
   new-recording config (CFGDIR\\newcfg-<cfg>.json, SIDE e2 uses e's) plus the recording's own timeline / clips /
   markers and the same zoom segments for every side (auto 2.0x 2-6 s, manual 1.6x 7-10 s); autoZoomPending false
   so no side generates its own zooms. Sides: v063 -> newcfg-v063.json, main -> newcfg-main.json, e/e2 -> newcfg-e.json."""
import ctypes, json, math, os, shutil, subprocess, sys, threading, time

base, exe, cfgdir, outdir = sys.argv[1:5]
sides = sys.argv[5:]
here = os.path.dirname(os.path.abspath(__file__))
if not os.path.isdir(base):
    u = ctypes.windll.user32
    W, H = u.GetSystemMetrics(0), u.GetSystemMetrics(1)
    stop = threading.Event()

    def mouse():
        t0 = time.time()
        n = 0
        while not stop.is_set():
            t = time.time() - t0
            x = int(W * (0.5 + 0.38 * math.sin(t * 0.9)))
            y = int(H * (0.5 + 0.35 * math.sin(t * 1.3 + 1)))
            u.SetCursorPos(x, y)
            if int(t / 1.5) > n:
                n = int(t / 1.5)
                u.mouse_event(0x2, 0, 0, 0, 0)
                time.sleep(0.08)
                u.mouse_event(0x4, 0, 0, 0, 0)
            time.sleep(1 / 60)

    stim = subprocess.Popen([sys.executable, os.path.join(here, "stim.py"), "--scene", "motion", "--out",
                             r"C:\rig\tmp\stim-mm", "--duration", "45"]) if os.path.exists(os.path.join(here, "stim.py")) else None
    time.sleep(3)
    arr = subprocess.run([exe, "targets", "screens", "--format", "json"], capture_output=True, text=True).stdout
    arr = json.loads(arr[arr.index("["):])
    sid = str(([s for s in arr if s.get("primary")] or arr)[0]["id"])
    th = threading.Thread(target=mouse, daemon=True)
    th.start()
    r = subprocess.run([exe, "record", "start", "--screen", sid, "--mode", "studio", "--fps", "30", "--duration", "12",
                        "--path", base, "--format", "json"], capture_output=True, text=True, timeout=600)
    stop.set()
    if stim:
        stim.terminate()
    print("recorded rc", r.returncode, r.stderr[-300:])
rec = json.load(open(os.path.join(base, "project-config.json")))
zooms = [
    {"start": 2.0, "end": 6.0, "amount": 2.0, "mode": "auto"},
    {"start": 7.0, "end": 10.0, "amount": 1.6, "mode": {"manual": {"x": 0.3, "y": 0.4}}},
]
for side in sides:
    cfg = json.load(open(os.path.join(cfgdir, "newcfg-%s.json" % ("e" if side == "e2" else side))))
    for k in ("timeline", "clips", "markers"):
        if k in rec:
            cfg[k] = rec[k]
    tl = cfg.get("timeline") or {"segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 12.0}]}
    tl["zoomSegments"] = zooms
    cfg["timeline"] = tl
    if "autoZoomPending" in cfg:
        cfg["autoZoomPending"] = False
    dst = os.path.join(outdir, "new-%s.cap" % side)
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(base, dst)
    json.dump(cfg, open(os.path.join(dst, "project-config.json"), "w"), indent=1)
    print("wrote", dst, "screenMotionVersion", cfg.get("screenMotionVersion"), "cursor", json.dumps(cfg.get("cursor"))[:160])
# Old-style projects (CLI default config as recorded, i.e. what 0.6.3 or the CLI saved) with the same zooms:
# old.cap = motion blur at its defaults; oldnb.cap = screen and cursor motion blur off (byte-equal control).
for name, blur_off in (("old", False), ("oldnb", True)):
    cfg = json.loads(json.dumps(rec))
    tl = cfg.get("timeline") or {"segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 12.0}]}
    tl["zoomSegments"] = zooms
    cfg["timeline"] = tl
    if blur_off:
        cfg["screenMotionBlur"] = 0.0
        cfg.setdefault("cursor", {})["motionBlur"] = 0.0
    dst = os.path.join(outdir, "%s.cap" % name)
    shutil.rmtree(dst, ignore_errors=True)
    shutil.copytree(base, dst)
    json.dump(cfg, open(os.path.join(dst, "project-config.json"), "w"), indent=1)
    print("wrote", dst, "screenMotionBlur", cfg.get("screenMotionBlur"), "cursor.motionBlur", (cfg.get("cursor") or {}).get("motionBlur"))
