#!/usr/bin/env python3
"""Decides which failed engine-verify tests may be retried once.

A failed test is retried only when the machine-starvation sentinel
(crates/verify/src/sentinel.rs) proves the runner starved it right where it
failed, and the failure is one that wall-clock timing can cause:

- every case it failed is `inconclusive` (a wall-clock class such as
  real-time playback `dropped`, under a sentinel wake gap of 100 ms or more
  during that case, judged in cap_verify::report::settle), or
- nextest killed it at its timeout and its sentinel log shows the process
  stalled for at least STALLED_MS in total (wake gaps of 100 ms or more) in
  the TIMEOUT_WINDOW_SECS before it was killed, or
- it panicked in wgpu-core's queue drop ("We timed out while waiting on the
  last successful submission", a 6.3 s limit) or on a lost GPU device
  ("Device with 'cap-rendering-device' label is invalid") and its sentinel
  log shows such stalls in the PANIC_WINDOW_SECS before the panic.

A gap anywhere else in a test's life is not evidence (an intermittent hang
after an unrelated stall is not excused).

On Windows a test is also retried when its process crashed after libtest
reported the test passed, and the crash dump shows the fault inside
avfilter_10.dll's own teardown, called by the loader at process exit
(ntdll!LdrShutdownProcess). That DLL (the FFmpeg build from
scripts/setup.js) flushes libstdc++'s std::cerr in DLL_PROCESS_DETACH; the
flush reaches emutls and winpthreads, which do not check a failed
allocation there and fault on the NULL (or abort). The dump is matched to
its test through the record scripts/verify/native-launch.ps1 writes.

At most MAX_RETRIES tests are retried per job; beyond that the job fails as
an unusable machine.

A test with any FAIL or XPASS case, or that crashed or timed out without
starvation evidence, is not retried: it fails the run as before. The retry
runs with CAP_VERIFY_RETRY=1, so a case that is inconclusive again fails as
`environment`.

Usage: retry.py <junit.xml> <report dir>   (retry.py test: self-test)
Prints one "binary<TAB>test<TAB>evidence" line per test to retry, then
"blocking<TAB><n>" with the number of failed tests that cannot be retried.
"""

import glob
import json
import os
import re
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET

STARVATION_GAP_MS = 100.0
# Stalled time (sum of wake gaps of at least STARVATION_GAP_MS) that must
# fall inside the failure window.
STALLED_MS = 1000.0
TIMEOUT_WINDOW_SECS = 60.0
PANIC_WINDOW_SECS = 15.0
MAX_RETRIES = 3
QUEUE_DRAIN_PANIC = "We timed out while waiting on the last successful submission"
# The GPU device was lost (WARP gives up on work that takes too long) and the
# next wgpu call on it panics instead of reporting an error.
DEVICE_LOST_PANIC = "Device with 'cap-rendering-device' label is invalid"
LIBTEST_PASSED = "test result: ok. 1 passed; 0 failed"
TEARDOWN_MODULE = "avfilter_10"
CDB = r"C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe"
FRAME = re.compile(r"^[0-9a-f]{2}\s+[0-9a-f`]+\s+[0-9a-f`]+\s+(\S+)")


def stack_frames(stack):
    """(module, symbol) of each frame of a cdb `kn` listing, innermost first."""
    out = []
    for line in stack.splitlines():
        match = FRAME.match(line.strip())
        if match:
            module, _, symbol = match.group(1).partition("!")
            out.append((module.split("+")[0].lower(), symbol.split("+")[0]))
    return out


def exit_teardown_crash(stack):
    """Whether the faulting stack is TEARDOWN_MODULE's own code, called by the
    loader while the process exits: below the fault only that module (and the
    CRT's abort or the system's fault reporting) until the loader's
    LdrShutdownProcess."""
    frames = stack_frames(stack)
    shutdown = next(
        (i for i, frame in enumerate(frames) if frame == ("ntdll", "LdrShutdownProcess")),
        None,
    )
    if shutdown is None:
        return False
    above = frames[:shutdown]
    while above and above[-1][0] == "ntdll":
        above.pop()
    allowed = {TEARDOWN_MODULE, "msvcrt", "ntdll", "kernelbase", "kernel32"}
    return (
        bool(above)
        and above[-1][0] == TEARDOWN_MODULE
        and all(module in allowed for module, _ in above)
    )


def dump_stack(dump):
    if not os.path.exists(CDB):
        return ""
    cache = os.path.join(os.environ.get("RUNNER_TEMP") or tempfile.gettempdir(), "symbols")
    try:
        return subprocess.run(
            [CDB, "-z", dump, "-y", f"srv*{cache}*https://msdl.microsoft.com/download/symbols",
             "-c", ".ecxr; kn 40; q"],
            capture_output=True, text=True, errors="replace", timeout=300,
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return ""


def launches(report_dir):
    """(pid, executable stem, argv) of each test process that exited nonzero
    under scripts/verify/native-launch.ps1."""
    out = []
    for path in glob.glob(os.path.join(report_dir, "launch-*.json")):
        try:
            with open(path, encoding="utf-8-sig") as f:
                entry = json.load(f)
        except (OSError, json.JSONDecodeError):
            continue
        out.append((entry.get("pid"), entry.get("exe", ""), entry.get("args") or []))
    return out


def teardown_dump(report_dir, launched, target, name):
    """The crash dump of this test's process when it faulted in
    TEARDOWN_MODULE's teardown at exit."""
    for pid, exe, args in launched:
        if name not in args or not exe.replace("-", "_").startswith(target):
            continue
        dump = os.path.join(report_dir, "crash-dumps", f"{exe}.exe.{pid}.dmp")
        if os.path.exists(dump) and exit_teardown_crash(dump_stack(dump)):
            return dump
    return None


def records(report_dir):
    out = []
    for path in glob.glob(os.path.join(report_dir, "*.jsonl")):
        with open(path, encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                try:
                    out.append(json.loads(line))
                except json.JSONDecodeError:
                    pass
    return out


def sentinels(report_dir):
    """(executable stem, argv, gaps [(start s, ms)], end s) per test process.
    The end is the last heartbeat or gap: the sentinel writes one every 2 s,
    so it is within about 2 s of when the process stopped."""
    out = []
    for path in glob.glob(os.path.join(report_dir, "sentinel-*.log")):
        exe, args, gaps, end = "", [], [], 0.0
        with open(path, encoding="utf-8") as f:
            for line in f:
                try:
                    entry = json.loads(line)
                except json.JSONDecodeError:
                    continue
                if "args" in entry:
                    args = entry["args"]
                    exe = entry.get("exe", "")
                if "alive" in entry:
                    end = max(end, float(entry["alive"]))
                if "gap_ms" in entry:
                    at, gap = float(entry.get("at", 0.0)), float(entry["gap_ms"])
                    gaps.append((at, gap))
                    end = max(end, at + gap / 1000.0)
        out.append((exe, args, gaps, end))
    return out


def stalled(gaps, end, window):
    """Total ms of starvation gaps overlapping (end - window, end]."""
    start = end - window
    total = 0.0
    for at, gap in gaps:
        if gap < STARVATION_GAP_MS:
            continue
        overlap = min(at + gap / 1000.0, end) - max(at, start)
        if overlap > 0:
            total += overlap * 1000.0
    return total


def self_test():
    """Synthetic junit and sentinel logs: only a stall inside the failure
    window is evidence, and the per-job cap holds."""
    import tempfile

    failed = 0
    with tempfile.TemporaryDirectory() as d:
        def write(path, text):
            with open(os.path.join(d, path), "w", encoding="utf-8") as f:
                f.write(text)

        tests = []
        for i, (kind, gaps) in enumerate([
            ("timeout", [(890.0, 3000.0)]),
            ("timeout", [(30.0, 5000.0)]),
            ("timeout", [(880.0, 150.0)]),
            ("lost", [(895.0, 2000.0)]),
            ("lost", [(100.0, 9000.0)]),
            ("timeout", [(890.0, 2000.0)]),
            ("timeout", [(890.0, 2000.0)]),
            ("timeout", [(890.0, 2000.0)]),
        ]):
            name = f"t{i}"
            lines = [json.dumps({"pid": i, "exe": "export-abc", "args": [name, "--exact"]})]
            lines += [json.dumps({"at": at, "gap_ms": gap}) for at, gap in gaps]
            lines.append(json.dumps({"alive": 900.0}))
            write(f"sentinel-{i}.log", "\n".join(lines) + "\n")
            if kind == "timeout":
                body = '<failure type="test timeout">killed</failure>'
            else:
                body = f"<failure>{DEVICE_LOST_PANIC}</failure>"
            tests.append(f'<testcase classname="cap-verify::export" name="{name}">{body}</testcase>')
        write("junit.xml", "<testsuites><testsuite>" + "".join(tests) + "</testsuite></testsuites>")
        import contextlib
        import io

        out = io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
            sys.argv = ["retry.py", os.path.join(d, "junit.xml"), d]
            main()
        lines = out.getvalue().splitlines()
        retried = {line.split("\t")[1] for line in lines if not line.startswith("blocking")}
        blocking = next(int(line.split("\t")[1]) for line in lines if line.startswith("blocking"))
        expected_retried = {"t0", "t3", "t5"}
        if retried != expected_retried or blocking != 5:
            failed += 1
        print(f"{'ok ' if not failed else 'BAD'} retried {sorted(retried)} (expected {sorted(expected_retried)}), blocking {blocking} (expected 5)")

    teardown_failed = teardown_self_test()
    sys.exit(1 if failed or teardown_failed else 0)


def teardown_self_test():
    """Stacks from real Windows dumps: only a fault in avfilter_10's own code
    under the loader's shutdown, after libtest reported a pass, is retried."""
    import contextlib
    import io

    exit_path = """
 08 00000033`a68ff7b0 00007ffe`c62204fe     avfilter_10+0x1229
 09 00000033`a68ff800 00007ffe`c60cbcae     ntdll!LdrpCallInitRoutineInternal+0x22
 0a 00000033`a68ff830 00007ffe`c614d4af     ntdll!LdrpCallInitRoutine+0x10e
 0b 00000033`a68ff8a0 00007ffe`c614c67e     ntdll!LdrShutdownProcess+0x17f
 0c 00000033`a68ff9b0 00007ffe`c54d18ab     ntdll!RtlExitUserProcess+0x9e
 0d 00000033`a68ff9e0 00007ffe`c3a200b3     kernel32!ExitProcessImplementation+0xb
 0e 00000033`a68ffa10 00007ff7`7c14d693     ucrtbase!common_exit+0xc7
 0f 00000033`a68ffa70 00007ffe`c54be8d7     audio_4af27e610272e720!__scrt_common_main_seh+0x173
"""
    stacks = {
        "access-violation": """
 # Child-SP          RetAddr               Call Site
 00 00000033`a68ff540 00007ffe`79ceaee7     avfilter_10!FT_Get_PS_Font_Value+0x8552c
 01 00000033`a68ff580 00007ffe`79e336ab     avfilter_10!FT_Get_PS_Font_Value+0x864e7
 07 00000033`a68ff750 00007ffe`78f81229     avfilter_10+0x114c
""" + exit_path,
        "abort": """
 00 00000024`ae6ff400 00007ffe`79e3383c     msvcrt!abort+0x32
 01 00000024`ae6ff9b0 00007ffe`7a043eb9     avfilter_10!FT_Get_PS_Font_Value+0x1cee3c
""" + exit_path,
        "own-code-at-exit": """
 00 00000033`a68ff540 00007ffe`79ceaee7     audio_4af27e610272e720!cap_audio::drop+0x12
 01 00000033`a68ff580 00007ffe`79e336ab     avfilter_10!FT_Get_PS_Font_Value+0x864e7
""" + exit_path,
        "not-at-exit": """
 00 00000033`a68ff540 00007ffe`79ceaee7     avfilter_10!avfilter_graph_free+0x2c
 01 00000033`a68ff580 00007ffe`79e336ab     audio_4af27e610272e720!cap_editor::audio::render+0x40
 02 00000033`a68ff600 00007ffe`7a043eb9     kernel32!BaseThreadInitThunk+0x17
""",
    }
    passed = "running 1 test\ntest t ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 14 filtered out; finished in 0.79s\n"
    failed_out = "running 1 test\ntest t ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored\n"
    cases = [
        ("p1", "access-violation", passed, True, True),
        ("p2", "abort", passed, True, True),
        ("n1", "own-code-at-exit", passed, True, False),
        ("n2", "not-at-exit", passed, True, False),
        ("n3", "access-violation", failed_out, True, False),
        ("n4", "access-violation", passed, False, False),
    ]
    failed = 0
    original = globals()["dump_stack"]
    with tempfile.TemporaryDirectory() as d:
        os.makedirs(os.path.join(d, "crash-dumps"))
        tests = []
        by_dump = {}
        for pid, (name, stack, out, launched, _) in enumerate(cases, start=100):
            dump = os.path.join(d, "crash-dumps", f"audio-abc.exe.{pid}.dmp")
            open(dump, "w").close()
            by_dump[dump] = stacks[stack]
            if launched:
                with open(os.path.join(d, f"launch-{pid}.json"), "w", encoding="utf-8") as f:
                    json.dump({"pid": pid, "exe": "audio-abc", "args": ["--exact", name], "exit": -1073741819}, f)
            tests.append(
                f'<testcase classname="cap-verify::audio" name="{name}">'
                '<failure type="test abort">process aborted with code 0xc0000005</failure>'
                f"<system-out>{out}</system-out></testcase>"
            )
        with open(os.path.join(d, "junit.xml"), "w", encoding="utf-8") as f:
            f.write("<testsuites><testsuite>" + "".join(tests) + "</testsuite></testsuites>")
        globals()["dump_stack"] = by_dump.get
        out = io.StringIO()
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(io.StringIO()):
                sys.argv = ["retry.py", os.path.join(d, "junit.xml"), d]
                main()
        finally:
            globals()["dump_stack"] = original
    lines = out.getvalue().splitlines()
    retried = {line.split("\t")[1] for line in lines if not line.startswith("blocking")}
    blocking = next(int(line.split("\t")[1]) for line in lines if line.startswith("blocking"))
    expected = {name for name, *_, retry in cases if retry}
    if retried != expected or blocking != len(cases) - len(expected):
        failed += 1
    for name, stack, *_ in cases[:4]:
        if exit_teardown_crash(stacks[stack]) != name.startswith("p"):
            failed += 1
    print(f"{'ok ' if not failed else 'BAD'} exit teardown: retried {sorted(retried)} (expected {sorted(expected)}), blocking {blocking} (expected {len(cases) - len(expected)})")
    return failed


def main():
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(newline="\n")
    if sys.argv[1:] == ["test"]:
        self_test()
        return
    junit, report_dir = sys.argv[1], sys.argv[2]
    recs = records(report_dir)
    logs = sentinels(report_dir)
    launched = launches(report_dir)
    blocking = 0
    retried = 0
    for case in ET.parse(junit).getroot().iter("testcase"):
        node = case.find("failure")
        if node is None:
            node = case.find("error")
        if node is None:
            continue
        binary, name = case.get("classname", ""), case.get("name", "")
        text = node.text or node.get("message") or ""
        mine = [r for r in recs if r.get("case") and r["case"] in text]
        bad = [r for r in mine if str(r.get("outcome", "")).lower() in ("fail", "xpass")]
        inconclusive = [r for r in mine if str(r.get("outcome", "")).lower() == "inconclusive"]
        timed_out = "timeout" in (node.get("type") or "").lower()
        # Test binaries are named after their target (export-<hash>): match
        # the target as well as the test name, which can repeat across them.
        target = binary.split("::")[-1].replace("-", "_")
        mine_logs = [
            (gaps, end)
            for exe, args, gaps, end in logs
            if name in args and exe.replace("-", "_").startswith(target)
        ]

        def evidence(window):
            return max((stalled(gaps, end, window) for gaps, end in mine_logs), default=0.0)

        passed_then_crashed = LIBTEST_PASSED in (case.findtext("system-out") or "")
        reason = None
        if bad:
            pass
        elif passed_then_crashed and (dump := teardown_dump(report_dir, launched, target, name)):
            reason = f"passed, then crashed in {TEARDOWN_MODULE}.dll's teardown at process exit ({os.path.basename(dump)})"
        elif timed_out:
            ms = evidence(TIMEOUT_WINDOW_SECS)
            if ms >= STALLED_MS:
                reason = f"timed out; the machine stalled the process {ms:.0f} ms in the {TIMEOUT_WINDOW_SECS:.0f} s before the kill"
        elif DEVICE_LOST_PANIC in text or QUEUE_DRAIN_PANIC in text:
            # Product hazards too (a lost device should be an error, not a
            # panic; the renderer should drain before release), excused only
            # when the sentinel proves the machine stalled right before.
            ms = evidence(PANIC_WINDOW_SECS)
            what = "wgpu device lost" if DEVICE_LOST_PANIC in text else "wgpu queue drain timed out"
            if ms >= STALLED_MS:
                reason = f"{what}; the machine stalled the process {ms:.0f} ms in the {PANIC_WINDOW_SECS:.0f} s before the panic"
        elif inconclusive:
            cases = ", ".join(r["case"] for r in inconclusive)
            reason = f"inconclusive under starvation: {cases}"
        if reason is None:
            blocking += 1
        elif retried >= MAX_RETRIES:
            blocking += 1
            print(f"::error title=Too many machine stalls::{binary} {name}: {reason} (more than {MAX_RETRIES} stalled tests in one job: the runner is unusable)", file=sys.stderr)
        else:
            retried += 1
            print(f"{binary}\t{name}\t{reason}")
    print(f"blocking\t{blocking}")


if __name__ == "__main__":
    main()
