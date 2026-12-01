#!/usr/bin/env python3
"""prep.py <ffmpeg> <fixtures> <out dir> <secs of call> <level db> <colour 0/1> <speaks 0/1>
Writes call.f32 (what the far side says, played to the default output, at the fixture's level)
and copy.f32 (what the backup hears: the call room-coloured, set <level db> below a -20 dBFS
near voice by active speech level; with speaks=1 also the person's sentence at -20 dBFS, 28 s in).
All mono f32 48 kHz. Prints the levels."""
import array, json, math, os, subprocess, sys

FF, FIX, OUT, SECS, LEVEL, COLOUR, SPEAKS = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4]), float(sys.argv[5]), sys.argv[6] == "1", sys.argv[7] == "1"
NEAR_DB = -20.0
RATE = 48000


def ff(args, out):
    subprocess.run([FF, "-v", "error", "-y"] + args + ["-f", "f32le", "-ar", "48000", "-ac", "1", out], check=True)


def load(path):
    a = array.array("f")
    with open(path, "rb") as f:
        a.frombytes(f.read())
    return a


def active_db(a):
    n = RATE // 50
    frames = []
    for i in range(0, len(a) - n, n):
        s = 0.0
        for x in a[i:i + n:4]:
            s += x * x
        frames.append(s / len(range(i, i + n, 4)))
    dbs = sorted(10 * math.log10(p) for p in frames if p > 0)
    if not dbs:
        return -200.0
    top = dbs[int(len(dbs) * 0.95)]
    act = [10 ** (d / 10) for d in dbs if d > top - 25]
    return 10 * math.log10(sum(act) / len(act))


call = os.path.join(OUT, "call.f32")
ff(["-i", os.path.join(FIX, "others.opus"), "-filter_complex",
    "[0:a]atrim=0:118.6,asetpts=PTS-STARTPTS,aresample=48000,aformat=channel_layouts=mono[a];"
    "[0:a]atrim=0:36,asetpts=PTS-STARTPTS,aresample=48000,aformat=channel_layouts=mono[b];"
    f"[a][b]concat=n=2:v=0:a=1,atrim=0:{SECS}[c]", "-map", "[c]"], call)
MODE = sys.argv[7]


def say_words(ws, voice):
    out = []
    for n, w in enumerate(ws):
        aiff = os.path.join(OUT, f"w_{voice}_{n}.aiff")
        subprocess.run(["say", "-v", voice, "-o", aiff, w], check=False)
        if not os.path.exists(aiff):
            subprocess.run(["say", "-o", aiff, w], check=True)
        f = os.path.join(OUT, f"w_{voice}_{n}.f32")
        ff(["-i", aiff, "-af", "silenceremove=start_periods=1:start_threshold=-50dB,areverse,silenceremove=start_periods=1:start_threshold=-50dB,areverse"], f)
        a = load(f)
        g = 10 ** ((NEAR_DB - active_db(a)) / 20)
        out.append((w, array.array("f", (x * g for x in a))))
    return out


def clip(words_audio):
    """Words 0.8 s apart: the clip and each word's start (samples) in it."""
    buf, starts = array.array("f"), []
    for w, a in words_audio:
        starts.append((w, len(buf)))
        buf += a
        buf += array.array("f", bytes(4 * int(0.8 * RATE)))
    return buf, starts


WORDS = []
PERSON_AT = []
if MODE == "3":
    # Word-time layout (content seconds): call speech with silent windows where the person says a
    # list of separate words into the backup only, and two lists said by the call itself.
    full = os.path.join(OUT, "others_full.f32")
    ff(["-i", os.path.join(FIX, "others.opus"), "-af", "aresample=48000,aformat=channel_layouts=mono"], full)
    oth = load(full)
    P = [["apple", "bridge", "candle", "dolphin", "engine", "forest", "guitar", "harbor"],
         ["island", "jacket", "kettle", "lemon", "mirror", "needle", "orange", "pepper"],
         ["quarter", "rabbit", "saddle", "tiger", "umbrella", "velvet", "wizard", "yellow"],
         ["zebra", "anchor", "button", "carpet", "desert", "eagle", "feather", "garden"]]
    S = [["hammer", "violin", "jungle", "kitten", "ladder", "magnet", "napkin", "oyster"],
         ["parrot", "pillow", "rocket", "salmon", "tunnel", "lantern", "wagon", "yogurt"]]
    call_buf = array.array("f", bytes(4 * int(SECS * RATE)))

    def put(buf, at_s, a):
        at = int(at_s * RATE)
        for i, x in enumerate(a):
            if at + i < len(buf):
                buf[at + i] = x

    for (dst, src_from, src_to) in ((0, 0, 20), (32, 20, 40), (64, 40, 60), (96, 60, 74)):
        put(call_buf, dst, oth[int(src_from * RATE):int(src_to * RATE)])
    for at_s, ws in ((52.5, S[0]), (125.0, S[1])):
        c, starts = clip(say_words(ws, "Daniel"))
        put(call_buf, at_s, c)
        WORDS += [{"kind": "system", "text": w, "file_ms": 10000 + int(at_s * 1000) + st * 1000 // RATE} for w, st in starts]
    for at_s, ws in ((21.0, P[0]), (85.0, P[1]), (113.0, P[2]), (138.0, P[3])):
        c, starts = clip(say_words(ws, "Samantha"))
        PERSON_AT.append((at_s, c))
        WORDS += [{"kind": "person", "text": w, "file_ms": 10000 + int(at_s * 1000) + st * 1000 // RATE} for w, st in starts]
    with open(call, "wb") as f:
        call_buf.tofile(f)
    json.dump(WORDS, open(os.path.join(OUT, "words.json"), "w"))
    print(f"word layout: {len(WORDS)} words")
coloured = os.path.join(OUT, "coloured.f32")
room = "aecho=0.8:0.6:11|23|37|59:0.5|0.35|0.25|0.15,lowpass=f=6000" if COLOUR else "anull"
ff(["-f", "f32le", "-ar", "48000", "-ac", "1", "-i", call, "-af", room], coloured)
c = load(coloured)
g = 10 ** ((NEAR_DB - LEVEL - active_db(c)) / 20)
copy = array.array("f", (x * g for x in c))
print(f"call active {active_db(load(call)):.1f} dBFS; copy active {active_db(copy):.1f} dBFS (target {NEAR_DB - LEVEL:.1f}), colour={COLOUR}")
if SPEAKS:
    sent = os.path.join(OUT, "sentence.f32")
    ff(["-i", os.path.join(FIX, "you.opus"), "-af", "atrim=51.6:59.6,asetpts=PTS-STARTPTS"], sent)
    s = load(sent)
    gs = 10 ** ((NEAR_DB - active_db(s)) / 20)
    at = int(18.5 * RATE)  # note time about 30 s
    for i, x in enumerate(s):
        if at + i < len(copy):
            copy[at + i] += x * gs
    print(f"sentence active {active_db(array.array('f', (x * gs for x in s))):.1f} dBFS at 28.0 s of the copy")
for at_s, c in PERSON_AT:
    at = int(at_s * RATE)
    for i, x in enumerate(c):
        if at + i < len(copy):
            copy[at + i] += x
if sys.argv[7] == "2":
    # The person's short replies into the backup only (content time s, text), at -20 dBFS, spoken
    # by the system voice: six over the call talking, two just after a call sentence ends.
    REPLIES = [(112.5, "yes"), (115.5, "okay"), (118.8, "sure, sounds good"), (121.0, "got it"),
               (126.0, "no problem"), (129.7, "makes sense"), (136.0, "right"), (138.0, "thank you")]
    for n, (t, text) in enumerate(REPLIES):
        aiff = os.path.join(OUT, f"reply{n}.aiff")
        subprocess.run(["say", "-v", "Samantha", "-o", aiff, text], check=False)
        if not os.path.exists(aiff):
            subprocess.run(["say", "-o", aiff, text], check=True)
        rf = os.path.join(OUT, f"reply{n}.f32")
        ff(["-i", aiff, "-af", "silenceremove=start_periods=1:start_threshold=-50dB"], rf)
        r = load(rf)
        gr = 10 ** ((NEAR_DB - active_db(r)) / 20)
        at = int(t * RATE)
        for i, x in enumerate(r):
            if at + i < len(copy):
                copy[at + i] += x * gr
        print(f"reply '{text}' at content {t} s ({len(r) / RATE:.2f} s long)")
# A 10 s lead: a 200 ms noise burst at 2 s (measured live to line the two up) and at 8 s (checks
# the shift), the same in both files, then the content.
import random
rnd = random.Random(7)
burst = array.array("f", (rnd.uniform(-0.17, 0.17) for _ in range(RATE // 5)))
lead = array.array("f", bytes(4 * 10 * RATE))
for at in (2 * RATE, 8 * RATE):
    for i, x in enumerate(burst):
        lead[at + i] = x
callc = load(call)
with open(call, "wb") as f:
    # After the content: 1 s quiet, a 300 ms 2.9 kHz tone in both files (the drift marker), 1 s.
    tone = array.array("f", (0.14 * math.sin(2 * math.pi * 2900 * i / RATE) for i in range(int(0.3 * RATE))))
    quiet = array.array("f", bytes(4 * RATE))
    tail = quiet + tone + quiet
    (lead + callc + tail).tofile(f)
copy = lead + copy[:len(callc)] + array.array("f", bytes(4 * max(0, len(callc) - len(copy)))) + tail
print(f"tone marker at file {10 + len(callc) / RATE + 1.0:.3f} s")
peak = max(abs(x) for x in copy)
print(f"copy peak {20 * math.log10(peak or 1e-12):.1f} dBFS")
with open(os.path.join(OUT, "copy.f32"), "wb") as f:
    copy.tofile(f)
