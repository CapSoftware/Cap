"""r2editorsum.py <res dir>: table for the round 2 editor row of PR 5044 from results.json (win/rig/r2editor.py).
Words only: one line per open, then the details (renderer lines, the editor's own failure line, what the rig's
OCR read in each window, pixel numbers of the editor window against the controls)."""
import json
import sys
from pathlib import Path

d = Path(sys.argv[1])
r = json.loads((d / "results.json").read_text())
opens = r.get("opens", [])
print(f"# Round 2, PR 5044: the editor on a machine with no GPU, with and without dxcompiler.dll and dxil.dll ({d.name})")
print()
for k, f in (r.get("folders") or {}).items():
    print(f"- folder {k}: {f.get('dir')}, exe sha256 {f.get('exe_sha256')}, files {f.get('files')}, DLLs beside it {json.dumps(f.get('dlls'))}")
if r.get("project"):
    print(f"- recording opened: {r['project'].get('path')} ({r['project'].get('files')} files), a fresh copy per open")
print(f"- started {r.get('started')}, finished {r.get('finished', 'NOT FINISHED')}")
for n in r.get("notes", []):
    print(f"- note: {n}")
if "case2_draws_like_case1" in r:
    print(f"- stop rule (does case 2 draw the editor like case 1): per try {r['case2_draws_like_case1']}" + (f" -> {r['stop']}" if r.get("stop") else ""))
print()


def editor(e):
    return next((w for w in e.get("windows") or [] if "Editor" in (w.get("title") or "")), None)


def picture(e):
    ed = editor(e)
    if not ed:
        return "no editor window at the end"
    p = ed.get("preview_area")
    if not p:
        return "editor window up, still not read"
    words = f"mean RGB {p['mean']}, white {p['white_pct']}%, black {p['black_pct']}%, coloured {p['coloured_pct']}%, grey {p['grey_pct']}%"
    for ref in ("1", "3"):
        dd = ed.get(f"vs_case{ref}_preview_area")
        if dd:
            words += f"; against case {ref}: {dd['mean_abs_per_channel']} per channel, {dd['pixels_far_pct']}% of pixels far off"
    return words


def verdict(e):
    if e.get("plain_start"):
        return "no recording opened"
    if e.get("editor_failed_s") is not None:
        return "the editor shows its message, no picture"
    ed = editor(e)
    if not ed or not ed.get("preview_area"):
        return "-"
    p = ed["preview_area"]
    dd = ed.get("vs_case1_preview_area") or ed.get("vs_case3_preview_area")
    if dd is None:
        return "the control picture"
    if dd["mean_abs_per_channel"] < 8 and dd["pixels_far_pct"] < 10:
        return "same picture as the control"
    if p["white_pct"] > 70:
        return "WHITE where the control has the picture"
    if p["black_pct"] > 70:
        return "BLACK where the control has the picture"
    if p["grey_pct"] + p["white_pct"] + p["black_pct"] > 90:
        return "BLANK (no colour) where the control has the picture"
    return "DIFFERENT picture from the control (wrong colour or content)"


print("| open | case | DLLs beside the app | outcome | editor window s | playback started s | editor refused s | preview area against the control | exit code | app windows at the end |")
print("|---|---|---|---|---|---|---|---|---|---|")
for e in opens:
    dl = e.get("dlls_beside") or {}
    both = "both" if all(dl.values()) else ("none" if not any(dl.values()) else json.dumps(dl))
    print(f"| {e['name']} | {e['case']}: {e['label']} | {both} | {e['outcome']} | {e.get('editor_window_s') or '-'} | {e.get('playing_s') or '-'} | "
          f"{e.get('editor_failed_s') or '-'} | {verdict(e)} | {e.get('exit_code') if e.get('exit_code') is not None else 'still running'} | "
          f"{'; '.join(e.get('window_titles_at_end') or []) or '-'} |")
print()
for e in opens:
    print(f"## {e['name']}: case {e['case']}, {e['label']}")
    print(f"- outcome: {e['outcome']} (watched {e.get('seconds')} s; polls that found a hung window: {e.get('hung_polls')})")
    for key, title in (("adapter_lines", "adapter"), ("compiler_lines", "shader compiler"), ("failed_lines", "editor's own failure line"),
                       ("playback_lines", "playback"), ("pipeline_lines", "pipelines"), ("decoder_lines", "decoder")):
        vals = e.get(key) or []
        if vals or key in ("adapter_lines", "compiler_lines"):
            print(f"- {title}: " + (" || ".join(vals) if vals else "no such line in the log"))
    errs = [x for x in (e.get("errors") or []) if "ended without a clean quit" not in x]
    print(f"- errors in the log ({len(errs)}): " + (" || ".join(errs[:6]) if errs else "none"))
    warns = e.get("warnings") or []
    if warns:
        print(f"- warnings ({len(warns)}): " + " || ".join(w[:220] for w in warns[:5]))
    print(f"- editor preview area: {picture(e)}")
    for w in e.get("windows") or []:
        o = w.get("ocr")
        if o is None:
            text = "no OCR"
        elif o.get("rc") != 0:
            text = "OCR not usable (" + ((o.get("lines") or [o.get("err") or ""])[0]) + ")"
        else:
            text = " | ".join(o["lines"][:40]) or "no text read"
        print(f"- window \"{w.get('title')}\" {w.get('w')}x{w.get('h')}{' HUNG' if w.get('hung') else ''}, whole window {json.dumps(w.get('whole'))}; text read: {text}")
    if e.get("library"):
        print(f"- recording name {e.get('recording_name')!r} (words looked for: {e.get('recording_name_words')}); lines that hold it: " + (" || ".join(e.get("recording_listed_lines") or []) or "NONE"))
    print()
