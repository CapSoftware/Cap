#!/usr/bin/env python3
"""ptrin.py: pointer input for the gate's fixtures and recording takes. Stdlib only. Windows (SendInput) and
Linux (xdotool). Imported by xbench.py (XB_POINTER=1) and mkptr.py; alone:

  ptrin.py wake    one real relative mouse move, then the pointer state; exit 3 when Windows does not show a pointer
  ptrin.py state   the pointer state only

Why wake: on a Windows rig the pointer is SUPPRESSED until the first real relative mouse move (GetCursorInfo flags 2,
null handle). The recorder writes moves and clicks only once it has read a pointer shape, so with a suppressed
pointer every recording has an empty cursor file. Awake = flags "showing" and a handle.

Mover: a thread that moves the pointer along ONE fixed path as a function of the time since it was started (a
triangle sweep, about 650 px/s, the same path every time), by injected input events (Windows: SendInput ABSOLUTE
moves, not SetCursorPos; Linux: xdotool mousemove). With click_at=T it rests from T-0.35 s to T+0.45 s, presses the
left button at T and releases it 100 ms later (one held click); the path clock stands still during the rest."""
import glob, json, os, subprocess, sys, threading, time

WIN = os.name == "nt"
REST_BEFORE_S, REST_AFTER_S, HOLD_S = 0.35, 0.45, 0.1
if WIN:
    import ctypes
    from ctypes import wintypes
    u = ctypes.windll.user32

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

    def _send(flags, dx=0, dy=0):
        inp = INPUT()
        inp.type = 0
        inp.mi = MOUSEINPUT(dx, dy, 0, flags, 0, None)
        return int(u.SendInput(1, ctypes.byref(inp), ctypes.sizeof(INPUT)))


def screen():
    if WIN:
        return int(u.GetSystemMetrics(0)), int(u.GetSystemMetrics(1))
    r = subprocess.run(["xdotool", "getdisplaygeometry"], capture_output=True, text=True)
    w, h = r.stdout.split()[:2]
    return int(w), int(h)


def state():
    """What the recorder's shape read sees. Linux: only the position (X always has a pointer)."""
    if not WIN:
        r = subprocess.run(["xdotool", "getmouselocation"], capture_output=True, text=True)
        return {"os": "linux", "location": r.stdout.strip()[:80], "awake": r.returncode == 0}
    ci = CURSORINFO()
    ci.cbSize = ctypes.sizeof(CURSORINFO)
    ok = u.GetCursorInfo(ctypes.byref(ci))
    s = {"GetCursorInfo_ok": bool(ok), "flags": int(ci.flags), "showing": bool(ci.flags & 1), "handle_null": not bool(ci.hCursor),
         "mouse_present": int(u.GetSystemMetrics(19)), "mouse_buttons": int(u.GetSystemMetrics(43)), "position": [ci.ptScreenPos.x, ci.ptScreenPos.y]}
    s["awake"] = s["showing"] and not s["handle_null"] and s["mouse_present"] == 1
    return s


def wake():
    """One real relative mouse move right and one back, then the state. Returns {before, after, sent}."""
    before = state()
    sent = []
    if WIN:
        sent = [_send(0x0001, 2, 0), _send(0x0001, -2, 0)]
    else:
        subprocess.run(["xdotool", "mousemove_relative", "--", "2", "0"])
        subprocess.run(["xdotool", "mousemove_relative", "--", "-2", "0"])
    time.sleep(0.5)
    return {"before": before, "after": state(), "relative_moves_accepted": sent, "at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())}


def _tri(t, period):
    x = (t % period) / period
    return 2 * x if x < 0.5 else 2 - 2 * x


def path(tau, w, h):
    """The fixed path: x sweeps 15%..85% of the width in 2.2 s one way, y 20%..80% of the height in 2.9 s one way."""
    return int(w * (0.15 + 0.70 * _tri(tau, 4.4))), int(h * (0.20 + 0.60 * _tri(tau + 0.7, 5.8)))


class Mover:
    def __init__(self, click_at=None, hz=60.0):
        self.click_at, self.hz = click_at, hz
        self._stop = threading.Event()
        self._th = None
        self._down = False
        self.notes = {"click_at_s": click_at, "input": "SendInput absolute moves" if WIN else "xdotool mousemove", "moves_sent": 0, "moves_accepted": 0}

    def _move(self, x, y, w, h):
        self.notes["moves_sent"] += 1
        if WIN:
            self.notes["moves_accepted"] += _send(0x0001 | 0x8000, int(x * 65535 / max(w - 1, 1)), int(y * 65535 / max(h - 1, 1)))
        else:
            self.notes["moves_accepted"] += subprocess.run(["xdotool", "mousemove", str(x), str(y)]).returncode == 0

    def _button(self, down):
        if WIN:
            return _send(0x0002 if down else 0x0004)
        return int(subprocess.run(["xdotool", "mousedown" if down else "mouseup", "1"]).returncode == 0)

    def _run(self):
        w, h = screen()
        t0 = time.perf_counter()
        self.notes["screen"] = [w, h]
        self.notes["wall_start"] = time.time()
        try:
            self._loop(t0, w, h, self.click_at)
        finally:
            # never leave the button held, whatever ended the loop
            if self._down:
                self.notes["release"] = {"at_s": round(time.perf_counter() - t0, 4), "accepted": self._button(False), "late": True}
                self._down = False
        self.notes["ran_s"] = round(time.perf_counter() - t0, 3)
        self.notes["state_at_end"] = state()

    def _loop(self, t0, w, h, c):
        last = None
        pressed = released = False
        while not self._stop.is_set():
            t = time.perf_counter() - t0
            if c is None or t < c - REST_BEFORE_S:
                tau = t
            elif t < c + REST_AFTER_S:
                tau = c - REST_BEFORE_S
            else:
                tau = t - (REST_BEFORE_S + REST_AFTER_S)
            pos = path(tau, w, h)
            if pos != last:
                self._move(pos[0], pos[1], w, h)
                last = pos
            if c is not None and not pressed and t >= c:
                self._down = True
                self.notes["press"] = {"at_s": round(t, 4), "accepted": self._button(True), "position": list(pos)}
                pressed = True
            if pressed and not released and t >= c + HOLD_S:
                self.notes["release"] = {"at_s": round(t, 4), "accepted": self._button(False)}
                self._down = False
                released = True
            time.sleep(1.0 / self.hz)

    def start(self):
        self.notes["state_at_start"] = state()
        self._th = threading.Thread(target=self._run, daemon=True)
        self._th.start()
        return self

    def stop(self):
        self._stop.set()
        if self._th:
            self._th.join(timeout=5)
        return self.notes


def cursor_counts(cap):
    """The saved cursor data of one project: moves, click events, held clicks (down then up 30 ms or more apart),
    shapes named in the meta, bytes; first and last move and the click times in ms."""
    out = {"cursor_files": 0, "cursor_bytes": 0, "moves": 0, "click_events": 0, "held_clicks": 0, "shapes": 0}
    try:
        meta = json.load(open(os.path.join(cap, "recording-meta.json"), encoding="utf-8"))
        out["shapes"] = len(meta.get("cursors") or {})
    except (OSError, ValueError):
        pass
    clicks_ms, first, last = [], None, None
    for f in sorted(glob.glob(os.path.join(cap, "content", "segments", "segment-*", "cursor.json"))):
        out["cursor_files"] += 1
        out["cursor_bytes"] += os.path.getsize(f)
        try:
            c = json.load(open(f, encoding="utf-8"))
        except ValueError:
            continue
        mv, ck = c.get("moves") or [], c.get("clicks") or []
        out["moves"] += len(mv)
        out["click_events"] += len(ck)
        if mv:
            first = mv[0].get("time_ms") if first is None else first
            last = mv[-1].get("time_ms")
        down = {}
        for e in sorted(ck, key=lambda e: e.get("time_ms") or 0):
            clicks_ms.append([round(e.get("time_ms") or 0, 1), bool(e.get("down"))])
            if e.get("down"):
                down[e.get("cursor_num")] = e.get("time_ms") or 0
            elif e.get("cursor_num") in down and (e.get("time_ms") or 0) - down.pop(e.get("cursor_num")) >= 30.0:
                out["held_clicks"] += 1
    out.update({"first_move_ms": first, "last_move_ms": last, "clicks_ms": clicks_ms[:8]})
    return out


def _mousekeys(on):
    """HOSTED RUNNERS ONLY (a machine without a mouse, where no input wakes the pointer): the Mouse Keys setting's
    "on" bit. Never called by a rig job."""
    class MK(ctypes.Structure):
        _fields_ = [("cbSize", wintypes.UINT), ("dwFlags", wintypes.DWORD), ("iMaxSpeed", wintypes.DWORD), ("iTimeToMaxSpeed", wintypes.DWORD),
                    ("iCtrlSpeed", wintypes.DWORD), ("dwReserved1", wintypes.DWORD), ("dwReserved2", wintypes.DWORD)]
    mk = MK()
    mk.cbSize = ctypes.sizeof(MK)
    u.SystemParametersInfoW(0x0036, mk.cbSize, ctypes.byref(mk), 0)
    before = int(mk.dwFlags)
    mk.dwFlags = (mk.dwFlags | 1) if on else (mk.dwFlags & ~1)
    ok = u.SystemParametersInfoW(0x0037, mk.cbSize, ctypes.byref(mk), 0)
    time.sleep(1.0)
    return {"write_ok": bool(ok), "flags_before": before, "flags_asked": int(mk.dwFlags), "state": state()}


if __name__ == "__main__":
    cmd = sys.argv[1] if len(sys.argv) > 1 else ""
    if cmd == "mousekeys" and WIN and len(sys.argv) > 2:
        print("MOUSEKEYS " + sys.argv[2] + " " + json.dumps(_mousekeys(sys.argv[2] == "on")), flush=True)
        sys.exit(0)
    if cmd == "wake":
        r = wake()
        ok = r["after"].get("awake")
        print("POINTER " + ("AWAKE" if ok else "NOT AWAKE") + " " + json.dumps(r), flush=True)
        sys.exit(0 if ok else 3)
    elif cmd == "state":
        print("POINTER STATE " + json.dumps(state()), flush=True)
    else:
        sys.exit(__doc__)
