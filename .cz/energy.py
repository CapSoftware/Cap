"""energy.py <row dir> <ffmpeg>: the note's microphone track as RMS per 250 ms (dBFS), and the same for
the speech file as it was played, aligned on the play log, so missing stretches show side by side."""
import glob, json, math, os, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
s = json.load(open(os.path.join(R, "summary.json")))
doc = s.get("docDir")
files = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
if not files:
    print("  energy: no mic audio")
    sys.exit(0)
RATE = 16000
pcm = b""
for f in files:
    pcm += subprocess.run([FF, "-v", "error", "-i", f, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
                          capture_output=True).stdout
x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
W = RATE // 4


def db(fr):
    if not fr:
        return -120.0
    r = math.sqrt(sum(v * v for v in fr) / len(fr))
    return 20 * math.log10(r) if r > 0 else -120.0


cells = [db(x[i:i + W]) for i in range(0, len(x), W)]
print("  mic dBFS per 250 ms: " + " ".join(f"{c:.0f}" for c in cells))
# The same stretch of the source as it was played (speech2.wav from position 0).
src = os.path.join(os.path.dirname(R), "audio", "speech2.wav")
if os.path.exists(src):
    raw = subprocess.run([FF, "-v", "error", "-i", src, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
                         capture_output=True).stdout
    y = struct.unpack(f"<{len(raw) // 4}f", raw)
    plan = [l.split() for l in open(os.path.join(R, "plan.txt")).read().splitlines() if l.strip()]
    t0 = float(plan[0][0])
    start = next((float(p[0]) - t0 for p in plan if p[1].startswith("say")), 0.0)
    pad = int(start * 4)
    srccells = [-120.0] * pad + [db(y[i:i + W]) for i in range(0, len(y), W)]
    print("  played dBFS per 250 ms (from the recording line): " + " ".join(f"{c:.0f}" for c in srccells[:len(cells)]))
    print("  play log: " + ", ".join(f"{float(p[0]) - t0:+.2f} {' '.join(p[1:])}" for p in plan[1:]))
