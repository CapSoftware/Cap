#!/usr/bin/env bash
# Temporary export A/B for #4387: base vs head CLI on one hosted runner, interleaved.
# Usage: ab.sh record|ab   (BINS=<dir with cap-base/ and cap-head/>)
set -uo pipefail
OUT=${OUT:-$RUNNER_TEMP/ab}
BINS=${BINS:-$RUNNER_TEMP/bins}
FIX=${FIX:-$GITHUB_WORKSPACE/performance-fixtures/reference-recording.cap}
REPS=${REPS:-4}
WIN=0; [[ ${RUNNER_OS:-} == Windows ]] && WIN=1
EXE=""; (( WIN )) && EXE=.exe
mkdir -p "$OUT"
[[ ${RUNNER_OS:-} == Linux ]] && export LD_LIBRARY_PATH="$GITHUB_WORKSPACE/target/native-deps/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
py() { if (( WIN )); then python "$@"; else python3 "$@"; fi; }
now() { py -c 'import time; print(f"{time.time():.3f}")'; }
frames_md5() { ffmpeg -v error -i "$1" -map 0:v -f framemd5 - | grep -v '^#' | md5sum | cut -c1-32; }
audio_md5() { ffmpeg -v error -i "$1" -map 0:a -f md5 - 2>/dev/null | cut -d= -f2 | tr -d '\r'; }
nframes() { ffprobe -v error -count_packets -select_streams v:0 -show_entries stream=nb_read_packets -of csv=p=0 "$1" | tr -d '\r'; }
vinfo() { ffprobe -v error -select_streams v:0 -show_entries stream=width,height,avg_frame_rate:format=duration -of csv=p=0 "$1" | tr -d '\r' | tr '\n' ' '; }
fsize() { wc -c < "$1" 2>/dev/null | tr -d ' '; }
cap_bin() { echo "$BINS/cap-$1/cap$EXE"; }

record() {
  cd "$OUT"
  rec=""
  if (( WIN )); then
    if curl -fsSL -o cap063-setup.exe 'https://cdn.crabnebula.app/asset/01M76BCTEPV9EXZ6HTEV815B0P'; then
      powershell -NoProfile -Command "Start-Process -Wait -FilePath '$(cygpath -w "$OUT/cap063-setup.exe")' -ArgumentList '/S','/D=C:\\cap063'"
      find /c/cap063 -maxdepth 2 -iname '*.exe' | tee "$OUT/install063.txt"
      rec=$(grep -i -m1 'cap-cli.exe' "$OUT/install063.txt")
    fi
  else
    if curl -fsSL -o cap063.AppImage 'https://cdn.crabnebula.app/asset/01M768B4NZD7DHVSKG8TFY8QJB'; then
      chmod +x cap063.AppImage
      ./cap063.AppImage --appimage-extract >/dev/null 2>&1
      find squashfs-root -type f -perm -u+x -iname 'cap*' | tee "$OUT/install063.txt"
      libs="$OUT/squashfs-root/usr/lib:$OUT/squashfs-root/usr/lib/cap:$OUT/squashfs-root/usr/lib/x86_64-linux-gnu"
      for cand in $(grep -i -E 'cap-cli$|/cap$' "$OUT/install063.txt"); do
        if LD_LIBRARY_PATH="$libs:$LD_LIBRARY_PATH" timeout 20 "$cand" --version > "$OUT/v063.txt" 2>&1; then
          rec="$OUT/$cand"; export LD_LIBRARY_PATH="$libs:$LD_LIBRARY_PATH"; break
        fi
      done
    fi
  fi
  if [[ -z $rec ]] || ! timeout 20 "$rec" --version > "$OUT/v063.txt" 2>&1; then
    echo "RECORDER: shipped 0.6.3 CLI not usable here, recording with the base CLI" | tee "$OUT/recorder.txt"
    cat "$OUT/v063.txt" 2>/dev/null
    rec=$(cap_bin base)
  else
    echo "RECORDER: shipped 0.6.3 $rec $(tr -d '\r' < "$OUT/v063.txt")" | tee "$OUT/recorder.txt"
  fi
  timeout 30 "$rec" targets screens --format json > "$OUT/screens.json" 2>&1
  cat "$OUT/screens.json"
  screen=$(py -c 'import json,sys
try:
    d=json.load(open(sys.argv[1]))
except Exception:
    print(""); sys.exit()
d=d if isinstance(d,list) else d.get("screens") or d.get("displays") or []
print(d[0].get("id","") if d else "")' "$OUT/screens.json")
  echo "screen id: $screen" | tee -a "$OUT/recorder.txt"
  args=(record start --mode studio --path "$OUT/rec063.cap" --duration ${REC_DURATION:-60} --fps 30)
  [[ -n $screen ]] && args+=(--screen "$screen")
  TO=timeout; (( WIN )) && TO=""; $TO ${TO:+-k 10 150} "$rec" "${args[@]}" > "$OUT/record.log" 2>&1
  echo "record rc=$?" | tee -a "$OUT/recorder.txt"
  tail -20 "$OUT/record.log"
  find "$OUT/rec063.cap" -type f | sed "s|$OUT/||" | sort | tee -a "$OUT/recorder.txt"
  for f in "$OUT"/rec063.cap/content/segments/*/display.mp4 "$OUT"/rec063.cap/content/display.mp4; do
    [[ -f $f ]] && echo "$f $(vinfo "$f") frames=$(nframes "$f")" | tee -a "$OUT/recorder.txt"
  done
  py -c "import json;print('status', json.load(open(r'$OUT/rec063.cap/recording-meta.json')).get('status'))" 2>&1 | tee -a "$OUT/recorder.txt"
}

ab() {
  : > "$OUT/ab.tsv"
  for side in base head; do echo "$side $(cat "$BINS/cap-$side/head.sha" 2>/dev/null | tr -d '\r') $(ls "$BINS/cap-$side" | tr '\n' ' ')" | tee -a "$OUT/bins.txt"; done
  projects="reference"
  [[ -f $OUT/rec063.cap/recording-meta.json ]] && projects="rec063 reference"
  [[ -n ${AB_PROJECTS:-} ]] && projects=$AB_PROJECTS
  for project in $projects; do
    path=$FIX; [[ $project == rec063 ]] && path=$OUT/rec063.cap
    for r in $(seq 1 "$REPS"); do
      order="base head"; (( r % 2 == 0 )) && order="head base"
      for side in $order; do
        work=$OUT/work-$project-$side-$r.cap
        rm -rf "$work"; cp -R "$path" "$work"
        out=$OUT/$project-$side-$r.mp4
        t0=$(now)
        timeout -k 10 ${EXPORT_TIMEOUT:-900} "$(cap_bin "$side")" --log-level info export "$work" -o "$out" ${EXPORT_ARGS:-} > "$OUT/$project-$side-$r.log" 2>&1
        rc=$?
        t1=$(now)
        printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$project" "$side" "$r" "$(py -c "print(round($t1-$t0,3))")" "$rc" \
          "$(fsize "$out")" "$(frames_md5 "$out")" "$(audio_md5 "$out")" "$(nframes "$out")" "$(vinfo "$out")" | tee -a "$OUT/ab.tsv"
        [[ $rc != 0 ]] && tail -15 "$OUT/$project-$side-$r.log"
        rm -rf "$work" "$out"
      done
    done
  done
  grep -h -i -m4 "adapter\|warp\|llvmpipe\|lavapipe\|software" "$OUT"/*-base-1.log "$OUT"/*-head-1.log > "$OUT/adapter.txt" 2>/dev/null || true
  py - "$OUT/ab.tsv" <<'PY' | tee "$OUT/summary.txt"
import statistics, sys
rows = [l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if l.strip()]
for project in sorted(set(r[0] for r in rows)):
    for side in ("base", "head"):
        r = [x for x in rows if x[0] == project and x[1] == side]
        t = [float(x[3]) for x in r]
        print(f"SUMMARY {project} {side}: n={len(r)} rc={sorted(set(x[4] for x in r))} secs={t} median={statistics.median(t):.3f} bytes={sorted(set(x[5] for x in r))} framemd5={sorted(set(x[6] for x in r))} audio={sorted(set(x[7] for x in r))} frames={sorted(set(x[8] for x in r))}")
    print(f"SUMMARY {project}: framemd5 equal across all={len(set(x[6] for x in rows if x[0]==project))==1} audio equal={len(set(x[7] for x in rows if x[0]==project))==1}")
PY
}

case "${1:-}" in
  record) record ;;
  ab) ab ;;
  *) echo "usage: $0 record|ab"; exit 2 ;;
esac
