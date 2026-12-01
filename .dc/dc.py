"""dc.py <cap-gpui> <work dir> <rows.json> <ffmpeg>: real Cap Notes notes on a hosted Mac with
BlackHole inputs, while the inputs, their kinds, the lid flag and the note's picker change under it.

Each row is one app launch (one or more notes). Tones: 500 Hz (A) into BlackHole 2ch, 1500 Hz (B)
into BlackHole 16ch, 1000 Hz (C) into BlackHole 64ch, all for the whole row, so the note's own
microphone track says which input it was on at every 10 ms, and silence is a hole (or the
built-in stand-in left silent on purpose). Aggregates ("plugged in" inputs) wrap 16ch or 64ch.

Actions run on a timeline in ms from the app's launch (`L`) or from the first note's recording
line (`R`): kinds (rewrite the kinds file), lid, pick (picker lines), add/del (aggregates),
default (system default input), storm (random mix of those)."""
import glob, json, math, os, random, re, signal, struct, subprocess, sys, threading, time

BIN, W, ROWS, FF = sys.argv[1:5]
ONLY = os.environ.get("DC_ONLY", "")
HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
os.makedirs(W, exist_ok=True)
RES = os.path.join(W, "result.txt")
DEVS = {"A": "BlackHole 2ch", "B": "BlackHole 16ch", "C": "BlackHole 64ch"}
FREQ = {"A": 500, "B": 1500, "C": 1000}


def note(s):
    line = time.strftime("%H:%M:%SZ ", time.gmtime()) + s
    print(line, flush=True)
    with open(RES, "a") as f:
        f.write(line + "\n")


def ms():
    return int(time.time() * 1000)


# Tones, once.
AUD = os.path.join(W, "audio")
os.makedirs(AUD, exist_ok=True)
for k, f in FREQ.items():
    p = os.path.join(AUD, f"tone{k}.wav")
    if not os.path.exists(p):
        subprocess.run(["sox", "-n", "-r", "48000", "-c", "2", "-b", "16", p, "synth", "400", "sine", str(f), "vol", "0.3"], check=True)

M = os.path.expanduser("~/Library/Application Support/so.cap.desktop/transcription_models")
os.makedirs(M, exist_ok=True)
for f in glob.glob(os.path.join(os.environ["CAP_MEETINGS_MODELS"], "*")):
    dst = os.path.join(M, os.path.basename(f))
    if not os.path.exists(dst):
        os.symlink(f, dst)
stub = subprocess.Popen(["python3", os.path.join(ROOT, "scripts/ci/meetings/stub_server.py"), "8899", os.path.join(W, "stub.jsonl")],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
time.sleep(1)

AGG = subprocess.Popen([os.path.join(os.environ["DC_TOOLS"], "aggctl"), os.path.join(W, "agg.log")],
                       stdin=subprocess.PIPE, text=True)


def agg(*parts):
    AGG.stdin.write("\t".join(parts) + "\n")
    AGG.stdin.flush()


def kinds_text(kinds):
    return ";".join(f"{n}={k}" for n, k in kinds.items())


def run_row(row):
    name = row["name"]
    R = os.path.join(W, name)
    os.makedirs(os.path.join(R, "logs"), exist_ok=True)
    os.makedirs(os.path.join(R, "data", "meetings"), exist_ok=True)
    os.makedirs(os.path.join(R, "data", "rec"), exist_ok=True)
    mic = row.get("mic", "auto")
    micjson = {"kind": "auto"} if mic == "auto" else {"kind": "named", "name": mic.split(":", 1)[1]}
    json.dump({"enabled": True, "setupCompleted": True,
               "notifications": {"scheduled": False, "detected": False, "leadSecs": 120},
               "transcription": {"engine": "local", "live": True},
               "recording": {"microphone": micjson, "keepAudio": True}},
              open(os.path.join(R, "data", "meetings", "settings.json"), "w"))
    store = {"general_settings": {"hasCompletedOnboarding": True, "hasCompletedStartup": True, "enableNotifications": False,
                                  "enableTelemetry": False, "recordingCountdown": 0, "serverUrl": "http://127.0.0.1:8899"},
             "auth": {"secret": {"api_key": "ci-test-key"}, "user_id": "citestuser0001",
                      "plan": {"upgraded": True, "manual": False, "last_checked": int(time.time())}, "organizations": []}}
    if row.get("store_mic"):
        store["recording_settings"] = {"micName": row["store_mic"]}
    json.dump(store, open(os.path.join(R, "data", "store"), "w"))
    kinds = dict(row.get("kinds", {}))
    kfile = os.path.join(R, "kinds.txt")
    lfile = os.path.join(R, "lid.txt")
    pfile = os.path.join(R, "pick-now")

    def write_atomic(path, text):
        tmp = path + ".tmp"
        open(tmp, "w").write(text)
        os.replace(tmp, path)

    write_atomic(kfile, kinds_text(kinds))
    write_atomic(lfile, row.get("lid", "open"))
    for a in row.get("pre", []):
        do(a, kinds, kfile, lfile, pfile, write_atomic, None)
    time.sleep(row.get("pre_settle", 0.5))
    # Players.
    silent = set(row.get("silent", []))
    players = []
    for k, dev in DEVS.items():
        if k in silent:
            continue
        players.append(subprocess.Popen(["sox", "-q", os.path.join(AUD, f"tone{k}.wav"), "-t", "coreaudio", dev],
                                        stderr=open(os.path.join(R, f"sox{k}.err"), "w")))
    observers = []
    for k in row.get("observe", []):
        observers.append(subprocess.Popen(["sox", "-q", "-t", "coreaudio", DEVS[k], "-c", "2", "-r", "16000", os.path.join(R, f"obs{k}.wav"),
                                           "trim", "0", str(row.get("secs", 10) * row.get("cycles", 1) + 40)],
                                          stderr=open(os.path.join(R, f"obs{k}.err"), "w")))
        open(os.path.join(R, f"obs{k}.t0"), "w").write(str(ms()))
    time.sleep(0.5)
    env = dict(os.environ)
    env.update({
        "CAP_GPUI_APP_DATA_DIR": f"{R}/data", "CAP_GPUI_RECORDINGS_DIR": f"{R}/data/rec", "CAP_GPUI_TAURI_STORE": f"{R}/data/store",
        "CAP_GPUI_NO_TRAY": "1", "CAP_GPUI_LOCALE": "en", "CAP_GPUI_TEST_SERVER_IS_CAP": "1",
        "NO_PROXY": "127.0.0.1,localhost", "no_proxy": "127.0.0.1,localhost",
        "RUST_LOG": "warn,cap_gpui=info,cap_desktop_gpui=info,cap_meetings=info,cap_recording=info",
        "CAP_GPUI_LOG_DIR": f"{R}/logs", "CAP_GPUI_DOCS_OPEN": "live", "CAP_GPUI_MEETING_TAP_DEAD": "0",
        "CAP_GPUI_MEETING_INPUT_KIND_FILE": kfile, "CAP_GPUI_MEETING_PICK_FILE": pfile,
        "CAP_GPUI_AUTO_MEETING": str(row.get("secs", 10)), "CAP_GPUI_AUTO_MEETING_OUT": f"{R}/summary.json",
        "CAP_GPUI_AUTO_MEETING_CYCLES": str(row.get("cycles", 1)), "CAP_GPUI_AUTO_MEETING_LINGER": str(row.get("linger", 6)),
    })
    if row.get("lid_env", True):
        env["CAP_GPUI_MEETING_LID_FILE"] = lfile
    for k in ("ms_list", "cycle_pick", "gap_ms"):
        if k in row:
            env[{"ms_list": "CAP_GPUI_AUTO_MEETING_MS_LIST", "cycle_pick": "CAP_GPUI_DC_CYCLE_PICK",
                 "gap_ms": "CAP_GPUI_AUTO_MEETING_GAP_MS"}[k]] = str(row[k])
    if row.get("no_drain"):
        env["CAP_GPUI_AUTO_MEETING_NO_DRAIN"] = "1"
    env.update(row.get("env", {}))
    if row.get("default"):
        agg("default", row["default"])
        time.sleep(0.3)
    note(f"row {name}: {json.dumps({k: v for k, v in row.items() if k != 'name'})[:600]}")
    t_launch = ms()
    app = subprocess.Popen([BIN], env=env, stdin=subprocess.DEVNULL,
                           stdout=open(f"{R}/app.out", "w"), stderr=open(f"{R}/app.err", "w"))
    probe = subprocess.Popen([os.path.join(os.environ["DC_TOOLS"], "inputprobe"), str(app.pid), f"{R}/probe.txt"])
    marks = open(f"{R}/marks.txt", "w")
    marks.write(f"{t_launch} launch\n")
    # Timeline.
    actions = list(row.get("actions", []))
    for st in row.get("storms", []):
        actions += storm(st, kinds)
    actions.sort(key=lambda a: (a[0][0] != "L", int(a[0][1:])))
    stop = threading.Event()
    t_rec = [None]

    def recording_seen():
        for f in glob.glob(f"{R}/logs/*") + [f"{R}/app.err"]:
            try:
                if "CAP_GPUI_AUTO_MEETING: recording" in open(f, errors="replace").read():
                    return True
            except OSError:
                pass
        return False

    def timeline():
        for a in actions:
            when = a[0]
            if when[0] == "R":
                while t_rec[0] is None and not stop.is_set():
                    if recording_seen():
                        t_rec[0] = ms()
                        marks.write(f"{t_rec[0]} recording-seen\n")
                    else:
                        time.sleep(0.02)
                base = t_rec[0]
            else:
                base = t_launch
            if base is None:
                return
            due = base + int(when[1:])
            while ms() < due and not stop.is_set():
                time.sleep(min(0.005, max(0, (due - ms()) / 1000)))
            if stop.is_set():
                return
            do(a[1:], kinds, kfile, lfile, pfile, write_atomic, marks)

    th = threading.Thread(target=timeline, daemon=True)
    th.start()
    limit = row.get("timeout", 300)
    try:
        rc = app.wait(timeout=limit)
        hung = False
    except subprocess.TimeoutExpired:
        hung = True
        try:
            subprocess.run(["sample", str(app.pid), "3", "-file", f"{R}/hang-sample.txt"], timeout=30)
        except Exception:
            pass
        app.kill()
        rc = app.wait()
    stop.set()
    th.join(timeout=5)
    marks.write(f"{ms()} exited rc={rc} hung={hung}\n")
    marks.close()
    probe.wait(timeout=5) if probe.poll() is None else None
    for p in players + observers:
        p.kill()
    for h in row.get("hogs", []):
        agg("unhog", h)
    # Leave the computer as the row found it.
    for n in list(kinds):
        if n.startswith("DC "):
            agg("del", n)
    time.sleep(0.5)
    out = subprocess.run(["python3", os.path.join(HERE, "dc_analyze.py"), R, FF, str(rc), str(hung)],
                         capture_output=True, text=True)
    note(out.stdout.rstrip() + (("\n  analyze stderr: " + out.stderr[-800:]) if out.stderr.strip() else ""))
    time.sleep(1)


def storm(st, kinds):
    """A random mix of input changes: [start, length, seed, min gap, max gap, ops]."""
    rnd = random.Random(st.get("seed", 1))
    t = st["start"]
    end = st["start"] + st["len"]
    ref = st.get("ref", "R")
    ops = st.get("ops", ["add", "del", "kinds", "default"])
    present = list(st.get("present", []))
    out = []
    n = 0
    while t < end:
        op = rnd.choice(ops)
        if op == "add" and len(present) < st.get("max", 4):
            n += 1
            nm = f"DC Agg {n}"
            sub = rnd.choice(["BlackHole 16ch", "BlackHole 64ch"])
            kind = rnd.choice(["wired", "wired", "bluetooth", "other", "builtin"])
            if not st.get("noforce"):
                out.append([f"{ref}{t}", "kind", nm, kind])
            out.append([f"{ref}{t}", "add", nm, sub])
            present.append(nm)
        elif op == "del" and present:
            nm = rnd.choice(present)
            present.remove(nm)
            out.append([f"{ref}{t}", "del", nm])
        elif op == "kinds":
            names = ["BlackHole 2ch", "BlackHole 16ch", "BlackHole 64ch"] + present
            nm = rnd.choice(names)
            out.append([f"{ref}{t}", "kind", nm, rnd.choice(st.get("kinds", ["builtin", "wired", "bluetooth", "other", "unknown"]))])
        elif op == "default":
            names = ["BlackHole 2ch", "BlackHole 16ch", "BlackHole 64ch"] + present
            out.append([f"{ref}{t}", "default", rnd.choice(names)])
        elif op == "lid":
            out.append([f"{ref}{t}", "lid", rnd.choice(["open", "closed"])])
        elif op == "pick":
            names = ["BlackHole 2ch", "BlackHole 16ch", "BlackHole 64ch", "auto", "DC Gone"] + present
            out.append([f"{ref}{t}", "pick", rnd.choice(names)])
        t += rnd.randint(st.get("min", 200), st.get("max_gap", 2000))
    for nm in present:
        out.append([f"{ref}{end + 500}", "del", nm])
    return out


def do(a, kinds, kfile, lfile, pfile, write_atomic, marks):
    op = a[0]
    if op == "kind":
        if a[2] == "-":
            kinds.pop(a[1], None)
        else:
            kinds[a[1]] = a[2]
        write_atomic(kfile, kinds_text(kinds))
    elif op == "kinds":
        kinds.clear()
        kinds.update(a[1])
        write_atomic(kfile, kinds_text(kinds))
    elif op == "lid":
        write_atomic(lfile, a[1])
    elif op == "pick":
        write_atomic(pfile, "\n".join(a[1:]) + "\n")
    elif op == "add":
        agg("add", a[1], a[2])
    elif op == "del":
        agg("del", a[1])
    elif op == "default":
        agg("default", a[1])
    elif op in ("hog", "unhog"):
        agg(op, a[1])
    elif op == "sleep":
        time.sleep(a[1] / 1000)
    if marks is not None:
        marks.write(f"{ms()} {' '.join(str(x) for x in a)}\n")
        marks.flush()


rows = json.load(open(ROWS))
time.sleep(0.5)
for row in rows:
    if ONLY and row["name"] not in ONLY.split():
        continue
    for rep in range(row.get("reps", 1)):
        r = json.loads(json.dumps(row))
        r["name"] = f"{row['name']}-{rep + 1}" if row.get("reps", 1) > 1 else row["name"]
        for st in r.get("storms", []):
            st["seed"] = st.get("seed", 1) * 100 + rep
        try:
            run_row(r)
        except Exception as e:
            note(f"row {r['name']}: driver error {e!r}")
agg("quit")
stub.kill()
