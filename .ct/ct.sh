#!/usr/bin/env bash
# ct.sh <os linux|windows|mac> <out> <"tag=bin ..."> [part regex]: builder CT's real-app proof for
# two Notes fixes. Every launch is the real app with a scratch profile, signed in as Cap Pro
# against a local stub (stub.py), Notes opened by its own debug hooks, input through the window.
#   update: "Transcript updated . Update notes" on an edited and on an unedited summary (#4640)
#   recover: a meeting whose doc.json is cut short, with and without a summary (#4642)
#   same: screens neither change touches, for a base vs head pixel compare
set -u
OS=$1; OUT=$2; BINS=$3; PARTS=${4:-.}
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT/shots" "$OUT/logs" "$OUT/files"
RES=$OUT/result.txt
note() { echo "$*" | tee -a "$RES"; }
wait_line() { local i=0; while [ $i -lt $(( $3 * 10 )) ]; do grep -qaE "$2" $1 2>/dev/null && return 0; sleep 0.1; i=$((i + 1)); done; return 1; }
PY=python3; [ "$OS" = windows ] && PY=python
winp() { if [ "$OS" = windows ]; then cygpath -w "$1"; else printf '%s' "$1"; fi; }
if [ "$OS" = windows ]; then W_HERE=$(cygpath -w "$HERE"); fi
psw() { powershell -NoProfile -ExecutionPolicy Bypass -File "$W_HERE\\win.ps1" "$@" | tr -d '\r'; }
fx() { $PY "$HERE/fx.py" "$@"; }
PORT=8933
SIZE="size:1000x700,wait:700"
bin_of() { for pair in $BINS; do [ "${pair%%=*}" = "$1" ] && echo "${pair#*=}"; done; }

P=""; AP=""; S=""; STUB=""; LOG=""; WID=""
launch() { # <tag> <data dir> <state> <name>
  local TAG=$1 D=$2 STATE=$3 NAME=$4
  local BIN; BIN=$(bin_of "$TAG")
  LOG=$OUT/logs/$NAME.log; STUB=$OUT/logs/$NAME.stub.jsonl
  : > "$STUB"
  $PY "$HERE/stub.py" $PORT "$(winp "$STUB")" short > /dev/null 2>&1 &
  S=$!
  sleep 0.5
  local general="\"hasCompletedOnboarding\":true,\"hasCompletedStartup\":true,\"enableNotifications\":false,\"enableTelemetry\":false,\"recordingCountdown\":0,\"serverUrl\":\"http://127.0.0.1:$PORT\""
  local auth=",\"auth\":{\"secret\":{\"api_key\":\"ct-test-key\"},\"user_id\":\"cttestuser0001\",\"plan\":{\"upgraded\":true,\"manual\":false,\"last_checked\":$(date +%s)},\"organizations\":[]}"
  printf '%s' "{\"general_settings\":{$general}$auth}" > "$D/store"
  local -a extra=(CAP_GPUI_DOCS_OPEN=1 "CAP_GPUI_DOCS_STATE=$STATE" CAP_GPUI_TEST_SERVER_IS_CAP=1)
  [ -n "${SEED_COUNT:-}" ] && extra+=("CAP_GPUI_DOCS_SEED=$SEED_COUNT")
  [ "$OS" = linux ] && extra+=(BROWSER=/bin/true)
  env HOME="$D/home" CAP_GPUI_APP_DATA_DIR="$(winp "$D")" CAP_GPUI_RECORDINGS_DIR="$(winp "$D/rec")" \
    CAP_GPUI_LOG_DIR="$(winp "$D/logs")" CAP_GPUI_TAURI_STORE="$(winp "$D/store")" CAP_GPUI_NO_TRAY=1 \
    CAP_GPUI_LOCALE=en NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    RUST_LOG=warn,cap_gpui=info "${extra[@]}" "$BIN" < /dev/null > "$LOG" 2>&1 &
  P=$!
  sleep 1
  if [ "$OS" = windows ]; then AP=$(cat /proc/$P/winpid 2>/dev/null); else AP=$P; fi
  if ! wait_line "$LOG" "DOCS READY" 120; then note "$NAME never ready"; return 1; fi
  sleep 1.5
  if [ "$OS" = linux ]; then WID=$(xdotool search --onlyvisible --name "^Cap Notes\$" 2> /dev/null | tail -1); fi
  return 0
}

stop() {
  if [ "$OS" = windows ]; then taskkill //F //PID "$AP" > /dev/null 2>&1; fi
  kill "$P" 2> /dev/null; sleep 1; kill -9 "$P" 2> /dev/null; wait "$P" 2> /dev/null
  kill "$S" 2> /dev/null; wait "$S" 2> /dev/null
  P=""; AP=""; S=""
}

SCALE=1
wshot() { # <name>: the window only, window points * SCALE
  local f=$OUT/shots/$1.png
  case "$OS" in
    linux) import -window "$WID" "$f" 2> /dev/null ;;
    windows)
      psw -Mode grab -AppPid "$AP" -Out "$(cygpath -w "$f")" >> "$OUT/shot-errors.txt" 2>&1
      psw -Mode union -AppPid "$AP" -Out "$(cygpath -w "$OUT/shots/$1-all.png")" >> "$OUT/shot-errors.txt" 2>&1 ;;
    mac)
      screencapture -x "$OUT/shots/$1-full.png" 2>> "$OUT/shot-errors.txt"
      local fr; fr=$("$HERE/winframe" "$AP")
      read -r x y w h dw <<< "$fr"
      local full_w; full_w=$($PY -c "from PIL import Image; print(Image.open('$OUT/shots/$1-full.png').width)")
      SCALE=$($PY -c "print($full_w / $dw)")
      fx crop "$OUT/shots/$1-full.png" "$f" "$x" "$y" "$w" "$h" "$SCALE" ;;
  esac
  [ "$OS" != mac ] && SCALE=$($PY -c "from PIL import Image; print(Image.open('$f').width / 1000)")
}

prompt_up() {
  case "$OS" in
    windows) [ "$(psw -Mode dialog -AppPid "$AP")" = dialog ] ;;
    mac) "$HERE/axpress" "pid:$AP" list 2> /dev/null | tee -a "$OUT/logs/ax.txt" | grep -qE "AXButton Replace|AXSheet" ;;
    linux) wshot _probe; fx white "$OUT/shots/_probe.png" "$SCALE" > /dev/null 2>&1 ;;
  esac
}

answer() { # replace|cancel
  case "$OS" in
    windows) psw -Mode answer -AppPid "$AP" -Button "$([ "$1" = replace ] && echo 1 || echo 2)" | tee -a "$RES" ;;
    mac)
      local title=Cancel; [ "$1" = replace ] && title=Replace
      if ! "$HERE/axpress" "pid:$AP" "$title" exact 2>&1 | tee -a "$RES" | grep -q "press 0"; then
        "$HERE/winframe" key "$AP" "$([ "$1" = replace ] && echo return || echo escape)" | tee -a "$RES"
      fi ;;
    linux)
      wshot _prompt
      local b; b=$(fx white "$OUT/shots/_prompt.png" "$SCALE")
      note "fallback prompt buttons $b"
      local rx ry cx cy; read -r rx ry cx cy _ <<< "$b"
      if [ "$1" = replace ]; then xdotool mousemove --window "$WID" "$rx" "$ry" click 1; else xdotool mousemove --window "$WID" "$cx" "$cy" click 1; fi ;;
  esac
}

record() { # <label> <root> <id>
  local line; line=$(fx info "$2" "$3")
  note "  $1: $line"
  cp "$2/$3/doc.json" "$OUT/files/$1.doc.json" 2> /dev/null
  cp "$2/$3/enhanced.json" "$OUT/files/$1.enhanced.json" 2> /dev/null
}

notes_posts() { grep -c '"/api/desktop/meetings/notes"' "$STUB" 2> /dev/null || echo 0; }

prep() { # <dest>: a fresh scratch profile holding the seeded library
  local D; D=$(mktemp -d)
  mkdir -p "$D/home" "$D/rec" "$D/logs" "$D/meetings"
  cp -R "$SEEDLIB" "$D/documents"
  echo '{"enabled": true, "setupCompleted": true, "notifications": {"scheduled": false, "detected": false, "leadSecs": 120}, "transcription": {"engine": "local", "live": true}}' > "$D/meetings/settings.json"
  echo "$D"
}

# One library for every build, seeded once by the base build.
SEEDD=$(mktemp -d); mkdir -p "$SEEDD/home" "$SEEDD/rec" "$SEEDD/logs" "$SEEDD/meetings"
echo '{"enabled": true, "setupCompleted": true, "notifications": {"scheduled": false, "detected": false, "leadSecs": 120}, "transcription": {"engine": "local", "live": true}}' > "$SEEDD/meetings/settings.json"
SEED_COUNT=24 launch h4640 "$SEEDD" "$SIZE" seed && stop || { stop; note "seed failed"; exit 1; }
SEEDLIB=$SEEDD/documents
find "$SEEDLIB" -name ".seeded" -delete
M=$(fx pick "$SEEDLIB" enhanced); C=$(fx pick "$SEEDLIB" plain)
note "seeded: meeting with summary $M, meeting without summary $C"

update_case() { # <tag> <E|U>
  local A=$1 X=$2 D; D=$(prep)
  local L=$D/documents N=$A-$X
  note "== update $N"
  launch "$A" "$D" "$SIZE,select:$M,wait:1800" "$N-0" && wshot "$N-0-noline"; stop
  fx stale "$L" "$M"; [ "$X" = E ] && fx edit "$L" "$M"
  record "$N-before" "$L" "$M"
  launch "$A" "$D" "$SIZE,select:$M,wait:1800" "$N-1" && wshot "$N-1-line"; stop
  local at; at=$(fx pill "$OUT/shots/$N-0-noline.png" "$OUT/shots/$N-1-line.png" "$SCALE")
  # Read off the line shots (round 2) where the diff locator can't find the band.
  [ "$OS" = mac ] && at=""  # gate064: on macOS the diff band lands on the edited summary, use the shot position
  if [ -z "$at" ]; then case "$OS" in windows) at="731 615 from-shot" ;; mac) at="740 615 from-shot" ;; esac; fi
  note "  Update notes at $at"
  local cx cy; read -r cx cy _ <<< "$at"
  [ -z "$cx" ] && { note "  no pill"; return; }
  local CLICK="$SIZE,select:$M,wait:1800,click:${cx}x${cy},wait:1200"
  if [ "$X" = E ] && [ "$A" != base ]; then
    launch "$A" "$D" "$CLICK" "$N-2"
    wshot "$N-2-prompt"
    if prompt_up; then note "  prompt after click: yes"; else note "  prompt after click: NO"; fi
    answer cancel; sleep 3
    wshot "$N-3-cancelled"
    note "  cancel: notes requests=$(notes_posts) prompt still up: $(prompt_up && echo yes || echo no)"
    stop
    record "$N-after-cancel" "$L" "$M"
    launch "$A" "$D" "$CLICK" "$N-4"
    wshot "$N-4-prompt"
    if prompt_up; then note "  prompt after second click: yes"; else note "  prompt after second click: NO"; fi
    answer replace
    if wait_line "$STUB" notes_done 40; then note "  replace: notes written (requests=$(notes_posts))"; else note "  replace: no notes"; fi
    sleep 3
    wshot "$N-5-replaced"; stop
    record "$N-after-replace" "$L" "$M"
  else
    launch "$A" "$D" "$CLICK" "$N-2"
    wshot "$N-2-clicked"
    if prompt_up; then note "  prompt after click: YES"; answer cancel; else note "  prompt after click: no"; fi
    if wait_line "$STUB" notes_done 40; then note "  notes written (requests=$(notes_posts))"; else note "  no notes"; fi
    sleep 3
    wshot "$N-3-written"; stop
    record "$N-after" "$L" "$M"
  fi
  find "$D" -delete 2> /dev/null
}

recover_case() { # <tag>
  local A=$1 D; D=$(prep)
  local L=$D/documents N=$A-R
  note "== recover $A"
  launch "$A" "$D" "$SIZE,select:$M,wait:1800" "$N-0" && wshot "$N-0-healthy"; stop
  record "$N-before" "$L" "$M"
  fx damage "$L" "$M"; fx damage "$L" "$C"
  launch "$A" "$D" "$SIZE,select:$M,wait:2500" "$N-1" && wshot "$N-1-damaged-open"; stop
  record "$N-after-open" "$L" "$M"
  launch "$A" "$D" "$SIZE,select:$M,wait:1800,focus_title,key:z->z,key:z->z,wait:3000" "$N-2" && wshot "$N-2-saved"; stop
  record "$N-after-save" "$L" "$M"
  launch "$A" "$D" "$SIZE,select:$M,wait:1800" "$N-3" && wshot "$N-3-reopened"; stop
  record "$N-reopened" "$L" "$M"
  note "== recover control (no summary) $A"
  record "$A-C-before" "$L" "$C"
  launch "$A" "$D" "$SIZE,select:$C,wait:1800,focus_title,key:z->z,key:z->z,wait:3000" "$A-C-1" && wshot "$A-C-1-saved"; stop
  record "$A-C-after-save" "$L" "$C"
  launch "$A" "$D" "$SIZE,select:$C,wait:1800" "$A-C-2" && wshot "$A-C-2-reopened"; stop
  record "$A-C-reopened" "$L" "$C"
  find "$D" -delete 2> /dev/null
}

same_case() { # <tag>: home and an ordinary meeting page, nothing either fix touches
  local A=$1 D; D=$(prep)
  launch "$A" "$D" "$SIZE,select:$M,wait:1800" "$A-S-1" && wshot "$A-S-meeting"; stop
  launch "$A" "$D" "$SIZE,home,wait:1500" "$A-S-2" && wshot "$A-S-home"; stop
  find "$D" -delete 2> /dev/null
}

echo same | grep -qE "$PARTS" && for A in base h4640 h4642; do same_case "$A"; done
echo update | grep -qE "$PARTS" && for A in h4640; do for X in E U; do update_case "$A" "$X"; done; done
echo recover | grep -qE "$PARTS" && for A in h4642; do recover_case "$A"; done
if echo same | grep -qE "$PARTS"; then
  for s in S-meeting S-home; do
    for A in h4640 h4642; do note "pixels base vs $A $s: $(fx diff "$OUT/shots/base-$s.png" "$OUT/shots/$A-$s.png")"; done
  done
fi
note "done"
