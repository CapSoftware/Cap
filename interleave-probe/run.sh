#!/bin/bash
# run.sh <out dir> <head .app> <base .app> <tools dir> <scenario...>
# The macOS interleave row (INTERLEAVE-ROW.md): one pass per scenario, real app, shortcuts pressed
# as CGEvent key events from a separate process (inp). Scenarios: I1 I2 I3 I4 I5base I5head.
set -u
OUT=$1; HEAD_APP=$2; BASE_APP=$3; T=$4; shift 4
P=$(cd "$(dirname "$0")" && pwd)
CLI="$HEAD_APP/Contents/MacOS/cap-cli"
mkdir -p "$OUT"

read -r DISP_ID DX DY PTS_W PTS_H SCALE <<<"$("$T/pw" displays | head -1)"
echo "display $DISP_ID ${PTS_W}x${PTS_H} pt scale $SCALE" | tee "$OUT/display.txt"

binof() { echo "$1/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")"; }
now() { perl -MTime::HiRes=time -e 'printf "%.3f", time'; }
I() { EVLOG="$S/ev.log" "$T/inp" "$@"; }
# Keycodes: 1=18 2=19 3=20 4=21, Escape=53.
K_AREA=18; K_STUDIO=19; K_INSTANT=20; K_STOP=21
hk() { I key "$1" cmd,alt "$2" >/dev/null; note "pressed cmd+alt+$3 ($2)"; }
note() { echo "$(now) $*" | tee -a "$S/steps.txt"; }
still() { screencapture -x "$S/stills/$1.png" 2>>"$S/steps.txt"; note "still $1"; }
logcount() { local n; n=$(grep -c "$1" "$APP_LOG" 2>/dev/null); echo "${n:-0}"; }
wait_log() {
  local t=${3:-10} deadline
  deadline=$(( $(date +%s) + t ))
  while [ "$(date +%s)" -le "$deadline" ]; do
    [ "$(logcount "$1")" -ge "$2" ] && return 0; sleep 0.1
  done
  return 1
}
# Current on-screen windows of the app, from winwatch's add/change/remove log.
cur_wins() {
  python3 - "$WINLOG" <<'PY'
import re, sys
cur = {}
for line in open(sys.argv[1]):
    m = re.search(r"win([+~-]) id=(\d+) (.*)$", line)
    if not m: continue
    if m.group(1) == "-": cur.pop(m.group(2), None)
    else: cur[m.group(2)] = m.group(3)
for k, v in cur.items(): print(f"id={k} {v}")
PY
}
pickers_now() { cur_wins | grep -cE " w=${PTS_W} h=${PTS_H} " ; }
wait_picker() {
  local deadline=$(( $(date +%s) + ${1:-5} ))
  while [ "$(date +%s)" -le "$deadline" ]; do
    [ "$(pickers_now)" -gt 0 ] && return 0; sleep 0.05
  done
  return 1
}
wins_note() { echo "--- windows at $1" >> "$S/windows.txt"; cur_wins >> "$S/windows.txt"; }
alive() { kill -0 "$APP_PID" 2>/dev/null && echo yes || echo no; }

launch() { # launch <head|base> [server]
  local kind=$1 server=${2:-} app bin
  PROFILE=$S/profile; mkdir -p "$PROFILE/appdata" "$PROFILE/recordings" "$PROFILE/export" "$S/stills"
  python3 "$P/mkstore.py" "$kind" "$PROFILE/store" "$PROFILE/export" $server
  [ "$kind" = head ] && app=$HEAD_APP || app=$BASE_APP
  bin=$(binof "$app")
  APP_LOG=$S/app.log; WINLOG=$S/win.log; : > "$WINLOG"
  CAP_GPUI_APP_DATA_DIR="$PROFILE/appdata" CAP_GPUI_TAURI_STORE="$PROFILE/store" \
    CAP_GPUI_RECORDINGS_DIR="$PROFILE/recordings" RUST_LOG=info NO_COLOR=1 "$bin" > "$APP_LOG" 2>&1 &
  local launcher=$!
  APP_PID=""
  for _ in $(seq 1 100); do APP_PID=$(pgrep -n -f "^$bin" || true); [ -n "$APP_PID" ] && break; sleep 0.1; done
  [ -z "$APP_PID" ] && APP_PID=$launcher
  "$T/pw" winwatch "$APP_PID" "$WINLOG" 10 & WW_PID=$!
  note "launched $kind $(basename "$app") pid $APP_PID"
  if wait_log "global hotkeys registered" 1 90; then note "hotkeys registered: $(grep -m1 'global hotkeys registered' "$APP_LOG" | cut -c1-200)"
  else note "NO 'global hotkeys registered' line within 90 s"; fi
  sleep 5
  # Close the main window with its close button (18 pt in from its top-left), as a user would.
  local line
  line=$(cur_wins | awk '{for(i=1;i<=NF;i++){if($i~/^w=/)w=substr($i,3); if($i~/^h=/)h=substr($i,3); if($i~/^x=/)x=substr($i,3); if($i~/^y=/)y=substr($i,3)}; print w*h, x, y}' | sort -n | tail -1)
  if [ -n "$line" ]; then set -- $line; I click $(( $2 + 18 )) $(( $3 + 18 )) close_main >/dev/null; note "closed main window at $2,$3"; sleep 1.5; fi
  I move $(( PTS_W / 2 )) $(( PTS_H / 2 )) park >/dev/null
  wins_note launch
}
quit_app() {
  kill "$APP_PID" 2>/dev/null; sleep 2; kill -9 "$APP_PID" 2>/dev/null
  kill "$WW_PID" 2>/dev/null; true
}
start_rec() { # start_rec <key> <name>
  local n0; n0=$(logcount "recording started")
  REC_PRESS=$(now); hk "$1" "start_$2" "$3"
  if wait_log "recording started" $(( n0 + 1 )) 30; then
    REC_T0=$(now); note "recording started after $(python3 -c "print(round(($REC_T0-$REC_PRESS)*1000))") ms: $(grep 'recording started' "$APP_LOG" | tail -1 | cut -c1-300)"
    return 0
  fi
  note "FAIL: no 'recording started' within 30 s"; return 1
}
stop_rec() { # after the stop key: wait for the finish and record the project
  if wait_log "recording finished" 1 120; then note "finished: $(grep 'recording finished' "$APP_LOG" | tail -1 | cut -c1-300)"
  else note "no 'recording finished' line within 120 s"; fi
  sleep 3
  PROJ=$(ls -td "$PROFILE/recordings"/*/ 2>/dev/null | head -1); PROJ=${PROJ%/}
  note "project: ${PROJ:-none}"
}
validate() { # validate [extra cli]
  if [ -z "${PROJ:-}" ]; then echo "no project" > "$S/validate.txt"; note "validate: no project"; return; fi
  "$CLI" project validate "$PROJ" > "$S/validate.txt" 2>&1; local rc=$?
  echo "exit: $rc" >> "$S/validate.txt"
  note "validate exit $rc, $(grep -E '^(valid|duration|error|problem):' "$S/validate.txt" | tr '\n' ' ')"
  if [ -n "${1:-}" ] && [ -x "$1" ]; then
    "$1" project validate "$PROJ" > "$S/validate-own-cli.txt" 2>&1; echo "exit: $?" >> "$S/validate-own-cli.txt"
  fi
  find "$PROJ" -type f -exec ls -l {} \; > "$S/project-files.txt" 2>/dev/null
}
gaps() { # gaps <seconds from start to screenshot or -1>
  [ -z "${PROJ:-}" ] && return
  python3 "$P/gaps.py" "$S/validate.txt" "$PROJ" "$1" > "$S/gaps.txt" 2>&1
  note "gaps: $(grep -E 'longest gap|gaps over' "$S/gaps.txt" | tr '\n' ' ')"
}
# Area shot: a 400x300 pt drag centred on the recording controls bar when one is on screen (the bar
# must not appear in the picture), else the display centre. Kept clear of the menu bar and anim.
area_shot() {
  wins_note before_shot
  local ctl cx cy
  # The controls bar is kept out of CGWindowList ("excluded Cap window"), so find it on screen: the
  # white pill in the lower half of a still (the fixture has no pure white there).
  still controls_probe
  ctl=$(python3 - "$S/stills/controls_probe.png" "$SCALE" <<'PY2'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(int); sc = float(sys.argv[2])
h = a.shape[0]; low = a[h // 2:]
m = (low.min(axis=2) >= 248)
ys, xs = np.nonzero(m)
if len(xs) > 200:
    x0, x1, y0, y1 = xs.min(), xs.max(), ys.min() + h // 2, ys.max() + h // 2
    print(int(((x1 - x0) * (y1 - y0)) / sc / sc), int(x0 / sc), int(y0 / sc), int((x1 - x0) / sc), int((y1 - y0) / sc))
PY2
)
  if [ -n "$ctl" ]; then set -- $ctl; cx=$(( $2 + $4 / 2 )); cy=$(( $3 + $5 / 2 )); note "aiming at the recording controls bar found on screen at x=$2 y=$3 w=$4 h=$5 pt"
  elif [ "${KIND:-head}" = base ]; then cx=959; cy=1047; note "no controls bar found in the still; aiming at run 2's bar position (781,1029 357x37 pt) so the drag matches run 2"
  else cx=$(( PTS_W / 2 )); cy=$(( PTS_H / 2 )); note "no Cap window on screen during the recording; aiming at the display centre"; fi
  X0=$(( cx - 200 )); Y0=$(( cy - 150 ))
  [ $X0 -lt 40 ] && X0=40; [ $X0 -gt $(( PTS_W - 440 )) ] && X0=$(( PTS_W - 440 ))
  [ $Y0 -lt 60 ] && Y0=60; [ $Y0 -gt $(( PTS_H - 320 )) ] && Y0=$(( PTS_H - 320 ))
  local n0; n0=$(logcount "$SHOT_LINE")
  SHOT_PRESS=$(now); hk $K_AREA area 1
  if wait_picker 6; then note "picker on screen"; else note "no display-sized picker window within 6 s"; fi
  sleep 0.4; still picker_open; wins_note picker_open
  I down $X0 $Y0 none drag_down >/dev/null
  I dragto $(( X0 + 400 )) $(( Y0 + 300 )) 24 12 >/dev/null; I wait 20 >/dev/null
  I dragto $(( X0 + 400 )) $(( Y0 + 300 )) 1 20 >/dev/null; I wait 20 >/dev/null
  I up $(( X0 + 400 )) $(( Y0 + 300 )) none release >/dev/null
  SHOT_T=$(now); note "dragged $X0,$Y0 -> $(( X0 + 400 )),$(( Y0 + 300 )) pt"
  if wait_log "$SHOT_LINE" $(( n0 + 1 )) 15; then note "saved: $(grep "$SHOT_LINE" "$APP_LOG" | tail -1 | cut -c1-300)"
  else note "no '$SHOT_LINE' line within 15 s"; fi
  sleep 1
  if [ "${KIND:-head}" = base ]; then SHOT=$(ls -t "$PROFILE/appdata/screenshots"/*/original.png 2>/dev/null | head -1)
  else SHOT=$(ls -t "$PROFILE/export"/* 2>/dev/null | head -1); fi
  if [ -n "$SHOT" ]; then
    cp "$SHOT" "$S/screenshot.$(echo "${SHOT##*.}")"
    echo "file: $SHOT" > "$S/shot.txt"; ls -l "$SHOT" >> "$S/shot.txt"
    echo "expected: ${X0},${Y0} 400x300 pt at scale $SCALE" >> "$S/shot.txt"
    echo "check (verdict w h origin_x origin_y fixture_match): $(python3 "$P/check_out.py" "$SHOT" $X0 $Y0 400 300 "$SCALE")" >> "$S/shot.txt"
    note "shot: $(tail -1 "$S/shot.txt")"
  else
    echo "no file in the export folder" > "$S/shot.txt"; note "no screenshot file in the export folder"
  fi
}
excerpt() {
  grep -nE "global hotkeys|hotkey|taking a screenshot|screenshot captured|screenshot capture failed|overlay start|starting recording|recording started|recording finished|Studio capture|Instant|screenshot|picker|overlay|ERROR|WARN|panic" "$APP_LOG" | cut -c1-400 > "$S/log-excerpt.txt"
  [ -f "$S/mock.log" ] && true
}

scenario() {
  S=$OUT/$1; rm -rf "$S"; mkdir -p "$S/stills"; : > "$S/steps.txt"; : > "$S/windows.txt"
  PROJ=""; SHOT=""; SHOT_T=""; REC_T0=""
  note "=== $1 display ${PTS_W}x${PTS_H} scale $SCALE"
}

run_I1() { # I1 / I2: screenshot during a Studio / Instant recording (KIND=head|base)
  local mode=$1 key=$2 kn=$3 server=${4:-}
  KIND=${KIND:-head}
  # Head logs "screenshot saved" and writes to the export folder; 0.6.3 logs "screenshot captured"
  # and writes <appdata>/screenshots/<name>.cap/original.png (postScreenshotBehaviour=save).
  if [ "$KIND" = base ]; then SHOT_LINE="screenshot captured"; else SHOT_LINE="screenshot saved"; fi
  launch "$KIND" $server; still s0_ready
  start_rec $key $mode $kn || { still s1_nostart; excerpt; quit_app; return; }
  still s1_recording
  sleep 4
  area_shot; still s2_after_shot
  note "app alive after shot: $(alive); recording finished lines so far: $(logcount 'recording finished')"
  local t; t=$(python3 -c "print(max(0.0, 10 - ($(now) - $REC_T0)))"); sleep "$t"
  hk $K_STOP stop 4; still s3_after_stop
  stop_rec; still s4_finished; wins_note finished
  local own=""; [ "$KIND" = base ] && own="$BASE_APP/Contents/MacOS/cap-cli"
  validate "$own"; gaps "$(python3 -c "print(round($SHOT_T - $REC_T0, 2))" 2>/dev/null || echo -1)"
  find "$PROFILE/appdata/screenshots" "$PROFILE/export" -type f -exec ls -l {} \; > "$S/shot-files.txt" 2>/dev/null
  excerpt; quit_app
}

run_I3() { # recording hotkey while the Area picker is open
  launch head; still s0_ready
  hk $K_AREA area 1
  if wait_picker 6; then note "picker on screen"; else note "no picker window within 6 s"; fi
  sleep 0.5; still s1_picker_open; wins_note picker_open
  start_rec $K_STUDIO studio 2 || { sleep 2; still s2_nostart; wins_note nostart; excerpt; quit_app; return; }
  sleep 2; still s2_recording; wins_note recording
  note "display-sized Cap windows on screen while recording: $(pickers_now)"
  sleep 4
  hk $K_STOP stop 4; still s3_after_stop
  stop_rec; still s4_finished; wins_note finished
  note "display-sized Cap windows on screen after stop: $(pickers_now)"
  validate; gaps -1; excerpt; quit_app
}

run_I4() { # stop and Area pressed within 100 ms
  launch head; still s0_ready
  start_rec $K_STUDIO studio 2 || { excerpt; quit_app; return; }
  still s1_recording; sleep 5
  EVLOG="$S/ev.log" "$T/inp" keyseq $K_STOP cmd,alt 40 $K_AREA cmd,alt >/dev/null
  note "pressed cmd+alt+4 then cmd+alt+1 from one process, second key down 60 ms after the first"
  sleep 2; still s2_after_mash; wins_note after_mash
  local p; p=$(pickers_now); note "picker windows on screen after the mash: $p"
  if [ "$p" -gt 0 ]; then
    I key 53 none escape >/dev/null; note "picker open: pressed Escape"; sleep 2
    still s3_after_escape; wins_note after_escape; note "picker windows after Escape: $(pickers_now)"
  fi
  stop_rec; still s4_finished; wins_note finished
  note "app alive: $(alive); display-sized Cap windows left: $(pickers_now)"
  validate; gaps -1; excerpt; quit_app
}

run_I5() { # start, 10 s, stop by hotkey
  local kind=$1
  launch "$kind"; still s0_ready
  start_rec $K_STUDIO studio 2 || { excerpt; quit_app; return; }
  still s1_recording; sleep 10
  hk $K_STOP stop 4; still s2_after_stop
  stop_rec; still s3_finished
  local own=""; [ "$kind" = base ] && own="$BASE_APP/Contents/MacOS/cap-cli"
  validate "$own"; gaps -1; excerpt; quit_app
}

for sc in "$@"; do
  case $sc in
    I1) scenario I1; KIND=head run_I1 studio $K_STUDIO 2 ;;
    I1base) scenario I1base; KIND=base run_I1 studio $K_STUDIO 2 ;;
    I2) scenario I2; python3 "$P/mock.py" 3399 "$OUT/I2/mock.log" & MOCK=$!; sleep 2
        note "mock health: $(curl -s -m 5 -o /dev/null -w '%{http_code} in %{time_total}s' 'http://127.0.0.1:3399/api/desktop/video/new-id')"
        run_I1 instant $K_INSTANT 3 http://127.0.0.1:3399; kill $MOCK 2>/dev/null
        note "mock requests: $(wc -l < "$S/mock.log" | tr -d ' '), bytes accepted: $(awk '{s+=$4} END {print s+0}' "$S/mock.log")" ;;
    I3) scenario I3; run_I3 ;;
    I4) scenario I4; run_I4 ;;
    I5base) scenario I5base; run_I5 base ;;
    I5head) scenario I5head; run_I5 head ;;
  esac
  sleep 3
done
echo done
