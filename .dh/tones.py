"""tones.py <row dir> <ffmpeg>: the note's own microphone track, 10 ms frames: which tone it carries
(A = 500 Hz, played into BlackHole 2ch; B = 1500 Hz, into BlackHole 16ch) or silence. Prints the
segments, where A ends and B begins, and every silent run inside the played stretch."""
import glob, json, math, os, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
if len(sys.argv) > 3:
    doc = sys.argv[3]
    files = [doc] if os.path.exists(doc) else []
else:
    s = json.load(open(os.path.join(R, "summary.json")))
    doc = s.get("docDir")
    files = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
if not files:
    print(f"  tones: no mic audio in {doc}")
    sys.exit(0)
RATE = 16000
pcm = b""
for f in files:
    pcm += subprocess.run([FF, "-v", "error", "-i", f, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
                          capture_output=True).stdout
x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
N = RATE // 100


def goertzel(frame, freq):
    w = 2 * math.pi * freq / RATE
    c = 2 * math.cos(w)
    s1 = s2 = 0.0
    for v in frame:
        s0 = v + c * s1 - s2
        s2, s1 = s1, s0
    return math.sqrt(max(s1 * s1 + s2 * s2 - c * s1 * s2, 0.0)) / len(frame)


labels = []
for i in range(0, len(x) - N, N):
    fr = x[i:i + N]
    rms = math.sqrt(sum(v * v for v in fr) / N)
    if rms < 1e-3:
        labels.append(".")
        continue
    a, b = goertzel(fr, 500), goertzel(fr, 1500)
    labels.append("A" if a > 3 * b else "B" if b > 3 * a else "M")
segs = []
for i, l in enumerate(labels):
    if segs and segs[-1][0] == l:
        segs[-1][2] = i + 1
    else:
        segs.append([l, i, i + 1])
print(f"  tones: {len(labels) * 10} ms of mic audio in {len(files)} file(s)")
print("  segments: " + ", ".join(f"{l} {a * 10}-{b * 10} ms" for l, a, b in segs if b - a >= 3 or l != "."))
played = [i for i, l in enumerate(labels) if l != "."]
if played:
    lo, hi = played[0], played[-1]
    runs = [(a, b) for l, a, b in segs if l == "." and a > lo and b <= hi]
    print(f"  silent runs inside the played stretch ({lo * 10}-{hi * 10} ms): "
          + (", ".join(f"{a * 10}-{b * 10} ms ({(b - a) * 10} ms)" for a, b in runs) or "none"))
    lastA = max((i for i, l in enumerate(labels) if l == "A"), default=None)
    firstB = min((i for i, l in enumerate(labels) if l == "B"), default=None)
    print(f"  last A frame: {None if lastA is None else lastA * 10} ms, first B frame: {None if firstB is None else firstB * 10} ms"
          + (f", A->B gap {(firstB - lastA - 1) * 10} ms" if lastA is not None and firstB is not None and firstB > lastA else ""))
