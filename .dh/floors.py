"""floors.py <out dir> <sox> <result>: synthetic microphone floors (48 kHz, 60 s, float) and what the
real-signal test sees in each (100 ms frames over the first 3 s after the first frame)."""
import math, os, random, struct, subprocess, sys

OUT, SOX, RES = sys.argv[1], sys.argv[2], sys.argv[3]
RATE, SECS = 48000, 60
FRAME = RATE // 10
rng = random.Random(7)

ROOM = [-70, -89, -70, -76, -89, -70, -89, -76, -70, -89]
HUM = 10 ** (-80 / 20) * math.sqrt(2), 10 ** (-88 / 20) * math.sqrt(2)

FLOORS = {
    "floor80": (lambda t: -80.0, None),
    "floor70": (lambda t: -70.0, None),
    # A dead floor that is not flat: -78 dBFS, a slow +-3 dB swell, mains hum.
    "dead78hum": (lambda t: -78.0 + 3.0 * math.sin(2 * math.pi * t / 4.0),
                  lambda t: HUM[0] * math.sin(2 * math.pi * 50 * t) + HUM[1] * math.sin(2 * math.pi * 150 * t)),
    # A live quiet room: median about -76 dBFS, frames about 8 dB apart, peaks about -56.
    "room76": (lambda t: ROOM[int(t / 0.3) % len(ROOM)], None),
    # A speaker's input as it opens: exact zeros, one -98 dBFS ramp frame, then a flat -80 floor.
    "ktopen": (lambda t: None if t < 0.6 else (-98.0 if t < 0.7 else -80.0), None),
    # A flat -80 dBFS floor with one 100 ms dropout of exact zeros 2.3 s in.
    "floor80drop": (lambda t: None if 2.3 <= t < 2.4 else -80.0, None),
}


def noise(level_db_at, hum):
    out = []
    for i in range(RATE * SECS):
        t = i / RATE
        level = level_db_at(t)
        v = 0.0 if level is None else rng.gauss(0.0, 10 ** (level / 20))
        out.append(v + hum(t) if hum else v)
    return out


def db(v):
    return max(20 * math.log10(max(v, 1e-6)), -120.0)


def stats(x, start):
    frames = []
    for i in range(start, start + FRAME * 30, FRAME):
        f = x[i:i + FRAME]
        frames.append((db(math.sqrt(sum(v * v for v in f) / len(f))), db(max(abs(v) for v in f))))
    r = [a for a, _ in frames]
    mean = sum(r) / len(r)
    sd = math.sqrt(sum((a - mean) ** 2 for a in r) / len(r))
    alive = any(a > -65 or p > -55 for a, p in frames) or sd > 6
    return max(r), max(p for _, p in frames), sd, sorted(r)[15], alive


with open(RES, "a") as res:
    for name, (level, hum) in FLOORS.items():
        x = noise(level, hum)
        pcm = struct.pack(f"<{len(x)}f", *x)
        subprocess.run([SOX, "-q", "-t", "f32", "-r", str(RATE), "-c", "1", "-", "-c", "2",
                        os.path.join(OUT, name + ".wav")], input=pcm, check=True)
        for start in (FRAME, int(RATE * 1.37), int(RATE * 4.9)):
            top, peak, sd, median, alive = stats(x, start)
            res.write(f"floor {name} @{start / RATE:.2f}s: max frame {top:.1f}, peak {peak:.1f}, "
                      f"median {median:.1f} dBFS, spread {sd:.1f} dB -> {'ALIVE' if alive else 'DEAD'}\n")
