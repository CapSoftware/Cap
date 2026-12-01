"""level_check.py <row dir> <ffmpeg>: is the row's played file real? Either check can void the row.
1. Player: a second reader recorded the target device for 3 s while the file played (obs-<file>.wav),
   the same 48 kHz samples the app's trial frames are made of. Its 100 ms frames must sit at the
   file's level: median within 3 dB of the file.
2. App: when the log shows the note on that device, the note's own mic track (written at 16 kHz after
   the speech resampler, which takes about 4.8 dB off a white-noise floor) must hold at least 2 s of
   frames within 4 dB (6 dB for the moving room) of the second reader's recording resampled the same
   way: the note recorded what was played.
Writes VOID lines into <row>/VOID on a failure and prints what it saw."""
import glob, json, math, os, re, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
EXPECT = {"floor80": -80.0, "floor70": -70.0, "dead78hum": -76.5, "ktopen": -80.0,
          "floor80drop": -80.0, "room76": -76.0}
TOL = {"room76": 6.0}


def frames_db(path, rate):
    cmd = [FF, "-v", "error", "-i", path, "-ac", "1", "-ar", str(rate), "-f", "f32le", "-"]
    pcm = subprocess.run(cmd, capture_output=True).stdout
    x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
    n = rate // 10
    out = []
    for i in range(0, len(x) - n + 1, n):
        f = x[i:i + n]
        rms = math.sqrt(sum(v * v for v in f) / n)
        zero = all(v == 0.0 for v in f)
        out.append((max(20 * math.log10(max(rms, 1e-9)), -180.0), zero))
    return out


def median(values):
    values = sorted(values)
    return values[len(values) // 2] if values else None


void = []
exp_path = os.path.join(R, "obs-expect.txt")
if os.path.exists(exp_path):
    fname, dev = open(exp_path).read().split(" ", 1)
    dev = dev.strip()
    want = EXPECT.get(fname)
    obs = os.path.join(R, f"obs-{fname}.wav")
    obs16 = None
    if not os.path.exists(obs):
        void.append(f"no second reader on {dev}")
    else:
        fr = frames_db(obs, 48000)
        med = median([d for d, z in fr if not z])
        print(f"  player check: {fname} on {dev}: {len(fr)} frames at 48 kHz, "
              f"{sum(1 for _, z in fr if z)} all-zero, median {None if med is None else round(med, 1)} dBFS "
              f"(file {want})")
        if want is not None and (med is None or abs(med - want) > 3.0):
            void.append(f"the second reader heard median {med} on {dev}, the file is {want}")
        obs16 = median([d for d, z in frames_db(obs, 16000) if not z])
    log = ""
    for f in glob.glob(os.path.join(R, "logs", "*")) + [os.path.join(R, "app.err")]:
        try:
            log += re.sub(r"\x1b\[[0-9;]*m", "", open(f, errors="replace").read())
        except OSError:
            pass
    try:
        named = f'"name":"{dev}"'.replace(" ", "") in open(
            os.path.join(R, "data/meetings/settings.json")).read().replace(" ", "")
    except OSError:
        named = False
    on_it = (f'name=Some("{dev}")' in log or f'MoveTo("{dev}")' in log or f"to={dev}" in log or named)
    try:
        s = json.load(open(os.path.join(R, "summary.json")))
        doc = s.get("docDir")
        tracks = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
        if not tracks:
            here = os.path.join(R, "data")
            tracks = sorted(glob.glob(os.path.join(here, "**", "you*.ogg"), recursive=True))
    except Exception:
        tracks = sorted(glob.glob(os.path.join(R, "data", "**", "you*.ogg"), recursive=True))
    if on_it and obs16 is not None:
        fr = []
        for t in tracks:
            fr += frames_db(t, 16000)
        tol = TOL.get(fname, 4.0)
        windows = [median([d for d, _ in fr[i:i + 20]]) for i in range(0, max(len(fr) - 19, 0))
                   if not any(z for _, z in fr[i:i + 20])]
        near = [w for w in windows if abs(w - obs16) <= tol]
        closest = min(windows, key=lambda w: abs(w - obs16)) if windows else None
        print(f"  app check: the note was on {dev}; {len(near)} of its 2 s windows have a median within "
              f"{tol} dB of the played file at 16 kHz ({round(obs16, 1)} dBFS; closest "
              f"{None if closest is None else round(closest, 1)}; {len(fr)} frames)")
        if not near:
            void.append(f"the note's track never held 2 s of the played file on {dev}")
    elif want is not None:
        print(f"  app check: the note never went to {dev} (nothing of the file in its track)")
err = os.path.join(R, "sox.err")
if os.path.exists(err) and re.search(r"can't open|FAIL|fail", open(err, errors="replace").read()):
    void.append("sox reported a failure: " + open(err, errors="replace").read().strip().splitlines()[0][:160])
if void:
    with open(os.path.join(R, "VOID"), "a") as fh:
        for v in void:
            fh.write(v + "\n")
if os.path.exists(os.path.join(R, "VOID")):
    print("  ROW VOID: " + " | ".join(open(os.path.join(R, "VOID")).read().strip().splitlines()))
else:
    print("  row valid")
