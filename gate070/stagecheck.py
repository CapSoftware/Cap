#!/usr/bin/env python3
"""stagecheck.py t4|ng HEAD_EXE: the stage-time checks on a box (no gate row is run). Run with python -I.

1. No script in C:\\rig\\x is named like a stdlib module (it would shadow the real one for xbench and stim).
2. Every file the rows need is there: scripts, both CLIs, ffmpeg and ffprobe, both new-recording configs, fixtures.
3. dxcompiler.dll, dxil.dll and the FFmpeg DLLs sit beside the head exe.
4. psutil and pygame import (in normal mode, from C:\\rig\\x, the way the rows run).
5. What each CLI prints for --version; the display adapters Windows lists; free disk.
6. One head export of the 1.5 s fixture full15.cap at debug level, over SSH: the adapter, DXC and decoder lines.
   "Using bundled DXC" is required. The adapter and decoder seen from an SSH session are listed only: R0 repeats
   the export in the console session and is the judge.
Last line "STAGECHECK OK" or "STAGECHECK FAIL: reasons"."""
import glob, os, re, shutil, subprocess, sys

box, head = sys.argv[1], sys.argv[2]
X = r"C:\rig\x"
V063 = r"C:\rig\bins\063\cap-cli.exe"
why, warn = [], []


def run(cmd, timeout=120, cwd=None):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, errors="replace", timeout=timeout, cwd=cwd)
        return r.returncode, (r.stdout + r.stderr).strip()
    except subprocess.TimeoutExpired:
        return "timeout", ""
    except OSError as e:
        return "oserror", str(e)


shadow = sorted(f for f in os.listdir(X) if f.lower().endswith(".py") and f[:-3].lower() in sys.stdlib_module_names)
print("stdlib-named scripts in C:\\rig\\x:", shadow or "none")
if shadow:
    why.append("scripts named like stdlib modules in C:\\rig\\x: " + " ".join(shadow))

need = [os.path.join(X, f) for f in ("xbench.py", "analyze.py", "stim.py", "setres.py", "exptime7.py", "mkproj.py", "mkdeco.py",
                                     "mkdamage.py", "mkmotion.py", "stoploop.py", "r0check.py", "r3past.py", "held-frame.py",
                                     "g070.cmd", "newcfg-v063.json", "newcfg-head.json")]
need += [V063, head, r"C:\rig\ff\ffmpeg.exe", r"C:\rig\ff\ffprobe.exe", r"C:\Python312\python.exe"]
need += [os.path.join(r"C:\rig\fx070\fx", p + ".cap", "project-config.json") for p in ("full15", "startpast", "start30")]
missing = [p for p in need if not os.path.exists(p)]
print("files needed:", len(need), "missing:", missing or "none")
if missing:
    why.append("missing: " + " ".join(missing))

folder = os.path.dirname(head)
dxc = [n for n in ("dxcompiler.dll", "dxil.dll") if os.path.isfile(os.path.join(folder, n))]
ff = sorted(os.path.basename(p) for p in glob.glob(os.path.join(folder, "av*.dll")) + glob.glob(os.path.join(folder, "sw*.dll")))
print(f"beside the head exe ({folder}): {' '.join(dxc) or 'NO DXC DLLs'}; FFmpeg DLLs {len(ff)}: {' '.join(ff)}")
if len(dxc) != 2:
    why.append("dxcompiler.dll or dxil.dll is not beside the head exe")
if not any(n.startswith("avcodec") for n in ff):
    why.append("no FFmpeg DLLs beside the head exe")
ref = os.path.dirname(V063)
print("beside the 0.6.3 CLI:", " ".join(n for n in ("dxcompiler.dll", "dxil.dll") if os.path.isfile(os.path.join(ref, n))) or "no DXC DLLs",
      "(listed only)")

rc, text = run([sys.executable, "-c", "import psutil, pygame; print('psutil', psutil.__version__, 'pygame', pygame.version.ver)"], cwd=X)
print("python modules:", text.splitlines()[-1] if text else f"exit {rc}")
if rc != 0:
    why.append("psutil or pygame does not import")

for name, exe in (("v063", V063), ("head", head)):
    rc, text = run([exe, "--version"], 60)
    print(f"{name} --version: {text.splitlines()[0] if text else '(nothing)'} (exit {rc})")
    if name == "head" and rc != 0:
        why.append(f"head --version exit {rc}")

rc, text = run(["powershell", "-NoProfile", "-Command",
                "Get-CimInstance Win32_VideoController | ForEach-Object { $_.Name + ' | driver ' + $_.DriverVersion }"], 60)
print("display adapters:", "; ".join(l.strip() for l in text.splitlines() if l.strip()) or f"(exit {rc})")
if box == "t4" and "nvidia" not in text.lower():
    warn.append("no NVIDIA adapter listed on the GPU box")
free = shutil.disk_usage("C:\\").free / 1e9
print(f"free disk C: {free:.1f} GB")
if free < 15:
    why.append(f"only {free:.1f} GB free on C:")

fx = r"C:\rig\fx070\fx\full15.cap"
if os.path.isdir(fx) and os.path.isfile(head):
    work, mp4 = r"C:\rig\tmp\stagecheck.cap", r"C:\rig\tmp\stagecheck.mp4"
    os.makedirs(r"C:\rig\tmp", exist_ok=True)
    shutil.rmtree(work, ignore_errors=True)
    if os.path.exists(mp4):
        os.remove(mp4)
    shutil.copytree(fx, work)
    rc, text = run([head, "--log-level", "debug", "export", work, "--output", mp4], 300)
    lines = re.sub(r"\x1b\[[0-9;]*m", "", text).splitlines()

    def first(test):
        return next((l.strip()[:260] for l in lines if test(l)), None)

    adapter = first(lambda l: "adapter_name=" in l)
    dxcline = first(lambda l: "Using bundled DXC" in l or "Bundled DXC unavailable" in l or "bundled DXC failed" in l)
    decoder = first(lambda l: " using " in l and " decoder" in l and "Video '" in l)
    size = os.path.getsize(mp4) if os.path.exists(mp4) else 0
    print(f"head export of full15 over SSH: exit {rc}, {size} bytes")
    print("  adapter:", adapter)
    print("  dxc:", dxcline)
    print("  decoder:", decoder)
    if not dxcline or "Using bundled DXC" not in dxcline:
        why.append("the head export does not say Using bundled DXC")
    if not size:
        warn.append(f"the head export over SSH wrote no file (exit {rc}); R0 in the console session decides")
    if box == "t4" and adapter and "Microsoft Basic Render Driver" in adapter:
        warn.append("software adapter seen from the SSH session on the GPU box; R0 in the console session decides")
    shutil.rmtree(work, ignore_errors=True)
for w in warn:
    print("WARN:", w)
print("STAGECHECK OK" if not why else "STAGECHECK FAIL: " + "; ".join(why))
sys.exit(1 if why else 0)
