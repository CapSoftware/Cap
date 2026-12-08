"""Scratch workflow step: print the atlas probe lines and the frames around each skip to the job log."""
import datetime, glob, os, re, sys

out = sys.argv[1]
logs = sorted(glob.glob(os.path.join(out, "**", "*.log"), recursive=True))
kinds = ["drop_image", "freed texture", "present without draw", "draw after drop",
         "presented after drop", "skipped sprites"]
counts = {k: 0 for k in kinds}
panics = 0
for path in logs:
    for line in open(path, errors="replace"):
        for k in kinds:
            if f"cap-atlas-probe {k}" in line:
                counts[k] += 1
        if "panic thread=" in line or "panicked at" in line:
            panics += 1
print("PROBE COUNTS", " ".join(f"{k.replace(' ', '_')}={v}" for k, v in counts.items()), f"panics={panics}")

def unix(stamp):
    whole, _, frac = stamp.rstrip("Z").partition(".")
    t = datetime.datetime.fromisoformat(whole).replace(tzinfo=datetime.timezone.utc).timestamp()
    return t + float("0." + (frac or "0"))

shown = 0
for path in logs:
    lines = open(path, errors="replace").read().splitlines()
    for i, line in enumerate(lines):
        if "cap-atlas-probe skipped" not in line:
            continue
        shown += 1
        if shown > 12:
            continue
        print(f"== SKIP in {os.path.relpath(path, out)} line {i + 1}")
        context = [l for l in lines[max(0, i - 40):i + 4] if "cap-atlas-probe" in l or "panic" in l]
        for l in context[-14:]:
            print("   ", l[:420])
        m = re.match(r"(\d{4}-\d\d-\d\dT[\d:.]+Z)", line)
        round_dir = re.search(r"frames-(\d+)\.log$", path)
        if m and round_dir:
            t = unix(m.group(1))
            frames = os.path.join(os.path.dirname(path), f"frames-{round_dir.group(1)}", "frames.txt")
            if os.path.exists(frames):
                print(f"    frames within -0.3 s .. +0.6 s of the skip ({frames}):")
                for f in open(frames):
                    parts = f.split()
                    if parts and -0.3 <= float(parts[0]) - t <= 0.6:
                        print(f"      {float(parts[0]) - t:+.3f}s", " ".join(parts[1:])[:200])
print(f"SKIPS {shown}")
