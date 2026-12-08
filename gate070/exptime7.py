#!/usr/bin/env python3
"""exptime7.py OUT --arm NAME=EXE ... --proj NAME=CAPDIR ... [--kinds default,fixed,ffmpeg] [--reps 4]
Stage 2B export rows: every arm exports every project in every settings kind, rotated order per rep (interleaved).
kinds: default = CLI defaults; fixed = 1080p 30 fps Maximum; ffmpeg = defaults + --force-ffmpeg-decoder.
Per export: rc, seconds, output width/height/fps/frames/bytes, md5, error tail (rc != 0, for the #4711 frame message).
Rep 0 outputs are kept; at the end each arm's rep-0 output is compared with every other arm's (same project and kind)
by PSNR/SSIM when bytes differ (ffmpeg lavfi), so "bytes differ" comes with a frame comparison."""
import argparse, hashlib, json, os, shutil, subprocess, time

ap = argparse.ArgumentParser()
ap.add_argument("out")
ap.add_argument("--arm", action="append", required=True)
ap.add_argument("--proj", action="append", required=True)
ap.add_argument("--kinds", default="default,fixed")
ap.add_argument("--reps", type=int, default=4)
ap.add_argument("--ff", default=r"C:\rig\ff")
a = ap.parse_args()
OUT = a.out
os.makedirs(OUT, exist_ok=True)
ARMS = dict(x.split("=", 1) for x in a.arm)
PROJ = dict(x.split("=", 1) for x in a.proj)
KINDS = a.kinds.split(",")
FIXED = json.dumps({"format": "Mp4", "fps": 30, "resolution_base": {"x": 1920, "y": 1080}, "compression": "Maximum", "custom_bpp": None})
SETTINGS = {"fixed": FIXED,
            "p1080": json.dumps({"format": "Mp4", "fps": 60, "resolution_base": {"x": 1920, "y": 1080}, "compression": "Maximum", "custom_bpp": None}),
            "p1080ff": json.dumps({"format": "Mp4", "fps": 60, "resolution_base": {"x": 1920, "y": 1080}, "compression": "Maximum", "custom_bpp": None}),
            "p4k": json.dumps({"format": "Mp4", "fps": 60, "resolution_base": {"x": 3840, "y": 2160}, "compression": "Maximum", "custom_bpp": None})}
FFPROBE = os.path.join(a.ff, "ffprobe.exe" if os.name == "nt" else "ffprobe")
FFMPEG = os.path.join(a.ff, "ffmpeg.exe" if os.name == "nt" else "ffmpeg")
rows = []
keep = os.path.join(OUT, "keep")
os.makedirs(keep, exist_ok=True)


def info(path):
    r = subprocess.run([FFPROBE, "-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries",
                        "stream=width,height,avg_frame_rate,nb_read_packets:format=duration", "-of", "json", path],
                       capture_output=True, text=True)
    try:
        d = json.loads(r.stdout)
        s = d["streams"][0]
        h = hashlib.md5(open(path, "rb").read()).hexdigest()
        return {"w": s.get("width"), "h": s.get("height"), "fps": s.get("avg_frame_rate"), "frames": s.get("nb_read_packets"),
                "dur": d["format"].get("duration"), "bytes": os.path.getsize(path), "md5": h}
    except Exception as e:  # noqa: BLE001
        return {"probe_error": str(e)[:200]}


names = list(ARMS)
for rep in range(a.reps):
    for kind in KINDS:
        for pi, (pname, src) in enumerate(PROJ.items()):
            k = (rep + pi) % len(names)
            order = names[k:] + names[:k]
            for side in order:
                tag = f"{pname}-{kind}-{side}-{rep}"
                work = os.path.join(OUT, "work", tag + ".cap")
                shutil.rmtree(work, ignore_errors=True)
                shutil.copytree(src.replace("{side}", side), work)
                mp4 = work + ".mp4"
                cmd = [ARMS[side], "--log-level", "info", "export", work, "--output", mp4]
                if kind in SETTINGS:
                    cmd += ["--settings-json", SETTINGS[kind]]
                if kind == "ffmpeg" or kind.endswith("ff"):
                    cmd += ["--force-ffmpeg-decoder"]
                t0 = time.perf_counter()
                try:
                    r = subprocess.run(cmd, capture_output=True, text=True, timeout=1800)
                    rc, text = r.returncode, r.stdout + r.stderr
                except subprocess.TimeoutExpired:
                    rc, text = "timeout", ""
                secs = round(time.perf_counter() - t0, 2)
                row = {"project": pname, "kind": kind, "side": side, "rep": rep, "rc": rc, "s": secs,
                       "out": info(mp4) if os.path.exists(mp4) else None,
                       "err": [l[:300] for l in text.splitlines() if "rror" in l or "frame" in l.lower() and "undecodable" in l.lower()][-6:],
                       "tail": text[-600:] if rc != 0 else "",
                       "hwaccel_failed": text.count("hardware accelerator failed"), "vt_setup_failed": text.count("Failed setup for format videotoolbox"),
                       "named": [l[:400] for l in text.splitlines() if "undecodable" in l.lower() or "could not be decoded" in l.lower() or ("export" in l.lower() and "frame" in l.lower() and ("fail" in l.lower() or "error" in l.lower()))][:8] if rc != 0 else []}
                rows.append(row)
                print(time.strftime("%H:%M:%S"), json.dumps({x: v for x, v in row.items() if x not in ("tail", "err")}), flush=True)
                json.dump(rows, open(os.path.join(OUT, "exptime7.json"), "w"), indent=1)
                if rep == 0 and os.path.exists(mp4):
                    shutil.copy(mp4, os.path.join(keep, tag + ".mp4"))
                shutil.rmtree(work, ignore_errors=True)
                if os.path.exists(mp4):
                    os.remove(mp4)

cmp = []
for pname in PROJ:
    for kind in KINDS:
        for i, x in enumerate(names):
            for y in names[i + 1:]:
                fx, fy = (os.path.join(keep, f"{pname}-{kind}-{s}-0.mp4") for s in (x, y))
                if not (os.path.exists(fx) and os.path.exists(fy)):
                    continue
                same = open(fx, "rb").read() == open(fy, "rb").read()
                res = {"project": pname, "kind": kind, "a": x, "b": y, "bytes_identical": same}
                if not same:
                    r = subprocess.run([FFMPEG, "-v", "info", "-nostats", "-i", fx, "-i", fy, "-lavfi",
                                        "[0:v][1:v]scale2ref[a][b];[a][b]ssim;[0:v][1:v]scale2ref[c][d];[c][d]psnr", "-f", "null", "-"],
                                       capture_output=True, text=True, timeout=1800)
                    res["ssim_psnr"] = [l.strip()[:300] for l in r.stderr.splitlines() if "SSIM" in l or "PSNR" in l][-2:]
                    md = []
                    for f in (fx, fy):
                        r2 = subprocess.run([FFMPEG, "-v", "error", "-i", f, "-map", "0:v", "-f", "framemd5", "-"], capture_output=True, text=True, timeout=1800)
                        md.append([l.split(",")[-1].strip() for l in r2.stdout.splitlines() if l and not l.startswith("#")])
                    n = min(len(md[0]), len(md[1]))
                    diff = [i for i in range(n) if md[0][i] != md[1][i]]
                    res["frames"] = [len(md[0]), len(md[1])]
                    res["frames_differing"] = len(diff) + abs(len(md[0]) - len(md[1]))
                    res["first_differing"] = diff[:10]
                    r3 = subprocess.run([FFMPEG, "-v", "info", "-nostats", "-i", fx, "-i", fy, "-lavfi",
                                         "[0:v][1:v]scale2ref[a][b];[a][b]blend=all_mode=difference,format=gray,bbox=min_val=3",
                                         "-f", "null", "-"], capture_output=True, text=True, timeout=1800)
                    bb = [l[l.index("x1:"):].strip()[:120] for l in r3.stderr.splitlines() if "x1:" in l]
                    res["diff_bbox_samples"] = bb[:3] + bb[len(bb) // 2:len(bb) // 2 + 1] + bb[-2:]
                    res["diff_bbox_frames"] = len(bb)
                cmp.append(res)
                print("CMP", json.dumps(res), flush=True)
json.dump(cmp, open(os.path.join(OUT, "compare.json"), "w"), indent=1)
print("EXPTIME7_DONE", flush=True)
