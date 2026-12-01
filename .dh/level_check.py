"""level_check.py <row dir> <ffmpeg>: is the row's played file real? Two checks, either can void the row.
1. Player: a second reader recorded the target device for 3 s while the file played (obs-<file>.wav).
   Its 100 ms frames must sit at the file's level (median within 3 dB; exact zeros for 'zeros').
2. App: when the log shows the note on that device, the note's own mic track must hold at least 2 s
   of frames at the file's level (within 4 dB, 6 dB for the moving room).
Writes VOID lines into <row>/VOID on a failure and prints what it saw."""
import glob, json, math, os, re, struct, subprocess, sys

R, FF = sys.argv[1], sys.argv[2]
EXPECT = {"floor80": -80.0, "floor70": -70.0, "dead78hum": -76.5, "ktopen": -80.0,
          "floor80drop": -80.0, "room76": -76.0}
TOL = {"room76": 6.0}


def frames_db(path, ss=None, t=None):
    cmd = [FF, "-v", "error"]
    if ss is not None:
        cmd += ["-ss", str(ss)]
    cmd += ["-i", path]
    if t is not None:
        cmd += ["-t", str(t)]
    cmd += ["-ac", "1", "-ar", "48000", "-f", "f32le", "-"]
    pcm = subprocess.run(cmd, capture_output=True).stdout
    x = struct.unpack(f"<{len(pcm) // 4}f", pcm)
    out = []
    for i in range(0, len(x) - 4800 + 1, 4800):
        f = x[i:i + 4800]
        rms = math.sqrt(sum(v * v for v in f) / 4800)
        zero = all(v == 0.0 for v in f)
        out.append((max(20 * math.log10(max(rms, 1e-9)), -180.0), zero))
    return out


void = []
name = os.path.basename(R)
exp_path = os.path.join(R, "obs-expect.txt")
if os.path.exists(exp_path):
    fname, dev = open(exp_path).read().split(" ", 1)
    dev = dev.strip()
    want = EXPECT.get(fname)
    obs = os.path.join(R, f"obs-{fname}.wav")
    if not os.path.exists(obs):
        void.append(f"no observer recording of {dev}")
    else:
        fr = frames_db(obs)
        live = [d for d, z in fr if not z]
        med = sorted(live)[len(live) // 2] if live else None
        print(f"  player check: {fname} on {dev}: {len(fr)} frames, {len(fr) - len(live)} all-zero, "
              f"median {med if med is None else round(med, 1)} dBFS (file {want})")
        if want is not None and (med is None or abs(med - want) > 3.0) and fname != "ktopen":
            void.append(f"observer heard median {med} on {dev}, file is {want}")
        if fname == "ktopen" and (med is None or abs(med - want) > 3.0):
            void.append(f"observer heard median {med} on {dev}, file floor is {want}")
    log = ""
    for f in glob.glob(os.path.join(R, "logs", "*")) + [os.path.join(R, "app.err")]:
        try:
            log += re.sub(r"\x1b\[[0-9;]*m", "", open(f, errors="replace").read())
        except OSError:
            pass
    on_it = (f'name=Some("{dev}")' in log or f'MoveTo("{dev}")' in log or f"to={dev}" in log
             or f'"kind":"named","name":"{dev}"' in open(os.path.join(R, "data/meetings/settings.json")).read())
    try:
        s = json.load(open(os.path.join(R, "summary.json")))
        doc = s.get("docDir")
        tracks = sorted(glob.glob(os.path.join(doc, "**", "you*.ogg"), recursive=True)) if doc else []
    except Exception:
        tracks = []
    if on_it and want is not None:
        fr = []
        for t in tracks:
            fr += frames_db(t)
        tol = TOL.get(fname, 4.0)
        best = run = 0
        for d, z in fr:
            run = run + 1 if (not z and abs(d - want) <= tol) else 0
            best = max(best, run)
        print(f"  app check: the note was on {dev}; its track holds {best * 100} ms in a row at "
              f"{want}±{tol} dBFS ({len(fr)} frames)")
        if best < 20:
            void.append(f"the note's track never held 2 s at the file's level on {dev}")
    elif want is not None:
        print(f"  app check: the note never went to {dev} (nothing of the file to judge in its track)")
err = os.path.join(R, "sox.err")
if os.path.exists(err) and re.search(r"can't open|FAIL|fail", open(err, errors="replace").read()):
    void.append("sox reported a failure: " + open(err, errors="replace").read().strip().splitlines()[0][:160])
if void:
    with open(os.path.join(R, "VOID"), "a") as fh:
        for v in void:
            fh.write(v + "\n")
if os.path.exists(os.path.join(R, "VOID")):
    print(f"  ROW VOID: " + " | ".join(open(os.path.join(R, "VOID")).read().strip().splitlines()))
else:
    print("  row valid")
