#!/usr/bin/env python3
"""kfcmp.py [--ffmpeg DIR] [--json OUT.json] A.mp4 B.mp4 [LABEL]: compare two exports frame by frame on the LUMA
plane as decoded (ffmpeg extractplanes=y, raw bytes), over all frames and over KEYFRAMES only.
A keyframe here is a frame both files code as an I frame at the same index. Prints one line and, with --json,
writes the figures: frames in each file, frames compared, frames whose luma differs, the mean and the largest
mean-absolute luma difference over all frames, keyframes common to both, keyframes differing, the largest
mean-absolute luma difference among keyframes, and the first differing index. Needs numpy for the differences
(falls back to exact equality only without it)."""
import argparse, json, os, subprocess, sys

ap = argparse.ArgumentParser()
ap.add_argument("a")
ap.add_argument("b")
ap.add_argument("label", nargs="?", default="")
ap.add_argument("--ffmpeg", default="")
ap.add_argument("--json")
x = ap.parse_args()
exe = ".exe" if os.name == "nt" else ""
FFMPEG = os.path.join(x.ffmpeg, "ffmpeg" + exe) if x.ffmpeg else "ffmpeg"
FFPROBE = os.path.join(x.ffmpeg, "ffprobe" + exe) if x.ffmpeg else "ffprobe"
try:
    import numpy as np
except ImportError:
    np = None


def probe(path):
    r = subprocess.run([FFPROBE, "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0", path],
                       capture_output=True, text=True)
    w, h = [int(v) for v in r.stdout.strip().split(",")[:2]]
    t = subprocess.run([FFPROBE, "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pict_type", "-of", "csv=p=0", path],
                       capture_output=True, text=True)
    types = [l.strip().strip(",") for l in t.stdout.splitlines() if l.strip()]
    return w, h, types


def luma(path):
    return subprocess.Popen([FFMPEG, "-v", "error", "-nostdin", "-i", path, "-vf", "extractplanes=y", "-pix_fmt", "gray", "-f", "rawvideo", "-"],
                            stdout=subprocess.PIPE)


wa, ha, ta = probe(x.a)
wb, hb, tb = probe(x.b)
res = {"label": x.label, "a": os.path.basename(x.a), "b": os.path.basename(x.b), "size_a": f"{wa}x{ha}", "size_b": f"{wb}x{hb}",
       "frames_a": len(ta), "frames_b": len(tb), "keyframes_a": sum(1 for t in ta if t == "I"), "keyframes_b": sum(1 for t in tb if t == "I")}
if (wa, ha) != (wb, hb):
    res["note"] = "different picture size: not compared frame by frame"
else:
    n = wa * ha
    pa, pb = luma(x.a), luma(x.b)
    i = diff = kf = kfdiff = 0
    first = last = None
    mads, kfmax, allmax = [], 0.0, 0.0
    while True:
        fa, fb = pa.stdout.read(n), pb.stdout.read(n)
        if len(fa) < n or len(fb) < n:
            break
        key = i < len(ta) and i < len(tb) and ta[i] == "I" and tb[i] == "I"
        kf += key
        if fa != fb:
            diff += 1
            first = i if first is None else first
            last = i
            kfdiff += key
            if np is not None:
                m = float(np.abs(np.frombuffer(fa, np.uint8).astype(np.int16) - np.frombuffer(fb, np.uint8).astype(np.int16)).mean())
                mads.append(m)
                allmax = max(allmax, m)
                if key:
                    kfmax = max(kfmax, m)
        i += 1
    pa.kill(); pb.kill()
    res.update({"frames_compared": i, "frames_differing": diff, "first_differing": first, "last_differing": last, "keyframes_common": kf, "keyframes_differing": kfdiff,
                "largest_mad_luma_keyframes": round(kfmax, 4) if np is not None else None,
                "largest_mad_luma_all": round(allmax, 4) if np is not None else None,
                "mean_mad_luma_of_differing": round(sum(mads) / len(mads), 4) if mads else (0.0 if np is not None else None)})
if x.json:
    old = json.load(open(x.json)) if os.path.exists(x.json) else []
    old.append(res)
    json.dump(old, open(x.json, "w"), indent=1)
if "note" in res:
    print(f"KF {x.label}: {res['a']} against {res['b']}: {res['note']} ({res['size_a']} against {res['size_b']})")
else:
    word = "IDENTICAL" if res["frames_differing"] == 0 and res["frames_a"] == res["frames_b"] else "differ"
    print(f"KF {x.label}: {res['a']} against {res['b']}: {word}; all frames {res['frames_differing']} of {res['frames_compared']} differ "
          f"(largest mean abs luma {res['largest_mad_luma_all']}, first at {res['first_differing']}, last at {res['last_differing']}); keyframes {res['keyframes_differing']} of "
          f"{res['keyframes_common']} differ (largest mean abs luma {res['largest_mad_luma_keyframes']}); frames {res['frames_a']}/{res['frames_b']}")
