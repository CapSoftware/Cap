#!/usr/bin/env python3
"""r0check.py t4|ng OUT_DIR V063_EXE HEAD_EXE PROJECT.cap

R0 of the gate: the rig check that every other row depends on.
1. dxcompiler.dll and dxil.dll (and the FFmpeg DLLs) sit beside the head exe.
2. One head export of PROJECT at --log-level debug. Its log must show the adapter name,
   "Using bundled DXC" and the decoder line. The three lines are the first three lines of OUT_DIR\\r0.txt.
3. What each CLI prints for its version (the head's commit comes from the staged artifact: the CLI prints none).
The same export is run once with the 0.6.3 CLI for reference (its lines are listed, not judged).
Pass on t4: DLLs there, bundled DXC, a hardware adapter, the MediaFoundation (hardware) decoder, a file written.
Pass on ng (no GPU): DLLs there, bundled DXC, an adapter line and a decoder line, a file written.
Last line of r0.txt: "R0 PASS" or "R0 FAIL: reasons". Exit code 0 or 1."""
import glob, json, os, re, shutil, subprocess, sys

box, out, v063, head, proj = sys.argv[1:6]
os.makedirs(out, exist_ok=True)
ANSI = re.compile(r"\x1b\[[0-9;]*m")
SOFT = ("Microsoft Basic Render Driver", "llvmpipe", "SwiftShader")
tmp = r"C:\rig\tmp"
os.makedirs(tmp, exist_ok=True)


def run(cmd, timeout):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, errors="replace", timeout=timeout)
        return r.returncode, r.stdout + r.stderr
    except subprocess.TimeoutExpired as e:
        return "timeout", ((e.stdout or b"").decode("utf-8", "replace") if isinstance(e.stdout, bytes) else (e.stdout or ""))
    except OSError as e:
        return "oserror", str(e)


def export(name, exe):
    work = os.path.join(tmp, f"r0-{name}.cap")
    mp4 = os.path.join(tmp, f"r0-{name}.mp4")
    shutil.rmtree(work, ignore_errors=True)
    if os.path.exists(mp4):
        os.remove(mp4)
    shutil.copytree(proj, work)
    rc, text = run([exe, "--log-level", "debug", "export", work, "--output", mp4], 900)
    text = ANSI.sub("", text)
    open(os.path.join(out, f"r0-{name}-export.log"), "w", encoding="utf-8").write(text)
    lines = text.splitlines()

    def first(*needles):
        for l in lines:
            if any(n in l for n in needles):
                return l.strip()[:300]
        return None

    res = {"rc": rc, "bytes": os.path.getsize(mp4) if os.path.exists(mp4) else 0,
           "adapter": first("adapter_name="), "dxc": first("Using bundled DXC", "Bundled DXC unavailable", "bundled DXC failed"),
           "decoder": next((l.strip()[:300] for l in lines if " using " in l and " decoder" in l and "Video '" in l), None)
           or first("FFmpeg decoder created", "MediaFoundation decoder created")}
    shutil.rmtree(work, ignore_errors=True)
    return res


folder = os.path.dirname(head)
dlls = {n: os.path.isfile(os.path.join(folder, n)) for n in ("dxcompiler.dll", "dxil.dll")}
ffmpeg_dlls = sorted(os.path.basename(p) for p in glob.glob(os.path.join(folder, "av*.dll")) + glob.glob(os.path.join(folder, "sw*.dll")))
h = export("head", head)
v = export("v063", v063)
why = []
for n, ok in dlls.items():
    if not ok:
        why.append(f"{n} is not beside the head exe")
if not any(n.startswith("avcodec") for n in ffmpeg_dlls):
    why.append("no FFmpeg DLLs beside the head exe")
if not h["dxc"] or "Using bundled DXC" not in h["dxc"]:
    why.append("the head log does not say Using bundled DXC")
if not h["adapter"]:
    why.append("no adapter line in the head log")
if not h["decoder"]:
    why.append("no decoder line in the head log")
if not h["bytes"]:
    why.append(f"the head export wrote no file (exit {h['rc']})")
if box == "t4":
    if h["adapter"] and any(s in h["adapter"] for s in SOFT):
        why.append("software adapter on the GPU box")
    if h["decoder"] and "MediaFoundation (hardware)" not in h["decoder"]:
        why.append("not the MediaFoundation (hardware) decoder on the GPU box")

ver = {}
for name, exe in (("head", head), ("v063", v063)):
    rc, text = run([exe, "--version"], 60)
    ver[name] = text.strip().splitlines()[0] if text.strip() else f"(exit {rc}, nothing printed)"
rc, vj = run([head, "version", "--format", "json"], 60)
try:
    vj = json.dumps({k: x for k, x in json.loads(vj[vj.index("{"):]).items() if k in ("name", "version", "distribution", "schemaVersion")})
except (ValueError, AttributeError):
    vj = f"(exit {rc}) {str(vj)[:160]}"
staged = []
root = os.path.dirname(folder)
for name in ("commit.txt", "manifest-check.txt", "sums-check.txt"):
    p = os.path.join(root, name)
    if os.path.isfile(p):
        t = open(p, encoding="utf-8", errors="replace").read().strip().splitlines()
        if t:
            staged.append(f"{name}: {t[-1][:200]}")

L = [f"adapter: {h['adapter']}", f"dxc: {h['dxc']}", f"decoder: {h['decoder']}",
     f"head export: exit {h['rc']}, {h['bytes']} bytes (log r0-head-export.log)",
     f"head folder {folder}: dxcompiler.dll {'yes' if dlls['dxcompiler.dll'] else 'NO'}, dxil.dll {'yes' if dlls['dxil.dll'] else 'NO'}, FFmpeg DLLs {len(ffmpeg_dlls)} ({' '.join(ffmpeg_dlls[:8])})",
     f"head --version: {ver['head']}", f"head version json: {vj}",
     "head commit: the CLI prints no revision; from the staged artifact: " + ("; ".join(staged) or "no commit.txt or manifest check beside bin"),
     f"v063 --version: {ver['v063']}",
     f"v063 export (reference, not judged): exit {v['rc']}, {v['bytes']} bytes; adapter: {v['adapter']}; dxc: {v['dxc']}; decoder: {v['decoder']}",
     f"box {box}",
     "R0 PASS" if not why else "R0 FAIL: " + "; ".join(why)]
open(os.path.join(out, "r0.txt"), "w", encoding="utf-8").write("\n".join(L) + "\n")
print("\n".join(L))
sys.exit(1 if why else 0)
