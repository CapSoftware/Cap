#!/usr/bin/env bash
# Temporary: where does #4387's extra export time go on a software adapter?
# base = main 217082d96b, head = 588aa0d15e, h_comp / h_cur / h_both = head
# with main's composite / cursor / both shaders. Interleaved, fixed 1080p30.
# Then one debug-log export per binary for the start-up (readiness) phases.
set -uo pipefail
OUT=$RUNNER_TEMP/cost; BINS=$RUNNER_TEMP/bins
FIX=$GITHUB_WORKSPACE/performance-fixtures/reference-recording.cap
REPS=${REPS:-4}
SIDES=(base head h_comp h_cur h_both)
mkdir -p "$OUT"
now() { python -c 'import time; print(f"{time.time():.3f}")'; }
frames_md5() { ffmpeg -v error -i "$1" -map 0:v -f framemd5 - | grep -v '^#' | md5sum | cut -c1-32; }
nframes() { ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$1" | tr -d '\r'; }
for s in "${SIDES[@]}"; do echo "$s $(tr -d '\r' < "$BINS/cap-$s/head.sha") $(ls "$BINS/cap-$s" | grep -c -i -E 'dxcompiler|dxil') dxc dlls" | tee -a "$OUT/bins.txt"; done
run() { # side tag loglevel
  local side=$1 tag=$2 level=$3
  local work=$OUT/work-$tag.cap out=$OUT/$tag.mp4
  rm -rf "$work"; cp -R "$FIX" "$work"
  local t0 t1 rc
  t0=$(now)
  "$BINS/cap-$side/cap.exe" --log-level "$level" export "$work" -o "$out" --fps 30 --resolution 1920x1080 > "$OUT/$tag.log" 2>&1
  rc=$?
  t1=$(now)
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$side" "$tag" "$(python -c "print(round($t1-$t0,3))")" "$rc" "$(frames_md5 "$out")" "$(nframes "$out")"
  rm -rf "$work" "$out"
}
: > "$OUT/cost.tsv"
for r in $(seq 1 "$REPS"); do
  n=${#SIDES[@]}
  for i in $(seq 0 $((n - 1))); do
    side=${SIDES[$(( (i + r) % n ))]}
    run "$side" "$side-$r" info | tee -a "$OUT/cost.tsv"
  done
done
for side in "${SIDES[@]}"; do
  run "$side" "$side-debug" debug | tee -a "$OUT/debug.tsv"
  grep -a -i "readiness" "$OUT/$side-debug.log" | sed 's/\x1b\[[0-9;]*m//g' > "$OUT/$side-readiness.txt"
  grep -a -i -m3 "adapter\|warp" "$OUT/$side-debug.log" | sed 's/\x1b\[[0-9;]*m//g' > "$OUT/$side-adapter.txt"
done
python - "$OUT/cost.tsv" <<'PY' | tee "$OUT/summary.txt"
import statistics, sys
rows = [l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if l.strip()]
base = statistics.median(float(r[2]) for r in rows if r[0] == "base")
for side in ("base", "head", "h_comp", "h_cur", "h_both"):
    r = [x for x in rows if x[0] == side]
    t = [float(x[2]) for x in r]
    m = statistics.median(t)
    print(f"SUMMARY {side}: n={len(r)} rc={sorted(set(x[3] for x in r))} secs={t} median={m:.3f} vs base {m - base:+.3f}s ({(m / base - 1) * 100:+.2f}%) frames={sorted(set(x[5] for x in r))} framemd5={sorted(set(x[4] for x in r))}")
PY
echo "readiness phases (first 60 lines per side):"
for side in "${SIDES[@]}"; do echo "== $side"; head -60 "$OUT/$side-readiness.txt" | cut -c1-240; done
