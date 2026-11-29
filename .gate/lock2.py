"""lock2.py --side NAME=CAP [--side ...] --dir DIR --out OUT --reps N: #4606 gate check.
Per side, mode (studio, instant) and rep (sides interleaved): start a detached recording, then while it records
(1) a second process runs `cap export` on that project, (2) a second `cap record start --path <same project>`;
then stop. Records start/stop times, stop_to_meta, what each second process did, and the finished project's state."""
import argparse, json, os, shutil, subprocess, sys, tempfile, time


def run_tmp(cmd, timeout):
    """subprocess with a temp-file stdout (a detached worker inherits pipes and would hang capture_output)."""
    t = time.monotonic()
    with tempfile.TemporaryFile(mode="w+") as out:
        try:
            p = subprocess.run(cmd, stdout=out, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL, text=True, timeout=timeout)
            code = p.returncode
        except subprocess.TimeoutExpired:
            code = "timeout"
        out.seek(0)
        return {"code": code, "secs": round(time.monotonic() - t, 3), "out": out.read()[-700:]}


def probe(path):
    try:
        p = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-show_entries", "format=duration:stream=nb_read_packets", "-of", "json", path],
                           capture_output=True, text=True, timeout=120)
        j = json.loads(p.stdout or "{}")
        return {"duration": j.get("format", {}).get("duration"), "packets": [s.get("nb_read_packets") for s in j.get("streams", [])]}
    except Exception as e:  # noqa: BLE001
        return {"err": str(e)[:100]}


def meta_status(project):
    try:
        meta = json.load(open(os.path.join(project, "recording-meta.json")))
    except (OSError, ValueError) as e:
        return f"unreadable:{type(e).__name__}"
    st = meta.get("status")
    if isinstance(st, dict):
        return st.get("status")
    return st or "none"


def media(project, mode):
    if mode == "instant":
        p = os.path.join(project, "content", "output.mp4")
        return probe(p) if os.path.exists(p) else None
    for root, _, files in os.walk(os.path.join(project, "content")):
        if "display.mp4" in files:
            return probe(os.path.join(root, "display.mp4"))
    return None


def one(name, cap, mode, rep, work, out, plain=False):
    tag = f"{name}-{mode}-{rep}"
    wd = os.path.join(work, tag)
    shutil.rmtree(wd, ignore_errors=True)
    os.makedirs(wd)
    project = os.path.join(wd, f"{tag}.cap")
    r = {"side": name, "mode": mode, "rep": rep}
    sc = subprocess.run([cap, "targets", "screens", "--json"], capture_output=True, text=True, timeout=60)
    try:
        screens = json.loads(sc.stdout)
    except ValueError:
        raise SystemExit(f"targets screens failed rc={sc.returncode} out={sc.stdout[-300:]} err={sc.stderr[-600:]}")
    st = run_tmp([cap, "record", "start", "--screen", str(screens[0]["id"]), "--mode", mode, "--path", project, "--json", "--detach"], 180)
    r["start_secs"] = st["secs"]
    started = next((json.loads(l) for l in st["out"].splitlines() if '"started"' in l), None)
    if not started:
        r["start_failed"] = st
        return r
    rid = started["recordingId"]
    r["plain"] = plain
    time.sleep(6)
    if plain:
        time.sleep(3)
        return finish(r, cap, rid, project, mode, wd)
    mp4 = os.path.join(wd, "concurrent.mp4")
    cmd = [cap, "export", project, "--output", mp4, "--json"]
    if mode == "studio":
        cmd += ["--fps", "15", "--resolution", "640x360", "--quality", "potato"]
    ex = run_tmp(cmd, 600)
    r["concurrent_export"] = {"code": ex["code"], "secs": ex["secs"], "out": ex["out"][-300:],
                              "mp4": probe(mp4) if os.path.exists(mp4) else None}
    r["status_after_export"] = meta_status(project)
    second = run_tmp([cap, "record", "start", "--screen", str(screens[0]["id"]), "--mode", mode, "--path", project, "--json", "--detach"], 120)
    s2 = next((json.loads(l) for l in second["out"].splitlines() if '"started"' in l), None)
    r["second_record"] = {"code": second["code"], "started": bool(s2), "out": second["out"][-300:]}
    if s2:
        run_tmp([cap, "record", "stop", "--id", s2["recordingId"], "--json", "--timeout", "120"], 180)
    time.sleep(3)
    return finish(r, cap, rid, project, mode, wd)


def finish(r, cap, rid, project, mode, wd):
    wall = time.time()
    sp = run_tmp([cap, "record", "stop", "--id", rid, "--json", "--timeout", "300"], 400)
    r["stop"] = {"code": sp["code"], "secs": sp["secs"], "out": sp["out"][-300:]}
    try:
        r["stop_to_meta"] = round(os.stat(os.path.join(project, "recording-meta.json")).st_mtime - wall, 4)
    except OSError:
        r["stop_to_meta"] = None
    r["final"] = meta_status(project)
    r["media"] = media(project, mode)
    r["validate"] = run_tmp([cap, "project", "validate", project, "--json"], 120)["code"]
    r["left_in_dir"] = sorted(os.listdir(wd))
    shutil.rmtree(wd, ignore_errors=True)
    return r


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--side", action="append", required=True)
    a.add_argument("--dir", required=True)
    a.add_argument("--out", required=True)
    a.add_argument("--reps", type=int, default=3)
    a.add_argument("--modes", default="studio,instant")
    a.add_argument("--timing-reps", type=int, default=0)
    args = a.parse_args()
    os.makedirs(args.out, exist_ok=True)
    sides = [s.split("=", 1) for s in args.side]
    rows = open(os.path.join(args.out, "lock2.jsonl"), "a")
    plan = [(rep, False) for rep in range(args.reps)] + [(100 + rep, True) for rep in range(args.timing_reps)]
    for rep, plain in plan:
        order = sides if rep % 2 == 0 else sides[::-1]
        for mode in args.modes.split(","):
            for name, cap in order:
                r = one(name, cap, mode, rep, args.dir, args.out, plain)
                rows.write(json.dumps(r) + "\n"); rows.flush()
                ce = r.get("concurrent_export") or {}
                print("LOCK2", name, mode, rep, "start", r.get("start_secs"), "export", ce.get("code"), (ce.get("mp4") or {}).get("duration"),
                      "second", (r.get("second_record") or {}).get("started"), "stop", (r.get("stop") or {}).get("secs"), "s2m", r.get("stop_to_meta"),
                      "final", r.get("final"), "media", (r.get("media") or {}).get("duration"), flush=True)


if __name__ == "__main__":
    sys.exit(main())
