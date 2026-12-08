"""panics.py <dir>...: fail when Cap panicked or crashed in any meeting run under these directories.
panics.py --self-test: check the counting against every form Cap writes a panic in.

Cap writes a panic to its crash record first (<log dir>/cap-gpui.log.crashes, "panic thread="),
logs it (coloured in some logs), and prints Rust's "panicked at" to stderr, which it moves into its
log directory when no terminal is attached. A fatal signal or an unhandled Windows exception adds
"native crash:" to the crash record; an abort no handler sees (a failed allocation, a fatal runtime
error) reaches only stderr. A console log alone can miss all of them."""
import os, re, sys

ANSI = re.compile(r"\x1b\[[0-9;]*m")
PANIC = re.compile(r"panicked at|panic thread=|native crash:|memory allocation of|fatal runtime error")


def panic_lines(text):
    return [line for line in ANSI.sub("", text).splitlines() if PANIC.search(line)]


def is_cap_log(name):
    return name.startswith("cap-gpui.log") or name in ("app.log", "app.out", "app.err")


def scan(*dirs):
    found = []
    for top in dirs:
        for root, _, files in os.walk(top):
            for name in sorted(files):
                if is_cap_log(name):
                    path = os.path.join(root, name)
                    found += [f"{path}: {line}" for line in panic_lines(open(path, errors="replace").read())]
    return found


def self_test():
    import tempfile
    failures = []
    def expect(want, name, text):
        got = len(panic_lines(text))
        if got != want:
            failures.append(f"{name}: counted {got}, want {want}")
    unclean = "2026-12-08T17:18:51.000Z previous session ended without a clean quit: pid=7 version=0.7.0\n"
    expect(0, "a clean run", "INFO cap_gpui: main window opened\n" + unclean)
    expect(1, "a panic in the log", "ERROR cap_gpui::crash_capture: panic thread=main location=x.rs:1:1 message=boom\n")
    expect(1, "a panic in a coloured log",
           "\x1b[31mERROR\x1b[0m \x1b[2mcap_gpui::crash_capture\x1b[0m\x1b[2m:\x1b[0m panic \x1b[3mthread\x1b[0m\x1b[2m=\x1b[0mmain\n")
    expect(1, "a panic in the crash record", "2026-12-08T17:18:51.000Z panic thread=main at x.rs:1:1: boom\n   0: backtrace\n" + unclean)
    expect(1, "a native crash", "native crash: unhandled exception 0xc0000005 at 0x0000000000000010\r\n")
    expect(1, "Rust's own panic line", "thread 'main' panicked at x.rs:1:1:\nboom\n")
    expect(1, "a failed allocation", "memory allocation of 34359738368 bytes failed\r\n")
    expect(1, "a fatal runtime error", "fatal runtime error: Rust cannot catch foreign exceptions\n")
    expect(0, "a native library warning", "MESA: warning: Driver does not support the 0xa7a0 PCI ID.\n")
    with tempfile.TemporaryDirectory() as top:
        logs = os.path.join(top, "case", "logs")
        os.makedirs(logs)
        open(os.path.join(top, "case", "app.log"), "w").write("INFO cap_gpui: main window opened\n")
        open(os.path.join(logs, "cap-gpui.log.crashes"), "w").write(unclean)
        if scan(top):
            failures.append("a clean run directory was reported")
        open(os.path.join(logs, "cap-gpui.log.crashes"), "a").write("2026-12-08T17:18:52.000Z panic thread=main at x.rs:1:1: boom\n")
        if len(scan(top)) != 1:
            failures.append("a crash record panic in a run directory was missed")
    return failures


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        failures = self_test()
        for failure in failures:
            print(f"FAIL panic counter: {failure}")
        print("panic counter self-test " + ("FAILED" if failures else "ok"))
        sys.exit(1 if failures else 0)
    found = scan(*sys.argv[1:])
    for line in found[:20]:
        print(f"FAIL Cap panicked or crashed: {line[:300]}")
    print(f"{len(found)} panic lines" if found else "no panics")
    sys.exit(1 if found else 0)
