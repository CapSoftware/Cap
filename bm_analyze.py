#!/usr/bin/env python3
"""bm_analyze.py <case dir> <keys.tsv>: one summary line per case, plus <case>/result.json.

words: which sentences' keywords are in the final "you" lines (missing ones by note time),
       keywords said more than the speech said them (doubled), lines marked via=backup.
switch: the app's switch log lines (from_ms / at_ms on the note timeline).
timing: Start (BM_STEP start) to the note microphone's health Ok, Starting to Ok, and to the
        backup's "is open" line.
join: quiet stretches over 1.2 s in the "you" and backup files (speech pauses are 0.8 s).
mic: app capture streams in use after Stop (streams.txt '<epoch ms> <n>').
off checks: files under the note, doc.json key paths, any backupMicrophone / mic-backup / via.
"""
import datetime, json, os, re, struct, subprocess, sys

case, keys_path = sys.argv[1], sys.argv[2]
ff = os.environ.get("FFMPEG", "ffmpeg")
name = os.path.basename(case.rstrip("/\\"))
keys = [l.split("\t") for l in open(keys_path).read().split("\n") if l.strip()]
keys = [(k, float(a), float(b)) for k, a, b in keys]
cycle = keys[-1][2] + 0.8
res = {"case": name}

marks = {}
for line in open(os.path.join(case, "marks.txt")):
    p = line.split()
    if len(p) >= 2 and p[1].isdigit():
        marks.setdefault(p[0], int(p[1]))
log = ""
for f in ("app.log", "app.err", "app.out"):
    path = os.path.join(case, f)
    # Windows writes the same lines to its log file (app.log) and stdout (app.out): read one.
    if f == "app.out" and log.strip():
        continue
    if os.path.exists(path):
        log += open(path, errors="replace").read()
log = re.sub(r"\x1b\[[0-9;]*m", "", log)


def ts_ms(line):
    m = re.match(r"\s*(\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?)Z", line)
    if not m:
        return None
    s = m.group(1)
    if "." in s:
        a, b = s.split(".")
        s = a + "." + b[:6]
        dt = datetime.datetime.strptime(s, "%Y-%m-%dT%H:%M:%S.%f")
    else:
        dt = datetime.datetime.strptime(s, "%Y-%m-%dT%H:%M:%S")
    return int(dt.replace(tzinfo=datetime.timezone.utc).timestamp() * 1000)


steps, switches, health_lines, mic_health = {}, [], [], []
backup_open = backup_closed = backup_first = backup_first_at = None
for line in log.split("\n"):
    m = re.search(r"BM_STEP (\S+) (\d+)", line)
    if m:
        steps.setdefault(m.group(1), int(m.group(2)))
    fm = re.search(r"from_ms=(\d+)", line); am = re.search(r"at_ms=(\d+)", line)
    if "track is taken from the backup microphone" in line and fm and am:
        switches.append(("to_backup", int(fm.group(1)), int(am.group(1))))
    elif "track is taken from the note's own microphone again" in line and am:
        switches.append(("to_own", None, int(am.group(1))))
    if "meeting health line" in line:
        h = re.search(r"health=(.*)$", line)
        health_lines.append(h.group(1).strip() if h else line.strip())
    if "the meeting microphone's health" in line:
        h = re.search(r"health=(\S+)", line)
        mic_health.append((ts_ms(line), h.group(1) if h else "?"))
    if "the backup microphone is open" in line and backup_open is None:
        backup_open = ts_ms(line)
    if "the backup microphone is closed" in line:
        backup_closed = ts_ms(line)
    if "the backup microphone's first sample" in line and backup_first is None:
        backup_first = ts_ms(line)
        m2 = re.search(r"at_secs=(-?[\d.]+)", line)
        backup_first_at = float(m2.group(1)) if m2 else None
panics = log.count("panicked")
start_ms, stop_ms = steps.get("start"), steps.get("stop")
res.update(start=start_ms, stop=stop_ms, panics=panics, switches=switches,
           health_lines=list(dict.fromkeys(health_lines)))

# Start -> the note microphone's health Ok (first sample ingested).
t_starting = t_ok = None
if start_ms:
    for t, h in mic_health:
        if t is None or t < start_ms - 2000:
            continue
        if h == "Starting" and t_starting is None:
            t_starting = t
        if h == "Ok" and t_ok is None:
            t_ok = t
res["start_to_ok_ms"] = (t_ok - start_ms) if (t_ok and start_ms) else None
res["starting_to_ok_ms"] = (t_ok - t_starting) if (t_ok and t_starting) else None
res["start_to_backup_open_ms"] = (backup_open - start_ms) if (backup_open and start_ms) else None
res["start_to_backup_first_sample_ms"] = (backup_first - start_ms) if (backup_first and start_ms) else None
res["backup_first_sample_at_secs"] = backup_first_at
res["gap_read_from_backup_file"] = log.count("a gap of the backup's stretch is read from the backup's file")
res["backup_steps_aside"] = log.count("the backup steps aside")
res["backup_did_not_open"] = log.count("the backup microphone did not open")
res["backup_closed_after_stop_ms"] = (backup_closed - stop_ms) if (backup_closed and stop_ms) else None

docs = []
for root, _, files in os.walk(os.path.join(case, "data")):
    if "transcript.jsonl" in files:
        docs.append(root)
mentions = {}
for root, _, files in os.walk(os.path.join(case, "data")):
    for f in files:
        p = os.path.join(root, f)
        if f.endswith((".json", ".jsonl", ".md", ".txt")) or "." not in f:
            try:
                t = open(p, errors="replace").read()
            except OSError:
                continue
            for word in ("backupMicrophone", "mic-backup", '"via"'):
                if word in t:
                    mentions.setdefault(word, []).append(os.path.relpath(p, case))
res["mentions"] = mentions

polls = []
sp = os.path.join(case, "streams.txt")
if os.path.exists(sp):
    for line in open(sp):
        p = line.split()
        if len(p) == 2 and p[0].isdigit():
            polls.append((int(p[0]), int(p[1])))


def state_at(t):
    before = [n for e, n in polls if e <= t]
    return before[-1] if before else None


res["inuse_max_during_note"] = max((n for e, n in polls if start_ms and stop_ms and start_ms + 5000 <= e <= stop_ms), default=None)
res["inuse_stop_plus_1s"] = state_at(stop_ms + 1000) if stop_ms else None
res["inuse_stop_plus_10s"] = state_at(stop_ms + 10000) if stop_ms else None
rel = next((e - stop_ms for e, n in polls if stop_ms and e >= stop_ms and n == 0), None)
res["released_after_stop_ms"] = rel
src = []
sp2 = os.path.join(case, "streams_src.txt")
if os.path.exists(sp2):
    for line in open(sp2):
        p = line.split()
        if len(p) == 4 and p[0].isdigit():
            src.append(tuple(int(x) for x in p))
if src and start_ms and stop_ms:
    during = [x for x in src if start_ms + 5000 <= x[0] <= stop_ms]
    res["on_micA_note_max"] = max((x[2] for x in during), default=None)
    res["on_micB_note_max"] = max((x[3] for x in during), default=None)
    res["on_micA_before_start"] = max((x[2] for x in src if x[0] < start_ms), default=None)
    res["micA_released_after_stop_ms"] = next((x[0] - stop_ms for x in src if x[0] >= stop_ms and x[2] == 0), None)
    res["micB_released_after_stop_ms"] = next((x[0] - stop_ms for x in src if x[0] >= stop_ms and x[3] == 0), None)
    res["micB_at_stop_plus_1s"] = next((x[3] for x in reversed(src) if x[0] <= stop_ms + 1000), None)
    res["micA_at_stop_plus_1s"] = next((x[2] for x in reversed(src) if x[0] <= stop_ms + 1000), None)

if not docs:
    res["note"] = None
    print(f"{name}: NO NOTE start_to_ok={res['start_to_ok_ms']} panics={panics}")
    json.dump(res, open(os.path.join(case, "result.json"), "w"), indent=1)
    sys.exit()
doc = docs[0]
res["note_files"] = sorted(os.path.relpath(os.path.join(r, f), doc) for r, _, fs in os.walk(doc) for f in fs)
lines = {}
for raw in open(os.path.join(doc, "transcript.jsonl"), errors="replace"):
    try:
        entry = json.loads(raw)
    except ValueError:
        continue
    if entry.get("op") == "upsert":
        u = entry.get("utterance", {})
        lines[u.get("id")] = u
    elif entry.get("op") == "delete":
        for i in entry.get("ids", []):
            lines.pop(i, None)
you = sorted((u for u in lines.values() if u.get("source") == "mic" and u.get("isFinal")),
             key=lambda u: u.get("startMs") or 0)
via = [u for u in you if u.get("via") == "backup"]
text = " ".join(u.get("text", "") for u in you).lower()
ALIAS = {"harbor": ["harbour"]}
counts = {k: sum(len(re.findall(r"\b" + w + r"s?\b", text)) for w in [k] + ALIAS.get(k, [])) for k, _, _ in keys}

said = []
players = marks.get("players")
if start_ms and stop_ms and players:
    t0 = (start_ms - players) / 1000
    t1 = (stop_ms - players) / 1000
    loop = 0
    while loop * cycle < t1:
        for k, a, b in keys:
            a2, b2 = a + loop * cycle, b + loop * cycle
            if a2 >= t0 + 1.0 and b2 <= t1 - 1.0:
                said.append((k, a2 - t0))
        loop += 1
expected = {}
for k, at in said:
    expected[k] = expected.get(k, 0) + 1
missing = [f"{k}@{at:.0f}s" for k, at in said if counts.get(k, 0) == 0]
doubled = [k for k, n in expected.items() if counts.get(k, 0) > 2 * n]
via_times = [u["startMs"] / 1000 for u in via if isinstance(u.get("startMs"), (int, float))]
res.update(said=len(said), missing=missing, doubled=doubled, you_lines=len(you), via_backup=len(via),
           via_first_s=min(via_times) if via_times else None)


def quiet_runs(path):
    raw = subprocess.run([ff, "-v", "error", "-i", path, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"],
                         capture_output=True).stdout
    n = len(raw) // 4
    s = struct.unpack(f"<{n}f", raw[: n * 4])
    win = 160
    quiet = [max((abs(x) for x in s[i:i + win]), default=0.0) < 0.003 for i in range(0, n, win)]
    runs, st = [], None
    for i, q in enumerate(quiet + [False]):
        if q and st is None:
            st = i
        elif not q and st is not None:
            if i - st >= 120:
                runs.append((st / 100, i / 100))
            st = None
    return n / 16000, runs


audio = os.path.join(doc, "audio")
files = sorted(os.listdir(audio)) if os.path.isdir(audio) else []
join = []
for f in files:
    if f.endswith(".ogg") and (f.startswith("you") or f.startswith("backup")):
        length, runs = quiet_runs(os.path.join(audio, f))
        join.append({"file": f, "len_s": round(length, 1), "quiet_over_1_2s": runs})
res["audio"] = join
meta = {}
if os.path.exists(os.path.join(doc, "doc.json")):
    meta = json.load(open(os.path.join(doc, "doc.json")))


def key_paths(v, prefix=""):
    out = set()
    if isinstance(v, dict):
        for k, x in v.items():
            out.add(prefix + k)
            out |= key_paths(x, prefix + k + ".")
    elif isinstance(v, list):
        for x in v:
            out |= key_paths(x, prefix + "[].")
    return out


res["doc_keys"] = sorted(key_paths(meta))
parts = (meta.get("meeting") or {}).get("audioParts") or []
res["parts"] = sorted(f"{p.get('source', '?')}:{os.path.basename(str(p.get('path', p.get('file', '?'))))}" for p in parts)
json.dump(res, open(os.path.join(case, "result.json"), "w"), indent=1)

sw = " ".join(f"{k}(from={f / 1000:.1f}s,at={a / 1000:.1f}s)" if f is not None else f"{k}(at={a / 1000:.1f}s)" for k, f, a in switches)
aud = " | ".join(f"{j['file']}:{j['len_s']}s quiet>1.2s=" + (",".join(f"{a:.1f}-{b:.1f}" for a, b in j["quiet_over_1_2s"]) or "none") for j in join)
print(f"{name}: said={len(said)} missing={len(missing)} {' '.join(missing[:12])} doubled={len(doubled)} {' '.join(doubled[:8])} "
      f"you_lines={len(you)} via_backup={len(via)} via_first={res['via_first_s']} switches=[{sw}] "
      f"start_to_ok={res['start_to_ok_ms']} starting_to_ok={res['starting_to_ok_ms']} backup_open={res['start_to_backup_open_ms']} "
      f"backup_first_sample={res['start_to_backup_first_sample_ms']}(at_secs={backup_first_at}) gap_from_file={res['gap_read_from_backup_file']} steps_aside={res['backup_steps_aside']} "
      f"inuse_note_max={res['inuse_max_during_note']} inuse@stop+1s={res['inuse_stop_plus_1s']} released_after_stop_ms={rel} "
      f"srcA(note_max={res.get('on_micA_note_max')},@stop+1s={res.get('micA_at_stop_plus_1s')},off_after={res.get('micA_released_after_stop_ms')}) "
      f"srcB(note_max={res.get('on_micB_note_max')},@stop+1s={res.get('micB_at_stop_plus_1s')},off_after={res.get('micB_released_after_stop_ms')}) "
      f"health={'|'.join(res['health_lines'])} parts=[{','.join(res['parts'])}] files=[{aud}] mentions={sorted(mentions)} panics={panics}")
