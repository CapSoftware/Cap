"""Summarise each .cap in a recordings folder: kind and the meta keys that say so."""

import glob
import json
import os
import sys


def kind_of(cap):
    files = os.listdir(cap)
    meta_path = os.path.join(cap, "recording-meta.json")
    try:
        meta = json.load(open(meta_path, encoding="utf-8"))
    except Exception:
        meta = None
    text = json.dumps(meta).lower() if meta is not None else ""
    if meta is None:
        return "nometa(png)" if any(f.endswith(".png") for f in files) else "nometa"
    if "segments" in text and "multiple" in text or '"segments"' in text:
        return "studio"
    if "instant" in text or "sharing" in text:
        return "instant"
    if any(f.endswith(".png") for f in files) or "screenshot" in text:
        return "screenshot"
    keys = ",".join(sorted(meta.keys())) if isinstance(meta, dict) else "?"
    return f"other({keys})"


def main():
    caps = sorted(c for d in sys.argv[1:] for c in glob.glob(os.path.join(d, "*.cap")))
    print(",".join(kind_of(c) for c in caps) if caps else "none")


if __name__ == "__main__":
    main()
