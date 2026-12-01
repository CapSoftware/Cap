#!/bin/bash
# item3-ci.sh <base_sha>: old projects on a hosted macOS runner, all CLI.
#  1. the 0.6.3 tag builds its CLI and fixture writer; 0.6.3 writes three
#     Studio projects (plain, zoom + cursor, captions): media + recording-meta
#     from its fixture writer, edits passed through its own `project config set`
#  2. 3a: each pristine 0.6.3 project exported by base and head `cap export`
#     (ProRes .mov = deterministic, and the default .mp4), A/A on head;
#     framemd5 + per-frame diff boxes
#  3. 3b: head loads each one (validate, inspect, config get, export above)
#  4. 3c: projects saved by head (head `config set` round trip of each 0.6.3
#     project, and a new head fixture) read and exported by 0.6.3
set -u
BASE=${1:?base}
R=$GITHUB_WORKSPACE
T=$RUNNER_TEMP/i3; OUT=$T/out; BIN=$T/app/bin
mkdir -p "$OUT" "$BIN" "$OUT/diff"
ts() { date -u +%H:%M:%S; }
fail() { echo "FAILED: $*"; echo "$*" > "$OUT/FAILED"; exit 1; }
export CARGO_TARGET_DIR=$R/target CARGO_INCREMENTAL=0
cd "$R" || fail "no checkout"
git fetch -q origin "$BASE" || fail "fetch base"
git rev-parse -q --verify "cap-v0.6.3^{commit}" > /dev/null || git fetch -q origin "refs/tags/cap-v0.6.3:refs/tags/cap-v0.6.3" || fail "fetch tag"
echo "0.6.3 tag at $(git rev-parse "cap-v0.6.3^{commit}")"
ln -sfn "$R/target/Frameworks" "$T/app/Frameworks"
mkdir -p "$R/target/debug"; ln -sfn "$R/target/Frameworks" "$R/target/debug/Frameworks"
echo "[$(ts)] head checkout $(git rev-parse HEAD) (probe files only on top of 82319bd58e)"
git diff --stat 82319bd58e2a7e9c0c5fff443d8519c0285d9371 HEAD | tail -1

build() { # side dir
  local side=$1 W=$2
  cd "$W" || fail "cd $side"
  mkdir -p crates/verify/examples && cp "$R/probe-4387/p64_fixtures.rs" crates/verify/examples/p64_fixtures.rs
  cargo build -p cap --bin cap > "$OUT/build-$side-cli.log" 2>&1 || { grep -E '^error' -A8 "$OUT/build-$side-cli.log" | head -30; fail "cli $side"; }
  cp "$CARGO_TARGET_DIR/debug/cap" "$BIN/cap-$side"
  if [ "$side" != base ]; then
    cargo build -p cap-verify --example p64_fixtures > "$OUT/build-$side-fix.log" 2>&1 || { grep -E '^error' -A8 "$OUT/build-$side-fix.log" | head -30; fail "fixture example $side"; }
    cp "$CARGO_TARGET_DIR/debug/examples/p64_fixtures" "$BIN/fix-$side"
  fi
  echo "[$(ts)] built $side $(git -C "$W" rev-parse --short HEAD)"
  cd "$R"
}
wt() { # dir ref
  [ -d "$1" ] || git worktree add -q --detach "$1" "$2" || fail "worktree $2"
  mkdir -p "$1/target" "$1/.cargo"
  ln -sfn "$R/target/native-deps" "$1/target/native-deps"
  cp "$R/.cargo/config.toml" "$1/.cargo/config.toml"
}
wt "$T/w-063" cap-v0.6.3
wt "$T/w-base" "$BASE"
build 063 "$T/w-063"
build head "$R"
build base "$T/w-base"
shasum -a 256 "$BIN"/* > "$OUT/binaries.sha256"

# Retry a command once when the runner's VideoToolbox trips; logs which.
run_vt() { # log cmd...
  local log=$1; shift
  "$@" > "$log" 2>&1; local rc=$?
  if [ $rc != 0 ] && grep -q -i -E 'videotoolbox|vt.*error|-12[0-9]{3}|kVT' "$log"; then
    echo "  RERUN (VideoToolbox): $(basename "$log")" | tee -a "$OUT/reruns.txt"
    cp "$log" "$log.first"
    "$@" > "$log" 2>&1; rc=$?
  fi
  return $rc
}

# 1. 0.6.3 writes the projects.
F=$T/fx063; rm -rf "$F"; mkdir -p "$F"
"$BIN/fix-063" "$F" old > "$OUT/fix-063.log" 2>&1 || { cat "$OUT/fix-063.log"; fail "0.6.3 fixtures"; }
mkdir -p "$F/zoom.cap/content/cursors"
ffmpeg -v error -f lavfi -i "color=c=white:s=32x32,drawbox=x=3:y=3:w=26:h=26:color=black:t=fill,format=rgba" -frames:v 1 "$F/zoom.cap/content/cursors/cursor_0.png" || fail "cursor png"
NAMES="plain zoom captions"
for n in $NAMES; do
  p=$F/$n.cap
  "$BIN/cap-063" project config get "$p" > "$OUT/063-$n-config-fixture.json" 2> "$OUT/063-$n-get.err" || fail "0.6.3 config get $n"
  python3 "$R/probe-4387/item3_edit.py" "$n" "$p" "$OUT/063-$n-config-fixture.json" "$OUT/063-$n-config-edit.json" || fail "edit $n"
  "$BIN/cap-063" project config set "$p" --settings-json "$(cat "$OUT/063-$n-config-edit.json")" > "$OUT/063-$n-set.log" 2>&1 || { cat "$OUT/063-$n-set.log"; fail "0.6.3 config set $n"; }
  cp "$p/project-config.json" "$OUT/063-$n-project-config.json"
  cp "$p/recording-meta.json" "$OUT/063-$n-recording-meta.json"
  "$BIN/cap-063" project validate "$p" > "$OUT/063-$n-validate.log" 2>&1; echo "[$(ts)] 0.6.3 wrote $n: validate exit $? ($(tail -1 "$OUT/063-$n-validate.log"))"
done
python3 - "$OUT" <<'EOF'
import json, sys
out = sys.argv[1]
for n in ("plain", "zoom", "captions"):
    c = json.load(open(f"{out}/063-{n}-project-config.json"))
    t = c.get("timeline") or {}
    cap = c.get("captions") or {}
    print(f"  {n}: bg={c['background']['source'].get('type')} zoomSegments={len(t.get('zoomSegments', []))} "
          f"captions.enabled={(cap.get('settings') or {}).get('enabled')} captionSegments={len(t.get('captionSegments', []))} "
          f"cursor.type={(c.get('cursor') or {}).get('type')} motionBlur={c.get('screenMotionBlur')}")
EOF
# Optional: a real 0.6.3 screen recording on the runner (may be refused).
perl -e 'alarm 120; exec @ARGV' "$BIN/cap-063" record start --duration 6 --path "$F/real.cap" > "$OUT/063-real-record.log" 2>&1
rc=$?
if [ $rc = 0 ] && [ -f "$F/real.cap/recording-meta.json" ]; then
  "$BIN/cap-063" project config get "$F/real.cap" > "$OUT/063-real-config-fixture.json" 2>/dev/null \
    && python3 "$R/probe-4387/item3_edit.py" plain "$F/real.cap" "$OUT/063-real-config-fixture.json" "$OUT/063-real-config-edit.json" \
    && "$BIN/cap-063" project config set "$F/real.cap" --settings-json "$(cat "$OUT/063-real-config-edit.json")" > /dev/null 2>&1 \
    && NAMES="$NAMES real"
  echo "[$(ts)] real 0.6.3 recording on the runner: OK"
else
  echo "[$(ts)] real 0.6.3 recording on the runner: not possible (exit $rc: $(tail -2 "$OUT/063-real-record.log" | tr '\n' ' '))"
fi
for n in $NAMES; do
  (cd "$F/$n.cap" && find . -type f -exec shasum -a 256 {} + | sort -k2) > "$OUT/pristine-$n.sha"
done

if [ -n "${DECOMP:-}" ]; then
  # Diagnostic variants of the 0.6.3 zoom project (edited after 0.6.3 saved
  # it), to split the base/head difference by cause.
  D=$T/decomp; mkdir -p "$D"
  for v in noblur nocursor nocursor-noblur nozoom nozoom-noblur; do
    c=$D/$v.cap; rm -rf "$c"; cp -R "$F/zoom.cap" "$c"
    python3 - "$c/project-config.json" "$v" <<'PY'
import json, sys
path, v = sys.argv[1], sys.argv[2]
c = json.load(open(path))
if "noblur" in v:
    c["cursor"]["motionBlur"] = 0.0
    c["screenMotionBlur"] = 0.0
if "nocursor" in v:
    c["cursor"]["hide"] = True
if "nozoom" in v:
    c["timeline"]["zoomSegments"] = []
json.dump(c, open(path, "w"))
PY
    for side in base head; do
      cli=$BIN/cap-head; [ $side = base ] && cli=$BIN/cap-base
      cc=$D/$v-$side.cap; rm -rf "$cc"; cp -R "$c" "$cc"
      run_vt "$OUT/decomp-$v-$side.log" "$cli" export "$cc" -o "$D/$v-$side.mov" --format mov --fps 30 --resolution 1920x1080
      echo "[$(ts)] decomp $v $side exit $?"
    done
    python3 "$R/probe-4387/item3_diff.py" "$D/$v-base.mov" "$D/$v-head.mov" "$OUT/diff" "decomp-$v" | sed "s/^/  DECOMP $v: /"
  done
  echo ok > "$OUT/DONE"; echo "[$(ts)] finished (decomp)"; exit 0
fi

# 2 + 3. exports of the pristine 0.6.3 projects, base / head / head again.
E=$T/exp; mkdir -p "$E"
for n in $NAMES; do
  for side in base head head2; do
    cli=$BIN/cap-head; [ $side = base ] && cli=$BIN/cap-base
    for fmt in mov mp4; do
      c=$E/$n-$side-$fmt.cap; rm -rf "$c"; cp -R "$F/$n.cap" "$c"
      t0=$(date +%s)
      run_vt "$OUT/exp-$n-$side-$fmt.log" "$cli" export "$c" -o "$E/$n-$side.$fmt" --format $fmt --fps 30 --resolution 1920x1080
      rc=$?
      ffmpeg -v error -i "$E/$n-$side.$fmt" -map 0:v -f framemd5 - 2>/dev/null | grep -v '^#' | awk -F, '{print $NF}' > "$OUT/$n-$side-$fmt.md5"
      (cd "$c" && find . -type f -not -path './output/*' -exec shasum -a 256 {} + | sort -k2) > "$OUT/$n-$side-$fmt.after.sha"
      changed=$(diff "$OUT/pristine-$n.sha" "$OUT/$n-$side-$fmt.after.sha" | grep -c '^>')
      echo "[$(ts)] export $n $side $fmt: exit $rc, $(( $(date +%s) - t0 ))s, frames $(wc -l < "$OUT/$n-$side-$fmt.md5"), project files changed by export: $changed"
    done
  done
  for fmt in mov mp4; do
    cmpres() { cmp -s "$OUT/$n-$1-$fmt.md5" "$OUT/$n-$2-$fmt.md5" && echo EQUAL || echo "DIFFER ($(diff "$OUT/$n-$1-$fmt.md5" "$OUT/$n-$2-$fmt.md5" | grep -c '^<') frames)"; }
    echo "[$(ts)] FRAMEMD5 $n $fmt: base vs head $(cmpres base head); head vs head A/A $(cmpres head head2)"
  done
  python3 "$R/probe-4387/item3_diff.py" "$E/$n-base.mov" "$E/$n-head.mov" "$OUT/diff" "$n-mov-base-vs-head" | sed 's/^/  diff mov: /'
  python3 "$R/probe-4387/item3_diff.py" "$E/$n-head.mov" "$E/$n-head2.mov" "$OUT/diff" "$n-mov-head-vs-head2" | sed 's/^/  diff mov A\/A: /'
  python3 "$R/probe-4387/item3_diff.py" "$E/$n-base.mp4" "$E/$n-head.mp4" "$OUT/diff" "$n-mp4-base-vs-head" | sed 's/^/  diff mp4: /'
  for side in base head head2; do
    psnr=$(ffmpeg -v info -i "$E/$n-$side.mp4" -i "$E/$n-$side.mov" -lavfi "[0:v][1:v]psnr" -f null - 2>&1 | grep -o 'average:[0-9.inf]*' | tail -1)
    ssim=$(ffmpeg -v info -i "$E/$n-$side.mp4" -i "$E/$n-$side.mov" -lavfi "[0:v][1:v]ssim" -f null - 2>&1 | grep -o 'All:[0-9.]*' | tail -1)
    echo "[$(ts)] converter $n $side: mp4 vs own ProRes $psnr $ssim"
  done
done

# 3b. head loads each pristine project.
for n in $NAMES; do
  c=$T/load-$n.cap; rm -rf "$c"; cp -R "$F/$n.cap" "$c"
  "$BIN/cap-head" project validate "$c" > "$OUT/head-load-$n-validate.log" 2>&1; v=$?
  "$BIN/cap-head" project inspect "$c" --format json > "$OUT/head-load-$n-inspect.json" 2>&1; i=$?
  "$BIN/cap-head" project config get "$c" > "$OUT/head-load-$n-config.json" 2> "$OUT/head-load-$n-config.err"; g=$?
  echo "[$(ts)] head loads 0.6.3 $n: validate $v inspect $i config-get $g"
done

# 3c. head saves, 0.6.3 reads and exports.
H=$T/fxhead; rm -rf "$H"; mkdir -p "$H"
"$BIN/fix-head" "$H" new > "$OUT/fix-head.log" 2>&1 || echo "head fixture failed"
for n in $NAMES; do
  c=$H/rt-$n.cap; rm -rf "$c"; cp -R "$F/$n.cap" "$c"
  "$BIN/cap-head" project config get "$c" > "$OUT/head-rt-$n-get.json" 2>/dev/null
  "$BIN/cap-head" project config set "$c" --settings-json "$(cat "$OUT/head-rt-$n-get.json")" > "$OUT/head-rt-$n-set.log" 2>&1
  echo "[$(ts)] head saved rt-$n: set exit $?, config $(cmp -s "$c/project-config.json" "$F/$n.cap/project-config.json" && echo unchanged || echo rewritten)"
  cp "$c/project-config.json" "$OUT/head-saved-rt-$n.json"
done
NEWS=""
[ -d "$H/new.cap" ] && NEWS="new" && cp "$H/new.cap/project-config.json" "$OUT/head-saved-new.json"
for n in $NAMES $NEWS; do
  c=$H/rt-$n.cap; [ "$n" = new ] && c=$H/new.cap
  "$BIN/cap-063" project config get "$c" > "$OUT/063-reads-$n.json" 2> "$OUT/063-reads-$n.err"; g=$?
  "$BIN/cap-063" project validate "$c" > "$OUT/063-reads-$n-validate.log" 2>&1; v=$?
  cp -R "$c" "$c.063exp"
  run_vt "$OUT/063-exports-$n.log" "$BIN/cap-063" export "$c.063exp" -o "$E/063-$n.mov" --format mov --fps 30 --resolution 1920x1080; x=$?
  ffmpeg -v error -i "$E/063-$n.mov" -map 0:v -f framemd5 - 2>/dev/null | grep -v '^#' | awk -F, '{print $NF}' > "$OUT/063-$n-mov.md5"
  extra=""
  if [ "$n" != new ]; then
    c2=$F/$n.cap.063ref; rm -rf "$c2"; cp -R "$F/$n.cap" "$c2"
    run_vt "$OUT/063-exports-orig-$n.log" "$BIN/cap-063" export "$c2" -o "$E/063-orig-$n.mov" --format mov --fps 30 --resolution 1920x1080
    ffmpeg -v error -i "$E/063-orig-$n.mov" -map 0:v -f framemd5 - 2>/dev/null | grep -v '^#' | awk -F, '{print $NF}' > "$OUT/063-orig-$n-mov.md5"
    extra="; 0.6.3 export of head-saved vs of its own original: $(cmp -s "$OUT/063-$n-mov.md5" "$OUT/063-orig-$n-mov.md5" && echo EQUAL || echo DIFFER) ; 0.6.3 own vs base export: $(cmp -s "$OUT/063-orig-$n-mov.md5" "$OUT/$n-base-mov.md5" && echo EQUAL || echo DIFFER)"
  fi
  echo "[$(ts)] 0.6.3 opens head-saved $n: config-get $g validate $v export $x frames $(wc -l < "$OUT/063-$n-mov.md5")$extra"
  [ $g = 0 ] || sed 's/^/    /' "$OUT/063-reads-$n.err" | head -5
done
python3 - "$OUT" $NAMES $NEWS <<'EOF'
import json, sys
out, names = sys.argv[1], sys.argv[2:]
def flat(d, p=""):
    r = {}
    if isinstance(d, dict):
        for k, v in d.items():
            r.update(flat(v, f"{p}.{k}" if p else k))
    elif isinstance(d, list):
        r[p] = json.dumps(d, sort_keys=True)
    else:
        r[p] = d
    return r
for n in names:
    try:
        saved = flat(json.load(open(f"{out}/head-saved-{'rt-' + n if n != 'new' else 'new'}.json")))
        read = flat(json.load(open(f"{out}/063-reads-{n}.json")))
    except Exception as e:
        print(f"  {n}: compare skipped ({e})"); continue
    dropped = sorted(k for k in saved if k not in read)
    changed = sorted(k for k in saved if k in read and saved[k] != read[k])
    print(f"  {n}: head-saved keys 0.6.3 ignores: {len(dropped)} {dropped[:40]}")
    print(f"  {n}: values 0.6.3 reads differently: {len(changed)} {[(k, saved[k], read[k]) for k in changed[:20]]}")
EOF
echo ok > "$OUT/DONE"
echo "[$(ts)] finished"
