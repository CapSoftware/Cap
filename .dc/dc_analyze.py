"""dc_analyze.py <row dir> <ffmpeg> <rc> <hung>: one row's facts. Per note: the microphone
track's tones over time (A = BlackHole 2ch, B = 16ch, C = 64ch, '.' = silence), the silent holes
inside it, the warning lines shown, the moves and picks; for the row: panics, the kind lookups
that answered None, and whether the app still ran audio input after the last note stopped."""
import glob, json, math, os, re, struct, subprocess, sys
from datetime import datetime

R, FF, RC, HUNG = sys.argv[1], sys.argv[2], sys.argv[3], sys.argv[4]
name = os.path.basename(R)
ansi = re.compile(r"\x1b\[[0-9;]*m")
lines = []
for f in sorted(glob.glob(os.path.join(R, "logs", "*"))) + [os.path.join(R, "app.err")]:
    try:
        lines += [ansi.sub("", l) for l in open(f, errors="replace").read().splitlines()]
    except OSError:
        pass


def ts(line):
    m = re.search(r"(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)", line)
    if not m:
        return None
    s = m.group(1)
    if "." in s:
        h, fr = s.split(".")
        s = h + "." + fr[:6]
    try:
        return datetime.fromisoformat(s + "+00:00").timestamp()
    except ValueError:
        return None


rec = [(ts(l), l) for l in lines if "CAP_GPUI_AUTO_MEETING: recording" in l]
stops = [ts(l) for l in lines if "CAP_GPUI_AUTO_MEETING: stopped" in l]
t0 = rec[0][0] if rec else None
fin = next((ts(l) for l in lines if "dc: all notes finished" in l), None)
panics = [l for l in lines if "panicked" in l or "SIGSEGV" in l or "fatal runtime" in l]
lookups = [l for l in lines if "dc: input kind lookup" in l]
none_lookups = [l for l in lookups if "kind=None" in l]
KEYS = ("lid-closed move did not open", "microphone's health", "meeting health line", "microphone moves", "lid is closed", "the lid at", "picked microphone did not open",
        "AUTO_MEETING: picked", "reopening the meeting", "looked at the microphones", "microphone's kind",
        "stopped and no other input", "microphone input failed", "dc: start", "dc: lid read", "meeting microphone tap",
        "could not be opened", "AUTO_MEETING: recording", "AUTO_MEETING: stopped", "AUTO_MEETING: drained", "ERROR")
print(f"--- {name}: rc={RC} hung={HUNG} notes={len(rec)} panics={len(panics)} kind lookups={len(lookups)} (None {len(none_lookups)})")
for p in panics[:5]:
    print("  PANIC " + p.strip()[-300:])
ev = []
for l in lines:
    if any(k in l for k in KEYS) and "dc: input kind lookup" not in l:
        t = ts(l)
        rel = f"{t - t0:+7.2f}s" if (t and t0) else "      ?"
        msg = l.strip()
        msg = re.sub(r"^\S+\s+(INFO|WARN|ERROR|DEBUG)\s+", r"\1 ", msg)
        ev.append(f"  {rel} {msg[-200:]}")
lim = int(os.environ.get("DC_EVENTS", "60"))
for e in ev[:lim]:
    print(e)
if len(ev) > lim:
    print(f"  ... {len(ev) - lim} more events")
marks = os.path.join(R, "marks.txt")
if os.path.exists(marks) and t0:
    acts = []
    for l in open(marks).read().splitlines():
        p = l.split(" ", 1)
        if len(p) == 2 and p[1] not in ("launch",):
            acts.append(f"{int(p[0]) / 1000 - t0:+.2f} {p[1]}")
    print("  actions: " + "; ".join(acts[:40]) + (f" ... (+{len(acts) - 40})" if len(acts) > 40 else ""))

RATE = 16000
N = RATE // 100


def goertzel(frame, freq):
    w = 2 * math.pi * freq / RATE
    c = 2 * math.cos(w)
    s1 = s2 = 0.0
    for v in frame:
        s0 = v + c * s1 - s2
        s2, s1 = s1, s0
    return math.sqrt(max(s1 * s1 + s2 * s2 - c * s1 * s2, 0.0)) / len(frame)


def track(doc):
    files = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
    if not files:
        return None
    pcm = b""
    for f in files:
        pcm += subprocess.run([FF, "-v", "error", "-i", f, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
                              capture_output=True).stdout
    x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
    labels = []
    for i in range(0, len(x) - N, N):
        fr = x[i:i + N]
        rms = math.sqrt(sum(v * v for v in fr) / N)
        if rms < 1e-3:
            labels.append(".")
            continue
        g = {k: goertzel(fr, f) for k, f in (("A", 500), ("B", 1500), ("C", 1000))}
        best = max(g, key=g.get)
        others = [v for k, v in g.items() if k != best]
        labels.append(best if g[best] > 3 * max(others) else "M")
    return labels, len(files)


summary = {}
try:
    summary = json.load(open(os.path.join(R, "summary.json")))
except Exception:
    pass
cycles = sorted(glob.glob(os.path.join(R, "summary.json.c*.json")), key=lambda p: int(p.rsplit(".c", 1)[1].split(".")[0]))
for c in cycles:
    s = json.load(open(c))
    cyc = s.get("cycle")
    bs = (s.get("beforeStop") or {}).get("active") or {}
    mic = bs.get("mic") or {}
    t_start = rec[cyc][0] if cyc is not None and cyc < len(rec) else None
    t_stop = stops[cyc] if cyc is not None and cyc < len(stops) else None
    length = f"{t_stop - t_start:.2f}s" if (t_start and t_stop) else "?"
    out = track(s.get("docDir"))
    head = f"  note {cyc}: started {t_start - t0:+.2f}s length {length} health at Stop={mic.get('health')}" if (t_start and t0) else f"  note {cyc}:"
    if out is None:
        print(head + " | NO MIC AUDIO")
        continue
    labels, nfiles = out
    segs = []
    for i, l in enumerate(labels):
        if segs and segs[-1][0] == l:
            segs[-1][2] = i + 1
        else:
            segs.append([l, i, i + 1])
    shown = [f"{l}{a * 10}-{b * 10}" for l, a, b in segs if (b - a) >= 3 or l not in ".M"]
    played = [i for i, l in enumerate(labels) if l not in ".M"]
    holes = []
    if played:
        lo, hi = played[0], played[-1]
        holes = [(a * 10, (b - a) * 10) for l, a, b in segs if l == "." and a > lo and b <= hi and (b - a) >= 5]
    print(head + f" | audio {len(labels) * 10} ms in {nfiles} file(s), first sound {played[0] * 10 if played else None} ms")
    print("    tones: " + " ".join(shown[:30]) + (" ..." if len(shown) > 30 else ""))
    if holes:
        print("    HOLES (>=50 ms inside the played stretch): " + ", ".join(f"{a}+{d}ms" for a, d in holes[:12]))
probe = os.path.join(R, "probe.txt")
if os.path.exists(probe):
    pts = []
    for l in open(probe).read().splitlines():
        p = l.split()
        if len(p) == 2:
            pts.append((int(p[0]) / 1000, int(p[1])))
    if fin:
        after = [(t - fin, v) for t, v in pts if t > fin]
        on_late = [t for t, v in after if v == 1 and t > 2.0]
        first_off = next((t for t, v in after if v == 0), None)
        last_stop = stops[-1] if stops else None
        print(f"  mic after the last Stop: probe samples {len(after)} after all notes finished, first off {first_off if first_off is None else f'{first_off:+.2f}s'}, "
              + ("MIC STILL ON " + f"{len(on_late)} samples >2 s after finish" if on_late else "off"))
        if last_stop:
            during = [v for t, v in pts if last_stop < t < fin]
            print(f"  (last Stop to finish {fin - last_stop:.2f}s; input on in {sum(during)}/{len(during)} samples then)")
    else:
        print("  mic after the last Stop: no 'all notes finished' line" + (f"; last probe value {pts[-1][1]}" if pts else ""))

# Observers: an independent sox reader per device; for every hole, whether that device was silent too.
obs = {}
for k in "ABC":
    w = os.path.join(R, f"obs{k}.wav")
    t = os.path.join(R, f"obs{k}.t0")
    if os.path.exists(w) and os.path.exists(t):
        pcm = subprocess.run([FF, "-v", "error", "-i", w, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"], capture_output=True).stdout
        y = struct.unpack(f"<{len(pcm) // 4}f", pcm)
        lab = []
        for i in range(0, len(y) - N, N):
            fr = y[i:i + N]
            lab.append(math.sqrt(sum(v * v for v in fr) / N) >= 1e-3)
        obs[k] = (int(open(t).read()) / 1000, lab)
if obs:
    for k, (t0o, lab) in obs.items():
        silent = [i for i, v in enumerate(lab) if not v]
        runs = []
        for i in silent:
            if runs and runs[-1][1] == i:
                runs[-1][1] = i + 1
            else:
                runs.append([i, i + 1])
        big = [(a, b) for a, b in runs if b - a >= 5]
        rel = (lambda i: f"{t0o + i / 100 - t0:+.2f}s") if t0 else (lambda i: str(i))
        print(f"  observer {k}: {len(lab) * 10} ms, silent runs >=50 ms: " + (", ".join(f"{rel(a)}+{(b - a) * 10}ms" for a, b in big[:12]) or "none"))
