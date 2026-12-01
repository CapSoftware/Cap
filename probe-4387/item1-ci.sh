#!/bin/bash
# item1.sh <base_sha> <head_sha>: decoder checks CI never runs, on one worker
# mini, merged tree (head) against main (base):
#  - every cap-rendering lib test under decoder:: (incl. decoder::model::)
#  - #4711's named rows (undecodable frame stops the export; software redecode;
#    playback holds the last good frame / falls back to software)
#  - cap-video-decode tests
#  - a real damaged recording exported with `cap export`, default decoder and
#    --force-ffmpeg-decoder: must stop and name the frame
#  - an undamaged control export: framemd5 head vs base
set -u
BASE=${1:?base}; HEAD=${2:?head}
OUT=$RUNNER_TEMP/item1-out; mkdir -p "$OUT"; rm -f "$OUT"/DONE "$OUT"/FAILED
fail() { echo "FAILED: $*"; echo "$*" > "$OUT/FAILED"; exit 1; }
ts() { date -u +%H:%M:%S; }
R=$GITHUB_WORKSPACE
cd "$R" || fail "no checkout"
git fetch -q origin "$BASE" || fail fetch
# Every test, example and integration test in the workspace must compile on
# macOS: CI does not build cap-rendering's macOS-only tests.
CARGO_INCREMENTAL=0 cargo test --workspace --all-targets --no-run > "$OUT/compileall.log" 2>&1; rc=$?
echo "[$(ts)] head workspace --all-targets compile exit $rc"
[ $rc = 0 ] || { grep -E 'error(\[E[0-9]+\])?:' -A4 "$OUT/compileall.log" | head -30; echo "BAD: compileall exit $rc" >> "$OUT/BAD"; }
ROWS="an_undecodable_frame_fails_the_export ffmpeg_export_never_passes_off_an_older_frame_after_a_decode_error ffmpeg_export_decodes_in_software_after_a_hardware_decode_error ffmpeg_playback_holds_the_last_good_frame_after_a_hardware_decode_error ffmpeg_export_decodes_in_software_after_a_hardware_error_at_open"
for side in base head; do
  sha=$BASE; [ $side = head ] && sha=$HEAD
  W=$RUNNER_TEMP/item1-$side
  [ $side = head ] && W=$R
  [ -d "$W" ] || git worktree add -q --detach "$W" "$sha" || fail "worktree $side"
  if [ $side = base ]; then mkdir -p "$W/target/debug" "$W/.cargo"; for d in native-deps Frameworks; do ln -sfn "$R/target/$d" "$W/target/$d"; done; cp "$R/.cargo/config.toml" "$W/.cargo/config.toml"; fi
  mkdir -p "$W/target/debug"; ln -sfn "$R/target/Frameworks" "$W/target/debug/Frameworks"
  cd "$W" || fail "cd $side"
  CARGO_INCREMENTAL=0 cargo test -p cap-rendering --lib decoder:: > "$OUT/$side-decoder.log" 2>&1; rc=$?
  echo "[$(ts)] $side decoder:: exit $rc $(grep -E '^test result' "$OUT/$side-decoder.log" | tail -1)"
  [ $rc = 0 ] || { grep -E 'error(\[E[0-9]+\])?:' -A4 "$OUT/$side-decoder.log" | head -20; echo "BAD: $side decoder tests exit $rc" >> "$OUT/BAD"; }
  CARGO_INCREMENTAL=0 cargo test -p cap-rendering --lib an_undecodable_frame_fails_the_export > "$OUT/$side-row-lib.log" 2>&1
  echo "[$(ts)] $side lib row an_undecodable_frame_fails_the_export: $(grep -E 'test .*an_undecodable_frame_fails_the_export' "$OUT/$side-row-lib.log" | awk '{print $NF}')"
  echo "[$(ts)] $side decoder::model tests run: $(grep -c -E '^test decoder::model::' "$OUT/$side-decoder.log") (failed $(grep -c -E '^test decoder::.*FAILED' "$OUT/$side-decoder.log"))"
  for row in $ROWS; do
    printf "[%s] %s row %s: %s\n" "$(ts)" "$side" "$row" "$(grep -E "^test .*::$row \.\.\." "$OUT/$side-decoder.log" | awk '{print $NF}' | head -1)"
  done
  CARGO_INCREMENTAL=0 cargo test -p cap-video-decode > "$OUT/$side-videodecode.log" 2>&1; rc=$?
  echo "[$(ts)] $side cap-video-decode exit $rc $(grep -E '^test result' "$OUT/$side-videodecode.log" | awk '{p+=$4; f+=$6} END {print "passed "p" failed "f}')"
  CARGO_INCREMENTAL=0 cargo build -p cap --bin cap > "$OUT/$side-cli-build.log" 2>&1 || { tail -15 "$OUT/$side-cli-build.log"; fail "cli build $side"; }
  [ $side = head ] && { mkdir -p crates/verify/examples && cp "$R/probe-4387/fuzz_fixtures.rs" crates/verify/examples/fuzz_fixtures.rs && CARGO_INCREMENTAL=0 cargo build --release -p cap-verify --example fuzz_fixtures > "$OUT/$side-fix-build.log" 2>&1 || fail "fixture build"; }
  cd "$R"
done
# Fixtures, from the head tree's generator (same generator both sides).
F=$RUNNER_TEMP/item1-fix; mkdir -p "$F"
if [ ! -d "$F/short.cap" ]; then
  ln -sfn "$R/target/Frameworks" "$R/target/release/Frameworks"
  "$R/target/release/examples/fuzz_fixtures" "$F" > "$OUT/fixtures.log" 2>&1 || fail "fixtures"
fi
cp -R "$F/short.cap" "$F/damaged.cap" 2>/dev/null
DISP=$(find "$F/damaged.cap" -name display.mp4 | head -1)
SIZE=$(stat -f %z "$DISP" 2>/dev/null || stat -c %s "$DISP")
dd if=/dev/urandom of="$DISP" bs=1 seek=$((SIZE / 2)) count=65536 conv=notrunc 2>/dev/null
echo "[$(ts)] damaged $DISP: 64 KiB of noise at byte $((SIZE / 2)) of $SIZE"
for side in base head; do
  CAP=$RUNNER_TEMP/item1-$side/target/debug/cap; [ $side = head ] && CAP=$R/target/debug/cap
  for mode in default ffmpeg; do
    flag=""; [ $mode = ffmpeg ] && flag="--force-ffmpeg-decoder"
    o=$OUT/$side-damaged-$mode.mp4; rm -f "$o"
    "$CAP" export "$F/damaged.cap" --output "$o" $flag > "$OUT/$side-damaged-$mode.log" 2>&1
    rc=$?
    msg=$(grep -o -E 'Export stopped because frame [0-9]+ of the recording could not be decoded[^"]*' "$OUT/$side-damaged-$mode.log" | head -1)
    echo "[$(ts)] $side damaged $mode: exit $rc, output $( [ -s "$o" ] && echo present || echo none ), message: ${msg:-<none>}"
  done
  o=$OUT/$side-control.mp4; rm -f "$o"
  "$CAP" export "$F/short.cap" --output "$o" > "$OUT/$side-control.log" 2>&1
  echo "[$(ts)] $side control export exit $?"
  ffmpeg -v error -i "$o" -map 0:v -f framemd5 - 2>/dev/null | grep -v '^#' | awk -F, '{print $NF}' > "$OUT/$side-control.md5"
done
echo "[$(ts)] control framemd5: base $(wc -l < "$OUT/base-control.md5") frames, head $(wc -l < "$OUT/head-control.md5") frames, $(cmp -s "$OUT/base-control.md5" "$OUT/head-control.md5" && echo IDENTICAL || echo "DIFFER ($(diff "$OUT/base-control.md5" "$OUT/head-control.md5" | grep -c '^<') lines)")"
[ -f "$OUT/BAD" ] && cat "$OUT/BAD"
echo ok > "$OUT/DONE"
echo "[$(ts)] finished"
