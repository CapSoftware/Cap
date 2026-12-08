#!/usr/bin/env python3
"""fxcheck.py: what a fixture project HOLDS, and the picture compare that reads its clicks. Stdlib only, Windows and
Linux. Imported by exptime7.py (same folder) and usable alone:

  fxcheck.py subjects [--ff DIR] [--out JSON] NAME=CAPDIR[=claim+claim] ...
  fxcheck.py luma [--ff DIR] [--cap CAPDIR] A.mp4 B.mp4

The gate's rule: before a row is counted, the fixture must contain what the row claims to exercise, and the counts
are printed. Claims and what satisfies them:
  pointer   cursor data with more than 0 moves
  click     at least one HELD click in the cursor data (a button down followed by its up, 30 ms or more apart)
  oneclick  exactly one held click and no other button event
  noclick   no button event at all
  zoom      at least one zoom segment in the project's timeline
  audio     at least one audio track with signal (peak above -60 dB)
  camera    a camera track with at least one frame
  captions  at least one caption segment with text
  deco      a background that is not the default plain one and padding above 0
A project that lacks a claimed subject is LACKS; the summary reports its row as NOT RUN.

The luma compare decodes both exports' luma plane as coded (ffmpeg extractplanes=y) and counts the frames that
differ: all frames, keyframes (frames both files code as I frames at the same index), and frames and keyframes
OUTSIDE a window around each recorded click (0.5 s before the button down to 3.0 s after its release), with the
click times mapped through the project's timeline. With numpy it also gives, as information, the first and last
frame whose LARGEST luma difference is 60 or more (a placeable picture difference; smaller, spread differences are
what an encoder leaves between keyframes). numpy, when present, adds the mean absolute difference."""
import glob, json, os, re, subprocess, sys

CLICK_BEFORE_S, CLICK_AFTER_S, HELD_MIN_MS, SIGNAL_DB = 0.5, 3.0, 30.0, -60.0
BIG_LUMA = 60  # a frame whose largest luma difference reaches this holds a placeable picture difference
CLAIMS = ("pointer", "click", "oneclick", "noclick", "zoom", "audio", "camera", "captions", "deco")


def _exe(ffdir, name):
    name += ".exe" if os.name == "nt" else ""
    return os.path.join(ffdir, name) if ffdir else name


def _load(path):
    try:
        return json.load(open(path, encoding="utf-8", errors="replace"))
    except (OSError, ValueError):
        return None


def _packets(ffdir, path, stream):
    r = subprocess.run([_exe(ffdir, "ffprobe"), "-v", "error", "-select_streams", stream, "-count_packets", "-show_entries",
                        "stream=nb_read_packets", "-of", "csv=p=0", path], capture_output=True, text=True)
    m = re.search(r"\d+", r.stdout)
    return int(m.group(0)) if m else 0


def _volume(ffdir, path):
    r = subprocess.run([_exe(ffdir, "ffmpeg"), "-v", "info", "-nostats", "-nostdin", "-i", path, "-map", "0:a:0", "-af", "volumedetect",
                        "-f", "null", "-"], capture_output=True, text=True)
    mx = re.search(r"max_volume: (-?[0-9.]+|-inf) dB", r.stderr)
    mean = re.search(r"mean_volume: (-?[0-9.]+|-inf) dB", r.stderr)
    f = lambda m: None if not m else (-200.0 if m.group(1) == "-inf" else float(m.group(1)))  # noqa: E731
    return f(mx), f(mean)


def held_clicks(clicks):
    """Pairs each button down with the next up of the same button: [(down ms, up ms)], held HELD_MIN_MS or more."""
    out, open_ = [], {}
    for c in sorted(clicks, key=lambda c: c.get("time_ms") or 0):
        n, t = c.get("cursor_num"), c.get("time_ms")
        if t is None:
            continue
        if c.get("down"):
            open_[n] = t
        elif n in open_:
            d = open_.pop(n)
            if t - d >= HELD_MIN_MS:
                out.append((d, t))
    return out


def timeline_map(cfg):
    """Returns f(segment index, recording seconds) -> output seconds or None (cut away), from timeline.segments."""
    segs = ((cfg or {}).get("timeline") or {}).get("segments") or []
    if not segs:
        return lambda i, t: t if i == 0 else None

    def f(i, t):
        at = 0.0
        for s in segs:
            scale = s.get("timescale") or 1.0
            a, b = s.get("start") or 0.0, s.get("end")
            if (s.get("recordingSegment") or 0) == i and t >= a and (b is None or t <= b):
                return at + (t - a) / scale
            if b is not None:
                at += (b - a) / scale
        return None
    return f


def subjects(cap, ffdir=""):
    """Everything the asserts need from one project folder."""
    meta = _load(os.path.join(cap, "recording-meta.json")) or {}
    cfg = _load(os.path.join(cap, "project-config.json")) or {}
    res = {"path": cap, "exists": os.path.isdir(cap), "platform": meta.get("platform")}
    segs = meta.get("segments")
    if segs is None and (meta.get("display") or meta.get("cursor")):
        segs = [meta]
    segs = segs or []

    def rel(v):
        p = v.get("path") if isinstance(v, dict) else v
        return os.path.join(cap, *re.split(r"[\\/]", p)) if isinstance(p, str) and p else None

    moves = clicks = 0
    held, down_out, up_out, firsts, lasts, cursor_files, spans = [], [], [], [], [], [], []
    tmap = timeline_map(cfg)
    audio, camera = [], []
    for i, s in enumerate(segs):
        cpath = rel(s.get("cursor")) if s.get("cursor") else None
        if cpath and os.path.exists(cpath):
            c = _load(cpath) or {}
            mv, ck = c.get("moves") or [], c.get("clicks") or []
            moves += len(mv)
            clicks += len(ck)
            cursor_files.append({"segment": i, "file": cpath, "bytes": os.path.getsize(cpath), "moves": len(mv), "clicks": len(ck)})
            if mv:
                firsts.append(mv[0].get("time_ms"))
                lasts.append(mv[-1].get("time_ms"))
            for d, u in held_clicks(ck):
                held.append([round(d, 1), round(u, 1)])
            # the click windows of the picture compare use EVERY recorded button event, held or not: a press with
            # its release (the next up of the same button), or a lone event by itself
            open_ = {}
            for e in sorted(ck, key=lambda e: e.get("time_ms") or 0):
                if e.get("time_ms") is None:
                    continue
                o = tmap(i, e["time_ms"] / 1000.0)
                if o is None:
                    continue
                if e.get("down"):
                    open_[e.get("cursor_num")] = len(spans)
                    spans.append([round(o, 4), round(o, 4)])
                    down_out.append(round(o, 4))
                else:
                    up_out.append(round(o, 4))
                    if e.get("cursor_num") in open_:
                        spans[open_.pop(e.get("cursor_num"))][1] = round(o, 4)
                    else:
                        spans.append([round(o, 4), round(o, 4)])
        for key in ("mic", "audio", "system_audio"):
            p = rel(s.get(key)) if s.get(key) else None
            if p:
                ok = os.path.exists(p)
                mx, mean = _volume(ffdir, p) if ok else (None, None)
                audio.append({"segment": i, "track": key, "exists": ok, "peak_db": mx, "mean_db": mean, "signal": mx is not None and mx > SIGNAL_DB})
        p = rel(s.get("camera")) if s.get("camera") else None
        if p:
            ok = os.path.exists(p)
            camera.append({"segment": i, "exists": ok, "frames": _packets(ffdir, p, "v:0") if ok else 0})
    single = os.path.join(cap, "content", "output.mp4")
    if not segs and os.path.exists(single):
        # an Instant recording: one file, sound inside it
        if _packets(ffdir, single, "a:0"):
            mx, mean = _volume(ffdir, single)
            audio.append({"segment": 0, "track": "audio (in output.mp4)", "exists": True, "peak_db": mx, "mean_db": mean, "signal": mx is not None and mx > SIGNAL_DB})
    zooms = ((cfg.get("timeline") or {}).get("zoomSegments")) or []
    caps = [x for x in ((cfg.get("captions") or {}).get("segments") or []) if (x.get("text") or "").strip()]
    bg = cfg.get("background") or {}
    src = bg.get("source") or {}
    res.update({
        "cursor": {"files": cursor_files, "moves": moves, "click_events": clicks, "held_clicks": len(held), "held_ms": held[:12],
                   "first_move_ms": min([x for x in firsts if x is not None], default=None), "last_move_ms": max([x for x in lasts if x is not None], default=None),
                   "shapes": len(meta.get("cursors") or {}), "click_down_out_s": down_out, "click_up_out_s": up_out, "click_spans_out_s": spans},
        "zoom": {"segments": len(zooms), "modes": [("manual" if isinstance(z.get("mode"), dict) else str(z.get("mode"))) for z in zooms]},
        "audio": audio, "camera": camera,
        "captions": {"segments": len(caps), "enabled": ((cfg.get("captions") or {}).get("settings") or {}).get("enabled")},
        "deco": {"background": src.get("type"), "padding": bg.get("padding"), "padding_mode": bg.get("paddingMode", "not in the config (0.6.3: proportional)"),
                 "rounding": bg.get("rounding"), "shadow": bg.get("shadow")},
        "blur": {"screenMotionBlur": cfg.get("screenMotionBlur"), "cursorMotionBlur": (cfg.get("cursor") or {}).get("motionBlur")},
    })
    return res


def has(sub, claim):
    c = sub.get("cursor") or {}
    if claim == "pointer":
        return c.get("moves", 0) > 0
    if claim == "click":
        return c.get("held_clicks", 0) >= 1
    if claim == "oneclick":
        return c.get("held_clicks", 0) == 1 and c.get("click_events", 0) == 2
    if claim == "noclick":
        return c.get("click_events", 0) == 0 and bool(c.get("files"))
    if claim == "zoom":
        return (sub.get("zoom") or {}).get("segments", 0) >= 1
    if claim == "audio":
        return any(t.get("signal") for t in sub.get("audio") or [])
    if claim == "camera":
        return any(t.get("frames", 0) > 0 for t in sub.get("camera") or [])
    if claim == "captions":
        return (sub.get("captions") or {}).get("segments", 0) >= 1
    if claim == "deco":
        d = sub.get("deco") or {}
        return bool(d.get("background")) and d.get("background") not in ("color", "none") and (d.get("padding") or 0) > 0
    return False


def counts(sub):
    """The one-line count text that goes into the table."""
    c, z = sub.get("cursor") or {}, sub.get("zoom") or {}
    au = sub.get("audio") or []
    cam = sub.get("camera") or []
    cp, d = sub.get("captions") or {}, sub.get("deco") or {}
    return (f"pointer moves {c.get('moves', 0)}, held clicks {c.get('held_clicks', 0)} ({c.get('click_events', 0)} click events), pointer shapes {c.get('shapes', 0)}, "
            f"zoom segments {z.get('segments', 0)}, audio tracks with signal {sum(1 for t in au if t.get('signal'))} of {len(au)}, "
            f"camera tracks with frames {sum(1 for t in cam if t.get('frames', 0) > 0)} of {len(cam)}, caption segments {cp.get('segments', 0)}, "
            f"background {d.get('background')}, padding {d.get('padding')}, padding mode {d.get('padding_mode')}")


def judge(sub, claims):
    return [c for c in claims if not has(sub, c)]


def click_windows(sub):
    """One window per recorded click: 0.5 s before the press to 3.0 s after its release (output seconds)."""
    c = sub.get("cursor") or {}
    return [(a - CLICK_BEFORE_S, b + CLICK_AFTER_S) for a, b in c.get("click_spans_out_s") or []]


def _probe(ffdir, path):
    r = subprocess.run([_exe(ffdir, "ffprobe"), "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height,avg_frame_rate", "-of", "csv=p=0", path],
                       capture_output=True, text=True)
    parts = r.stdout.strip().split(",")
    w, h = int(parts[0]), int(parts[1])
    n, _, d = parts[2].partition("/")
    fps = float(n) / float(d or 1) if float(d or 1) else 0.0
    t = subprocess.run([_exe(ffdir, "ffprobe"), "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pict_type", "-of", "csv=p=0", path],
                       capture_output=True, text=True)
    return w, h, fps, [l.strip().strip(",") for l in t.stdout.splitlines() if l.strip()]


def _png(path, w, h, gray):
    """A grayscale PNG from raw bytes (stdlib only)."""
    import struct, zlib
    raw = b"".join(b"\x00" + gray[y * w:(y + 1) * w] for y in range(h))
    def chunk(t, d):
        return struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xFFFFFFFF)
    with open(path, "wb") as fh:
        fh.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 0, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b""))


KF_MID, KF_BIG = 31, 60  # keyframes outside the click window: 31..59 = to read (a crop is saved), 60 or more = judged on a software encoder


def luma_compare(a, b, ffdir="", sub=None, crop_dir=None, label="pair"):
    """Frame by frame on the luma plane. sub = subjects() of the project both were exported from (for the clicks).
    crop_dir: where the crops of keyframes outside the click window with a largest difference of 31..59 go
    (0.6.3 | head | difference x4, side by side)."""
    try:
        import numpy as np
    except ImportError:
        np = None
    wa, ha, fps, ta = _probe(ffdir, a)
    wb, hb, _, tb = _probe(ffdir, b)
    res = {"size_a": f"{wa}x{ha}", "size_b": f"{wb}x{hb}", "frames_a": len(ta), "frames_b": len(tb), "fps": round(fps, 3),
           "keyframes_a": sum(1 for t in ta if t == "I"), "keyframes_b": sum(1 for t in tb if t == "I"), "numpy": np is not None}
    if (wa, ha) != (wb, hb):
        res["note"] = "different picture size: not compared frame by frame"
        return res
    wd = click_windows(sub) if sub else []
    inside = lambda i, w: any(t0 <= i / fps <= t1 for t0, t1 in w) if fps else False  # noqa: E731
    n = wa * ha
    cmd = lambda p: [_exe(ffdir, "ffmpeg"), "-v", "error", "-nostdin", "-i", p, "-vf", "extractplanes=y", "-pix_fmt", "gray", "-f", "rawvideo", "-"]  # noqa: E731
    pa, pb = subprocess.Popen(cmd(a), stdout=subprocess.PIPE), subprocess.Popen(cmd(b), stdout=subprocess.PIPE)
    i = diff = kf = kfdiff = out_d = in_d = frames_in = kf_out = kf_out_d = 0
    kf_idx, kf_diff_idx, diff_idx, big_idx = [], [], [], []
    peak = big_out = big_kf = 0
    kf_out_sizes, crops = [], []
    first = last = None
    total, allmax, kfmax, outmax = 0.0, 0.0, 0.0, 0.0
    while True:
        fa, fb = pa.stdout.read(n), pb.stdout.read(n)
        if len(fa) < n or len(fb) < n:
            break
        key = i < len(ta) and i < len(tb) and ta[i] == "I" and tb[i] == "I"
        ind = inside(i, wd)
        kf += key
        frames_in += ind
        kf_out += key and not ind
        if key:
            kf_idx.append(i)
        if fa != fb:
            diff += 1
            diff_idx.append(i)
            first = i if first is None else first
            last = i
            kfdiff += key
            kf_out_d += key and not ind
            if key:
                kf_diff_idx.append(i)
            in_d += ind
            out_d += not ind
            if np is not None:
                dd = np.abs(np.frombuffer(fa, np.uint8).astype(np.int16) - np.frombuffer(fb, np.uint8).astype(np.int16))
                m = float(dd.mean())
                mx = int(dd.max())
                peak = max(peak, mx)
                if mx >= BIG_LUMA:
                    big_idx.append(i)
                    big_out += not ind
                    big_kf += key
                if key and not ind:
                    kf_out_sizes.append([i, mx])
                    if KF_MID <= mx < KF_BIG and crop_dir and len(crops) < 12:
                        try:
                            d2 = dd.reshape(ha, wa)
                            ys, xs = np.where(d2 >= 12)
                            x0, x1 = max(int(xs.min()) - 24, 0), min(int(xs.max()) + 25, wa)
                            y0, y1 = max(int(ys.min()) - 24, 0), min(int(ys.max()) + 25, ha)
                            if x1 - x0 > 640:
                                x1 = x0 + 640
                            if y1 - y0 > 480:
                                y1 = y0 + 480
                            A = np.frombuffer(fa, np.uint8).reshape(ha, wa)[y0:y1, x0:x1]
                            B = np.frombuffer(fb, np.uint8).reshape(ha, wa)[y0:y1, x0:x1]
                            D = np.clip(d2[y0:y1, x0:x1] * 4, 0, 255).astype(np.uint8)
                            strip = np.concatenate([A, B, D], axis=1)
                            os.makedirs(crop_dir, exist_ok=True)
                            cp = os.path.join(crop_dir, f"{label}-keyframe{i}-max{mx}-x{x0}-y{y0}.png")
                            _png(cp, strip.shape[1], strip.shape[0], strip.tobytes())
                            crops.append(os.path.basename(cp))
                        except Exception as e:  # noqa: BLE001
                            crops.append("crop failed: " + repr(e)[:80])
                total += m
                allmax = max(allmax, m)
                if key:
                    kfmax = max(kfmax, m)
                if not ind:
                    outmax = max(outmax, m)
        i += 1
    pa.kill()
    pb.kill()
    r4 = lambda v: round(v, 4) if np is not None else None  # noqa: E731
    ranges = []
    for x in diff_idx:
        if ranges and x == ranges[-1][1] + 1:
            ranges[-1][1] = x
        else:
            ranges.append([x, x])
    w0 = min((t0 for t0, _ in wd), default=None)
    w1 = max((t1 for _, t1 in wd), default=None)
    before = sum(1 for x in diff_idx if w0 is not None and fps and x / fps < w0)
    after = sum(1 for x in diff_idx if w1 is not None and fps and x / fps > w1)
    res.update({"frames_compared": i, "frames_differing": diff, "first_differing": first, "last_differing": last,
                "keyframes_common": kf, "keyframes_differing": kfdiff, "keyframe_indexes": kf_idx, "keyframes_differing_indexes": kf_diff_idx,
                "keyframes_outside_click_windows": kf_out, "keyframes_differing_outside_click_windows": kf_out_d,
                "largest_mad_luma_all": r4(allmax), "largest_mad_luma_keyframes": r4(kfmax), "mean_mad_luma_of_differing": r4(total / diff) if diff else r4(0.0),
                "clicks_down": len(wd), "click_windows_out_s": [[round(x, 3), round(y, 3)] for x, y in wd], "frames_in_click_windows": frames_in,
                "differing_in_click_windows": in_d, "differing_outside_click_windows": out_d,
                "largest_mad_luma_outside_click_windows": r4(outmax),
                "click_window_s": [CLICK_BEFORE_S, CLICK_AFTER_S], "differing_ranges": ranges[:40], "differing_ranges_count": len(ranges),
                "differing_before_first_window": before, "differing_after_last_window": after,
                "big_luma_threshold": BIG_LUMA, "largest_luma_difference": peak if np is not None else None,
                "big_frames": len(big_idx) if np is not None else None, "big_first": big_idx[0] if big_idx else None, "big_last": big_idx[-1] if big_idx else None,
                "big_frames_outside_click_windows": big_out if np is not None else None, "big_keyframes": big_kf if np is not None else None,
                "keyframes_outside_window_60_or_more": [x for x in kf_out_sizes if x[1] >= KF_BIG] if np is not None else None,
                "keyframes_outside_window_31_to_59": [x for x in kf_out_sizes if KF_MID <= x[1] < KF_BIG] if np is not None else None,
                "keyframes_outside_window_largest": max((x[1] for x in kf_out_sizes), default=0) if np is not None else None,
                "keyframe_crops": crops})
    return res


def luma_text(r):
    if not r:
        return "luma not compared"
    if r.get("note"):
        return r["note"]
    if r.get("identical"):
        return "identical"
    if r.get("frames_differing") == 0 and r.get("frames_a") == r.get("frames_b"):
        return f"luma identical on all {r['frames_compared']} frames"
    mag = f", largest mean abs luma {r['largest_mad_luma_all']}" if r.get("numpy") else ""
    t = (f"luma differs on {r['frames_differing']} of {r['frames_compared']} frames (first {r['first_differing']}, last {r['last_differing']}{mag}); "
         f"keyframes {r['keyframes_differing']} of {r['keyframes_common']}")
    if r.get("clicks_down"):
        t += (f"; outside the click windows: KEYFRAMES differing bit for bit {r.get('keyframes_differing_outside_click_windows')} of {r.get('keyframes_outside_click_windows')}, all frames {r['differing_outside_click_windows']} (information)"
              + (f" (largest mean abs luma there {r['largest_mad_luma_outside_click_windows']})" if r.get("numpy") else "")
              + f" ({r['clicks_down']} click windows {r.get('click_windows_out_s')} s, {r['frames_in_click_windows']} frames inside, {r['differing_in_click_windows']} of them differ; "
              f"{r.get('differing_before_first_window')} differ before the first window, {r.get('differing_after_last_window')} after the last; differing frame ranges {r.get('differing_ranges')[:8] if r.get('differing_ranges') else '-'})")
    else:
        t += "; no recorded click, so no click windows"
    if r.get("numpy") and r.get("clicks_down"):
        big, mid = r.get("keyframes_outside_window_60_or_more") or [], r.get("keyframes_outside_window_31_to_59") or []
        t += (f"; keyframes outside the click windows by their largest luma difference: 60 or more {len(big)}"
              + (f" (frames {[x[0] for x in big][:10]})" if big else "") + f", 31 to 59 {len(mid)}"
              + (f" (frame, size {mid[:10]}; crops {r.get('keyframe_crops')})" if mid else "") + f", largest {r.get('keyframes_outside_window_largest')}")
    if r.get("numpy"):
        if r.get("big_frames"):
            fps = r.get("fps") or 0
            sec = lambda i: f"{i / fps:.2f} s" if fps else "?"  # noqa: E731
            t += (f"; information only (inside a zoom move this can be the encoder, not the pointer): frames whose largest luma difference is {r['big_luma_threshold']} or more: {r['big_frames']}, first {r['big_first']} ({sec(r['big_first'])}), "
                  f"last {r['big_last']} ({sec(r['big_last'])}), {r.get('big_frames_outside_click_windows')} of them outside the click windows, {r.get('big_keyframes')} keyframes"
                  f" (largest difference {r.get('largest_luma_difference')})")
        else:
            t += f"; no frame's largest luma difference reaches {r.get('big_luma_threshold')} (largest {r.get('largest_luma_difference')})"
    if r.get("frames_a") != r.get("frames_b"):
        t += f"; frame counts {r['frames_a']}/{r['frames_b']}"
    return t


if __name__ == "__main__":
    args = sys.argv[1:]
    ff = ""
    outp = capdir = None
    mode = args.pop(0) if args else ""
    while args and args[0] in ("--ff", "--out", "--cap"):
        k, v = args.pop(0), args.pop(0)
        ff, outp, capdir = (v if k == "--ff" else ff), (v if k == "--out" else outp), (v if k == "--cap" else capdir)
    if mode == "subjects":
        rows = []
        for spec in args:
            parts = spec.split("=")
            name, path = parts[0], parts[1]
            claims = [c for c in (parts[2].split("+") if len(parts) > 2 else []) if c]
            s = subjects(path, ff)
            lacks = judge(s, claims)
            rows.append({"project": name, "claims": claims, "lacks": lacks, "counts": counts(s), "subjects": s})
            print(f"FX {name}: {'LACKS ' + '+'.join(lacks) if lacks else 'HAS ' + ('+'.join(claims) or 'nothing claimed')}; {counts(s)}", flush=True)
        if outp:
            json.dump(rows, open(outp, "w"), indent=1)
    elif mode == "luma":
        s = subjects(capdir, ff) if capdir else None
        r = luma_compare(args[0], args[1], ff, s, crop_dir=os.path.join(os.path.dirname(os.path.abspath(args[0])), "crops"), label="luma")
        print("LUMA", luma_text(r))
        print(json.dumps(r))
    else:
        sys.exit(__doc__)
