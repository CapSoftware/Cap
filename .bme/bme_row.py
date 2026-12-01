#!/usr/bin/env python3
"""bme_row.py <row dir> <ffmpeg> <truth.json>: one row's facts.
- the transcript (replayed from transcript.jsonl) at each live copy and after Stop: microphone
  ("you") lines, how many repeat the call (word overlap over 0.6 with system lines within 3 s),
  the call's lines, and the microphone lines the note deleted (and when);
- the person's sentence (row "speaks"): its words in microphone lines and in system lines;
- the lag of the backup's file behind the system track (10 ms envelopes, +-500 ms);
- the log lines that show the switch and the backup."""
import glob, json, math, os, re, struct, subprocess, sys

R, FF, TRUTH = sys.argv[1], sys.argv[2], sys.argv[3]
name = os.path.basename(R)
out = [f"--- {name}"]


def words(text):
    return re.findall(r"[a-z']+", text.lower())


def replay(path):
    state, deleted, order = {}, {}, 0
    for line in open(path, errors="replace"):
        try:
            rec = json.loads(line)
        except ValueError:
            continue
        if not isinstance(rec, dict):
            continue
        op = rec.get("op")
        order += 1
        if op == "upsert":
            u = rec.get("utterance") or {}
            if "id" in u:
                state[u["id"]] = u
        elif op == "delete":
            for i in rec.get("ids", []):
                if i in state:
                    deleted[i] = (order, state.pop(i))
    return state, deleted


def is_mic(u):
    return str(u.get("source", "")).lower() == "mic"


def repeats(m, sys_lines):
    mw = set(words(m.get("text", "")))
    if not mw:
        return 0.0
    near = set()
    for s in sys_lines:
        if s.get("startMs", 0) - 3000 <= m.get("endMs", 0) and s.get("endMs", 0) + 3000 >= m.get("startMs", 0):
            near |= set(words(s.get("text", "")))
    return len(mw & near) / len(mw)


truth = json.load(open(TRUTH))
sentence = [u for u in truth["utterances"] if u["track"] == "mic" and u["start_ms"] == 51795]
SENT = words(sentence[0]["text"]) if sentence else []
SENT_KEY = set(SENT) - {"and", "the", "up", "his", "down", "of", "a", "to", "he"}


def lcs(a, b):
    if not a or not b:
        return 0
    prev = [0] * (len(b) + 1)
    for x in a:
        cur = [0]
        for j, y in enumerate(b):
            cur.append(prev[j] + 1 if x == y else max(prev[j + 1], cur[j]))
        prev = cur
    return prev[-1]


CALL_TRUTH = []
for u in truth["utterances"]:
    if u["track"] == "system" and u["start_ms"] < 118600:
        CALL_TRUTH += words(u["text"])
for u in truth["utterances"]:
    if u["track"] == "system" and u["end_ms"] <= 36000:
        CALL_TRUTH += words(u["text"])


def call_words_under_you(mic_lines, sys_lines):
    """Words of microphone lines that match a system line's words in order within 3 s."""
    total = 0
    for m in mic_lines:
        near = [s for s in sys_lines
                if s.get("startMs", 0) - 3000 <= m.get("endMs", 0) and s.get("endMs", 0) + 3000 >= m.get("startMs", 0)]
        near.sort(key=lambda s: s.get("startMs", 0))
        total += lcs(words(m.get("text", "")), [w for s in near for w in words(s.get("text", ""))])
    return total


def sentence_hits(lines):
    got = set(w for u in lines for w in words(u.get("text", "")))
    return len(SENT_KEY & got)


def describe(label, path):
    state, deleted = replay(path)
    lines = sorted(state.values(), key=lambda u: u.get("startMs", 0))
    mic = [u for u in lines if is_mic(u)]
    mic_final = [u for u in mic if u.get("isFinal")]
    sys_lines = [u for u in lines if not is_mic(u)]
    sys_final = [u for u in sys_lines if u.get("isFinal")]
    rep = [u for u in mic_final if repeats(u, sys_lines) > 0.6]
    via = [u for u in mic_final if u.get("via")]
    del_mic = [(o, u) for o, u in deleted.values() if is_mic(u)]
    mic_words = sum(len(words(u.get("text", ""))) for u in mic_final)
    sys_seq = [w for u in sorted(sys_final, key=lambda u: u.get("startMs", 0)) for w in words(u.get("text", ""))]
    mic_seq = [w for u in sorted(mic_final, key=lambda u: u.get("startMs", 0)) for w in words(u.get("text", ""))]
    out.append(f"  [{label}] WORDS you={mic_words} call-words-under-you={call_words_under_you(mic_final, sys_lines)} "
               f"(vs truth in order {lcs(CALL_TRUTH, mic_seq)}) | system words={len(sys_seq)} call truth on system={lcs(CALL_TRUTH, sys_seq)}/{len(CALL_TRUTH)}")
    out.append(f"  [{label}] you lines: final={len(mic_final)} (via backup {len(via)}) partial={len(mic) - len(mic_final)} | "
               f"repeat call >0.6: {len(rep)} | call lines final={len(sys_final)} all={len(sys_lines)} | "
               f"deleted you lines so far={len(del_mic)} | sentence words in you={sentence_hits(mic_final)}/{len(SENT_KEY)} in system={sentence_hits(sys_final)}")
    return {"mic_final": mic_final, "rep": rep, "sys_lines": sys_lines, "del_mic": del_mic}


summary = {}
try:
    summary = json.load(open(os.path.join(R, "summary.json")))
except (OSError, ValueError) as e:
    out.append(f"  no summary: {e}")
docdir = summary.get("docDir") or ""
final_path = os.path.join(docdir, "transcript.jsonl") if docdir else ""
if not (final_path and os.path.exists(final_path)):
    found = glob.glob(os.path.join(R, "data", "**", "transcript.jsonl"), recursive=True)
    final_path = found[0] if found else ""

for snap in sorted(glob.glob(os.path.join(R, "snap", "t*.jsonl"))):
    describe("live " + os.path.basename(snap)[:-6], snap)
final = describe("final", final_path) if final_path else None
if final:
    for u in final["mic_final"]:
        r = repeats(u, final["sys_lines"])
        out.append(f"    you {u.get('startMs')}-{u.get('endMs')} via={u.get('via')} overlap={r:.2f} | {u.get('text', '')[:110]}")
    for o, u in sorted(final["del_mic"], key=lambda x: x[0]):
        r = repeats(u, final["sys_lines"])
        out.append(f"    DELETED you (op {o}) {u.get('startMs')}-{u.get('endMs')} final={u.get('isFinal')} via={u.get('via')} overlap={r:.2f} | {u.get('text', '')[:100]}")
    for u in [x for x in final["sys_lines"] if x.get("isFinal")][:60]:
        out.append(f"    call {u.get('startMs')}-{u.get('endMs')} | {u.get('text', '')[:90]}")
# Replies rows: each reply kept as a "you" line (live t159, final), or deleted.
REPLIES = [(112.5, "yes"), (115.5, "okay"), (118.8, "sure, sounds good"), (121.0, "got it"),
           (126.0, "no problem"), (129.7, "makes sense"), (136.0, "right"), (138.0, "thank you")]


def norm(ws):
    return ["okay" if w in ("ok", "okay") else w for w in ws]


def find_reply(lines, t_ms, text):
    want = set(norm(words(text)))
    hits = [u for u in lines if is_mic(u) and abs(u.get("startMs", 0) - t_ms) < 3000
            and want & set(norm(words(u.get("text", ""))))]
    return hits


if "replies" in name and final_path:
    snaps = sorted(glob.glob(os.path.join(R, "snap", "t159.jsonl")))
    live_state = replay(snaps[0])[0] if snaps else {}
    fstate, fdel = replay(final_path)
    kept_live = kept_final = 0
    for t, text in REPLIES:
        t_ms = int((t + 11.5) * 1000)
        lv = find_reply(live_state.values(), t_ms, text)
        fn = find_reply(fstate.values(), t_ms, text)
        dl = find_reply([u for _, u in fdel.values()], t_ms, text)
        kept_live += bool(lv)
        kept_final += bool(fn)
        out.append(f"  REPLY '{text}' ~{t_ms} ms: live {'KEPT' if lv else 'missing'} final {'KEPT' if fn else 'missing'}"
                   f"{' DELETED-op' if dl else ''} | " + " / ".join(f"{u.get('startMs')} {u.get('text')!r} via={u.get('via')}" for u in (fn or lv or dl))[:200])
    out.append(f"  REPLIES kept live {kept_live}/8 final {kept_final}/8")
# The summary's own view (after Stop) as a cross-check.
su = summary.get("utterances", [])
out.append(f"  summary: you final={sum(1 for u in su if is_mic(u) and u.get('final'))} system final={sum(1 for u in su if not is_mic(u) and u.get('final'))} "
           f"drainMs={summary.get('drainMs')} audio={summary.get('audio')}")

# Tracks.
tracks = {}
for f in glob.glob(os.path.join(docdir, "**", "*.ogg"), recursive=True) if docdir else []:
    tracks[os.path.basename(f)] = f
out.append(f"  tracks: {sorted(tracks)}")


def env(path, start_s, dur_s):
    raw = subprocess.run([FF, "-v", "error", "-ss", str(start_s), "-t", str(dur_s), "-i", path, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"],
                         capture_output=True).stdout
    n = len(raw) // 4
    s = struct.unpack(f"<{n}f", raw[: n * 4])
    return [math.sqrt(sum(x * x for x in s[i:i + 80]) / 80) for i in range(0, n - 80, 80)]


def lag(a_path, b_path, start_s=5, dur_s=60):
    a, b = env(a_path, start_s, dur_s), env(b_path, start_s, dur_s)
    n = min(len(a), len(b))
    if n < 200:
        return None
    a, b = a[:n], b[:n]

    def corr(l):
        xs = a[max(0, -l):n - max(0, l)]
        ys = b[max(0, l):n - max(0, -l)]
        mx, my = sum(xs) / len(xs), sum(ys) / len(ys)
        num = sum((x - mx) * (y - my) for x, y in zip(xs, ys))
        den = math.sqrt(sum((x - mx) ** 2 for x in xs) * sum((y - my) ** 2 for y in ys))
        return num / den if den else 0.0

    best = max(range(-100, 101), key=corr)
    ra = math.sqrt(sum(x * x for x in a) / n) or 1e-12
    rb = math.sqrt(sum(x * x for x in b) / n) or 1e-12
    return best * 5, corr(best), 20 * math.log10(ra / rb)


sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import onset as _on
others = [p for k, p in tracks.items() if k.startswith("others")]
backup0 = [p for k, p in tracks.items() if k.startswith("backup")]
if not backup0 and os.path.exists(os.path.join(R, "healthy")):
    backup0 = [p for k, p in tracks.items() if k.startswith("you")]
if others and backup0:
    for label, ss, dur in (("burst 1 (before shift)", 1.0, 4.5), ("burst 2 (after shift)", 8.0, 3.3)):
        a, b = _on.onset(FF, others[0], ss, dur), _on.onset(FF, backup0[0], ss, dur)
        out.append(f"  {label}: system {a} ms backup {b} ms -> backup lags " + (f"{b - a:.0f} ms" if a is not None and b is not None else "n/a"))
backup = [p for k, p in tracks.items() if k.startswith("backup")]
you = [p for k, p in tracks.items() if k.startswith("you")]
if others and backup:
    r = lag(others[0], backup[0])
    if r:
        out.append(f"  backup file lags the system track by {r[0]} ms (env corr {r[1]:.2f}), backup {-r[2]:+.1f} dB vs system")
if others and you:
    r = lag(others[0], you[0], 125, 25)
    if r:
        out.append(f"  you track 125-150 s lags the system track by {r[0]} ms (env corr {r[1]:.2f}), you {-r[2]:+.1f} dB vs system")

logs = ""
for f in glob.glob(os.path.join(R, "logs", "*")) + [os.path.join(R, "app.err"), os.path.join(R, "app.out")]:
    try:
        logs += re.sub(r"\x1b\[[0-9;]*m", "", open(f, errors="replace").read())
    except OSError:
        pass
L = logs.splitlines()
for key in ("taken from the backup microphone", "taken from the note's own microphone again", "the backup microphone is open",
            "the backup microphone's first sample", "the backup microphone's kind", "backup microphone did not open",
            "no backup for this note", "steps aside", "lid is closed", "the meeting microphone's kind", "screen reader",
            "meeting health line", "echo", "panicked"):
    hits = [l for l in L if key in l]
    out.append(f"  log '{key}': {len(hits)}")
    for l in hits[:4] if key not in ("meeting health line",) else hits[:2] + hits[-2:]:
        out.append(f"      {l.strip()[:260]}")
run = open(os.path.join(R, "run.txt")).read().strip().replace("\n", " | ") if os.path.exists(os.path.join(R, "run.txt")) else ""
out.append(f"  run: {run}")
# Drift: the tone marker after the content, against burst 2, in the mic-side and system tracks.
def tone_onset(path, ss, dur):
    try:
        import numpy as np
    except ImportError:
        return None
    raw = subprocess.run([FF, "-v", "error", "-ss", str(ss), "-t", str(dur), "-i", path, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"],
                         capture_output=True).stdout
    x = np.frombuffer(raw, dtype=np.float32).astype(np.float64)
    if len(x) < 2000:
        return None
    t = np.arange(len(x)) / 16000.0
    y = x * np.exp(-2j * np.pi * 2900 * t)
    k = np.ones(160) / 160
    band = np.abs(np.convolve(y, k, "same")) ** 2
    tot = np.convolve(x * x, k, "same") + 1e-12
    r = band / tot
    on = r > 0.25
    run = np.convolve(on.astype(float), np.ones(1600), "full")[:len(on)]
    idx = np.argmax(run >= 1600) if (run >= 1600).any() else None
    if idx is None:
        return None
    start = idx - 1599
    return ss * 1000 + start / 16.0


tone_file = None
try:
    m = re.search(r"tone marker at file ([0-9.]+) s", open(os.path.join(R, "prep.txt")).read())
    tone_file = float(m.group(1)) if m else None
except OSError:
    pass
if tone_file and others and backup0:
    b2s = _on.onset(FF, others[0], 8.0, 3.3)
    b2m = _on.onset(FF, backup0[0], 8.0, 3.3)
    ss = tone_file + 1.5 - 1.0
    t3s = tone_onset(others[0], ss, 7.0)
    t3m = tone_onset(backup0[0], ss, 7.0)
    if None not in (b2s, b2m, t3s, t3m):
        span = (t3s - b2s) / 1000.0
        drift = ((t3m - t3s) - (b2m - b2s)) / span
        out.append(f"  DRIFT mic side vs system {drift:+.2f} ms/s over {span:.0f} s (lag at burst 2 {b2m - b2s:+.0f} ms, at tone {t3m - t3s:+.0f} ms); "
                   f"vs player clock: system {((t3s - b2s) - (tone_file * 1000 - 8000)) / span:+.2f} ms/s, mic side {((t3m - b2m) - (tone_file * 1000 - 8000)) / span:+.2f} ms/s")
    else:
        out.append(f"  DRIFT n/a (burst2 {b2s} {b2m} tone {t3s} {t3m})")

# Person's line at about 30 s: does it start with call words?
if final_path:
    for label, path in ((f"live", sorted(glob.glob(os.path.join(R, "snap", "t*.jsonl")))[-1] if glob.glob(os.path.join(R, "snap", "t*.jsonl")) else None), ("final", final_path)):
        if not path:
            continue
        st, _ = replay(path)
        sys_l = [u for u in st.values() if not is_mic(u)]
        for u in st.values():
            if not is_mic(u):
                continue
            ws = words(u.get("text", ""))
            if len(SENT_KEY & set(ws)) >= 3:
                lead = ws[:ws.index("alexander")] if "alexander" in ws else []
                near = set()
                for sl in sys_l:
                    if sl.get("startMs", 0) - 3000 <= u.get("endMs", 0) and sl.get("endMs", 0) + 3000 >= u.get("startMs", 0):
                        near |= set(words(sl.get("text", "")))
                out.append(f"  PERSON [{label}] {u.get('startMs')} lead-call-words {sum(1 for w in lead if w in near)} (lead {lead}) | {' '.join(ws[:10])}")

# Person line voice vs the user voice, and any delete touching it.
if final_path and SENT_KEY:
    user, pid, pvoice, touched, n = None, None, None, [], 0
    for line in open(final_path, errors="replace"):
        n += 1
        try:
            r = json.loads(line)
        except ValueError:
            continue
        op = r.get("op")
        if op == "speakerNames":
            user = (r.get("names") or {}).get("user")
        elif op == "upsert":
            u = r.get("utterance") or {}
            if is_mic(u) and len(SENT_KEY & set(words(u.get("text", "")))) >= 3:
                pid, pvoice = u.get("id"), u.get("speakerId")
        elif op == "delete" and pid and any(i == pid or i.startswith(pid + "#") for i in r.get("ids", [])):
            touched.append(n)
        elif op == "speakers" and pid:
            for i, v in r.get("assign", []):
                if i == pid:
                    pvoice = v
    if pid:
        out.append(f"  VOICE person line {pid} voice {pvoice} | user at end {user} | deletes touching it at ops {touched or 'none'}")
    else:
        out.append(f"  VOICE person line not found | user at end {user}")

# Word-time rows: transcript word start minus the word's true onset (burst 2 maps file time to
# each track's timeline).
WJ = os.path.join(R, "audio", "words.json")
if os.path.exists(WJ) and others and backup0 and final_path:
    layout = json.load(open(WJ))
    s2 = _on.onset(FF, others[0], 8.0, 3.3)
    b2 = _on.onset(FF, backup0[0], 8.0, 3.3)
    sw = re.search(r"taken from the backup microphone from_ms=\d+ at_ms=(\d+)", logs)
    switch_ms = int(sw.group(1)) if sw else None
    for label, path in (("live t159", os.path.join(R, "snap", "t159.jsonl")), ("final", final_path)):
        if not os.path.exists(path):
            continue
        st, _ = replay(path)
        tw = {"mic": [], "system": []}
        for u in st.values():
            for w in u.get("words", []):
                tw["mic" if is_mic(u) else "system"].append((re.sub(r"[^a-z']", "", w.get("text", "").lower()), w.get("startMs", 0), u.get("via")))
        for item in layout:
            base = b2 if item["kind"] == "person" else s2
            if base is None:
                continue
            true = base + item["file_ms"] - 8000
            pool = tw["mic" if item["kind"] == "person" else "system"]
            cand = [(abs(t - true), t, via) for w, t, via in pool if w == item["text"] and abs(t - true) < 3000]
            if item["kind"] == "system":
                cat = "system"
            elif os.path.exists(os.path.join(R, "healthy")):
                cat = "ref-primary"
            elif switch_ms is not None and true >= switch_ms:
                cat = "live-backup"
            else:
                cat = "refill"
            if cand:
                _, t, via = min(cand)
                out.append(f"  WT [{label}] {cat} {item['text']} true {true:.0f} got {t} err {t - true:+.0f} via={via}")
            else:
                out.append(f"  WT [{label}] {cat} {item['text']} true {true:.0f} MISSING")

print("\n".join(out))
