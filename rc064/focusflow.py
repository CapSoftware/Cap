# Stage 2A focus probe (Windows + X11), exec'd into drive.py's namespace by flow_focus.
# A Tk "victim" text window holds the keyboard; each case brings up one Cap window kind and records:
#   foreground owner every 0.2 s, where typed tokens landed (victim text), every Cap window's
#   on-top / no-activate properties, z-order against the victim, and (bar) whether a first click acts.

VICTIM = r'''
import os, sys, tkinter as tk
out = sys.argv[1]
root = tk.Tk(); root.title("gate-victim"); root.geometry("620x260+1260+40")
t = tk.Text(root, font=("Courier", 14)); t.pack(fill="both", expand=True); t.focus_set()
def dump():
    try:
        has = root.focus_get() is not None
    except Exception:
        has = False
    try:
        with open(out + ".tmp", "w", encoding="utf-8") as f:
            f.write(("1" if has else "0") + "\n" + t.get("1.0", "end-1c"))
        os.replace(out + ".tmp", out)
    except OSError:
        pass
    root.after(100, dump)
root.after(100, dump)
root.mainloop()
'''

VICTIM_XY = (1560, 160)


def focus_victim():
    """Bring the victim window to the foreground and click into its text box."""
    if OS == "Windows":
        ctypes, wintypes, u = _w32()
        h = u.FindWindowW(None, "gate-victim")
        if h:
            u.keybd_event(0x12, 0, 0, 0)
            u.keybd_event(0x12, 0, 2, 0)
            u.ShowWindow(h, 9)
            u.SetWindowPos(h, -1, 0, 0, 0, 0, 0x3)
            u.SetWindowPos(h, -2, 0, 0, 0, 0, 0x3)
            u.SetForegroundWindow(h)
            u.BringWindowToTop(h)
            rect = wintypes.RECT()
            u.GetWindowRect(h, ctypes.byref(rect))
            uclick((rect.left + rect.right) // 2, (rect.top + rect.bottom) // 2 + 10)
            return
    else:
        subprocess.run("xdotool search --name '^gate-victim$' windowactivate --sync", shell=True, capture_output=True, timeout=10)
    uclick(*VICTIM_XY)


def _w32():
    import ctypes
    from ctypes import wintypes

    return ctypes, wintypes, ctypes.windll.user32


def fg_window():
    if OS == "Windows":
        ctypes, wintypes, u = _w32()
        h = u.GetForegroundWindow()
        pid = wintypes.DWORD()
        u.GetWindowThreadProcessId(h, ctypes.byref(pid))
        buf = ctypes.create_unicode_buffer(256)
        u.GetWindowTextW(h, buf, 256)
        return pid.value, buf.value, int(h or 0)
    wid = subprocess.run(["xdotool", "getactivewindow"], capture_output=True, text=True).stdout.strip()
    if not wid:
        return 0, "", 0
    pid = subprocess.run(["xdotool", "getwindowpid", wid], capture_output=True, text=True).stdout.strip()
    name = subprocess.run(["xdotool", "getwindowname", wid], capture_output=True, text=True).stdout.strip()
    return int(pid or 0), name, int(wid)


def win_props(pid, cache):
    """Visible windows of pid with on-top / activation properties. cache: wid -> props (queried once)."""
    found = []
    if OS == "Windows":
        ctypes, wintypes, u = _w32()
        hwnds = []

        @ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
        def cb(hwnd, _):
            owner = wintypes.DWORD()
            u.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
            if owner.value == pid and u.IsWindowVisible(hwnd):
                hwnds.append(hwnd)
            return True

        u.EnumWindows(cb, 0)
        u.GetWindowLongW.restype = ctypes.c_long
        for h in hwnds:
            rect = wintypes.RECT()
            u.GetWindowRect(h, ctypes.byref(rect))
            w, hh = rect.right - rect.left, rect.bottom - rect.top
            if w <= 1 or hh <= 1:
                continue
            buf = ctypes.create_unicode_buffer(256)
            u.GetWindowTextW(h, buf, 256)
            ex = u.GetWindowLongW(h, -20) & 0xFFFFFFFF
            p = {"wid": int(h), "title": buf.value, "rect": [rect.left, rect.top, w, hh], "topmost": bool(ex & 0x8),
                 "noactivate": bool(ex & 0x08000000), "toolwindow": bool(ex & 0x80), "transparent": bool(ex & 0x20)}
            found.append(p)
        return found
    out = subprocess.run(["xdotool", "search", "--onlyvisible", "--pid", str(pid)], capture_output=True, text=True).stdout
    for wid in out.split():
        if wid not in cache:
            geo = subprocess.run(["xdotool", "getwindowgeometry", "--shell", wid], capture_output=True, text=True).stdout
            vals = dict(line.split("=", 1) for line in geo.splitlines() if "=" in line)
            xp = subprocess.run(["xprop", "-id", wid, "_NET_WM_STATE", "_NET_WM_WINDOW_TYPE", "WM_HINTS", "WM_NAME"], capture_output=True, text=True).stdout
            try:
                rect = [int(vals.get("X", 0)), int(vals.get("Y", 0)), int(vals.get("WIDTH", 0)), int(vals.get("HEIGHT", 0))]
            except ValueError:
                rect = [0, 0, 0, 0]
            cache[wid] = {"wid": int(wid), "title": (re.search(r'WM_NAME\(\w+\) = "(.*)"', xp) or [None, ""])[1], "rect": rect,
                          "topmost": "_NET_WM_STATE_ABOVE" in xp,
                          "noactivate": "accepts input or input focus: False" in xp,
                          "type": (re.search(r"_NET_WM_WINDOW_TYPE\(ATOM\) = (.*)", xp) or [None, ""])[1],
                          "state": (re.search(r"_NET_WM_STATE\(ATOM\) = (.*)", xp) or [None, ""])[1]}
        p = cache[wid]
        if p["rect"][2] > 1 and p["rect"][3] > 1:
            found.append(p)
    return found


def stacking(cap_wids, victim_pid):
    """For each cap window: above the victim's top-level window in real z-order? (None if not found)."""
    if OS == "Windows":
        ctypes, wintypes, u = _w32()
        order = []
        h = u.GetTopWindow(None)
        while h:
            order.append(int(h))
            h = u.GetWindow(h, 2)
        vict = None
        for h in order:
            pid = wintypes.DWORD()
            u.GetWindowThreadProcessId(h, ctypes.byref(pid))
            if pid.value == victim_pid and u.IsWindowVisible(h):
                vict = order.index(h)
                break
        return {str(w): (None if vict is None or w not in order else order.index(w) < vict) for w in cap_wids}
    xp = subprocess.run(["xprop", "-root", "_NET_CLIENT_LIST_STACKING"], capture_output=True, text=True).stdout
    ids = [int(x, 16) for x in re.findall(r"0x[0-9a-f]+", xp)]
    vic = subprocess.run(["xdotool", "search", "--pid", str(victim_pid)], capture_output=True, text=True).stdout.split()
    vpos = [ids.index(int(v)) for v in vic if int(v) in ids]
    # Cap windows: xdotool ids are client windows; _NET_CLIENT_LIST_STACKING is bottom to top.
    res = {}
    for w in cap_wids:
        res[str(w)] = None if not vpos or w not in ids else ids.index(w) > max(vpos)
    return res


def type_keys(s):
    if OS == "Windows":
        ctypes, wintypes, u = _w32()

        class KI(ctypes.Structure):
            _fields_ = [("wVk", wintypes.WORD), ("wScan", wintypes.WORD), ("dwFlags", wintypes.DWORD), ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_size_t)]

        class MI(ctypes.Structure):
            _fields_ = [("dx", wintypes.LONG), ("dy", wintypes.LONG), ("mouseData", wintypes.DWORD), ("dwFlags", wintypes.DWORD), ("time", wintypes.DWORD), ("dwExtraInfo", ctypes.c_size_t)]

        class UN(ctypes.Union):
            _fields_ = [("ki", KI), ("mi", MI)]

        class INP(ctypes.Structure):
            _fields_ = [("type", wintypes.DWORD), ("u", UN)]

        for ch in s:
            for flags in (0x4, 0x4 | 0x2):
                i = INP(type=1)
                i.u.ki = KI(0, ord(ch), flags, 0, 0)
                u.SendInput(1, ctypes.byref(i), ctypes.sizeof(INP))
            time.sleep(0.02)
        return
    subprocess.run(["xdotool", "type", "--delay", "25", s], timeout=10)


def uclick(x, y):
    if OS == "Windows":
        ctypes, wintypes, u = _w32()
        u.SetCursorPos(int(x), int(y))
        time.sleep(0.15)
        u.mouse_event(2, 0, 0, 0, 0)
        time.sleep(0.08)
        u.mouse_event(4, 0, 0, 0, 0)
        return
    subprocess.run(["xdotool", "mousemove", str(int(x)), str(int(y)), "click", "1"], timeout=10)


class FakeCall:
    """A process named like a recognised call app holding the microphone (zoom.exe / binary 'zoom')."""

    def __init__(self, secs):
        self.proc = None
        self.secs = secs

    def start(self):
        if OS == "Windows":
            exe = Path(sys.executable).with_name("Zoom.exe")
            if not exe.exists():
                shutil.copy(sys.executable, exe)
            dev = os.environ.get("DEV_MIC", "")
            code = ("import sounddevice as sd, time, sys\n"
                    "name = sys.argv[1]\n"
                    "idx = next((i for i, d in enumerate(sd.query_devices()) if d['max_input_channels'] > 0 and name and name.split(' (')[0] in d['name']), None)\n"
                    "s = sd.InputStream(device=idx, channels=1, samplerate=48000); s.start(); print('zoomfake recording', idx, flush=True)\n"
                    f"time.sleep({self.secs})\n")
            self.proc = subprocess.Popen([str(exe), "-c", code, dev], stdout=open(WORK / "zoomfake.log", "ab"), stderr=subprocess.STDOUT)
            # What Windows records while a desktop app holds the microphone (Settings > Privacy > Microphone): the
            # detector reads this consent-store entry. Server images do not write it, so write it as the OS would.
            import winreg
            name = str(exe).replace("\\", "#")
            self.reg = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged" + "\\" + name
            ft = int((time.time() + 11644473600) * 10_000_000)
            k = winreg.CreateKey(winreg.HKEY_CURRENT_USER, self.reg)
            winreg.SetValueEx(k, "LastUsedTimeStart", 0, winreg.REG_QWORD, ft)
            winreg.SetValueEx(k, "LastUsedTimeStop", 0, winreg.REG_QWORD, 0)
            winreg.CloseKey(k)
            with open(WORK / "zoomfake.log", "a") as f:
                f.write(f"consent entry {self.reg}\n")
        else:
            subprocess.run("pactl load-module module-null-sink sink_name=gate_call >/dev/null 2>&1; "
                           "pactl load-module module-remap-source master=gate_call.monitor source_name=gate_callmic >/dev/null 2>&1", shell=True)
            zoom = WORK / "zoom"
            if not zoom.exists():
                shutil.copy(shutil.which("parecord"), zoom)
            self.proc = subprocess.Popen([str(zoom), "--raw", os.devnull], stdout=open(WORK / "zoomfake.log", "ab"), stderr=subprocess.STDOUT)

    def stop(self):
        if OS == "Windows" and getattr(self, "reg", None):
            import winreg
            try:
                k = winreg.OpenKey(winreg.HKEY_CURRENT_USER, self.reg, 0, winreg.KEY_SET_VALUE)
                winreg.SetValueEx(k, "LastUsedTimeStop", 0, winreg.REG_QWORD, int((time.time() + 11644473600) * 10_000_000))
                winreg.CloseKey(k)
            except OSError:
                pass
        if self.proc:
            self.proc.kill()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                pass
            self.proc = None


def focus_case(side, name, env, general=None, dur=30, refocus_at=None, meeting=False, call_at=None, call_secs=25, bar_click_after=None, notes_settings=None, refocus_every=6.0):
    sb = Sandbox(f"focus-{name}-{side}", general=general)
    if notes_settings is not None:
        (sb.root / "meetings").mkdir(exist_ok=True)
        (sb.root / "meetings" / "settings.json").write_text(json.dumps(notes_settings))
    vout = sb.root / "victim.txt"
    vic = subprocess.Popen([sys.executable, str(WORK / "victim.py"), str(vout)])
    time.sleep(2.5)
    focus_victim()
    time.sleep(0.6)
    entry = {"what": name, "victim_focused_before": fg_window()[1] == "gate-victim", "steals": [], "refocus": []}
    proc = sb.launch(side, f"focus-{name}", env)
    t0 = time.monotonic()
    samples, tokens, cache, seen = [], [], {}, {}
    call = FakeCall(call_secs) if call_at is not None else None
    bar_clicked = called = False
    tick = 0
    while time.monotonic() - t0 < dur:
        now = time.monotonic() - t0
        if refocus_at is not None and now >= refocus_at:
            focus_victim()
            entry["refocus"].append([round(now, 1), fg_window()[1] == "gate-victim"])
            refocus_at = now + refocus_every
        if call and not called and now >= call_at:
            call.start()
            called = True
            entry["call_t"] = round(now, 1)
        fpid, ftitle, _ = fg_window()
        owner = "victim" if ftitle == "gate-victim" else ("cap" if fpid == proc.pid else "other")
        if samples and samples[-1][1] == "victim" and owner == "cap":
            entry["steals"].append([round(now, 1), ftitle[:40]])
        samples.append([round(now, 1), owner, ftitle[:40]])
        if tick % 8 == 4:
            tok = f"zq{tick // 8}w"
            type_keys(tok + " ")
            tokens.append([round(now, 1), tok, owner])
        if tick % 5 == 0:
            for p in win_props(proc.pid, cache):
                key = f'{p["title"]}|{p["rect"][2]}x{p["rect"][3]}'
                if key not in seen:
                    p = dict(p, first_t=round(now, 1))
                    seen[key] = p
        if bar_click_after is not None and not bar_clicked and "auto-record start requested" in text(proc):
            started = entry.setdefault("rec_t", round(now, 1))
            if now - started >= bar_click_after:
                bars = [p for p in win_props(proc.pid, cache) if 20 <= p["rect"][3] <= 120 and 120 <= p["rect"][2] <= 700]
                if bars:
                    x, y, w, h = bars[0]["rect"]
                    before = text(proc)
                    entry["bar_shot_before"] = screenshot(f"focus-bar-{side}-before")
                    fg_before = fg_window()[0]
                    uclick(x + h * 0.5, y + h / 2)
                    bar_clicked = True
                    time.sleep(2.5)
                    after = text(proc)[len(before):]
                    entry["bar_click"] = {"at": [x + h * 0.5, y + h / 2], "bar": bars[0]["rect"], "fg_before_cap": fg_before == proc.pid,
                                          "new_log": [l for l in after.splitlines() if any(k in l.lower() for k in ("stop", "pause", "finish", "click", "draw"))][-6:],
                                          "stopped": any(k in after for k in ("auto-record main window after the recording", "stopping", "Stop requested", "stop_recording"))}
                    entry["bar_shot_after"] = screenshot(f"focus-bar-{side}-after")
        if proc.poll() is not None:
            entry["exited"] = proc.returncode
            break
        tick += 1
        time.sleep(0.2)
    caps = list(seen.values())
    entry["stack_above_victim"] = stacking([p["wid"] for p in win_props(proc.pid, {})], vic.pid)
    entry["shot"] = screenshot(f"focus-{name}-{side}")
    time.sleep(0.5)
    try:
        vtxt = vout.read_text(encoding="utf-8")
    except OSError:
        vtxt = "?\n"
    got = vtxt.split("\n", 1)[1] if "\n" in vtxt else ""
    for t in tokens:
        t.append(t[1] in got)
    entry.update({"windows": caps, "tokens": tokens, "victim_text": got[-400:], "victim_has_focus_end": vtxt[:1] == "1",
                  "samples": samples, "fg_summary": {o: sum(1 for s in samples if s[1] == o) for o in ("victim", "cap", "other")},
                  "log": tail(proc, 12, grep=["meeting", "Meeting", "notes", "auto-record", "ERROR", "panicked", "attention", "documents"]),
                  "log_all": tail(proc, 40) if call else None,
                  "callapp_log": ((WORK / "zoomfake.log").read_text(errors="replace")[-600:] if (WORK / "zoomfake.log").exists() else None) if call else None})
    if call:
        call.stop()
    kill(proc)
    vic.kill()
    return entry


def flow_focus_impl():
    if OS == "Darwin":
        return
    if OS == "Linux" and subprocess.run([sys.executable, "-c", "import tkinter"], capture_output=True).returncode != 0:
        subprocess.run("sudo apt-get install -y -qq python3-tk >/dev/null 2>&1", shell=True)
    (WORK / "victim.py").write_text(VICTIM)
    cases = os.environ.get("FOCUS_CASES", "firstrun,overlay,record,instant,permissions,notes").split(",")
    rounds = int(os.environ.get("FOCUS_ROUNDS", "1"))
    cam = {"CAP_GPUI_AUTO_CAMERA": "1"} if os.environ.get("DEV_CAM_ID") else {}
    for rnd in range(rounds):
        for side in SIDES:
            has_notes = side not in ("v062", "base")
            for case in (["notes"] if side.startswith("pre4506") else cases):
                if case == "firstrun":
                    e = focus_case(side, "firstrun", {}, general={"hasCompletedOnboarding": False, "hasCompletedStartup": False}, dur=18, refocus_at=4)
                elif case == "overlay":
                    e = focus_case(side, "overlay", dict(record_env(), CAP_GPUI_AUTO_OVERLAY="display"), dur=18, refocus_at=4)
                elif case == "record":
                    env = dict(record_env(), CAP_GPUI_AUTO_RECORD="studio:24", CAP_GPUI_AUTO_RECORD_DELAY="10", **cam)
                    e = focus_case(side, "record", env, dur=58, refocus_at=4, bar_click_after=14)
                elif case == "instant":
                    env = dict(record_env(), CAP_GPUI_AUTO_RECORD="instant:10", CAP_GPUI_AUTO_RECORD_DELAY="10", **cam)
                    e = focus_case(side, "instant", env, dur=40, refocus_at=4)
                elif case == "permissions":
                    e = focus_case(side, "permissions", {"CAP_GPUI_AUTO_PERMISSIONS": "1"}, dur=15, refocus_at=4)
                elif case == "notes":
                    if not has_notes:
                        continue
                    ns = {"enabled": True, "setupCompleted": True, "notifications": {"detected": True, "scheduled": False},
                          "automation": {"autoRecord": "detected", "countdownSecs": 1, "bringUpWindow": True},
                          "transcription": {"engine": "local", "live": False}}
                    e = focus_case(side, "notes", {"RUST_LOG": "warn,cap_gpui=info,cap_meetings=info"}, dur=70, refocus_at=4, call_at=10, call_secs=55, notes_settings=ns)
                else:
                    continue
                e["round"] = rnd
                record("focus", side, e)
                log("focus", side, case, e.get("fg_summary"), "steals", e.get("steals"), "keys", sum(1 for t in e["tokens"] if t[-1]), "/", len(e["tokens"]))
                save()
