#!/bin/bash
# I6 copy of interleave-rerun/probe/run.sh: adds mode I6 (scrolling capture during a Studio recording).
# run.sh <out dir> <head .app> <base .app> <tools dir> <mode...>
# The macOS interleave row (INTERLEAVE-ROW.md): one pass per mode, real app, shortcuts pressed as
# CGEvent key events from a separate process (inp).
# Modes:
#   I1 I2               as run 2 (freeze ON, host display): Studio / Instant + Area shot over the bar
#   I1off               I1 with the "Freeze screen" setting OFF (live grab), host display (layout A)
#   I1offB              I1off on layout B: one CGVirtualDisplay 1512x982 pt @2x, the host display mirrors it
#   I1offC              I1off on layout C: host display + a 1512x982 pt @2x display at -1512,0; the
#                       recording, its controls bar and the drag are all on the negative-origin display
#   I3 I4 I5base I5head as run 1
# Each I1off* mode also takes a non-recording reference of the dragged rect after the app quits and
# compares it with the saved PNG pixel for pixel (cmp.py); verdict in <out>/<mode>/verdict.txt.
set -u
OUT=$1; HEAD_APP=$2; BASE_APP=$3; T=$4; shift 4
P=$(cd "$(dirname "$0")" && pwd)
CLI="$HEAD_APP/Contents/MacOS/cap-cli"
mkdir -p "$OUT"
SUMMARY=$OUT/summary.txt

binof() { echo "$1/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")"; }
now() { perl -MTime::HiRes=time -e 'printf "%.3f", time'; }
I() { EVLOG="$S/ev.log" "$T/inp" "$@"; }
# Keycodes: 1=18 2=19 3=20 4=21, Escape=53.
K_AREA=18; K_STUDIO=19; K_INSTANT=20; K_STOP=21
hk() { I key "$1" cmd,alt "$2" >/dev/null; note "pressed cmd+alt+$3 ($2)"; }
note() { echo "$(now) $*" | tee -a "$S/steps.txt"; }
lnote() { echo "$(now) $*" | tee -a "$OUT/layout.txt"; }
imgsize() { sips -g pixelWidth -g pixelHeight "$1" 2>/dev/null | awk '/pixelWidth/{w=$2}/pixelHeight/{h=$2}END{print w "x" h}'; }

# ---- display layouts -------------------------------------------------------------------------
# A: the runner's own display. B: --solo 1512x982@2:0,0. C: --keep-main 1512x982@2:-1512,0.
# The target display (TD_*) is where the recording, its controls bar and the drag happen.
LAYOUT=""; LAYOUT_OK=0; LAYOUT_WHY=""; VD_PID=""; FIX_PID=""; ANIM_PID=""
real_displays() { "$T/pw" displays | awk '$7 == 0'; }   # id x y w h scale mirrorOf main; mirrors left out
teardown_layout() {
  [ -n "$ANIM_PID" ] && kill "$ANIM_PID" 2>/dev/null
  [ -n "$FIX_PID" ] && kill "$FIX_PID" 2>/dev/null
  ANIM_PID=""; FIX_PID=""
  if [ -n "$VD_PID" ]; then kill "$VD_PID" 2>/dev/null; sleep 4; lnote "vdisplay stopped; displays now: $("$T/pw" displays | tr '\n' ';')"; fi
  VD_PID=""; LAYOUT=""
  sleep 1
}
layout() { # layout <A|B|C>
  local want=$1 spec="" line
  [ "$LAYOUT" = "$want" ] && return $(( 1 - LAYOUT_OK ))
  teardown_layout
  LAYOUT=$want; LAYOUT_OK=1; LAYOUT_WHY=""
  case $want in
    B) spec="--solo 1512x982@2:0,0" ;;
    C) spec="--keep-main 1512x982@2:-1512,0" ;;
  esac
  lnote "=== layout $want ${spec:-(runner display)}"
  if [ -n "$spec" ]; then
    "$T/vdisplay" $spec > "$OUT/vdisplay-$want.log" 2>&1 & VD_PID=$!
    sleep 8
    lnote "vdisplay $spec: $(tr '\n' ';' < "$OUT/vdisplay-$want.log")"
    if ! kill -0 "$VD_PID" 2>/dev/null; then
      wait "$VD_PID"; LAYOUT_OK=0; LAYOUT_WHY="vdisplay exited (code $?): $(tr '\n' ' ' < "$OUT/vdisplay-$want.log")"; VD_PID=""
    fi
  fi
  "$T/vdisplay" > "$OUT/displays-$want.txt" 2>&1
  "$T/pw" displays > "$OUT/pw-displays-$want.txt" 2>&1
  lnote "CG displays: $(tr '\n' ';' < "$OUT/displays-$want.txt")"
  lnote "pw displays (id x y w h scale mirrorOf main): $(tr '\n' ';' < "$OUT/pw-displays-$want.txt")"
  case $want in
    A) line=$(real_displays | awk '$8 == 1' | head -1) ;;
    B) line=$(real_displays | awk '$8 == 1' | head -1)
       [ "$(real_displays | wc -l | tr -d ' ')" = 1 ] || { LAYOUT_OK=0; LAYOUT_WHY="${LAYOUT_WHY} expected one unmirrored display, got $(real_displays | wc -l | tr -d ' ')"; } ;;
    C) line=$(real_displays | awk '$2 == -1512 && $3 == 0' | head -1) ;;
  esac
  read -r TD_ID TD_X TD_Y TD_W TD_H TD_SC TD_MIRROR TD_MAIN <<<"${line:-- 0 0 0 0 0 0 0}"
  if [ "$want" != A ] && { [ "$TD_W" != 1512 ] || [ "$TD_H" != 982 ] || [ "$TD_SC" != 2.0 ]; }; then
    LAYOUT_OK=0; LAYOUT_WHY="${LAYOUT_WHY} target display is '${line:-none}', expected 1512x982 pt at 2.0"
  fi
  SC_INT=${TD_SC%.*}; EXP_PX="$(( TD_W * SC_INT ))x$(( TD_H * SC_INT ))"
  # Old names the I1/I2 code uses.
  PTS_W=$TD_W; PTS_H=$TD_H; SCALE=$TD_SC
  lnote "target display: id $TD_ID origin $TD_X,$TD_Y ${TD_W}x${TD_H} pt scale $TD_SC main=$TD_MAIN (ok=$LAYOUT_OK ${LAYOUT_WHY})"
  [ "$LAYOUT_OK" = 1 ] || return 1
  "$T/pw" fixture > "$OUT/fixture-$want.log" 2>&1 & FIX_PID=$!
  sleep 4
  if [ "$want" = A ]; then "$T/anim" > "$OUT/anim-$want.log" 2>&1 & ANIM_PID=$!
  else "$T/anim" $(( TD_X + TD_W - 200 )) $(( TD_Y + 80 )) > "$OUT/anim-$want.log" 2>&1 & ANIM_PID=$!; fi
  sleep 2
  ANIM_RECT="$(( TD_X + TD_W - 200 )) $(( TD_Y + 80 )) 160 160"
  lnote "fixture: $(cat "$OUT/fixture-$want.log"); anim: $(cat "$OUT/anim-$want.log") (expected top-left $ANIM_RECT)"
  screencapture -x "$OUT/desktop-$want-main.png" 2>/dev/null
  [ "$TD_MAIN" = 1 ] || screencapture -x -R"${TD_X},${TD_Y},${TD_W},${TD_H}" "$OUT/desktop-$want-target.png" 2>/dev/null
  return 0
}

# A capture of the target display as on screen (screencapture shows the controls bar; CGWindowList
# grabs may not). The main display: screencapture -x as run 2. Another display: -R over its rect, and
# if that does not give the display's pixel size, one file per display and the one of that size.
shot_display() {
  if [ "$TD_MAIN" = 1 ]; then screencapture -x "$1" 2>>"$S/steps.txt"; return; fi
  rm -f "$1"; screencapture -x -R"${TD_X},${TD_Y},${TD_W},${TD_H}" "$1" 2>>"$S/steps.txt"
  [ "$(imgsize "$1")" = "$EXP_PX" ] && return
  local d=$S/stills/multi n f; rm -rf "$d"; mkdir -p "$d"; n=$("$T/pw" displays | wc -l | tr -d ' ')
  screencapture -x $(seq -f "$d/d%g.png" 1 "$n") 2>>"$S/steps.txt"
  for f in "$d"/*.png; do [ "$(imgsize "$f")" = "$EXP_PX" ] && { cp "$f" "$1"; echo "$(basename "$1"): -R gave the wrong size, used per-display $(basename "$f")" >> "$S/steps.txt"; break; }; done
}
still() { shot_display "$S/stills/$1.png"; note "still $1"; }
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
  PROBE_FREEZE=$FREEZE python3 "$P/mkstore.py" "$kind" "$PROFILE/store" "$PROFILE/export" $server
  note "store: freezeScreen=$(python3 -c "import json,sys; print(json.load(open(sys.argv[1])).get('screenshotCapture', {}).get('freezeScreen'))" "$PROFILE/store")"
  [ "$kind" = head ] && app=$HEAD_APP || app=$BASE_APP
  bin=$(binof "$app")
  APP_LOG=$S/app.log; WINLOG=$S/win.log; : > "$WINLOG"
  CAP_GPUI_APP_DATA_DIR="$PROFILE/appdata" CAP_GPUI_TAURI_STORE="$PROFILE/store" \
    CAP_GPUI_RECORDINGS_DIR="$PROFILE/recordings" RUST_LOG=$LOGSPEC NO_COLOR=1 "$bin" > "$APP_LOG" 2>&1 &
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
  # The pointer rests on the target display: with nothing armed or stored, a hotkey recording takes
  # the display under the pointer (hotkeys.rs pick_hotkey_target fallback).
  I move $(( TD_X + TD_W / 2 )) $(( TD_Y + TD_H / 2 )) park >/dev/null
  note "pointer parked at $(( TD_X + TD_W / 2 )),$(( TD_Y + TD_H / 2 )) (target display $TD_ID)"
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
  if [ -z "${PROJ:-}" ]; then echo "no project" > "$S/validate.txt"; note "validate: no project"; VALID_RC=1; return; fi
  "$CLI" project validate "$PROJ" > "$S/validate.txt" 2>&1; local rc=$?
  VALID_RC=$rc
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
# find_bar <png of one display> <display width pt> <display x> <display y>: the controls bar as
# "area x y w h" in global points, or nothing.
find_bar() {
  python3 - "$@" <<'PY2'
import sys
import numpy as np
from PIL import Image
a = np.asarray(Image.open(sys.argv[1]).convert("RGB")).astype(int)
sc = a.shape[1] / float(sys.argv[2]); ox, oy = int(sys.argv[3]), int(sys.argv[4])
h = a.shape[0]; low = a[h // 2:]
m = (low.min(axis=2) >= 248)
ys, xs = np.nonzero(m)
if len(xs) > 200:
    x0, x1, y0, y1 = xs.min(), xs.max(), ys.min() + h // 2, ys.max() + h // 2
    print(int(((x1 - x0) * (y1 - y0)) / sc / sc), int(x0 / sc) + ox, int(y0 / sc) + oy, int((x1 - x0) / sc), int((y1 - y0) / sc))
PY2
}
# Area shot: a 400x300 pt drag centred on the recording controls bar when one is on screen (the bar
# must not appear in the picture). Kept clear of the menu bar and anim.
area_shot() {
  wins_note before_shot
  local ctl cx cy
  BAR=""
  # The controls bar is kept out of CGWindowList ("excluded Cap window"), so find it on screen: the
  # white pill in the lower half of a still of the target display (the fixture has no pure white).
  still controls_probe
  ctl=$(find_bar "$S/stills/controls_probe.png" "$TD_W" "$TD_X" "$TD_Y")
  if [ -z "$ctl" ] && [ "$TD_MAIN" != 1 ]; then
    screencapture -x "$S/stills/controls_probe_main.png" 2>>"$S/steps.txt"
    local mw; mw=$("$T/pw" displays | awk '$8 == 1 {print $4}' | head -1)
    note "no bar on the target display; on the main display: $(find_bar "$S/stills/controls_probe_main.png" "${mw:-1}" 0 0)"
  fi
  if [ -n "$ctl" ]; then set -- $ctl; BAR="$2 $3 $4 $5"; cx=$(( $2 + $4 / 2 )); cy=$(( $3 + $5 / 2 )); note "aiming at the recording controls bar found on screen at x=$2 y=$3 w=$4 h=$5 pt"
  elif [ "$FALLBACK" = bar ]; then cx=$(( TD_X + TD_W / 2 )); cy=$(( TD_Y + TD_H - 153 )); note "no controls bar found in the still; aiming where run 2 found it (display centre x, 153 pt above the bottom)"
  else cx=$(( PTS_W / 2 )); cy=$(( PTS_H / 2 )); note "no Cap window on screen during the recording; aiming at the display centre"; fi
  X0=$(( cx - 200 )); Y0=$(( cy - 150 ))
  [ $X0 -lt $(( TD_X + 40 )) ] && X0=$(( TD_X + 40 )); [ $X0 -gt $(( TD_X + TD_W - 440 )) ] && X0=$(( TD_X + TD_W - 440 ))
  [ $Y0 -lt $(( TD_Y + 60 )) ] && Y0=$(( TD_Y + 60 )); [ $Y0 -gt $(( TD_Y + TD_H - 320 )) ] && Y0=$(( TD_Y + TD_H - 320 ))
  local n0; n0=$(logcount "screenshot saved")
  SHOT_PRESS=$(now); hk $K_AREA area 1
  if wait_picker 6; then note "picker on screen"; else note "no display-sized picker window within 6 s"; fi
  sleep 0.4; still picker_open; wins_note picker_open
  I down $X0 $Y0 none drag_down >/dev/null
  I dragto $(( X0 + 400 )) $(( Y0 + 300 )) 24 12 >/dev/null; I wait 20 >/dev/null
  I dragto $(( X0 + 400 )) $(( Y0 + 300 )) 1 20 >/dev/null; I wait 20 >/dev/null
  I up $(( X0 + 400 )) $(( Y0 + 300 )) none release >/dev/null
  SHOT_T=$(now); note "dragged $X0,$Y0 -> $(( X0 + 400 )),$(( Y0 + 300 )) pt"
  if wait_log "screenshot saved" $(( n0 + 1 )) 15; then note "saved: $(grep 'screenshot saved' "$APP_LOG" | tail -1 | cut -c1-300)"
  else note "no 'screenshot saved' line within 15 s"; fi
  sleep 1
  SHOT=$(ls -t "$PROFILE/export"/* 2>/dev/null | head -1)
  if [ -n "$SHOT" ]; then
    cp "$SHOT" "$S/screenshot.$(echo "${SHOT##*.}")"
    echo "file: $SHOT" > "$S/shot.txt"; ls -l "$SHOT" >> "$S/shot.txt"
    echo "expected: ${X0},${Y0} 400x300 pt at scale $SCALE" >> "$S/shot.txt"
    echo "check (verdict w h origin_x origin_y fixture_match nonfixture_px): $(python3 "$P/check_out.py" "$SHOT" $X0 $Y0 400 300 "$SCALE")" >> "$S/shot.txt"
    note "shot: $(tail -1 "$S/shot.txt")"
  else
    echo "no file in the export folder" > "$S/shot.txt"; note "no screenshot file in the export folder"
  fi
}
excerpt() {
  grep -nE "global hotkeys|hotkey|starting recording|recording started|recording finished|Studio capture|Instant|screenshot|picker|overlay|frozen|Fast capture|logical bounds|grabbed without|ERROR|WARN|panic" "$APP_LOG" | cut -c1-400 > "$S/log-excerpt.txt"
  [ -f "$S/mock.log" ] && true
}

# After the app quits: the same global rect captured with nothing recording, two ways, and the pass
# checks for the I1off* modes.
reference() {
  local why="" sc=$SC_INT r1 r2 c1 c2 bar_px="" inside=no
  {
    echo "mode $MODE layout $LAYOUT target display $TD_ID origin $TD_X,$TD_Y ${TD_W}x${TD_H} pt scale $TD_SC"
    echo "drag rect (global pt): $X0,$Y0 400x300; expected saved PNG $(( 400 * sc ))x$(( 300 * sc )) px"
    echo "controls bar in the still (global pt): ${BAR:-not found}"
    echo "anim window (global pt): $ANIM_RECT"
  } > "$S/verdict.txt"
  if [ -z "${SHOT:-}" ]; then echo "VERDICT: FAIL no saved screenshot" >> "$S/verdict.txt"; note "verdict: FAIL no saved screenshot"; return; fi
  I move $(( TD_X + 20 )) $(( TD_Y + TD_H / 2 )) ref_park >/dev/null; sleep 1.5
  r1=$("$T/pw" grab $X0 $Y0 400 300 "$S/ref-cgwindow.png" 2>&1)
  screencapture -x -R"${X0},${Y0},400,300" "$S/ref-screencapture.png" 2>>"$S/steps.txt"
  note "reference: pw grab (CGWindowListCreateImage, on-screen, best resolution) -> $r1; screencapture -R -> $(imgsize "$S/ref-screencapture.png")"
  if [ -n "$BAR" ]; then
    set -- $BAR
    bar_px="$(( ($1 - X0) * sc )) $(( ($2 - Y0) * sc )) $(( $3 * sc )) $(( $4 * sc ))"
    [ "$1" -ge "$X0" ] && [ "$2" -ge "$Y0" ] && [ $(( $1 + $3 )) -le $(( X0 + 400 )) ] && [ $(( $2 + $4 )) -le $(( Y0 + 300 )) ] && inside=yes
  fi
  local ax ay
  read -r ax ay _ _ <<<"$ANIM_RECT"
  local anim_clear=yes
  [ $(( X0 + 400 )) -gt "$ax" ] && [ "$X0" -lt $(( ax + 160 )) ] && [ $(( Y0 + 300 )) -gt "$ay" ] && [ "$Y0" -lt $(( ay + 160 )) ] && anim_clear=no
  local chk_shot chk_r1 chk_r2
  chk_shot=$(python3 "$P/check_out.py" "$SHOT" $X0 $Y0 400 300 "$TD_SC")
  chk_r1=$(python3 "$P/check_out.py" "$S/ref-cgwindow.png" $X0 $Y0 400 300 "$TD_SC")
  chk_r2=$(python3 "$P/check_out.py" "$S/ref-screencapture.png" $X0 $Y0 400 300 "$TD_SC")
  c1=$(python3 "$P/cmp.py" "$SHOT" "$S/ref-cgwindow.png" $bar_px)
  c2=$(python3 "$P/cmp.py" "$SHOT" "$S/ref-screencapture.png" $bar_px)
  {
    echo "bar inside the drag rect: $inside; anim window clear of the rect: $anim_clear"
    echo "fixture check (verdict w h origin_x origin_y match nonfixture_px), origins mod 4096:"
    echo "  shot:                $chk_shot"
    echo "  ref-cgwindow:        $chk_r1"
    echo "  ref-screencapture:   $chk_r2"
    echo "compare shot vs ref-cgwindow (primary):    $c1"
    echo "compare shot vs ref-screencapture:         $c2"
    echo "capture path lines: frozen=$(logcount 'screen frozen') fast_capture=$(logcount 'Fast capture result') grabbed_without_controls=$(logcount 'grabbed without the recording controls')"
    grep -m3 -E "screenshot target|logical bounds|Fast capture result|grabbed without" "$APP_LOG" | cut -c1-300 | sed 's/^/  /'
  } >> "$S/verdict.txt"
  # Pass checks.
  kv() { echo "$1" | tr ' ' '\n' | awk -F= -v k="$2" '$1 == k {print $2}'; }
  set -- $chk_shot
  local shot_wh="$2x$3" nonfix=${7:-0}
  [ "$shot_wh" = "$(( 400 * sc ))x$(( 300 * sc ))" ] || why="$why size $shot_wh;"
  [ "$1" = ok ] || why="$why placement $1 (origin $4,$5);"
  local white; white=$(kv "$c1" white_shot)
  if [ "${nonfix:-0}" -ge 200 ] 2>/dev/null || [ "${white:-0}" -ge 200 ] 2>/dev/null; then BAR_IN=yes; why="$why bar in the shot (nonfixture $nonfix px, white $white px);"; else BAR_IN=no; fi
  [ "$(kv "$c1" maxdiff)" = 0 ] && [ "$(kv "$c1" diffpx)" = 0 ] || why="$why reference mismatch ($(kv "$c1" maxdiff) max, $(kv "$c1" diffpx) px);"
  set -- $chk_r1; [ "$1" = ok ] || why="$why reference itself not the rect ($chk_r1);"
  [ "${VALID_RC:-1}" = 0 ] || why="$why recording did not validate;"
  local pre=""
  [ "$inside" = yes ] || pre="$pre bar not (wholly) inside the drag rect;"
  [ "$anim_clear" = yes ] || pre="$pre anim window overlaps the rect;"
  if [ -n "$pre" ]; then echo "VERDICT: INCONCLUSIVE$pre$why" >> "$S/verdict.txt"
  elif [ -z "$why" ]; then echo "VERDICT: PASS" >> "$S/verdict.txt"
  else echo "VERDICT: FAIL$why" >> "$S/verdict.txt"; fi
  note "$(tail -1 "$S/verdict.txt")"
  echo "$MODE layout=$LAYOUT display=$TD_ID@$TD_X,$TD_Y ${TD_W}x${TD_H}pt x$TD_SC shot=$shot_wh bar_in=$BAR_IN ref[$c1] $(tail -1 "$S/verdict.txt")" >> "$SUMMARY"
}

scenario() {
  MODE=$1
  S=$OUT/$1; rm -rf "$S"; mkdir -p "$S/stills"; : > "$S/steps.txt"; : > "$S/windows.txt"
  PROJ=""; SHOT=""; SHOT_T=""; REC_T0=""; VALID_RC=1
  note "=== $1 layout $LAYOUT display $TD_ID origin $TD_X,$TD_Y ${PTS_W}x${PTS_H} pt scale $SCALE freeze=$FREEZE"
  cp "$OUT/layout.txt" "$S/layout.txt" 2>/dev/null
}

run_I1() { # I1 / I2 / I1off*: screenshot during a Studio / Instant recording; REF=1 adds the reference
  local mode=$1 key=$2 kn=$3 server=${4:-}
  launch head $server; still s0_ready
  start_rec $key $mode $kn || { still s1_nostart; excerpt; quit_app; [ "${REF:-0}" = 1 ] && echo "$MODE NOT RUN: recording did not start" >> "$SUMMARY"; return; }
  still s1_recording
  sleep 4
  area_shot; still s2_after_shot
  note "app alive after shot: $(alive); recording finished lines so far: $(logcount 'recording finished')"
  local t; t=$(python3 -c "print(max(0.0, 10 - ($(now) - $REC_T0)))"); sleep "$t"
  hk $K_STOP stop 4; still s3_after_stop
  stop_rec; still s4_finished; wins_note finished
  validate; gaps "$(python3 -c "print(round($SHOT_T - $REC_T0, 2))" 2>/dev/null || echo -1)"
  excerpt; quit_app
  [ "${REF:-0}" = 1 ] && reference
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

# ---- I6: a scrolling capture during a Studio recording (G's barcode page, the controls bar over the region)
# The page window is placed so its barcode column runs under the recording controls bar, and the
# region is drawn to hold the whole bar: a bar in any grab sits over the barcode cells and breaks the
# per-row decode of the stitched image, and its pink-red timer shows as red pixels the page never has.
gnote() { echo "$1=$2" >> "$S/geom.txt"; }
allow_alert() { # macOS 15's private-window-picker alert, pressed Allow wherever it shows (as G's rig)
  local i
  for i in 1 2 3; do
    osascript -e 'tell application "System Events" to tell process "UserNotificationCenter" to repeat with w in windows
      try
        click button "Allow" of w
      end try
    end repeat' >> "$S/allow.log" 2>&1
    sleep 0.6
  done
  echo "$(now) $1 alerts left: $(osascript -e 'tell application "System Events" to count windows of process "UserNotificationCenter"' 2>&1)" >> "$S/allow.log"
}
tstill() { shot_display "$S/stills/$1.png"; echo "$1 $(now)" >> "$S/stills.txt"; note "still $1"; }
run_I6() {
  : > "$S/geom.txt"; : > "$S/stills.txt"
  export CAP_GPUI_SCROLL_TRACE=$S/trace.txt CAP_GPUI_SCROLL_STATS=$S/stats.txt
  launch head; still s0_ready
  start_rec $K_STUDIO I6 2 || { still s1_nostart; excerpt; quit_app; echo "I6 NOT RUN: recording did not start" >> "$SUMMARY"; return; }
  gnote REC_T0 "$REC_T0"; gnote DISPLAY "$TD_W $TD_H $TD_SC"
  sleep 2; still s1_recording
  # 1. Where the controls bar is (white pill on the coordinate fixture, which has no pure white).
  tstill controls_probe
  local ctl bx by bw bh
  ctl=$(find_bar "$S/stills/controls_probe.png" "$TD_W" "$TD_X" "$TD_Y")
  if [ -n "$ctl" ]; then set -- $ctl; bx=$2; by=$3; bw=$4; bh=$5; note "controls bar found on screen at x=$bx y=$by w=$bw h=$bh pt"
  else bx=781; by=1029; bw=357; bh=37; note "NO controls bar found in the still; using the dry run's rect 781,1029 357x37 (check the stills)"; fi
  gnote BAR "$bx $by $bw $bh"
  # 2. G's barcode page in a window whose left edge (marker + 12 barcode cells, 156 pt) starts 30 pt left
  #    of the bar, from just below the menu bar to 30 pt above the display bottom.
  local twx=$(( bx - 30 )) twy=30 tww twh
  [ $twx -lt 0 ] && twx=0
  tww=$(( TD_X + TD_W - 20 - twx )); twh=$(( TD_H - 30 - twy ))
  "$T/tw" "$P/page.html" $twx $twy $tww $twh "Scroll Test" "$S/tw.log" > "$S/tw.out" 2>&1 & TW_PID=$!
  sleep 4
  gnote TW "$twx $twy $tww $twh"
  note "page window at $twx,$twy ${tww}x${twh} pt: $(grep -m1 ' content ' "$S/tw.log" 2>/dev/null)"
  I click $(( twx + 400 )) $(( twy + 40 )) "" focus_page >/dev/null; I wait 800 >/dev/null
  I move $(( TD_X + TD_W / 2 )) $(( TD_Y + 300 )) park2 >/dev/null
  # 3. The region: from 16 pt below the page's sticky header, wide enough to hold the whole bar plus
  #    40 pt, down to 30 pt below the bar (and clear of the sticky footer).
  local ct cx0
  read -r cx0 ct _ _ <<<"$(awk '$2 == "content" {print $3, $4, $5, $6}' "$S/tw.log" | head -1)"
  [ -z "${ct:-}" ] && { ct=$(( twy + 28 )); cx0=$twx; note "no content line from tw; assuming content top $ct"; }
  local foot=$(( twy + twh - 44 ))
  X0=$(( cx0 + 2 )); Y0=$(( ct + 56 + 16 ))
  X1=$(( bx + bw + 40 )); Y1=$(( by + bh + 30 ))
  [ $Y1 -gt $(( foot - 6 )) ] && Y1=$(( foot - 6 ))
  gnote REGION "$X0 $Y0 $X1 $Y1"; gnote CONTENT "$cx0 $ct"
  note "region $X0,$Y0 -> $X1,$Y1 pt; bar $bx,$by ${bw}x${bh} inside: $([ $bx -ge $X0 ] && [ $by -ge $Y0 ] && [ $(( bx + bw )) -le $X1 ] && [ $(( by + bh )) -le $Y1 ] && echo yes || echo no)"
  tstill page_with_bar
  # 4. Scrolling capture by its shortcut (ctrl+alt+S), G's drag and Start.
  local n0; n0=$(logcount "scrolling capture: choose the area")
  I key 1 ctrl,alt scrolling_shortcut >/dev/null; note "pressed ctrl+alt+S (scrolling capture)"
  if wait_log "scrolling capture: choose the area" $(( n0 + 1 )) 6; then note "app: $(grep 'scrolling capture: choose the area' "$APP_LOG" | tail -1 | cut -c1-200)"
  else note "no 'scrolling capture: choose the area' line within 6 s"; fi
  if wait_picker 6; then note "picker on screen"; else note "no display-sized picker window within 6 s"; fi
  I wait 1000 >/dev/null
  allow_alert after_shortcut
  tstill picker_open; wins_note picker_open
  I move $X0 $Y0 sel_move >/dev/null; I wait 300 >/dev/null
  I down $X0 $Y0 "" sel_down >/dev/null; I dragto $X1 $Y1 30 16 >/dev/null; I up $X1 $Y1 "" sel_up >/dev/null; I wait 300 >/dev/null
  I click $X1 $Y1 "" sel_click >/dev/null; I wait 900 >/dev/null
  tstill region_drawn
  local sx=$(( (X0 + X1) / 2 )) sy=$(( Y1 + 20 + 16 ))
  gnote START "$sx $sy"
  START_T=$(now); I click $sx $sy "" start_click >/dev/null; note "clicked Start at $sx,$sy"
  gnote START_T "$START_T"
  I wait 1200 >/dev/null
  allow_alert after_start
  if wait_log "scrolling capture started" 1 5; then note "app: $(grep 'scrolling capture started' "$APP_LOG" | tail -1 | cut -c1-200)"
  else note "no 'scrolling capture started' line within 5 s"; fi
  note "app: $(grep 'scrolling capture region chosen' "$APP_LOG" | tail -1 | cut -c1-300)"
  tstill capturing_0
  # 5. Slow wheel steps over the region's middle (G's 20 x -12 px continuous bursts, 150 ms apart).
  local mx=$(( (X0 + X1) / 2 )) my=$(( (Y0 + Y1) / 2 )) i
  I move $mx $my wheel_pos >/dev/null; I wait 200 >/dev/null; I move $(( mx + 1 )) $my >/dev/null; I wait 200 >/dev/null; I move $mx $my >/dev/null; I wait 300 >/dev/null
  SCROLL_T0=$(now); gnote SCROLL_T0 "$SCROLL_T0"
  for i in $(seq 1 $STEPS); do
    I gscroll 0 -12 20 slow$i >/dev/null; I wait 150 >/dev/null
    case $i in 6|12|18) tstill "capturing_$i" ;; esac
  done
  I wait 1500 >/dev/null
  tstill before_done
  note "scrolled $STEPS steps; page scrollY now $(awk '$2 == "scrollY" {v=$3} END {print v}' "$S/tw.log")"
  # 6. Done by Return.
  local ns; ns=$(logcount "screenshot saved")
  DONE_T=$(now); I key 36 "" return_done >/dev/null; note "pressed Return"
  gnote DONE_T "$DONE_T"
  wait_log "scrolling capture stitched" 1 30 && note "app: $(grep 'scrolling capture stitched' "$APP_LOG" | tail -1 | cut -c1-300)" || note "no 'scrolling capture stitched' line within 30 s"
  wait_log "screenshot saved" $(( ns + 1 )) 30 && note "app: $(grep 'screenshot saved' "$APP_LOG" | tail -1 | cut -c1-300)" || note "no 'screenshot saved' line within 30 s"
  sleep 1.5
  tstill after_done
  SHOT=$(grep 'screenshot saved' "$APP_LOG" | tail -1 | sed -n 's/.* path=\(.*\)$/\1/p')
  [ -n "$SHOT" ] && [ -f "$SHOT" ] || SHOT=$(ls -t "$PROFILE/export"/*.png 2>/dev/null | head -1)
  if [ -n "$SHOT" ] && [ -f "$SHOT" ]; then cp "$SHOT" "$S/stitched.png"; echo "file: $SHOT" > "$S/shot.txt"; ls -l "$SHOT" >> "$S/shot.txt"; note "stitched image: $SHOT $(imgsize "$S/stitched.png")"
  else echo "no saved image" > "$S/shot.txt"; note "no saved image found"; fi
  ls -lR "$PROFILE/appdata/screenshots" > "$S/appdata-screenshots.txt" 2>&1
  local orig; orig=$(ls -t "$PROFILE/appdata/screenshots"/*.cap/original.png 2>/dev/null | head -1)
  [ -n "$orig" ] && cp "$orig" "$S/original.png"
  # 7. Stop the recording by its shortcut.
  hk $K_STOP stop 4; tstill after_stop
  stop_rec; still s4_finished; wins_note finished
  validate; gaps -1
  excerpt
  grep -nE "scrolling capture|overlay backdrop|grabbed without|controls" "$APP_LOG" | cut -c1-400 > "$S/log-scroll.txt"
  quit_app; kill "$TW_PID" 2>/dev/null
  python3 "$P/i6check.py" "$S" > "$S/i6.txt" 2>&1
  note "$(tail -1 "$S/i6.txt")"
  echo "I6 $(tail -1 "$S/i6.txt")" >> "$SUMMARY"
}

notrun() { mkdir -p "$OUT/$1"; echo "NOT RUN: layout $LAYOUT: $LAYOUT_WHY" | tee "$OUT/$1/verdict.txt"; echo "$1 NOT RUN: layout $LAYOUT: $LAYOUT_WHY" >> "$SUMMARY"; }

: > "$SUMMARY"
for sc in "$@"; do
  # Defaults are run 2's: freeze on, info logs, centre fallback aim, no reference.
  FREEZE=1; LOGSPEC=info; FALLBACK=centre; REF=0
  case $sc in
    I1off|I1offB|I1offC)
      case $sc in I1off) L=A ;; I1offB) L=B ;; I1offC) L=C ;; esac
      layout $L || { notrun "$sc"; continue; }
      FREEZE=0; LOGSPEC="info,cap_gpui::screenshot=debug"; FALLBACK=bar; REF=1
      scenario "$sc"; run_I1 studio $K_STUDIO 2 ;;
    I6)
      layout A || { notrun "$sc"; continue; }
      # The anim window stays up as in every interleave row (floating at the display's top right, clear
      # of the region): without it the screen sits still and the recording gets ~2 s idle gaps (run 1).
      LOGSPEC="info,cap_gpui::screenshot=debug,cap_gpui::overlay_backdrop=debug,cap_gpui::scrolling_capture=debug"
      STEPS=${I6_STEPS:-20}
      scenario I6; run_I6 ;;
    *)
      layout A || { notrun "$sc"; continue; } ;;
  esac
  case $sc in
    I1) scenario I1; run_I1 studio $K_STUDIO 2 ;;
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
teardown_layout
echo "=== summary"; cat "$SUMMARY"
echo done
