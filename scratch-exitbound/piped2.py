#!/usr/bin/env python3
"""piped2.py BASE_EXE HEAD_EXE PROJECT WORKDIR SHARD: a parent that starts the CLI with stdout and stderr piped and
records exit code, byte counts and sha256 of both streams and of the output file, base and head interleaved.
Shards: quick, plain, json, misc, block. Writes WORKDIR/rows.jsonl, WORKDIR/table.md and every stream under raw/."""
import hashlib, json, os, re, shutil, subprocess, sys, threading, time
import _winapi, msvcrt

base_exe, head_exe, project, work, shard = sys.argv[1:6]
raw = os.path.join(work, "raw")
outdir = os.path.join(work, "out")
for d in (raw, outdir):
    os.makedirs(d, exist_ok=True)
OUT = os.path.join(outdir, "out.mp4")
GIF = os.path.join(outdir, "out.gif")
TAKEN = os.path.join(outdir, "taken.mp4")
HELD = os.path.join(outdir, "held.mp4")
MISSING = os.path.join(work, "no-such-project.cap")
PREVIEW = json.dumps({"fps": 30, "resolution_base": {"x": 1920, "y": 1080}, "compression_bpp": 0.1})
ARMS = [("base", base_exe), ("head", head_exe)]


def sha(b):
    return hashlib.sha256(b).hexdigest()


STAMP = re.compile(rb"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z")
ANSI = re.compile(rb"\x1b\[[0-9;]*m")
PTR = re.compile(rb"@ [0-9a-fA-F]{8,16}\]")
NUM = re.compile(rb"-?\d+\.\d+(e-?\d+)?")
B64 = re.compile(rb'"jpeg_base64":\s*"[^"]*"')


def n_time(b):
    return STAMP.sub(b"<T>", b)


def n_ptr(b):
    return PTR.sub(b"@ <P>]", n_time(b))


def n_loose(b):
    return NUM.sub(b"<N>", B64.sub(b'"jpeg_base64":"<J>"', n_ptr(ANSI.sub(b"", b))))


def lib_lines(b):
    return [l for l in ANSI.sub(b"", b).splitlines() if l.startswith(b"[")]


rows = []
log = open(os.path.join(work, "rows.jsonl"), "w")


def record(row, so, se, tag):
    open(os.path.join(raw, tag + ".out"), "wb").write(so)
    open(os.path.join(raw, tag + ".err"), "wb").write(se)
    row.update(out_len=len(so), out_sha=sha(so), err_len=len(se), err_sha=sha(se), err_time=sha(n_time(se)),
               err_ptr=sha(n_ptr(se)), out_loose=sha(n_loose(so)), err_loose=sha(n_loose(se)), lib=len(lib_lines(se)))
    row["rc_hex"] = "none" if row["rc"] is None else "0x%08X" % (row["rc"] & 0xFFFFFFFF)
    rows.append(row)
    log.write(json.dumps(row) + "\n")
    log.flush()
    print("%-40s %-4s %2d rc=%s%s %.1fs out=%d err=%d lib=%d file=%s %s" % (
        row["case"], row["arm"], row["rep"], row["rc_hex"], " HANG" if row.get("hang") else "", row["secs"], len(so),
        len(se), row["lib"], (row.get("file_sha") or "-")[:12], row.get("note", "")), flush=True)


def clean():
    for p in (OUT, GIF, HELD):
        if os.path.exists(p):
            os.remove(p)
    with open(TAKEN, "wb") as f:
        f.write(b"taken")


def plain_case(name, args, runs, limit, target=None, ci=0):
    for rep in range(runs):
        for arm, exe in (ARMS if rep % 2 == 0 else ARMS[::-1]):
            clean()
            t0 = time.time()
            p = subprocess.Popen([exe] + args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            hang = False
            try:
                so, se = p.communicate(timeout=limit)
            except subprocess.TimeoutExpired:
                hang = True
                p.kill()
                so, se = p.communicate()
            row = dict(case=name, arm=arm, rep=rep, rc=p.returncode, hang=hang, secs=round(time.time() - t0, 2))
            if target and os.path.exists(target):
                data = open(target, "rb").read()
                row.update(file_sha=sha(data), file_size=len(data))
            record(row, so, se, "%s-%02d-%s-%02d" % (shard, ci, arm, rep))


def pipe_capacity(size):
    r, w = _winapi.CreatePipe(None, size)
    wfd = msvcrt.open_osfhandle(w, 0)
    count = [0]

    def fill():
        try:
            while True:
                os.write(wfd, b"x" * 128)
                count[0] += 128
        except OSError:
            pass

    t = threading.Thread(target=fill, daemon=True)
    t.start()
    t.join(1.5)
    got = count[0]
    _winapi.CloseHandle(r)
    t.join(2)
    try:
        os.close(wfd)
    except OSError:
        pass
    return got


def late_case(name, args, held, pipe_size, runs, limit, done_mark, ci, grace=90):
    """The parent does not read the held stream until the child has exited or the limit has passed."""
    for rep in range(runs):
        for arm, exe in (ARMS if rep % 2 == 0 else ARMS[::-1]):
            clean()
            r, w = _winapi.CreatePipe(None, pipe_size)
            wfd = msvcrt.open_osfhandle(w, 0)
            kw = dict(stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            kw[held] = wfd
            t0 = time.time()
            p = subprocess.Popen([exe] + args, **kw)
            os.close(wfd)
            other = p.stdout if held == "stderr" else p.stderr
            got = {"other": b"", "held": b"", "done": None}

            def read_other():
                buf = b""
                while True:
                    chunk = other.read1(65536) if hasattr(other, "read1") else other.read(65536)
                    if not chunk:
                        break
                    buf += chunk
                    if done_mark and got["done"] is None and done_mark in buf:
                        got["done"] = time.time()
                got["other"] = buf

            to = threading.Thread(target=read_other, daemon=True)
            to.start()
            try:
                p.wait(timeout=limit)
                unread_exit = time.time()
            except subprocess.TimeoutExpired:
                unread_exit = None

            def read_held():
                with os.fdopen(msvcrt.open_osfhandle(r, os.O_RDONLY), "rb") as f:
                    got["held"] = f.read()

            th = threading.Thread(target=read_held, daemon=True)
            th.start()
            hang = False
            try:
                p.wait(timeout=grace)
            except subprocess.TimeoutExpired:
                hang = True
                p.kill()
                p.wait()
            end = time.time()
            th.join(30)
            to.join(30)
            so, se = (got["other"], got["held"]) if held == "stderr" else (got["held"], got["other"])
            note = "exited unread: %s" % ("yes after %.1f s" % (unread_exit - t0) if unread_exit else "NO within %d s" % limit)
            if got["done"]:
                note += "; work done at %.1f s" % (got["done"] - t0)
                if unread_exit:
                    note += ", exit %.1f s later" % (unread_exit - got["done"])
            if not unread_exit:
                note += "; after the parent read: %s" % ("STILL RUNNING, killed" if hang else "exited %.1f s later" % (end - t0 - limit))
            row = dict(case=name, arm=arm, rep=rep, rc=p.returncode, hang=hang, secs=round(end - t0, 2),
                       exited_unread=bool(unread_exit), exit_after_done=(round(unread_exit - got["done"], 2) if unread_exit and got["done"] else None), note=note)
            record(row, so, se, "%s-%02d-%s-%02d" % (shard, ci, arm, rep))


def held_case(name, args, delay, runs, limit, ci):
    """Another process holds the output path open with no sharing, from `delay` seconds after the start."""
    for rep in range(runs):
        for arm, exe in (ARMS if rep % 2 == 0 else ARMS[::-1]):
            clean()
            handle = None

            def hold():
                with open(HELD, "ab"):
                    pass
                return _winapi.CreateFile(HELD, 0x80000000, 0, 0, 3, 0, 0)

            note = ""
            try:
                if delay == 0:
                    handle = hold()
                t0 = time.time()
                p = subprocess.Popen([exe] + args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                if delay:
                    time.sleep(delay)
                    try:
                        handle = hold()
                    except OSError as e:
                        note = "could not take the path at %d s: %s" % (delay, e)
                hang = False
                try:
                    so, se = p.communicate(timeout=limit)
                except subprocess.TimeoutExpired:
                    hang = True
                    p.kill()
                    so, se = p.communicate()
            finally:
                if handle is not None:
                    _winapi.CloseHandle(handle)
            size = os.path.getsize(HELD) if os.path.exists(HELD) else None
            row = dict(case=name, arm=arm, rep=rep, rc=p.returncode, hang=hang, secs=round(time.time() - t0, 2),
                       note=(note + " held file now %s bytes" % size).strip())
            record(row, so, se, "%s-%02d-%s-%02d" % (shard, ci, arm, rep))


def modules():
    clean()
    for arm, exe in ARMS:
        p = subprocess.Popen([exe, "export", project, "--output", OUT], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        time.sleep(8)
        ps = subprocess.run(["powershell", "-NoProfile", "-Command", "(Get-Process -Id %d).Modules | ForEach-Object { $_.ModuleName }" % p.pid],
                            capture_output=True, text=True)
        names = sorted(set(n.strip().lower() for n in ps.stdout.splitlines() if n.strip()))
        print("MODULES %s: %d loaded; msvcrt.dll %s; ucrtbase.dll %s; C runtime like: %s" % (
            arm, len(names), "LOADED" if "msvcrt.dll" in names else "absent", "LOADED" if "ucrtbase.dll" in names else "absent",
            ", ".join(n for n in names if "crt" in n or n.startswith(("vcruntime", "msvcp")))), flush=True)
        p.communicate(timeout=600)
        clean()


EXPORT = ["export", project, "--output", OUT]
if shard == "quick":
    modules()
    plain_case("export plain", EXPORT, 3, 300, OUT, 0)
    plain_case("export-preview", ["export-preview", project, "--frame-time", "1.0", "--settings-json", PREVIEW], 3, 240, None, 1)
elif shard == "plain":
    plain_case("export plain", EXPORT, 30, 300, OUT, 0)
elif shard == "json":
    plain_case("export --json", EXPORT + ["--json"], 10, 300, OUT, 0)
    plain_case("export, output name taken", ["export", project, "--output", TAKEN], 5, 300, TAKEN, 1)
    plain_case("export --json, output name taken", ["export", project, "--output", TAKEN, "--json"], 3, 300, TAKEN, 2)
elif shard == "misc":
    plain_case("export gif", ["export", project, "--output", GIF, "--format", "gif", "--fps", "10"], 2, 600, GIF, 0)
    plain_case("export, missing project", ["export", MISSING, "--output", OUT], 5, 60, None, 1)
    plain_case("export --json, missing project", ["export", MISSING, "--output", OUT, "--json"], 5, 60, None, 2)
    plain_case("export-preview", ["export-preview", project, "--frame-time", "1.0", "--settings-json", PREVIEW], 20, 240, None, 3)
    plain_case("export-preview, missing project", ["export-preview", MISSING, "--frame-time", "1.0", "--settings-json", PREVIEW], 5, 60, None, 4)
    plain_case("export-preview, bad settings", ["export-preview", project, "--frame-time", "1.0", "--settings-json", "{"], 3, 60, None, 5)
    plain_case("selftest av-sync --progress-json (as the app runs it)", ["selftest", "av-sync", "--progress-json", "--discard-recordings", "--mode", "studio", "--duration", "5"], 2, 240, None, 6)
    held_case("export, output path held open from the start", ["export", project, "--output", HELD], 0, 3, 300, 7)
    held_case("export, output path held open from second 8", ["export", project, "--output", HELD], 8, 3, 300, 8)
    held_case("export --json, output path held open from second 8", ["export", project, "--output", HELD, "--json"], 8, 2, 300, 9)
elif shard == "block":
    caps = {size: pipe_capacity(size) for size in (0, 1024, 2048, 2560, 3072, 4096, 65536)}
    print("PIPE capacity measured (requested size: bytes written before a writer blocked): %s" % caps, flush=True)
    done = b"Exported video to"
    late_case("stderr unread until exit, default level", EXPORT, "stderr", 0, 20, 240, done, 0)
    fit = [s for s, c in caps.items() if 2200 <= c <= 3200]
    if fit:
        print("small stderr pipe: requested %d, holds %d bytes" % (fit[0], caps[fit[0]]), flush=True)
        late_case("stderr unread, pipe smaller than the output at exit", EXPORT, "stderr", fit[0], 6, 150, done, 1)
    else:
        print("NO requested pipe size gave room between the 2,034 bytes written during the work and the 3,380 at exit", flush=True)
    late_case("stderr unread until exit, --log-level debug", ["--log-level", "debug"] + EXPORT, "stderr", 0, 2, 150, done, 2)
    late_case("stdout unread until exit, export --json", EXPORT + ["--json"], "stdout", 0, 2, 150, None, 3)
    late_case("stdout unread until exit, export-preview", ["export-preview", project, "--frame-time", "1.0", "--settings-json", PREVIEW], "stdout", 0, 3, 40, None, 4)
log.close()


def uniq(values):
    seen = []
    for v in values:
        if v not in seen:
            seen.append(v)
    return seen


def short(values, n=12):
    u = uniq(values)
    return ", ".join("-" if v is None else str(v)[:n] for v in u[:3]) + (" (+%d)" % (len(u) - 3) if len(u) > 3 else "")


cases = uniq([r["case"] for r in rows])
lines = ["| case | build | runs | exit codes | hangs | stdout bytes | stdout sha256 | stderr bytes | library lines | output file sha256 | median s |",
         "|---|---|---|---|---|---|---|---|---|---|---|"]
verdicts = []
for name in cases:
    per = {}
    for arm in ("base", "head"):
        r = [x for x in rows if x["case"] == name and x["arm"] == arm]
        per[arm] = r
        secs = sorted(x["secs"] for x in r)
        lines.append("| %s | %s | %d | %s | %d | %s | %s | %s | %s | %s | %.2f |" % (
            name, arm, len(r), short([x["rc_hex"] for x in r]), sum(bool(x.get("hang")) for x in r),
            short([x["out_len"] for x in r]), short([x["out_sha"] for x in r]), short([x["err_len"] for x in r]),
            short([x["lib"] for x in r]), short([x.get("file_sha") for x in r]), secs[len(secs) // 2]))
    b, h = per["base"], per["head"]
    pairs = min(len(b), len(h))

    def same(key):
        return sorted(uniq([x.get(key) for x in b])) == sorted(uniq([x.get(key) for x in h]))

    def paired(key):
        hb = {x["rep"]: x.get(key) for x in b}
        return sum(1 for x in h if hb.get(x["rep"]) == x.get(key))

    verdicts.append("- %s: exit codes %s; stdout raw %s (loose %s); stderr: raw equal in %d of %d pairs, apart from timestamps %d of %d, apart from timestamps and the libraries' pointer values %d of %d; output file %s; hangs base %d head %d" % (
        name, "SAME" if same("rc") else "DIFFER", "SAME" if same("out_sha") else "differ", "SAME" if same("out_loose") else "DIFFER",
        paired("err_sha"), pairs, paired("err_time"), pairs, paired("err_ptr"), pairs,
        "SAME" if same("file_sha") else "DIFFER", sum(bool(x.get("hang")) for x in b), sum(bool(x.get("hang")) for x in h)))
    for x in b + h:
        if x.get("note"):
            verdicts.append("    - %s rep %d: rc %s, %s" % (x["arm"], x["rep"], x["rc_hex"], x["note"]))
text = "### shard %s\n\n" % shard + "\n".join(lines) + "\n\n" + "\n".join(verdicts) + "\n"
open(os.path.join(work, "table.md"), "w").write(text)
print(text)
