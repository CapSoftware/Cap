#!/bin/zsh
# s2common.sh: shared helpers for session 2 batches (source after edrig.sh).
open1() { fresh0 >/dev/null; [ -n "${EXTRA:-}" ] && $PY - $DATA/store.json "$EXTRA" <<'PY'
import json,sys; s=json.load(open(sys.argv[1])); e=json.loads(sys.argv[2])
for k,v in e.items():
    if isinstance(v,dict) and isinstance(s.get(k),dict): s[k].update(v)
    else: s[k]=v
json.dump(s,open(sys.argv[1],"w"))
PY
  B=$(bundle ${1:-clean.cap}); WAIT=8 start CAP_GPUI_AUTO_SCREENSHOT_EDITOR=$B >/dev/null
  read WX WY WW WH <<< $(E bounds | head -1 | awk '{print $3, $4, $5, $6}'); E click $((WX+WW-220)) $((WY+12)); sleep 0.4; }
IX() { echo $((WX+50+$1)); }; IY() { echo $((WY+102+$1)); }
dr() { E drag $(IX $1) $(IY $2) $(IX $3) $(IY $4) "${5:-}" ${6:-24}; sleep 0.5; }
ann() { sleep 1.1; $PY - "$B/project-config.json" "$1" <<'PY'
import json, sys
a = json.load(open(sys.argv[1])).get("annotations", [])
print(sys.argv[2], "n=%d" % len(a))
for x in a:
    st = x.get("style") or {}
    pts = x.get("points") or []
    print("   %s/%s x%.1f y%.1f w%.1f h%.1f sw%s col=%s fill=%s op=%s text=%r ml=%s style=%s pts=%d last=%s" % (x["type"], st.get("kind"), x["x"], x["y"], x["width"], x["height"], x.get("strokeWidth"), x.get("strokeColor"), x.get("fillColor"), x.get("opacity"), x.get("text"), x.get("maskLevel"), {k: v for k, v in st.items() if k != "kind"}, len(pts), pts[-1] if pts else None))
PY
}
# control slot centre (index 0..3) in the header for the clean.cap window (controls after the tool group)
CTL() { echo $((WX+802+46*$1)); }
# open a tool popover/menu: ctl index
popen() { E click $(CTL $1) $((WY+25)); sleep 0.8; }
