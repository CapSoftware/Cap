#!/usr/bin/env python3
"""piped.py BASE_EXE HEAD_EXE PROJECT WORKDIR: a parent that starts the CLI with stdout and stderr piped, reads both to
the end, and records exit code, byte counts and sha256 of both streams and of the output file, for the base and the
head CLI, runs interleaved. Writes WORKDIR/rows.jsonl, WORKDIR/table.md and every stream under WORKDIR/raw."""
import hashlib, json, os, re, shutil, subprocess, sys, time

base_exe, head_exe, project, work = sys.argv[1:5]
scale = float(sys.argv[5]) if len(sys.argv) > 5 else 1.0
raw = os.path.join(work, "raw")
outdir = os.path.join(work, "out")
keep = os.path.join(work, "files")
for d in (raw, outdir, keep):
    os.makedirs(d, exist_ok=True)
OUT = os.path.join(outdir, "out.mp4")
TAKEN = os.path.join(outdir, "taken.mp4")
MISSING = os.path.join(work, "no-such-project.cap")
PREVIEW = json.dumps({"fps": 30, "resolution_base": {"x": 1920, "y": 1080}, "compression_bpp": 0.1})


def sha(b):
    return hashlib.sha256(b).hexdigest()


STAMP = re.compile(rb"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d+)?Z")
ANSI = re.compile(rb"\x1b\[[0-9;]*m")
NUM = re.compile(rb"-?\d+\.\d+(e-?\d+)?")
B64 = re.compile(rb'"jpeg_base64":\s*"[^"]*"')


def norm(b, loose):
    b = STAMP.sub(b"<T>", ANSI.sub(b"", b))
    if loose:
        b = NUM.sub(b"<N>", B64.sub(b'"jpeg_base64":"<J>"', b))
    return b


# name, args, runs per arm, limit seconds, writes OUT, loose normalising (timings in the output)
CASES = [
    ("export plain", ["export", project, "--output", OUT], 30, 240, True, False),
    ("export --json", ["export", project, "--output", OUT, "--json"], 10, 240, True, False),
    ("export gif", ["export", project, "--output", OUT.replace(".mp4", ".gif"), "--format", "gif", "--fps", "10"], 3, 600, False, False),
    ("export, missing project", ["export", MISSING, "--output", OUT], 5, 60, False, False),
    ("export --json, missing project", ["export", MISSING, "--output", OUT, "--json"], 5, 60, False, False),
    ("export, output name taken", ["export", project, "--output", TAKEN], 5, 240, False, False),
    ("export --json, output name taken", ["export", project, "--output", TAKEN, "--json"], 3, 240, False, False),
    ("export-preview", ["export-preview", project, "--frame-time", "1.0", "--settings-json", PREVIEW], 5, 240, False, True),
    ("export-preview, missing project", ["export-preview", MISSING, "--frame-time", "1.0", "--settings-json", PREVIEW], 5, 60, False, False),
    ("export-preview, bad settings", ["export-preview", project, "--frame-time", "1.0", "--settings-json", "{"], 3, 60, False, False),
    ("selftest analyze", ["selftest", "analyze", "@EXPORTED@"], 3, 120, False, True),
    ("selftest playback --json", ["selftest", "playback", "--duration", "5", "--json"], 1, 240, False, True),
    ("selftest av-sync --json", ["selftest", "av-sync", "--duration", "5", "--json", "--discard-recordings"], 1, 240, False, True),
    ("selftest av-sync --progress-json", ["selftest", "av-sync", "--duration", "5", "--progress-json", "--discard-recordings"], 1, 240, False, True),
]

rows = []
exported = None
log = open(os.path.join(work, "rows.jsonl"), "w")
for ci, (name, args, runs, limit, writes, loose) in enumerate(CASES):
    runs = max(1, int(round(runs * scale)))
    for rep in range(runs):
        order = [("base", base_exe), ("head", head_exe)] if rep % 2 == 0 else [("head", head_exe), ("base", base_exe)]
        for arm, exe in order:
            for p in (OUT, OUT.replace(".mp4", ".gif")):
                if os.path.exists(p):
                    os.remove(p)
            with open(TAKEN, "wb") as f:
                f.write(b"taken")
            argv = [exe] + [exported or MISSING if a == "@EXPORTED@" else a for a in args]
            t0 = time.time()
            p = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
            hang = False
            try:
                so, se = p.communicate(timeout=limit)
            except subprocess.TimeoutExpired:
                hang = True
                p.kill()
                so, se = p.communicate()
            secs = time.time() - t0
            rc = p.returncode
            tag = "c%02d-%s-%02d" % (ci, arm, rep)
            open(os.path.join(raw, tag + ".out"), "wb").write(so)
            open(os.path.join(raw, tag + ".err"), "wb").write(se)
            target = args[args.index("--output") + 1] if "--output" in args else None
            fsha = fsize = None
            if target and target != TAKEN and os.path.exists(target):
                data = open(target, "rb").read()
                fsha, fsize = sha(data), len(data)
                if writes and exported is None and rc == 0:
                    exported = os.path.join(keep, "exported.mp4")
                    shutil.copyfile(target, exported)
            taken_ok = open(TAKEN, "rb").read() == b"taken"
            row = dict(case=name, arm=arm, rep=rep, rc=rc, rc_hex="0x%08X" % (rc & 0xFFFFFFFF), hang=hang,
                       secs=round(secs, 2), out_len=len(so), out_sha=sha(so), err_len=len(se), err_sha=sha(se),
                       out_norm=sha(norm(so, loose)), err_norm=sha(norm(se, loose)), file_sha=fsha, file_size=fsize,
                       taken_untouched=taken_ok, loose=loose)
            rows.append(row)
            log.write(json.dumps(row) + "\n")
            log.flush()
            print("%-34s %-4s %2d rc=%s%s %.1fs out=%d err=%d file=%s" % (
                name, arm, rep, row["rc_hex"], " HANG" if hang else "", secs, len(so), len(se), (fsha or "-")[:12]), flush=True)
log.close()


def uniq(values):
    seen = []
    for v in values:
        if v not in seen:
            seen.append(v)
    return seen


def short(values, n=12):
    u = uniq(values)
    return ", ".join("-" if v is None else str(v)[:n] for v in u[:4]) + (" (+%d more)" % (len(u) - 4) if len(u) > 4 else "")


lines = ["| case | arm | runs | exit codes | hangs | stdout bytes | stdout sha256 | stderr bytes | stderr sha256 | output file sha256 | median s |",
         "|---|---|---|---|---|---|---|---|---|---|---|"]
verdicts = []
for name, *_ in CASES:
    per = {}
    for arm in ("base", "head"):
        r = [x for x in rows if x["case"] == name and x["arm"] == arm]
        per[arm] = r
        secs = sorted(x["secs"] for x in r)
        lines.append("| %s | %s | %d | %s | %d | %s | %s | %s | %s | %s | %.2f |" % (
            name, arm, len(r), short([x["rc_hex"] for x in r]), sum(x["hang"] for x in r),
            short([x["out_len"] for x in r]), short([x["out_sha"] for x in r]),
            short([x["err_len"] for x in r]), short([x["err_sha"] for x in r]),
            short([x["file_sha"] for x in r]), secs[len(secs) // 2]))
    b, h = per["base"], per["head"]

    def same(key):
        return sorted(uniq([x[key] for x in b])) == sorted(uniq([x[key] for x in h]))

    verdicts.append("- %s: exit codes %s; stdout raw %s, normalised %s; stderr raw %s, normalised %s; output file %s; hangs base %d head %d%s" % (
        name, "SAME" if same("rc") else "DIFFER",
        "SAME" if same("out_sha") else "differ", "SAME" if same("out_norm") else "DIFFER",
        "SAME" if same("err_sha") else "differ", "SAME" if same("err_norm") else "DIFFER",
        "SAME" if same("file_sha") else "DIFFER", sum(x["hang"] for x in b), sum(x["hang"] for x in h),
        " (loose: numbers and the picture replaced before the normalised compare)" if b and b[0]["loose"] else ""))
text = "\n".join(lines) + "\n\n" + "\n".join(verdicts) + "\n"
open(os.path.join(work, "table.md"), "w").write(text)
print(text)
