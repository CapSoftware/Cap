"""dup.py <row dir> <ffmpeg>: does the note's own microphone track hold what was played once, or twice?
Played: a 1037 Hz sine with the first 100 ms of every second silent (tick.py). From the track, at 16 kHz:
- its length against the note's length (written twice one after the other = about 2x from the step on);
- the silences: where each begins (ms into the track) and how long it is. Played once, they are 1000 ms apart
  and 100 ms long. Twice in a row: 2000 ms apart and 200 ms long, or two per second;
- per second: level (dBFS) and the share of it that is the 1037 Hz sine, from 50 ms pieces (a clean sine is
  about 1.0; a batch written twice breaks the phase and pulls it down; two copies summed raise the level 6 dB).
Before = seconds 1-5 of the track, after = from second 12. The second reader's recording of the same device
(opened 14 s in) gets the same figures: it says what the device really carried."""
import glob, json, math, os, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
RATE = 16000
FREQ = 1037


def pcm(path):
    raw = subprocess.run([FF, "-v", "error", "-i", path, "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"],
                         capture_output=True).stdout
    return struct.unpack(f"<{len(raw) // 4}f", raw)


def rms(frame):
    return math.sqrt(sum(v * v for v in frame) / len(frame)) if frame else 0.0


def share(frame):
    w = 2 * math.pi * FREQ / RATE
    c = 2 * math.cos(w)
    s1 = s2 = 0.0
    for v in frame:
        s0 = v + c * s1 - s2
        s2, s1 = s1, s0
    g = math.sqrt(max(s1 * s1 + s2 * s2 - c * s1 * s2, 0.0)) / len(frame)
    r = rms(frame)
    return g * math.sqrt(2) / r if r > 1e-5 else None


def median(values):
    values = sorted(v for v in values if v is not None)
    return values[len(values) // 2] if values else None


def figures(x, label):
    n10 = RATE // 100
    loud = [rms(x[i:i + n10]) > 3e-3 for i in range(0, len(x) - n10 + 1, n10)]
    gaps = []
    i = 0
    while i < len(loud):
        if not loud[i]:
            j = i
            while j < len(loud) and not loud[j]:
                j += 1
            gaps.append((i * 10, (j - i) * 10))
            i = j
        else:
            i += 1
    inner = [(a, d) for a, d in gaps if d >= 30 and a > 0 and a + d < len(loud) * 10]
    print(f"  dup {label}: silences (start ms / length ms): " + (", ".join(f"{a}/{d}" for a, d in inner) or "none"))
    n50 = RATE // 20
    per_second = []
    for s in range(len(x) // RATE):
        sec = x[s * RATE:(s + 1) * RATE]
        pieces = [sec[k:k + n50] for k in range(0, RATE, n50)]
        loud_pieces = [p for p in pieces if rms(p) > 3e-3]
        level = 20 * math.log10(max(rms([v for p in loud_pieces for v in p]), 1e-9)) if loud_pieces else -180.0
        per_second.append((level, median([share(p) for p in loud_pieces])))
    print(f"  dup {label}: per second, dBFS/sine share: "
          + " ".join(f"{d:.0f}/{'-' if p is None else format(p, '.2f')}" for d, p in per_second))
    return inner, per_second


def window(inner, per_second, lo, hi):
    part = per_second[lo:hi]
    starts = [a for a, _ in inner if lo * 1000 <= a < hi * 1000]
    apart = [b - a for a, b in zip(starts, starts[1:])]
    lengths = [d for a, d in inner if lo * 1000 <= a < hi * 1000]
    level = median([d for d, _ in part])
    return (level, median([p for _, p in part]), median(apart), median(lengths), len(starts))


try:
    s = json.load(open(os.path.join(R, "summary.json")))
except Exception as e:
    print(f"  dup: no summary ({e})")
    sys.exit(0)
doc = s.get("docDir")
tracks = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
if not tracks:
    tracks = sorted(glob.glob(os.path.join(R, "data", "**", "you*.ogg"), recursive=True))
if not tracks:
    print("  dup: no mic track")
    sys.exit(0)
x = ()
for t in tracks:
    x += pcm(t)
note_s = (s.get("durationMs") or 0) / 1000
track_s = len(x) / RATE
print(f"  dup: track {track_s:.2f} s in {len(tracks)} file(s), note {note_s:.2f} s, "
      f"track/note {track_s / note_s if note_s else 0:.2f}")
inner, per_second = figures(x, "track")
end = len(per_second)
for label, lo, hi in (("before (s 1-5)", 1, 5), (f"after (s 12-{end})", 12, end)):
    level, tone, apart, length, count = window(inner, per_second, lo, hi)
    if level is None:
        print(f"  dup {label}: nothing")
        continue
    print(f"  dup {label}: level {level:.1f} dBFS, sine share {'-' if tone is None else format(tone, '.2f')}, "
          f"{count} silences, median {apart} ms apart, median {length} ms long")
obs = os.path.join(R, "obs16.wav")
if os.path.exists(obs):
    o = pcm(obs)
    oi, ops = figures(o, "second reader")
    level, tone, apart, length, count = window(oi, ops, 0, len(ops))
    if level is not None:
        print(f"  dup second reader: level {level:.1f} dBFS, sine share {'-' if tone is None else format(tone, '.2f')}, "
              f"{count} silences, median {apart} ms apart, median {length} ms long")
else:
    print("  dup second reader: no recording")
cs = ((s.get("beforeStop") or {}).get("captureStats") or {}).get("mic") or {}
if cs:
    print(f"  dup mic capture stats: {json.dumps(cs, sort_keys=True)}")
