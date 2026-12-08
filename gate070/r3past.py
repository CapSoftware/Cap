#!/usr/bin/env python3
"""r3past.py OUT_DIR FX_DIR NAME=CLI_EXE ...

R3 of the gate: the past-the-end export row, as RELEASE-GATE-063-ROW.md (Windows GPU box only).
FX_DIR holds full15.cap, startpast.cap and start30.cap (from fx-063row.tgz). Each build gets its own copy of the
three projects and runs, one at a time and in the order full15, startpast, start30:

    <cli> export <copy>\\<p>.cap -o OUT\\<b>_<p>.mp4 --fps 30 --resolution 1920x1080 --quality maximum --log-level debug

with stderr to OUT\\<b>_<p>.log, a 120 s timeout each, and one line per export in OUT\\exits.txt:
    <b> <p> exit <code> bytes <n>
Then OUT\\logcheck.txt (the adapter, DXC and decoder lines the row needs, and the "MediaFoundation seek failed"
count per log) and OUT\\judge.txt (held-frame.py: frames, mean level, nearest reference frame; needs ffmpeg on PATH).
Nothing is retried and no flag is swapped: a CLI that refuses the flags shows as its exit code and its log."""
import os, re, shutil, subprocess, sys

out, fx = sys.argv[1], sys.argv[2]
builds = [x.split("=", 1) for x in sys.argv[3:]]
here = os.path.dirname(os.path.abspath(__file__))
os.makedirs(out, exist_ok=True)
ANSI = re.compile(r"\x1b\[[0-9;]*m")
PROJECTS = ("full15", "startpast", "start30")
exits = os.path.join(out, "exits.txt")
open(exits, "w").close()
for b, cli in builds:
    copy = os.path.join(out, "work", b)
    shutil.rmtree(copy, ignore_errors=True)
    os.makedirs(copy)
    for p in PROJECTS:
        shutil.copytree(os.path.join(fx, p + ".cap"), os.path.join(copy, p + ".cap"))
    for p in PROJECTS:
        mp4 = os.path.join(out, f"{b}_{p}.mp4")
        if os.path.exists(mp4):
            os.remove(mp4)
        cmd = [cli, "export", os.path.join(copy, p + ".cap"), "-o", mp4, "--fps", "30", "--resolution", "1920x1080",
               "--quality", "maximum", "--log-level", "debug"]
        with open(os.path.join(out, f"{b}_{p}.log"), "wb") as err, open(os.path.join(out, f"{b}_{p}.out"), "wb") as std:
            proc = subprocess.Popen(cmd, stdout=std, stderr=err)
            try:
                code = proc.wait(timeout=120)
            except subprocess.TimeoutExpired:
                subprocess.run(["taskkill", "/F", "/T", "/PID", str(proc.pid)], capture_output=True)
                try:
                    proc.wait(timeout=20)
                except subprocess.TimeoutExpired:
                    pass
                code = "timeout120"
        size = os.path.getsize(mp4) if os.path.exists(mp4) else ""
        line = f"{b} {p} exit {code} bytes {size}"
        open(exits, "a").write(line + "\n")
        print(line, flush=True)

with open(os.path.join(out, "logcheck.txt"), "w", encoding="utf-8") as f:
    for b, _ in builds:
        for p in PROJECTS:
            text = ANSI.sub("", open(os.path.join(out, f"{b}_{p}.log"), encoding="utf-8", errors="replace").read())
            lines = text.splitlines()
            need = {"adapter": "adapter_name", "dxc": "Using bundled DXC", "decoder": "MediaFoundation (hardware) decoder"}
            got = {k: next((l.strip()[:260] for l in lines if n in l), None) for k, n in need.items()}
            seek = sum("MediaFoundation seek failed" in l for l in lines)
            soft = bool(got["adapter"]) and "Microsoft Basic Render Driver" in got["adapter"]
            valid = all(got.values()) and not soft
            f.write(f"{b} {p}: {'row valid' if valid else 'ROW VOID'}; seek failed lines {seek}; log lines {len(lines)}\n")
            for k in need:
                f.write(f"    {k}: {got[k]}\n")
            tail = [l.strip()[:260] for l in lines if "rror" in l][-3:]
            for l in tail:
                f.write(f"    error line: {l}\n")

with open(os.path.join(out, "judge.txt"), "w", encoding="utf-8") as f:
    for b, _ in builds:
        ref = os.path.join(out, f"{b}_full15.mp4")
        for p in PROJECTS:
            exp = os.path.join(out, f"{b}_{p}.mp4")
            if not (os.path.exists(ref) and os.path.exists(exp) and os.path.getsize(exp) > 0):
                f.write(f"{b} {p}: not judged (no file)\n")
                continue
            r = subprocess.run([sys.executable, "-I", os.path.join(here, "held-frame.py"), ref, exp], capture_output=True, text=True)
            got = [l for l in r.stdout.splitlines() if l.strip()]
            if r.returncode != 0 or not got:
                f.write(f"{b} {p}: not judged (held-frame exit {r.returncode}: {r.stderr.strip()[-160:]})\n")
                continue
            f.write(f"{b} {p}: {got[0]}\n")
            for l in got[1:]:
                f.write(f"    {l}\n")
print(open(os.path.join(out, "logcheck.txt"), encoding="utf-8").read())
print(open(os.path.join(out, "judge.txt"), encoding="utf-8").read())
print("R3PAST_DONE")
