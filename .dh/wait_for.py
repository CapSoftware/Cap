"""wait_for.py recording|exit <pid> <row dir> <timeout s>: waits for the app's recording log line, or for it to exit."""
import glob, os, sys, time

what, pid, row, limit = sys.argv[1], int(sys.argv[2]), sys.argv[3], float(sys.argv[4])


def alive():
    try:
        os.kill(pid, 0)
        return True
    except OSError:
        return False


def recording():
    for f in glob.glob(os.path.join(row, "logs", "*")) + [os.path.join(row, "app.err")]:
        try:
            if "CAP_GPUI_AUTO_MEETING: recording" in open(f, errors="replace").read():
                return True
        except OSError:
            pass
    return False


end = time.time() + limit
while time.time() < end:
    if what == "recording" and (recording() or not alive()):
        sys.exit(0)
    if what == "exit" and not alive():
        sys.exit(0)
    time.sleep(0.1)
sys.exit(1)
