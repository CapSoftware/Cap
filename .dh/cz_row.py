"""cz_row.py <row dir>: one row's facts: when the mic health changed (s after recording started),
the mic kind and moves, the mic health at Stop, what the note holds (mic lines, speech ms)."""
import glob, json, os, re, sys
from datetime import datetime

R = sys.argv[1]
name = os.path.basename(R)
lines = []
for f in sorted(glob.glob(os.path.join(R, "logs", "*"))) + [os.path.join(R, "app.err")]:
    try:
        lines += open(f, errors="replace").read().splitlines()
    except OSError:
        pass
ansi = re.compile(r"\x1b\[[0-9;]*m")


def ts(line):
    m = re.search(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)", line)
    if not m:
        return None
    s = m.group(1)
    if "." in s:
        head, frac = s.split(".")
        s = head + "." + frac[:6]
    try:
        return datetime.fromisoformat(s + "+00:00").timestamp()
    except ValueError:
        return None


KEYS = ("microphone's health", "microphone's kind", "microphone moves", "lid", "built-in",
        "picked", "the meeting microphone", "drained", "SetInput", "microphone feed",
        "First audio callback", "Building stream", "health line", "Automatic picked", "signal", "closed lid", "heard a real", "backup", "a note heard", "lid-closed move")
t0 = None
events = []
for raw in lines:
    line = ansi.sub("", raw)
    t = ts(line)
    if "CAP_GPUI_AUTO_MEETING: recording" in line and t0 is None:
        t0 = t
        continue
    if any(k in line for k in KEYS):
        events.append((t, line.strip()[-230:]))
print(f"--- {name}")
for t, line in events[:70]:
    rel = f"{t - t0:+7.2f}s" if (t is not None and t0 is not None) else "      ?"
    print(f"  {rel}  {line}")
plan = os.path.join(R, "plan.txt")
if os.path.exists(plan):
    rows = [l.split() for l in open(plan).read().splitlines() if l.strip()]
    if rows:
        p0 = float(rows[0][0])
        print("  play (s after the recording line was seen): "
              + ", ".join(f"{float(r[0]) - p0:+.1f} {' '.join(r[1:])}" for r in rows[1:]))
try:
    s = json.load(open(os.path.join(R, "summary.json")))
except Exception as e:
    print(f"  summary: missing ({e})")
    sys.exit(0)
bs = (s.get("beforeStop") or {}).get("active") or {}
mic = bs.get("mic") or {}
mine = [u for u in s.get("utterances", []) if str(u.get("source", "")).lower() in ("mic", "you")]
print(f"  at Stop: mic health={mic.get('health')} level={mic.get('level')} | note: durationMs={s.get('durationMs')} "
      f"micSpeechMs={s.get('micSpeechMs')} utterances={s.get('utteranceCount')} mic lines={len(mine)}")
cs = ((s.get("beforeStop") or {}).get("captureStats") or {}).get("mic") or {}
if cs:
    keep = {k: v for k, v in cs.items() if any(w in k for w in ("padded", "skipped", "written", "dropped", "batches", "drift"))}
    print(f"  mic capture: {keep}")
sy = ((s.get("beforeStop") or {}).get("captureStats") or {}).get("system") or {}
if sy:
    print(f"  system capture: writtenMs={sy.get('writtenMs')} paddedMs={sy.get('paddedMs')} skippedMs={sy.get('skippedMs')}")
for u in mine[:15]:
    print(f"    [{u.get('startMs')}-{u.get('endMs')}] {u.get('text')}")
