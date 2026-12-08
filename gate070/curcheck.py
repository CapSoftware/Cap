#!/usr/bin/env python3
"""curcheck.py OUT NAME=CAP_EXE ... : does the Windows CLI record the pointer at all, and by which kind of input?

Per build, four Studio takes of 6 s with the gate's record command (cap record start --screen <id> --mode studio
--fps 30 --duration 6 --path <project> --format json, log level debug):
  setpos      the pointer moved with SetCursorPos (as mkmotion.py does), no click
  sendinput   the pointer moved with real input events (SendInput, relative mouse moves), no click
  click       the pointer at rest, one HELD click by SendInput (button down, 100 ms, button up) at 3.0 s
  move_click  moved by SendInput with one held click in the middle
For every take: the cursor data file's size, its counts of moves and clicks, the first and last move's time, the
click times, and the recorder's log lines that mention the cursor. It first saves `cap record start --help` of each
build and lists the options whose name or help mentions the cursor or the pointer; for each such option that is a
plain switch the four takes are run again with it (a value option is listed, not guessed).
Writes OUT\\results.json, OUT\\help-<build>.txt and every take's log; projects are deleted after reading.
Stdlib only (ctypes); run with python -I in the console session."""
import ctypes, glob, json, math, os, re, shutil, subprocess, sys, threading, time
from ctypes import wintypes

ARGS = [x for x in sys.argv[1:] if x != "--mousekeys"]
WITH_MK = "--mousekeys" in sys.argv or os.environ.get("CC_MOUSEKEYS") == "1"
out = ARGS[0]
builds = [x.split("=", 1) for x in ARGS[1:]]
os.makedirs(out, exist_ok=True)
u = ctypes.windll.user32
W, H = u.GetSystemMetrics(0), u.GetSystemMetrics(1)
ANSI = re.compile(r"\x1b\[[0-9;]*m")


class MOUSEINPUT(ctypes.Structure):
    _fields_ = [("dx", wintypes.LONG), ("dy", wintypes.LONG), ("mouseData", wintypes.DWORD), ("dwFlags", wintypes.DWORD),
                ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_void_p)]


class INPUT(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [("mi", MOUSEINPUT), ("pad", ctypes.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", wintypes.DWORD), ("u", _U)]


class CURSORINFO(ctypes.Structure):
    _fields_ = [("cbSize", wintypes.DWORD), ("flags", wintypes.DWORD), ("hCursor", ctypes.c_void_p), ("ptScreenPos", wintypes.POINT)]


def pointer_state():
    """What the recorder's own shape read sees: GetCursorInfo's flags (1 = showing, 2 = suppressed) and whether the
    handle is null (a null handle gives the recorder no shape), and whether Windows reports a mouse at all."""
    ci = CURSORINFO()
    ci.cbSize = ctypes.sizeof(CURSORINFO)
    ok = u.GetCursorInfo(ctypes.byref(ci))
    return {"GetCursorInfo_ok": bool(ok), "flags": int(ci.flags), "handle_null": not bool(ci.hCursor),
            "mouse_present": int(u.GetSystemMetrics(19)), "mouse_buttons": int(u.GetSystemMetrics(43))}


class MOUSEKEYS(ctypes.Structure):
    _fields_ = [("cbSize", wintypes.UINT), ("dwFlags", wintypes.DWORD), ("iMaxSpeed", wintypes.DWORD), ("iTimeToMaxSpeed", wintypes.DWORD),
                ("iCtrlSpeed", wintypes.DWORD), ("dwReserved1", wintypes.DWORD), ("dwReserved2", wintypes.DWORD)]


MK_FIELDS = ("dwFlags", "iMaxSpeed", "iTimeToMaxSpeed", "iCtrlSpeed", "dwReserved1", "dwReserved2")


def mk_read():
    mk = MOUSEKEYS()
    mk.cbSize = ctypes.sizeof(MOUSEKEYS)
    ok = u.SystemParametersInfoW(0x0036, mk.cbSize, ctypes.byref(mk), 0)
    return {"read_ok": bool(ok), **{k: int(getattr(mk, k)) for k in MK_FIELDS}}


def mk_write(d):
    mk = MOUSEKEYS()
    mk.cbSize = ctypes.sizeof(MOUSEKEYS)
    for k in MK_FIELDS:
        setattr(mk, k, d[k])
    return bool(u.SystemParametersInfoW(0x0037, mk.cbSize, ctypes.byref(mk), 0))


MK_ORIGINAL = mk_read()


def mousekeys(on):
    """Only when asked (--mousekeys or CC_MOUSEKEYS=1): the Windows Mouse Keys accessibility setting, which makes
    Windows show a pointer on a machine without a mouse. On: the original values with the "on" bit added (speeds
    lifted into the range Windows accepts only if they are outside it). Off: the ORIGINAL values written back as
    read at the start, then read again and compared field by field."""
    if on:
        d = dict(MK_ORIGINAL)
        d["dwFlags"] |= 0x1
        d["iMaxSpeed"] = min(max(d["iMaxSpeed"], 10), 360)
        d["iTimeToMaxSpeed"] = min(max(d["iTimeToMaxSpeed"], 1000), 5000)
    else:
        d = dict(MK_ORIGINAL)
    ok = mk_write(d)
    time.sleep(1.0)
    now = mk_read()
    res = {"write_ok": ok, "now": now, "pointer_state_after": pointer_state()}
    if not on:
        res["same_as_at_start"] = all(now[k] == MK_ORIGINAL[k] for k in MK_FIELDS)
    print("MOUSEKEYS", "ON" if on else "RESTORED", json.dumps(res), flush=True)
    return res


def send(flags, dx=0, dy=0):
    inp = INPUT()
    inp.type = 0
    inp.mi = MOUSEINPUT(dx, dy, 0, flags, 0, None)
    return u.SendInput(1, ctypes.byref(inp), ctypes.sizeof(INPUT))


def held_click():
    a = send(0x0002)
    time.sleep(0.1)
    b = send(0x0004)
    return a, b


def mover(mode, stop, notes):
    t0 = time.time()
    u.SetCursorPos(int(W * 0.5), int(H * 0.4))
    clicked = False
    sent = 0
    while not stop.is_set():
        t = time.time() - t0
        if mode == "setpos":
            u.SetCursorPos(int(W * (0.5 + 0.3 * math.sin(t * 1.3))), int(H * (0.4 + 0.2 * math.sin(t * 1.9 + 1))))
        elif mode in ("sendinput", "move_click"):
            sent += send(0x0001, int(14 * math.cos(t * 1.3)), int(9 * math.cos(t * 1.9 + 1)))
        if mode in ("click", "move_click") and not clicked and t >= 3.5:
            notes["click_sent"] = list(held_click())
            notes["click_at_s_after_mover_start"] = round(t, 3)
            clicked = True
        time.sleep(1 / 60)
    notes["sendinput_moves_accepted"] = sent
    notes["pointer_state_at_end"] = pointer_state()
    pt = wintypes.POINT()
    u.GetCursorPos(ctypes.byref(pt))
    notes["pointer_at_end"] = [pt.x, pt.y]


def screen_id(cap):
    o = subprocess.run([cap, "targets", "screens", "--format", "json"], capture_output=True, text=True, timeout=120).stdout
    arr = json.loads(o[o.index("["):])
    return str(([s for s in arr if s.get("primary")] or arr)[0]["id"])


rows = []


def finish():
    """Always runs (also after an error): the setting back to what it was, confirmed by a read; the pointer back to
    where it was; the last state written. Exit 4 when the restore cannot be confirmed."""
    end = {"mousekeys_at_end": mk_read()}
    if WITH_MK and not all(end["mousekeys_at_end"][k] == MK_ORIGINAL[k] for k in MK_FIELDS):
        mousekeys(False)
        end["mousekeys_at_end"] = mk_read()
    same = all(end["mousekeys_at_end"][k] == MK_ORIGINAL[k] for k in MK_FIELDS)
    u.SetCursorPos(info["pointer_at_start"][0], info["pointer_at_start"][1])
    time.sleep(0.5)
    end["pointer_state_at_end"] = pointer_state()
    end["mousekeys_same_as_at_start"] = same
    info["end"] = end
    json.dump({"info": info, "rows": rows}, open(os.path.join(out, "results.json"), "w"), indent=1)
    print("MOUSEKEYS AT END", json.dumps(end["mousekeys_at_end"]), "SAME AS AT START" if same else "RESTORE NOT CONFIRMED",
          "pointer state", json.dumps(end["pointer_state_at_end"]), flush=True)
    print("CURCHECK_DONE" if same else "CURCHECK_DONE_RESTORE_NOT_CONFIRMED", flush=True)
    if not same:
        sys.exit(4)


sess = wintypes.DWORD()
ctypes.windll.kernel32.ProcessIdToSessionId(os.getpid(), ctypes.byref(sess))
info = {"screen": [W, H], "session": os.environ.get("SESSIONNAME"), "session_id": int(sess.value),
        "pointer_state_at_start": pointer_state(), "mousekeys_at_start": MK_ORIGINAL, "builds": {}}
pt0 = wintypes.POINT()
u.GetCursorPos(ctypes.byref(pt0))
info["pointer_at_start"] = [pt0.x, pt0.y]
print("MOUSEKEYS AT START", json.dumps(MK_ORIGINAL), "pointer state", json.dumps(info["pointer_state_at_start"]), "asked:", WITH_MK, flush=True)
try:
    for name, cap in builds:
        h = subprocess.run([cap, "record", "start", "--help"], capture_output=True, text=True, timeout=60)
        text = ANSI.sub("", h.stdout + h.stderr)
        open(os.path.join(out, f"help-{name}.txt"), "w", encoding="utf-8").write(text)
        opts = []
        lines = text.splitlines()
        for i, l in enumerate(lines):
            m = re.match(r"\s+(?:-\w,\s*)?(--[\w-]+)(.*)", l)
            if m:
                block = " ".join([l] + [x for x in lines[i + 1:i + 4] if not re.match(r"\s+(?:-\w,\s*)?--", x)])
                if re.search(r"cursor|pointer|mouse", block, re.I):
                    takes_value = bool(re.search(r"<[^>]+>", m.group(2)))
                    opts.append({"option": m.group(1), "takes_value": takes_value, "help": block.strip()[:300]})
        info["builds"][name] = {"exe": cap, "version": (subprocess.run([cap, "--version"], capture_output=True, text=True).stdout.strip() or "?"),
                                "cursor_options": opts}
        sid = screen_id(cap)
        variants = [("", [])] + [(o["option"], [o["option"]]) for o in opts if not o["takes_value"]]
        if WITH_MK:
            variants.append(("mousekeys-on", []))
        for vname, vargs in variants:
            if vname == "mousekeys-on":
                info["builds"][name]["mousekeys_on"] = mousekeys(True)
            for mode in ("setpos", "sendinput", "click", "move_click"):
                tag = f"{name}-{mode}" + (f"-with{vname.replace('--', '-')}" if vname else "")
                run_dir = os.path.join(out, "runs", tag)
                shutil.rmtree(run_dir, ignore_errors=True)
                os.makedirs(run_dir)
                project = os.path.join(run_dir, "rec.cap")
                log_path = os.path.join(run_dir, "cap.stderr.log")
                stop = threading.Event()
                notes = {"pointer_state_before": pointer_state()}
                th = threading.Thread(target=mover, args=(mode, stop, notes), daemon=True)
                th.start()
                time.sleep(0.5)
                args = [cap, "--log-level", "debug", "record", "start", "--screen", sid, "--mode", "studio", "--fps", "30", "--duration", "6",
                        "--path", project, "--format", "json"] + vargs
                with open(log_path, "w", encoding="utf-8", errors="replace") as log:
                    try:
                        r = subprocess.run(args, stdout=subprocess.PIPE, stderr=log, stdin=subprocess.DEVNULL, text=True, timeout=120)
                        rc = r.returncode
                    except subprocess.TimeoutExpired:
                        rc = "timeout"
                stop.set()
                th.join(timeout=3)
                row = {"build": name, "input": mode, "option": vname, "rc": rc, "notes": notes}
                files = glob.glob(os.path.join(project, "content", "**", "cursor.json"), recursive=True)
                row["cursor_files"] = [os.path.relpath(f, project) for f in files]
                if files:
                    try:
                        c = json.load(open(files[0], encoding="utf-8"))
                        mv, ck = c.get("moves") or [], c.get("clicks") or []
                        row.update({"cursor_bytes": os.path.getsize(files[0]), "moves": len(mv), "clicks": len(ck),
                                    "first_move_ms": mv[0].get("time_ms") if mv else None, "last_move_ms": mv[-1].get("time_ms") if mv else None,
                                    "click_times_ms": [[x.get("time_ms"), x.get("down")] for x in ck][:8],
                                    "first_move": mv[0] if mv else None})
                    except Exception as e:  # noqa: BLE001
                        row["cursor_error"] = str(e)[:200]
                imgs = glob.glob(os.path.join(project, "content", "cursors", "*"))
                row["cursor_images"] = len(imgs)
                try:
                    meta = json.load(open(os.path.join(project, "recording-meta.json"), encoding="utf-8"))
                    row["meta_cursor_shapes"] = len(meta.get("cursors") or {})
                    row["meta_cursor_path"] = ((meta.get("segments") or [{}])[0]).get("cursor")
                except Exception as e:  # noqa: BLE001
                    row["meta_error"] = str(e)[:120]
                text = ANSI.sub("", open(log_path, encoding="utf-8", errors="replace").read())
                row["log_cursor_lines"] = [l.strip()[:300] for l in text.splitlines() if re.search(r"cursor", l, re.I)][:12]
                row["log_errors"] = [l.strip()[:300] for l in text.splitlines() if " ERROR " in l or " WARN " in l][:6]
                rows.append(row)
                print(time.strftime("%H:%M:%S"), tag, "rc", rc, "cursor bytes", row.get("cursor_bytes"), "moves", row.get("moves"),
                      "clicks", row.get("clicks"), "log cursor lines", len(row["log_cursor_lines"]), flush=True)
                json.dump({"info": info, "rows": rows}, open(os.path.join(out, "results.json"), "w"), indent=1)
                shutil.rmtree(project, ignore_errors=True)
                time.sleep(1.0)
            if vname == "mousekeys-on":
                info["builds"][name]["mousekeys_off"] = mousekeys(False)
except BaseException as e:  # noqa: BLE001
    info["error"] = repr(e)[:300]
    print("CURCHECK ERROR", repr(e)[:300], flush=True)
finish()
