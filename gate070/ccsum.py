#!/usr/bin/env python3
"""ccsum.py RESULTS.json: the table of the Windows cursor check (curcheck.py): per build and kind of input, the
cursor data file's size, moves, clicks, first and last move time, click times, what the mover reports (SendInput
calls accepted, where the pointer ended), and the recorder's log lines about the cursor. Then the cursor-related
options `cap record start --help` lists per build, and one line: does the Windows CLI record the pointer at all."""
import json, sys

d = json.load(open(sys.argv[1]))
info, rows = d["info"], d["rows"]
print(f"session {info.get('session')} (id {info.get('session_id')}), screen {info.get('screen')}; pointer state at start {info.get('pointer_state_at_start')}")
print("pointer state = what the recorder's shape read sees: GetCursorInfo flags (1 showing, 2 suppressed), handle null or not (a null handle gives the recorder no shape, and it writes moves and clicks only once it has a shape), mouse present.")
end = info.get("end") or {}
print(f"Mouse Keys setting at start {info.get('mousekeys_at_start')}; at end {end.get('mousekeys_at_end')}: "
      + ("SAME AS AT START" if end.get("mousekeys_same_as_at_start") else "RESTORE NOT CONFIRMED") + f"; pointer state at end {end.get('pointer_state_at_end')}"
      + (f"; ERROR {info.get('error')}" if info.get("error") else ""))
for b, x in info["builds"].items():
    for k in ("mousekeys_on", "mousekeys_off"):
        if x.get(k):
            print(f"- {b} {k}: {x[k]}")
    opts = x.get("cursor_options") or []
    print(f"- {b}: {x.get('version')}; cursor-related options in `record start --help`: "
          + ("; ".join(f"{o['option']}{' <value>' if o['takes_value'] else ''}: {o['help'][:140]}" for o in opts) if opts else "NONE"))
print()
print("| build | input | option | exit | cursor file bytes | moves | clicks | first / last move ms | click times ms (down) | shapes in meta | pointer state before -> at end (flags, handle null) | mover: SendInput moves accepted, click sent, pointer at end | log lines naming the cursor |")
print("|---|---|---|---|---|---|---|---|---|---|---|---|---|")
def ps(x):
    return "-" if not x else f"{x.get('flags')}, {'null' if x.get('handle_null') else 'set'}"


any_moves = any_clicks = 0
for r in rows:
    n = r.get("notes") or {}
    any_moves += r.get("moves") or 0
    any_clicks += r.get("clicks") or 0
    fm, lm = r.get("first_move_ms"), r.get("last_move_ms")
    print(f"| {r['build']} | {r['input']} | {r.get('option') or '-'} | {r['rc']} | {r.get('cursor_bytes', 'no file')} | {r.get('moves', '-')} | {r.get('clicks', '-')} | "
          f"{'-' if fm is None else round(fm)} / {'-' if lm is None else round(lm)} | {r.get('click_times_ms') or '-'} | "
          f"{r.get('meta_cursor_shapes', '-')} | {ps(n.get('pointer_state_before'))} -> {ps(n.get('pointer_state_at_end'))} | "
          f"{n.get('sendinput_moves_accepted')}, {n.get('click_sent')}, {n.get('pointer_at_end')} | {len(r.get('log_cursor_lines') or [])} |")
print()
seen = []
for r in rows:
    for l in r.get("log_cursor_lines") or []:
        key = l.split("Z", 1)[-1].strip()[:120]
        if key not in seen:
            seen.append(key)
print("recorder log lines that mention the cursor (distinct, first 12):")
for l in seen[:12]:
    print("- " + l)
if not seen:
    print("- none in any take")
errs = sorted({l.split('Z', 1)[-1].strip()[:160] for r in rows for l in (r.get("log_errors") or [])})
if errs:
    print("\nwarnings and errors in the takes' logs (distinct):")
    for l in errs[:8]:
        print("- " + l)
print()
if any_moves == 0 and any_clicks == 0:
    print("ONE LINE: the Windows CLI recorded NO pointer data (0 moves, 0 clicks) in every take on every build.")
else:
    by = {}
    for r in rows:
        k = (r["build"], r["input"], r.get("option") or "")
        by[k] = (r.get("moves") or 0, r.get("clicks") or 0)
    print("ONE LINE: the Windows CLI DOES record pointer data in some takes: "
          + "; ".join(f"{b} {i}{' ' + o if o else ''}: {m} moves, {c} clicks" for (b, i, o), (m, c) in by.items()))
