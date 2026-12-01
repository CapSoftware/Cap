"""floors.py <out dir> <sox> <result>: synthetic microphone floors (48 kHz, 60 s, float) and what the
real-signal test sees in each (100 ms frames over the first 3 s after the first frame)."""
import math, os, random, struct, subprocess, sys

OUT, SOX, RES = sys.argv[1], sys.argv[2], sys.argv[3]
RATE, SECS = 48000, 60
FRAME = RATE // 10
rng = random.Random(7)


def noise(level_db_at):
    out = []
    for i in range(RATE * SECS):
        rms = 10 ** (level_db_at(i / RATE) / 20)
        out.append(rng.gauss(0.0, rms))
    return out


def square(mean, swing, period):
    return lambda t: mean + (swing if int(t / period) % 2 == 0 else -swing)


def stepped(mean, swing, step):
    levels = {}

    def at(t):
        k = int(t / step)
        if k not in levels:
            levels[k] = mean + rng.uniform(-swing, swing)
        return levels[k]

    return at


FLOORS = {
    "floor80": lambda t: -80.0,
    "floor70": lambda t: -70.0,
    "room85": square(-85.0, 6.0, 0.35),
    "room85pm4": stepped(-85.0, 4.0, 0.2),
}


def db(v):
    return max(20 * math.log10(max(v, 1e-6)), -120.0)


def stats(x):
    frames = []
    for i in range(FRAME, FRAME * 31, FRAME):
        f = x[i:i + FRAME]
        frames.append((db(math.sqrt(sum(v * v for v in f) / len(f))), db(max(abs(v) for v in f))))
    r = [a for a, _ in frames]
    mean = sum(r) / len(r)
    sd = math.sqrt(sum((a - mean) ** 2 for a in r) / len(r))
    alive = any(a > -65 or p > -55 for a, p in frames) or sd > 4
    return max(r), max(p for _, p in frames), sd, alive


with open(RES, "a") as res:
    for name, level in FLOORS.items():
        x = noise(level)
        pcm = struct.pack(f"<{len(x)}f", *x)
        subprocess.run([SOX, "-q", "-t", "f32", "-r", str(RATE), "-c", "1", "-", "-c", "2",
                        os.path.join(OUT, name + ".wav")], input=pcm, check=True)
        top, peak, sd, alive = stats(x)
        res.write(f"floor {name}: max frame {top:.1f} dBFS, peak {peak:.1f} dBFS, sd {sd:.1f} dB -> "
                  f"{'ALIVE' if alive else 'DEAD'}\n")
