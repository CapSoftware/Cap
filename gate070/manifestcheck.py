#!/usr/bin/env python3
"""manifestcheck.py MANIFEST ROOT: check the files of an unpacked CLI artifact against its hash list.

MANIFEST is either the fast-proof kit's manifest.json ({"files": {"bin/cap.exe": {"sha256", "size"}}, "sha", "key"})
or the gate's own SHA256SUMS ("<sha256>  bin/cap.exe" lines, as sha256sum writes them). ROOT is the folder the
archive was unpacked into. Prints one line per file and a last line "MANIFEST OK n files ..." or
"MANIFEST FAIL ...". Exit 1 on any mismatch or an empty list. Windows and Linux, stdlib only (run with -I)."""
import hashlib, json, os, sys

path, root = sys.argv[1], sys.argv[2]
info = {}
want = {}
if os.path.basename(path).lower().endswith(".json"):
    m = json.load(open(path, encoding="utf-8"))
    info = {k: m.get(k) for k in ("sha", "key", "target") if k in m}
    want = {rel: (v.get("sha256"), v.get("size")) for rel, v in (m.get("files") or {}).items()}
else:
    for l in open(path, encoding="utf-8", errors="replace"):
        parts = l.strip().split(None, 1)
        if len(parts) == 2:
            want[parts[1].lstrip("*").replace("\\", "/")] = (parts[0].lower(), None)
bad = 0
for rel, (digest, size) in sorted(want.items()):
    p = os.path.join(root, *rel.split("/"))
    if not os.path.isfile(p):
        print("MISSING", rel)
        bad += 1
        continue
    h = hashlib.sha256()
    with open(p, "rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    ok = h.hexdigest() == digest and (size is None or os.path.getsize(p) == size)
    bad += not ok
    print("ok  " if ok else "BAD ", h.hexdigest()[:16], os.path.getsize(p), rel)
if not want:
    print("MANIFEST FAIL no files listed", json.dumps(info))
    sys.exit(1)
print(("MANIFEST FAIL %d of %d files" % (bad, len(want))) if bad else ("MANIFEST OK %d files" % len(want)), json.dumps(info))
sys.exit(1 if bad else 0)
