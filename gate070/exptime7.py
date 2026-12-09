#!/usr/bin/env python3
"""exptime7.py OUT --arm NAME=EXE ... --proj NAME=CAPDIR ... [--kinds default,fixed,ffmpeg] [--reps 4]
Stage 2B export rows: every arm exports every project in every settings kind, rotated order per rep (interleaved).
kinds: default = CLI defaults; fixed = 1080p 30 fps Maximum; ffmpeg = defaults + --force-ffmpeg-decoder.
Per export: rc, seconds, output width/height/fps/frames/bytes, md5, error tail (rc != 0, for the #4711 frame message).
Rep 0 outputs are kept; at the end each arm's rep-0 output is compared with every other arm's (same project and kind)
by PSNR/SSIM when bytes differ (ffmpeg lavfi), so "bytes differ" comes with a frame comparison.
Fixture check (fxcheck.py beside this file): --claim NAME=pointer+click+zoom says what the row claims to exercise;
before the exports every project is read (pointer moves, held clicks, zoom segments, audio with signal, camera,
captions, background) and OUT/fixture.json says what it holds and what it LACKS; each cursor data file is copied
to OUT/cursor. The exports still run; the summary reports a row whose fixture lacks its subject as NOT RUN.
The compare adds "luma" per pair: frames differing on the luma plane, keyframes differing, and both counts outside
a window around each recorded click (see fxcheck.py). Skipped for {side} projects (each build's own settings)."""
import argparse, hashlib, json, os, shutil, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
try:
    import fxcheck
except Exception as e:  # noqa: BLE001
    fxcheck = None
    print("fxcheck not loaded:", repr(e)[:200], flush=True)

ap = argparse.ArgumentParser()
ap.add_argument("out")
ap.add_argument("--arm", action="append", required=True)
ap.add_argument("--proj", action="append", required=True)
ap.add_argument("--kinds", default="default,fixed")
ap.add_argument("--reps", type=int, default=4)
ap.add_argument("--ff", default=r"C:\rig\ff")
ap.add_argument("--claim", action="append", default=[])
ap.add_argument("--no-luma", action="store_true")
ap.add_argument("--sw-encoder", action="store_true", help="this machine's export encoder is the software one: the one-click fixture is judged on keyframes at 60 or more")
ap.add_argument("--limit", type=float, default=1800.0, help="seconds an export may take before it is dumped and ended")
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


DUMPS = []


def proc_sample(delay, span, box):
    """What else is alive on the machine during an export: started beside the first repeat of every row (both
    builds), it waits `delay` s, then takes ONE sample of `span` s: every process's CPU time over the span, in
    cores. Result in box[0]: the top 8 by CPU share, the count of processes, the total. Needs psutil; never raises."""
    try:
        import psutil
        time.sleep(delay)
        a = {}
        for pr in psutil.process_iter(["pid", "name", "cpu_times"]):
            ct = pr.info.get("cpu_times")
            if ct:
                a[pr.info["pid"]] = (pr.info.get("name"), ct.user + ct.system)
        t0 = time.time()
        time.sleep(span)
        rows_ = []
        for pr in psutil.process_iter(["pid", "name", "cpu_times"]):
            ct = pr.info.get("cpu_times")
            if ct and pr.info["pid"] in a:
                rows_.append((round((ct.user + ct.system - a[pr.info["pid"]][1]) / (time.time() - t0), 3), pr.info.get("name"), pr.info["pid"]))
        rows_.sort(reverse=True)
        box.append({"span_s": span, "processes": len(rows_), "total_cores": round(sum(r[0] for r in rows_), 2),
                    "top": [{"cores": r[0], "name": r[1], "pid": r[2]} for r in rows_[:8] if r[0] > 0.001]})
    except Exception as e:  # noqa: BLE001
        box.append({"error": repr(e)[:160]})


def hang_record(pr, mp4, tag):
    rec = {"pid": pr.pid, "limit_s": a.limit}
    try:
        rec["file_bytes"] = os.path.getsize(mp4) if os.path.exists(mp4) else None
        rec["file_idle_s"] = round(time.time() - os.path.getmtime(mp4), 1) if os.path.exists(mp4) else None
        rec["file_frames"] = (info(mp4) or {}).get("frames") if os.path.exists(mp4) else None
        rec["file_complete"] = bool(rec["file_frames"]) and (rec["file_idle_s"] or 0) > 20
    except Exception as e:  # noqa: BLE001
        rec["error"] = repr(e)[:120]
    try:
        import psutil
        pp = psutil.Process(pr.pid)
        ct = pp.cpu_times()
        rec.update({"threads": pp.num_threads(), "cpu_s": round(ct.user + ct.system, 1)})
    except Exception:  # noqa: BLE001
        pass
    if os.name == "nt" and len(DUMPS) < 2:
        d = os.path.join(OUT, "dumps")
        os.makedirs(d, exist_ok=True)
        dpath = os.path.join(d, f"{tag}-pid{pr.pid}.dmp")
        try:
            subprocess.run(f"rundll32.exe C:\\Windows\\System32\\comsvcs.dll, MiniDump {pr.pid} {dpath} full", timeout=300)
            if os.path.exists(dpath):
                rec["dump"], rec["dump_bytes"] = dpath, os.path.getsize(dpath)
                DUMPS.append(dpath)
        except Exception as e:  # noqa: BLE001
            rec["dump_error"] = repr(e)[:120]
    try:
        import psutil
        for c in psutil.Process(pr.pid).children(recursive=True):
            c.kill()
    except Exception:  # noqa: BLE001
        pass
    pr.kill()
    print("HANG" if rec.get("file_complete") else "STUCK", tag, json.dumps(rec), flush=True)
    return rec


def save(obj, path):
    """A text pull may be reading the file at this moment (Windows then refuses the write): try again, never die."""
    for _ in range(6):
        try:
            with open(path, "w") as fh:
                json.dump(obj, fh, indent=1)
            return
        except OSError:
            time.sleep(0.5)
    print("could not write", path, flush=True)


names = list(ARMS)
CLAIMS = {x.split("=", 1)[0]: [c for c in x.split("=", 1)[1].split("+") if c] for x in a.claim if "=" in x}
FX = {}
if fxcheck is not None:
    fxrows = []
    os.makedirs(os.path.join(OUT, "cursor"), exist_ok=True)
    for pname, src in PROJ.items():
        for side in (names if "{side}" in src else [None]):
            path = src.replace("{side}", side) if side else src
            try:
                sub = fxcheck.subjects(path, a.ff)
                lacks = fxcheck.judge(sub, CLAIMS.get(pname, []))
                text = fxcheck.counts(sub)
                for cf in sub["cursor"]["files"]:
                    shutil.copy(cf["file"], os.path.join(OUT, "cursor", f"{pname}{'-' + side if side else ''}-segment-{cf['segment']}-cursor.json"))
            except Exception as e:  # noqa: BLE001
                sub, lacks, text = None, ["fixture could not be read"], "fixture check failed: " + repr(e)[:200]
            FX[(pname, side)] = sub
            fxrows.append({"project": pname, "side": side, "path": path, "claims": CLAIMS.get(pname, []), "lacks": lacks, "counts": text, "subjects": sub})
            print(f"FX {pname}{' ' + side if side else ''}: " + ("LACKS " + "+".join(lacks) if lacks else "HAS " + ("+".join(CLAIMS.get(pname, [])) or "nothing claimed")) + "; " + text, flush=True)
    save(fxrows, os.path.join(OUT, "fixture.json"))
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
                try:
                    load1 = round(os.getloadavg()[0], 2)   # the machine's 1 minute load average just before the export
                except (AttributeError, OSError):
                    load1 = None
                t0 = time.perf_counter()
                hang = None
                procs = []
                if rep == 0:
                    import threading
                    threading.Thread(target=proc_sample, args=(2.0, 5.0, procs), daemon=True).start()
                pr = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, errors="replace")
                try:
                    so, se = pr.communicate(timeout=a.limit)
                    rc, text = pr.returncode, (so or "") + (se or "")
                except subprocess.TimeoutExpired:
                    # the export did not exit within the limit: say whether its file is complete (a hang at exit),
                    # dump the process first, end it, and keep what it printed
                    hang = hang_record(pr, mp4, tag)
                    try:
                        so, se = pr.communicate(timeout=30)
                    except Exception:  # noqa: BLE001
                        so, se = "", ""
                    rc, text = "timeout", (so or "") + (se or "")
                secs = round(time.perf_counter() - t0, 2)
                row = {"project": pname, "kind": kind, "side": side, "rep": rep, "rc": rc, "s": secs, "hang": hang, "load1": load1, "procs": (procs[0] if procs else None),
                       "out": info(mp4) if os.path.exists(mp4) else None,
                       "err": [l[:300] for l in text.splitlines() if "rror" in l or "frame" in l.lower() and "undecodable" in l.lower()][-6:],
                       "tail": text[-1500:] if rc != 0 else "",
                       "hwaccel_failed": text.count("hardware accelerator failed"), "vt_setup_failed": text.count("Failed setup for format videotoolbox"),
                       "named": [l[:400] for l in text.splitlines() if "undecodable" in l.lower() or "could not be decoded" in l.lower() or ("export" in l.lower() and "frame" in l.lower() and ("fail" in l.lower() or "error" in l.lower()))][:8] if rc != 0 else []}
                rows.append(row)
                print(time.strftime("%H:%M:%S"), json.dumps({x: v for x, v in row.items() if x not in ("tail", "err")}), flush=True)
                save(rows, os.path.join(OUT, "exptime7.json"))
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
                if fxcheck is not None and not a.no_luma:
                    if same:
                        res["luma"] = {"identical": True}
                    elif "{side}" in PROJ[pname]:
                        res["luma"] = {"note": "each build's own project settings: not compared frame by frame"}
                    else:
                        try:
                            res["luma"] = fxcheck.luma_compare(fx, fy, a.ff, FX.get((pname, None)), crop_dir=os.path.join(OUT, "crops"), label=f"{pname}-{kind}")
                            res["encoder_judge"] = "software" if a.sw_encoder else "exact"
                            res["luma_text"] = fxcheck.luma_text(res["luma"])
                        except Exception as e:  # noqa: BLE001
                            res["luma"] = {"note": "luma compare failed: " + repr(e)[:200]}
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
save(cmp, os.path.join(OUT, "compare.json"))
print("EXPTIME7_DONE", flush=True)
