#!/bin/bash
# item3d-ci.sh: (d) head vs main on version-0 projects written by 0.6.3, hosted
# macOS, all CLI. Shas come from probe-4387/d-shas.txt (HEAD=, BASE=, PREV=).
#  - projects: plain, zoom (+cursor, 2 zooms), captions, zoompan (long auto zoom
#    panning after a clicking cursor), default blurs, saved by 0.6.3
#  - exports: main, main again (A/A), head; ProRes mov and default mp4
#  - PASS = head framemd5-IDENTICAL to main for every project and format; where
#    main is not identical to itself, head may differ only in frames and places
#    where main differs from itself (both counts reported)
#  - plain: 0.6.3's own export vs main (PSNR, SSIM, diff boxes)
#  - PREV (the head before (d)): frames 60 and 190 of the cursor-hidden zoom
#    project, main beside PREV, PNG at 100 percent
#  - head loads the projects; head-saved projects open and export in 0.6.3
set -u
R=$GITHUB_WORKSPACE
source "$R/probe-4387/d-shas.txt"
: "${BASE:?BASE sha}"; [ -n "${PLAIN_ONLY:-}" ] || : "${HEAD:?HEAD sha}"
T=$RUNNER_TEMP/i3; OUT=$T/out; BIN=$T/app/bin
mkdir -p "$OUT" "$BIN" "$OUT/diff" "$OUT/pairs"
ts() { date -u +%H:%M:%S; }
fail() { echo "FAILED: $*"; echo "$*" > "$OUT/FAILED"; exit 1; }
export CARGO_TARGET_DIR=$R/target CARGO_INCREMENTAL=0
cd "$R" || fail "no checkout"
for s in ${HEAD:-} "$BASE" ${PREV:-}; do git fetch -q origin "$s" || git fetch -q origin "${HEAD_BRANCH:-x}" || fail "fetch $s"; done
git rev-parse -q --verify "cap-v0.6.3^{commit}" > /dev/null || git fetch -q origin "refs/tags/cap-v0.6.3:refs/tags/cap-v0.6.3" || fail "fetch tag"
echo "HEAD ${HEAD:-none} BASE(main) $(git rev-parse "$BASE") PREV ${PREV:-none} 0.6.3 $(git rev-parse "cap-v0.6.3^{commit}")"
ln -sfn "$R/target/Frameworks" "$T/app/Frameworks"
mkdir -p "$R/target/debug"; ln -sfn "$R/target/Frameworks" "$R/target/debug/Frameworks"

wt() { # dir ref
  [ -d "$1" ] || git worktree add -q --detach "$1" "$2" || fail "worktree $2"
  mkdir -p "$1/target" "$1/.cargo"
  ln -sfn "$R/target/native-deps" "$1/target/native-deps"
  cp "$R/.cargo/config.toml" "$1/.cargo/config.toml"
}
build() { # side ref [fixture]
  local side=$1 W=$T/w-$1
  wt "$W" "$2"
  cd "$W" || fail "cd $side"
  cargo build -p cap --bin cap > "$OUT/build-$side-cli.log" 2>&1 || { grep -E '^error' -A8 "$OUT/build-$side-cli.log" | head -30; fail "cli $side"; }
  cp "$CARGO_TARGET_DIR/debug/cap" "$BIN/cap-$side"
  if [ "${3:-}" = fixture ]; then
    mkdir -p crates/verify/examples && cp "$R/probe-4387/p64_fixtures.rs" crates/verify/examples/p64_fixtures.rs
    cargo build -p cap-verify --example p64_fixtures > "$OUT/build-$side-fix.log" 2>&1 || { grep -E '^error' -A8 "$OUT/build-$side-fix.log" | head -30; fail "fixture example $side"; }
    cp "$CARGO_TARGET_DIR/debug/examples/p64_fixtures" "$BIN/fix-$side"
  fi
  echo "[$(ts)] built $side $(git -C "$W" rev-parse --short HEAD)"
  cd "$R"
}
build 063 cap-v0.6.3 fixture
build main "$BASE"
if [ -z "${PLAIN_ONLY:-}" ]; then build head "$HEAD"; [ -n "${PREV:-}" ] && build prev "$PREV"; fi
shasum -a 256 "$BIN"/* > "$OUT/binaries.sha256"

run_vt() { # log cmd...  (one rerun when the runner's VideoToolbox trips)
  local log=$1; shift
  "$@" > "$log" 2>&1; local rc=$?
  if [ $rc != 0 ] && grep -q -i -E 'videotoolbox|vt.*error|-12[0-9]{3}|kVT' "$log"; then
    echo "  RERUN (VideoToolbox): $(basename "$log")" | tee -a "$OUT/reruns.txt"
    cp "$log" "$log.first"
    "$@" > "$log" 2>&1; rc=$?
  fi
  return $rc
}
md5() { ffmpeg -v error -i "$1" -map 0:v -f framemd5 - 2>/dev/null | grep -v '^#' | awk -F, '{print $NF}'; }

# Projects, written by 0.6.3.
F=$T/fx063; rm -rf "$F"; mkdir -p "$F"
"$BIN/fix-063" "$F" old > "$OUT/fix-063.log" 2>&1 || { cat "$OUT/fix-063.log"; fail "0.6.3 fixtures"; }
NAMES="plain zoom captions"; [ -n "${PLAIN_ONLY:-}" ] && NAMES=plain
for n in zoom; do
  mkdir -p "$F/$n.cap/content/cursors"
  ffmpeg -v error -f lavfi -i "color=c=white:s=32x32,drawbox=x=3:y=3:w=26:h=26:color=black:t=fill,format=rgba" -frames:v 1 "$F/$n.cap/content/cursors/cursor_0.png" || fail "cursor png"
done
for n in $NAMES; do
  p=$F/$n.cap
  "$BIN/cap-063" project config get "$p" > "$OUT/063-$n-config-fixture.json" 2> "$OUT/063-$n-get.err" || fail "0.6.3 config get $n"
  python3 "$R/probe-4387/item3_edit.py" "$n" "$p" "$OUT/063-$n-config-fixture.json" "$OUT/063-$n-config-edit.json" > /dev/null || fail "edit $n"
  "$BIN/cap-063" project config set "$p" --settings-json "$(cat "$OUT/063-$n-config-edit.json")" > "$OUT/063-$n-set.log" 2>&1 || { cat "$OUT/063-$n-set.log"; fail "0.6.3 config set $n"; }
  cp "$p/project-config.json" "$OUT/063-$n-project-config.json"
  "$BIN/cap-063" project validate "$p" > "$OUT/063-$n-validate.log" 2>&1 || fail "0.6.3 validate $n"
done
if [ -z "${PLAIN_ONLY:-}" ]; then
  cp -R "$F/zoom.cap" "$F/zoomnoblur.cap"
  python3 -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c['screenMotionBlur']=0.0;c['cursor']['motionBlur']=0.0;json.dump(c,open(p,'w'))" "$F/zoomnoblur.cap/project-config.json"
  cp "$F/zoomnoblur.cap/project-config.json" "$OUT/063-zoomnoblur-project-config.json"
  NAMES="$NAMES zoomnoblur"
fi
python3 - "$OUT" $NAMES <<'EOF'
import json, sys
out = sys.argv[1]
for n in sys.argv[2:]:
    c = json.load(open(f"{out}/063-{n}-project-config.json"))
    t = c.get("timeline") or {}
    print(f"  0.6.3 wrote {n}: zoomSegments={len(t.get('zoomSegments', []))} captionSegments={len(t.get('captionSegments', []))} "
          f"screenMotionBlur={c.get('screenMotionBlur')} cursor.motionBlur={(c.get('cursor') or {}).get('motionBlur')} "
          f"screenMotionVersion={c.get('screenMotionVersion', 'absent')}")
EOF

# Exports: main, main again, head.
E=$T/exp; mkdir -p "$E"
export_one() { # side project-name fmt [project dir] [tag]
  local side=$1 n=$2 fmt=$3 src=${4:-$F/$2.cap} tag=${5:-$2}
  local c=$E/$tag-$side-$fmt.cap; rm -rf "$c"; cp -R "$src" "$c"
  local cli=$BIN/cap-$side; [ $side = main2 ] && cli=$BIN/cap-main
  run_vt "$OUT/exp-$tag-$side-$fmt.log" "$cli" export "$c" -o "$E/$tag-$side.$fmt" --format "$fmt" --fps 30 --resolution 1920x1080
  local rc=$?
  md5 "$E/$tag-$side.$fmt" > "$OUT/$tag-$side-$fmt.md5"
  [ $rc = 0 ] || echo "  EXPORT FAILED $tag $side $fmt (exit $rc)"
}
ALLPASS=1
if [ -n "${PLAIN_ONLY:-}" ]; then for fmt in mov mp4; do export_one main plain $fmt; export_one main2 plain $fmt; echo "[$(ts)] main vs main plain $fmt: $(cmp -s "$OUT/plain-main-$fmt.md5" "$OUT/plain-main2-$fmt.md5" && echo EQUAL || echo DIFFER)"; done; fi
for n in $([ -z "${PLAIN_ONLY:-}" ] && echo $NAMES); do
  for fmt in mov mp4; do
    for side in main main2 head ${PREV:+prev}; do export_one $side "$n" $fmt; done
    py=$(python3 - "$OUT" "$n" "$fmt" <<'EOF'
import sys
out, n, fmt = sys.argv[1:4]
r = lambda s: open(f"{out}/{n}-{s}-{fmt}.md5").read().split()
m, m2, h = r("main"), r("main2"), r("head")
aa = {i for i in range(max(len(m), len(m2))) if i >= len(m) or i >= len(m2) or m[i] != m2[i]}
hm = {i for i in range(max(len(m), len(h))) if i >= len(m) or i >= len(h) or m[i] != h[i]}
extra = sorted(hm - aa)
if not hm:
    print(f"IDENTICAL frames={len(h)} (main A/A differs {len(aa)})")
elif not aa:
    print(f"DIFFER {len(hm)}/{len(h)} frames, main A/A identical -> FAIL (first {sorted(hm)[:8]})")
else:
    print(f"DIFFER {len(hm)}/{len(h)} frames; main vs main differs {len(aa)}; head-only frames {len(extra)} {extra[:8]} -> {'PASS (within main noise, check places)' if not extra else 'FAIL'}")
EOF
)
    echo "[$(ts)] VERDICT $n $fmt: head vs main $py"
    if [ -n "${PREV:-}" ]; then
      echo "[$(ts)] VS-PREV $n $fmt: head vs prev $(python3 -c "import sys;a=open(sys.argv[1]).read().split();b=open(sys.argv[2]).read().split();d=sum(1 for i in range(max(len(a),len(b))) if i>=len(a) or i>=len(b) or a[i]!=b[i]);print('IDENTICAL' if d==0 else f'DIFFER {d}/{len(a)}')" "$OUT/$n-head-$fmt.md5" "$OUT/$n-prev-$fmt.md5"); prev vs main $(python3 -c "import sys;a=open(sys.argv[1]).read().split();b=open(sys.argv[2]).read().split();d=sum(1 for i in range(max(len(a),len(b))) if i>=len(a) or i>=len(b) or a[i]!=b[i]);print('IDENTICAL' if d==0 else f'DIFFER {d}/{len(a)}')" "$OUT/$n-prev-$fmt.md5" "$OUT/$n-main-$fmt.md5")"
    fi
    case "$py" in IDENTICAL*|*"PASS (within"*) ;; *) ALLPASS=0 ;; esac
    if [ "${py%% *}" != IDENTICAL ]; then
      python3 "$R/probe-4387/item3_diff.py" "$E/$n-main.$fmt" "$E/$n-head.$fmt" "$OUT/diff" "$n-$fmt-main-vs-head" | sed 's/"per_frame.*//; s/^/    diff head vs main: /'
      python3 "$R/probe-4387/item3_diff.py" "$E/$n-main.$fmt" "$E/$n-main2.$fmt" "$OUT/diff" "$n-$fmt-main-vs-main2" | sed 's/"per_frame.*//; s/^/    diff main vs main: /'
    fi
  done
done
[ -z "${PLAIN_ONLY:-}" ] && echo "[$(ts)] OVERALL head vs main (strict, every project and format): $([ $ALLPASS = 1 ] && echo PASS || echo FAIL)"

# Plain: 0.6.3's own export vs main.
for fmt in mp4 mov; do
  c=$E/plain-063-$fmt.cap; rm -rf "$c"; cp -R "$F/plain.cap" "$c"
  run_vt "$OUT/exp-plain-063-$fmt.log" "$BIN/cap-063" export "$c" -o "$E/plain-063.$fmt" --format $fmt --fps 30 --resolution 1920x1080
  md5 "$E/plain-063.$fmt" > "$OUT/plain-063-$fmt.md5"
  nd=$(paste -d' ' "$OUT/plain-063-$fmt.md5" "$OUT/plain-main-$fmt.md5" | awk '$1!=$2' | wc -l | tr -d ' ')
  psnr=$(ffmpeg -v info -i "$E/plain-063.$fmt" -i "$E/plain-main.$fmt" -lavfi "[0:v][1:v]psnr" -f null - 2>&1 | grep -o 'PSNR y:.*' | tail -1)
  ssim=$(ffmpeg -v info -i "$E/plain-063.$fmt" -i "$E/plain-main.$fmt" -lavfi "[0:v][1:v]ssim" -f null - 2>&1 | grep -o 'SSIM Y:.*' | tail -1)
  echo "[$(ts)] PLAIN 0.6.3 vs main $fmt: frames differ $nd/$(wc -l < "$OUT/plain-main-$fmt.md5" | tr -d ' '); $psnr; $ssim"
  python3 "$R/probe-4387/item3_diff.py" "$E/plain-063.$fmt" "$E/plain-main.$fmt" "$OUT/diff" "plain-$fmt-063-vs-main" | sed 's/"per_frame.*//; s/^/    boxes: /'
done
python3 - "$OUT/diff/plain-mov-063-vs-main.json" <<'EOF'
import json, sys, collections
d = json.load(open(sys.argv[1]))
pf = d.get("per_frame", [])
if pf:
    hist = collections.Counter(r["max"] for r in pf)
    print("    plain mov 0.6.3 vs main: max-diff histogram", dict(sorted(hist.items())))
    print("    changed px per frame: min", min(r["changed"] for r in pf), "median", sorted(r["changed"] for r in pf)[len(pf)//2], "max", max(r["changed"] for r in pf),
          "| px off by >8: max", max(r["big"] for r in pf))
    boxes = collections.Counter(tuple(r["bbox"]) for r in pf)
    print("    most common boxes", boxes.most_common(4))
EOF

# PREV pair: cursor-hidden zoom project with blur on, frames 60 and 190.
if [ -n "${PREV:-}" ]; then
  V=$T/nocursor.cap; rm -rf "$V"; cp -R "$F/zoom.cap" "$V"
  python3 -c "import json,sys;p=sys.argv[1];c=json.load(open(p));c['cursor']['hide']=True;json.dump(c,open(p,'w'))" "$V/project-config.json"
  for side in main prev head; do export_one $side zoom mov "$V" nocursor; done
  echo "[$(ts)] nocursor: prev vs main $(cmp -s "$OUT/nocursor-prev-mov.md5" "$OUT/nocursor-main-mov.md5" && echo EQUAL || echo DIFFER), head vs main $(cmp -s "$OUT/nocursor-head-mov.md5" "$OUT/nocursor-main-mov.md5" && echo EQUAL || echo DIFFER)"
  for f in 60 190; do
    for side in main prev; do
      ffmpeg -v error -i "$E/nocursor-$side.mov" -vf "select=eq(n\,$f)" -vframes 1 -pix_fmt rgb24 "$T/f$f-$side.png"
    done
    python3 - "$T/f$f-main.png" "$T/f$f-prev.png" "$OUT/pairs/zoom-blur-frame$f-main-left-head-right.png" <<'EOF'
import sys
from PIL import Image
a, b = Image.open(sys.argv[1]).convert("RGB"), Image.open(sys.argv[2]).convert("RGB")
s = Image.new("RGB", (a.width + b.width + 16, max(a.height, b.height)), (128, 128, 128))
s.paste(a, (0, 0)); s.paste(b, (a.width + 16, 0))
s.save(sys.argv[3], optimize=True)
EOF
    echo "[$(ts)] pair frame $f: $(ls -la "$OUT/pairs/zoom-blur-frame$f-main-left-head-right.png" | awk '{print $5}') bytes"
  done
fi

# Head loads the 0.6.3 projects; head-saved projects open in 0.6.3.
[ -n "${PLAIN_ONLY:-}" ] && { echo ok > "$OUT/DONE"; echo "[$(ts)] finished (plain only)"; exit 0; }
for n in $NAMES; do
  c=$T/load-$n.cap; rm -rf "$c"; cp -R "$F/$n.cap" "$c"
  "$BIN/cap-head" project validate "$c" > /dev/null 2>&1; v=$?
  "$BIN/cap-head" project config get "$c" > "$OUT/head-rt-$n-get.json" 2>/dev/null; g=$?
  "$BIN/cap-head" project config set "$c" --settings-json "$(cat "$OUT/head-rt-$n-get.json")" > /dev/null 2>&1; s=$?
  "$BIN/cap-063" project config get "$c" > /dev/null 2> "$OUT/063-reads-$n.err"; r=$?
  cp -R "$c" "$c.063"
  run_vt "$OUT/063-exports-headsaved-$n.log" "$BIN/cap-063" export "$c.063" -o "$E/063-headsaved-$n.mov" --format mov --fps 30 --resolution 1920x1080; x=$?
  echo "[$(ts)] head loads $n: validate $v get $g set $s | 0.6.3 reads head-saved: get $r export $x"
done
echo ok > "$OUT/DONE"
echo "[$(ts)] finished"
