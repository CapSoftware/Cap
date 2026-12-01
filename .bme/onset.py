#!/usr/bin/env python3
"""Onset of a noise burst in a track (1 ms envelope), and the live aligner.
align: onset.py align <row dir> <ffmpeg> <t_rec ms> <target lag ms>
  waits until 7 s into the note, finds the 2 s burst in the note's system track and the backup's
  file, and tells the copy player to shift so the backup lands <target> ms behind the system track."""
import glob, math, os, struct, subprocess, sys, time


def env_db(ff, path, ss, t):
    raw = subprocess.run([ff, "-v", "error", "-ss", str(ss), "-t", str(t), "-i", path, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"],
                         capture_output=True).stdout
    n = len(raw) // 4
    s = struct.unpack(f"<{n}f", raw[: n * 4])
    return [10 * math.log10(sum(x * x for x in s[i:i + 16]) / 16 + 1e-14) for i in range(0, n - 16, 16)]


def onset(ff, path, ss, t):
    e = env_db(ff, path, ss, t)
    if len(e) < 100:
        return None
    floor = sorted(e)[len(e) // 2]
    peak = max(e)
    if peak - floor < 15:
        return None
    thr = floor + 0.5 * (peak - floor)
    for i, v in enumerate(e):
        if v > thr:
            return ss * 1000 + i
    return None


def tracks(R):
    found = {}
    for f in glob.glob(os.path.join(R, "data", "**", "audio", "*.ogg"), recursive=True):
        b = os.path.basename(f)
        if b.startswith("others"):
            found.setdefault("others", f)
        elif b.startswith("backup"):
            found.setdefault("backup", f)
        elif b.startswith("you"):
            found.setdefault("you", f)
    return found


if __name__ == "__main__" and sys.argv[1] == "align":
    R, ff, t_rec, target = sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
    log = open(os.path.join(R, "run.txt"), "a")
    for attempt, at in enumerate((7.0, 8.0, 9.0)):
        time.sleep(max(0.0, t_rec / 1000 + at - time.time()))
        tr = tracks(R)
        if "backup" not in tr and os.path.exists(os.path.join(R, "healthy")):
            tr["backup"] = tr.get("you")
        if "others" not in tr or not tr.get("backup"):
            log.write(f"align try {attempt}: tracks {sorted(tr)}\n"); log.flush()
            continue
        a = onset(ff, tr["others"], 1.0, 5.5)
        b = onset(ff, tr["backup"], 1.0, 5.5)
        if a is None or b is None:
            log.write(f"align try {attempt}: onsets system={a} backup={b}\n"); log.flush()
            continue
        m = b - a
        shift = target - m
        open(os.path.join(R, "trig_copy.txt"), "a").write(f"shift {int(round(shift))}\n")
        log.write(f"align: burst 1 system {a:.0f} ms backup {b:.0f} ms -> backup lags {m:.0f} ms, shift copy {shift:+.0f} ms for {target} ms\n")
        break
    else:
        log.write("align: FAILED, no shift\n")
