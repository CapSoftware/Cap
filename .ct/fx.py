"""fx.py <command> ...: builder CT's fixture and screenshot tool (scratch library copies only).

Library commands take the library root (<app data>/documents):
  pick <root> enhanced|plain        id of the first live meeting with a summary and an event
                                    (enhanced) or with words and no summary (plain)
  stale <root> <id>                 mark "Transcript updated" (the repair flag) on the meeting
  edit <root> <id>                  add a line the person typed to the summary (enhanced.json)
  damage <root> <id>                cut doc.json short so it can't be read
  info <root> <id>                  one line: doc.json readable?, hasEnhanced, notesStale, summary
                                    sha and whether the typed line / Cap's stub notes are in it
Image commands (window-only PNGs, scale = image px per window px):
  pill <noline.png> <line.png> <scale>   window point to click "Update notes": the dock line is the
                                         bottom-most ~30 px band that differs between the shots
  white <shot.png> <scale>               the fallback prompt's two buttons (Replace, Cancel) as
                                         "x y x y" window points, from its pure white box
  diff <a.png> <b.png>                   changed pixel count and bbox
  crop <in.png> <out.png> <x> <y> <w> <h> <scale>
"""
import hashlib
import json
import os
import sys

TYPED = "EDITED BY ME keep this line"
STUB_MARK = "The team walked through the scripted meeting."


def docs(root):
    for name in sorted(os.listdir(root)):
        path = os.path.join(root, name, "doc.json")
        if os.path.isfile(path):
            try:
                yield name, json.load(open(path, encoding="utf-8"))
            except ValueError:
                continue


def pick(root, want):
    for name, meta in docs(root):
        m = meta.get("meeting") or {}
        if meta.get("kind") != "meeting" or meta.get("trashedAt") or not meta.get("title"):
            continue
        has = os.path.exists(os.path.join(root, name, "enhanced.json"))
        if want == "enhanced" and m.get("hasEnhanced") and m.get("event") and has:
            return name
        if want == "plain" and not m.get("hasEnhanced") and not has and m.get("transcriptChars", 0) > 0:
            return name
    raise SystemExit("no " + want + " meeting")


def doc_path(root, id):
    return os.path.join(root, id, "doc.json")


def stale(root, id):
    meta = json.load(open(doc_path(root, id), encoding="utf-8"))
    meta["meeting"]["notesStale"] = True
    json.dump(meta, open(doc_path(root, id), "w", encoding="utf-8"), indent=2)


def edit(root, id):
    path = os.path.join(root, id, "enhanced.json")
    doc = json.load(open(path, encoding="utf-8"))
    blocks = doc["blocks"]
    base = next((b for b in reversed(blocks) if b.get("kind") == "paragraph"), blocks[-1])
    typed = {"id": max(b.get("id", 0) for b in blocks) + 1, "kind": base.get("kind", "paragraph"),
             "text": TYPED}
    blocks.append(typed)
    json.dump(doc, open(path, "w", encoding="utf-8"), separators=(",", ":"))


def damage(root, id):
    data = open(doc_path(root, id), "rb").read()
    open(doc_path(root, id), "wb").write(data[:20])


def info(root, id):
    out = {}
    try:
        meta = json.load(open(doc_path(root, id), encoding="utf-8"))
        m = meta.get("meeting") or {}
        out["doc_json"] = "ok"
        out["kind"] = meta.get("kind")
        out["hasEnhanced"] = m.get("hasEnhanced")
        out["notesStale"] = bool(m.get("notesStale"))
    except (OSError, ValueError):
        out["doc_json"] = "unreadable"
    out["damaged_copy"] = os.path.exists(os.path.join(root, id, "doc.json.damaged"))
    path = os.path.join(root, id, "enhanced.json")
    if os.path.exists(path):
        data = open(path, "rb").read()
        text = data.decode("utf-8", "replace")
        out["enhanced_sha"] = hashlib.sha256(data).hexdigest()[:16]
        out["typed_line"] = TYPED in text
        out["stub_notes"] = STUB_MARK in text
    else:
        out["enhanced_sha"] = None
    print(json.dumps(out, sort_keys=True))


def load(path):
    from PIL import Image
    return Image.open(path).convert("RGB")


def pill(noline, line, scale):
    a, b = load(noline), load(line)
    w, h = min(a.width, b.width), min(a.height, b.height)
    pa, pb = a.load(), b.load()
    rows = []
    for y in range(h):
        xs = [x for x in range(0, w) if sum(abs(p - q) for p, q in zip(pa[x, y], pb[x, y])) > 24]
        rows.append((min(xs), max(xs)) if xs else None)
    runs, start = [], None
    for y in range(h + 1):
        on = y < h and rows[y] is not None
        if on and start is None:
            start = y
        if not on and start is not None:
            runs.append((start, y - 1))
            start = None
    s = float(scale)
    for y0, y1 in reversed(runs):
        if 20 * s <= y1 - y0 + 1 <= 40 * s:
            right = max(rows[y][1] for y in range(y0, y1 + 1))
            left = min(rows[y][0] for y in range(y0, y1 + 1))
            x = right / s - 75
            y = (y0 + y1) / 2 / s
            print("%d %d pill=%d,%d,%d,%d" % (x, y, left, y0, right, y1))
            return
    raise SystemExit("no pill band: runs=%s" % runs[-6:])


def white(shot, scale):
    img = load(shot)
    p = img.load()
    xs, ys = [], []
    for y in range(0, img.height, 2):
        for x in range(0, img.width, 2):
            if p[x, y] == (255, 255, 255):
                xs.append(x)
                ys.append(y)
    if not xs:
        raise SystemExit("no white box")
    s = float(scale)
    left, right, bottom = min(xs) / s, max(xs) / s, max(ys) / s
    if not 270 <= right - left <= 310:
        raise SystemExit("white area is %d wide, not the prompt" % (right - left))
    cx = (left + right) / 2
    # p_3 box, buttons are full-width rows (text_sm, border 1, mt_1): Cancel last.
    print("%d %d %d %d box=%d,%d,%d,%d" % (cx, bottom - 49, cx, bottom - 23, left, min(ys) / s, right, bottom))


def diff(a, b):
    ia, ib = load(a), load(b)
    if ia.size != ib.size:
        print("size differs %s %s" % (ia.size, ib.size))
        return
    from PIL import ImageChops
    d = ImageChops.difference(ia, ib)
    box = d.getbbox()
    n = sum(1 for px in d.getdata() if px != (0, 0, 0))
    print("changed=%d bbox=%s" % (n, box))


def crop(src, out, x, y, w, h, scale):
    s = float(scale)
    img = load(src)
    img.crop((int(float(x) * s), int(float(y) * s), int((float(x) + float(w)) * s),
              int((float(y) + float(h)) * s))).save(out)


cmd, args = sys.argv[1], sys.argv[2:]
if cmd == "pick":
    print(pick(*args))
    sys.exit(0)
{"pick": pick, "stale": stale, "edit": edit, "damage": damage, "info": info, "pill": pill,
 "white": white, "diff": diff, "crop": crop}[cmd](*args)
