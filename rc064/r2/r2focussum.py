"""r2focussum.py <res dir>: tables for the round 2 focused-window row from results.json (win/rig/r2focus.py).
Words only. One line per take, then the details per take (log lines after the close, the app's windows, what the
rig's OCR read on the stills, the files of the saved recording)."""
import json
import sys
from pathlib import Path

d = Path(sys.argv[1])
r = json.loads((d / "results.json").read_text())
takes = r["takes"]
a = r.get("args", {})
print(f"# Round 2: a window recording whose window closes, by window capture style ({d.name})")
print()
print(f"app: {a.get('app')}")
print(f"window closed {a.get('close_after')} s after \"recording started\", then {a.get('wait')} s of waiting; the hook asks for Stop {a.get('hook_secs')} s after its start request")
print(f"started {r.get('started')}, finished {r.get('finished', 'NOT FINISHED')}")
for n in r.get("notes", []):
    print(f"note: {n}")
if any(e["mode"] == "instant" for e in takes):
    print("Instant takes ran against the gate's local mock server on the box (a made-up key in the throwaway profile, uploads to localhost, no real account, no sign-in).")
if r.get("mock"):
    print(f"mock server at the end: {json.dumps(r['mock'])}")
print()
STYLE = {"focusedWindow": "Focused window", "screenRegion": "Screen region"}


def f(x, nd=1):
    return "-" if x is None else f"{x:.{nd}f}"


def frames(v):
    if not v or "after" not in v:
        return "-", "-", "-", "-", "-", "-"
    c = v["after"]
    frozen = c["frozen_window"] + c["frozen_desktop"] + c["frozen_black"] + c["frozen_other"]
    parts = [f"{k.replace('frozen_', '')} {n}" for k, n in c.items() if k.startswith("frozen_") and n]
    return (str(c["window"]), str(c["desktop"]), str(c["black"]), f"{frozen}" + (f" ({', '.join(parts)})" if parts else ""), str(c["other"]),
            v.get("per_second_after_close") or "-")


def saved(e, v):
    if not v:
        return "no picture file"
    try:
        length = f"{float(v.get('format_duration')):.2f}"
    except (TypeError, ValueError):
        length = "-"
    ok = "decodes" if (v.get("frames_decoded") and not v.get("decode_error")) else "DOES NOT DECODE"
    ed = e.get("editor")
    if ed is None:
        opens = "editor not tried (Instant has no project to edit)" if e["mode"] == "instant" else "editor not tried"
    elif ed.get("opened"):
        errs = [x for x in (ed.get("errors") or []) if "ended without a clean quit" not in x]
        opens = f"editor opened in {ed.get('seconds')} s, {len(errs)} errors"
    else:
        opens = "EDITOR DID NOT OPEN" + (f" ({ed.get('error')})" if ed.get("error") else "")
    return f"{length} s, {v.get('frames_decoded')} frames, {ok}, {opens}"


def new_windows(e):
    w = e.get("windows") or {}
    before = {(x["title"], x["class"], x["w"], x["h"]) for x in w.get("before_close", [])}
    out = []
    for tag in ("after_3s", "after_13s", "at_end"):
        for x in w.get(tag, []):
            key = (x["title"], x["class"], x["w"], x["h"])
            if key not in before:
                out.append(f"{tag}: \"{x['title']}\" {x['class']} {x['w']}x{x['h']}" + (f" text: {' / '.join(x['children'])}" if x.get("children") else ""))
    return out


print("| take | style | mode | mic | started | closed s after start | ended by itself | end s after close | how (log) | Stop asked s after close | saved status | window frames | desktop frames | black frames | frozen frames | other | per second after close | picture ends s after close | saved recording: picture length, decodes, opens in the editor | problems |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|")
for e in takes:
    vs = e.get("video") or []
    v = max(vs, key=lambda x: x.get("frames_decoded") or 0) if vs else None
    w, dk, b, fz, o, line = frames(v)
    status = json.dumps(e.get("status")) if e.get("status") is not None else ("upload " + json.dumps((e.get("instant_upload") or {}).get("phase")) if e.get("instant_upload") else "-")
    print(f"| {e['name']} | {STYLE.get(e['style'], e['style'])} | {e['mode']} | {'on' if e['mic'] else 'off'} | {'yes' if (e.get('lines') or {}).get('started') else 'NO'} | "
          f"{f(e.get('close_s_after_started'), 2)} | {'YES' if e.get('ended_by_itself') else 'no'} | {f(e.get('end_s_after_close'), 2)} | {e.get('end_kind') or '-'} | "
          f"{f(e.get('stop_request_s_after_close'), 2)} | {status} | {w} | {dk} | {b} | {fz} | {o} | {line} | {f(v.get('last_frame_s_after_close'), 2) if v else '-'} | {saved(e, v)} | {'; '.join(e.get('problems') or []) or '-'} |")
print()
print("Per second after close: W window, D desktop (the green backdrop), B black, O other, small letters = frozen (same picture as the frame before), . = no frame in that second.")
print()
for e in takes:
    print(f"## {e['name']} ({STYLE.get(e['style'], e['style'])}, {e['mode']}, microphone {'on' if e['mic'] else 'off'})")
    lines = e.get("lines") or {}
    print(f"- start: {lines.get('started') or 'never started'}")
    print(f"- end line: {lines.get('end') or 'none'}")
    print(f"- stop line: {lines.get('stop') or 'none'}")
    for l in e.get("capture_lines") or []:
        print(f"- capture: {l}")
    print("- app log after the close (warnings, errors, capture and end lines):")
    shown, stats = 0, 0
    for l in e.get("log_after_close") or ["nothing"]:
        if "Screen capture stats" in l:
            stats += 1
            if stats > 2:
                continue
        if "Task finished" in l or "draining remaining frames" in l:
            continue
        if shown >= 16:
            break
        shown += 1
        print(f"    {l}")
    if stats > 2:
        print(f"    (and {stats - 2} more \"Screen capture stats\" lines)")
    if e.get("errors_before_close"):
        print(f"- errors before the close: {e['errors_before_close'][:3]}")
    nw = new_windows(e)
    print("- windows of the app that were not there before the close: " + ("none" if not nw else ""))
    for l in nw[:8]:
        print(f"    {l}")
    w = e.get("windows") or {}
    print("- app windows before the close: " + "; ".join(f"\"{x['title']}\" {x['w']}x{x['h']}" for x in w.get("before_close", [])) or "none")
    pre = e.get("ocr_pre") or {}
    pre_lines = set(pre.get("lines") or []) if pre.get("rc") == 0 else None
    for tag in ("3s", "13s", "end"):
        o = e.get(f"ocr_{tag}")
        if o is None:
            print(f"- text on screen at {tag}: no still or no OCR")
        elif o.get("rc") != 0:
            print(f"- text on screen at {tag}: OCR not usable ({(o.get('lines') or [o.get('err')])[0]})")
        elif pre_lines is None:
            print(f"- text on screen at {tag} (no still from before the close to compare, {len(o['lines'])} lines): " + " | ".join(o["lines"][:20]))
        else:
            new = [l for l in o["lines"] if l not in pre_lines]
            print(f"- text on screen at {tag} that was not there before the close ({len(new)} of {len(o['lines'])} lines): " + (" | ".join(new[:20]) if new else "none"))
    for v in e.get("video") or []:
        st = v.get("stream") or {}
        print(f"- picture file {v['file']}: {st.get('codec_name')} {st.get('width')}x{st.get('height')}, {v.get('frames_decoded')} frames decoded ({v.get('frames_listed')} listed), "
              f"before the close {json.dumps(v.get('before'))}, after {json.dumps(v.get('after'))}; mean colours (R,G,B) before {v.get('means_before')}, after {v.get('means_after')}"
              + (f", decode error {v['decode_error']}" if v.get("decode_error") else ""))
    ed = e.get("editor")
    if ed:
        print(f"- editor on the saved recording: opened {ed.get('opened')} after {ed.get('seconds')} s, window {ed.get('window')}, still up 5 s later {ed.get('alive_after_5s')}, errors {ed.get('errors')}, warnings {(ed.get('warnings') or [])[:3]}")
    if e.get("audio"):
        print(f"- sound files (s): {json.dumps(e['audio'])}")
    print(f"- saved: status {json.dumps(e.get('status'))}, upload state {json.dumps(e.get('instant_upload'))[:200]}, {e.get('file_count')} files; app still up at the end: {e.get('alive_at_end')}")
    files = e.get("files") or {}
    print("- files: " + ", ".join(f"{k} {v}" for k, v in list(files.items())[:14]) + (" ..." if len(files) > 14 else ""))
    print()
