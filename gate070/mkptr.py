#!/usr/bin/env python3
"""mkptr.py: the pointer fixtures. Stdlib only, Windows and Linux.

  mkptr.py record CAP_EXE BASE.cap none|one [SECONDS=12]
      Wakes the pointer (one real relative mouse move) and asserts Windows shows one (exit 3 if not: nothing is
      recorded). Shows the motion stimulus (stim.py beside this file, Windows only; on Linux the caller shows one),
      records SECONDS of Studio at 30 fps on the primary screen with CAP_EXE, and from the moment the recorder says
      it has started moves the pointer along ptrin's fixed path by injected input: "none" = moving for the whole
      take, no button event; "one" = the same movement with ONE held click 4.0 s after the start (the pointer at
      rest 350 ms before the press and 450 ms after it, button down 100 ms).
      Writes BASE.cap.fixture.json: the pointer state before and after the wake, which settings were touched
      (none), what was sent and when, and the saved cursor file's counts. Exit 4 when the cursor file does not hold
      what was asked (moves above 0; "none": no button event; "one": exactly one held click).
  mkptr.py derive BASE.cap OUT.cap [--blur-off]
      An old-style project (the config the recorder saved) with the gate's two zoom segments (auto 2.0x 2-6 s,
      manual 1.6x 7-10 s); --blur-off sets screen and cursor motion blur to 0."""
import json, os, shutil, subprocess, sys, time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import ptrin  # noqa: E402

ZOOMS = [
    {"start": 2.0, "end": 6.0, "amount": 2.0, "mode": "auto"},
    {"start": 7.0, "end": 10.0, "amount": 1.6, "mode": {"manual": {"x": 0.3, "y": 0.4}}},
]
CLICK_AT_S = 4.0


def record(exe, base, click, seconds):
    rec = {"fixture": base, "click": click, "seconds": seconds, "recorder": exe, "settings_touched": "none",
           "wall_start": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}
    rec["wake"] = ptrin.wake()
    if not rec["wake"]["after"].get("awake"):
        print("MKPTR NOT RECORDED: the pointer is not awake " + json.dumps(rec["wake"]), flush=True)
        return 3, rec
    shutil.rmtree(base, ignore_errors=True)
    stim = None
    if ptrin.WIN and os.path.exists(os.path.join(HERE, "stim.py")):
        stim = subprocess.Popen([sys.executable, os.path.join(HERE, "stim.py"), "--scene", "motion", "--out", r"C:\rig\tmp\stim-mp", "--duration", "45"])
        time.sleep(3)
    try:
        arr = subprocess.run([exe, "targets", "screens", "--format", "json"], capture_output=True, text=True, timeout=120).stdout
        arr = json.loads(arr[arr.index("["):])
        sid = str(([s for s in arr if s.get("primary")] or arr)[0]["id"])
        errlog = open(base.rstrip("\\/") + ".record.log", "w", encoding="utf-8", errors="replace")
        p = subprocess.Popen([exe, "record", "start", "--screen", sid, "--mode", "studio", "--fps", "30", "--duration", str(seconds),
                              "--path", base, "--format", "json"], stdout=subprocess.PIPE, stderr=errlog, stdin=subprocess.DEVNULL, text=True)
        mover = None
        for line in p.stdout:
            try:
                ev = json.loads(line.strip() or "{}")
            except ValueError:
                continue
            if ev.get("type") == "started" and mover is None:
                rec["recorder_started_wall"] = time.time()
                mover = ptrin.Mover(click_at=CLICK_AT_S if click == "one" else None).start()
        p.wait()
        errlog.close()
        rec["recorder_exit"] = p.returncode
        rec["recorder_stderr_tail"] = open(base.rstrip("\\/") + ".record.log", encoding="utf-8", errors="replace").read()[-300:]
        rec["mover"] = mover.stop() if mover else None
    finally:
        if stim:
            stim.terminate()
    rec["state_after"] = ptrin.state()
    counts = ptrin.cursor_counts(base)
    rec["cursor"] = counts
    want = counts["moves"] > 0 and ((click == "none" and counts["click_events"] == 0) or (click == "one" and counts["held_clicks"] == 1 and counts["click_events"] == 2))
    rec["holds_what_was_asked"] = bool(want) and rec.get("recorder_exit") == 0
    return (0 if rec["holds_what_was_asked"] else 4), rec


def derive(base, out, blur_off):
    cfg = json.load(open(os.path.join(base, "project-config.json")))
    tl = cfg.get("timeline") or {"segments": [{"recordingSegment": 0, "timescale": 1.0, "start": 0.0, "end": 12.0}]}
    tl["zoomSegments"] = ZOOMS
    cfg["timeline"] = tl
    if blur_off:
        cfg["screenMotionBlur"] = 0.0
        cfg.setdefault("cursor", {})["motionBlur"] = 0.0
    shutil.rmtree(out, ignore_errors=True)
    shutil.copytree(base, out)
    json.dump(cfg, open(os.path.join(out, "project-config.json"), "w"), indent=1)
    print("MKPTR wrote", out, "from", base, "screenMotionBlur", cfg.get("screenMotionBlur"), "cursor.motionBlur", (cfg.get("cursor") or {}).get("motionBlur"),
          "zoom segments", len(ZOOMS), flush=True)


if __name__ == "__main__":
    a = sys.argv[1:]
    if len(a) >= 4 and a[0] == "record" and a[3] in ("none", "one"):
        rc, rec = record(a[1], a[2], a[3], int(a[4]) if len(a) > 4 else 12)
        json.dump(rec, open(a[2].rstrip("\\/") + ".fixture.json", "w"), indent=1)
        c = rec.get("cursor") or {}
        m = rec.get("mover") or {}
        print(f"MKPTR {'OK' if rc == 0 else 'NOT AS ASKED (exit %d)' % rc} {a[2]} click={a[3]}: recorder exit {rec.get('recorder_exit')}; cursor file moves {c.get('moves')}, "
              f"click events {c.get('click_events')}, held clicks {c.get('held_clicks')}, shapes {c.get('shapes')}, clicks ms {c.get('clicks_ms')}; "
              f"sent: {m.get('moves_accepted')} moves ({m.get('input')}), press {m.get('press')}, release {m.get('release')}; "
              f"pointer before the wake {json.dumps(rec['wake']['before'])}, after {json.dumps(rec['wake']['after'])}; settings touched: none", flush=True)
        sys.exit(rc)
    elif len(a) >= 3 and a[0] == "derive":
        derive(a[1], a[2], "--blur-off" in a)
    else:
        sys.exit(__doc__)
