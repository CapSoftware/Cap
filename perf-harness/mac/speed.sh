#!/bin/bash
# speed.sh: interleaved base vs combined timing runs on one Mac.
# usage: speed.sh [rounds=5] [per_block=4] [modes...]     env VARIANTS="base" or "all" runs one variant only
# Modes: area window full prev timer aio text editor scroll   (base runs area window full editor only)
# Each block = one fresh app launch + one profile + per_block captures of one mode (the first is
# "cold"). Rounds alternate which variant goes first (ABBA), so drift and thermal state hit both.
# Output: $WORK/ev.log (inp events, mach clock), $WORK/<tag>.{app,win,clip}.log, $WORK/blocks.tsv.
# Then: $PY $SP/mac/analyze.py speed $WORK
DIR=$(cd "$(dirname "$0")" && pwd); . "$DIR/lib.sh"
ROUNDS=${1:-5}; PER=${2:-4}; shift 2 2>/dev/null || shift $#
MODES=${*:-area window full prev timer aio text editor}
export EVLOG=$WORK/ev.log; : > "$EVLOG"
read -r _ DX DY DW DH SCALE <<< "$(main_display)"; export PTS_W=$DW
echo "display ${DW}x${DH} scale $SCALE; rounds $ROUNDS x $PER; modes $MODES" | tee "$WORK/README.txt"
"$TOOLS/pw" fixture --front > "$WORK/fixture.log" 2>&1 & echo $! > "$WORK/fixture.pid"; sleep 2

cal() { echo "$("$TOOLS/pw" wall | awk '{print $1" CAL "$2}')" >> "$EVLOG"; }
mark() { I mark "$@" >/dev/null; }

# Rects inside the fixture, away from the text band (top-left) and the menu bar; i varies them.
rect() { # rect <i> -> x0 y0 x1 y1
  local i=$1; local w=$(( 200 + (i * 137) % 500 )) h=$(( 150 + (i * 89) % 350 ))
  local x=$(( DW / 2 - 100 + (i * 53) % 300 )) y=$(( DH / 2 - 80 + (i * 41) % 200 ))
  [ $((x + w)) -gt $((DW - 10)) ] && x=$(( DW - 10 - w )); [ $((y + h)) -gt $((DH - 10)) ] && y=$(( DH - 10 - h ))
  echo "$x $y $((x + w)) $((y + h))"
}

# Base pickers ask for a confirm click; the combined picker captures on release.
confirm_if_needed() { # <captures before>
  local before=$1
  wait_log "taking a screenshot" $(( before + 1 )) 1 && return
  [ "$V" = base ] && { click_blue_button >/dev/null || I click $((DW / 2)) $((DH / 2)) confirm_center >/dev/null; }
}

capture_one() { # capture_one <mode> <i>
  local m=$1 i=$2 n c0; n=$(logcount "taking a screenshot"); c0=$(logcount "screenshot captured")
  set -- $(rect "$i")
  case $m in
    area)   hotkey 1; sleep 0.8; drag "$1" "$2" "$3" "$4"; confirm_if_needed "$n" ;;
    window) hotkey 2; sleep 0.8; I move $((DW / 2 + i)) $((DH / 2)) hover >/dev/null; sleep 0.4
            I click $((DW / 2 + i)) $((DH / 2)) release >/dev/null; confirm_if_needed "$n" ;;
    full)   hotkey 3; wait_log "taking a screenshot" $((n + 1)) 1 || { I click $((DW / 2)) $((DH / 2)) release >/dev/null; confirm_if_needed "$n"; } ;;
    prev)   hotkey 5 ;;
    timer)  hotkey 6; sleep 0.8; drag "$1" "$2" "$3" "$4"; wait_log "self-timer fired" $(( $(logcount "self-timer fired") + 1 )) 15 ;;
    aio)    hotkey 4; sleep 0.9; drag "$1" "$2" "$3" "$4"; sleep 0.3; I key 0 "" release >/dev/null ;;
    text)   hotkey 8; sleep 0.8; drag 40 80 840 380 ;;
    editor) hotkey 1; sleep 0.8; drag "$1" "$2" "$3" "$4"; confirm_if_needed "$n"
            wait_log "screenshot captured" $((c0 + 1)) 8; sleep 3
            I key 1 cmd save_key >/dev/null; sleep 3
            I key 13 cmd close_editor >/dev/null ;;
  esac
  if [ "$m" = text ]; then sleep 3; else wait_log "screenshot captured" $((c0 + 1)) 10; sleep 2.2; fi
  I key 53 "" esc_cleanup >/dev/null; sleep 0.4
}

run_block() { # run_block <variant> <mode> <round>
  V=$1; local m=$2 r=$3 tag="$1-$2-r$3" scen=copysave
  [ "$m" = editor ] && scen=editor
  AIO_STORE=; [ "$m" = aio ] && AIO_STORE="gpui_all_in_one.rememberLastSelection=false"
  app_start "$V" "$tag" "$scen" "screenshotCapture.selfTimerSeconds=3" ${AIO_STORE:+"$AIO_STORE"}
  # First painted frames: only this app's windows, one line per new frame (analyze.py *_first_paint).
  "$TOOLS/paint" "$WORK/$tag.paint.log" "$APP_PID" 3600 & local paint_pid=$!; sleep 0.5
  cal
  if [ "$m" = prev ]; then mark setup prev; capture_one area 0; fi
  for i in $(seq 1 "$PER"); do
    mark trial "$V" "$m" "$r" "$i" "$tag"
    capture_one "$m" "$i"
  done
  cal
  printf '%s\t%s\t%s\t%s\t%s\n' "$tag" "$V" "$m" "$r" "$APP_PID" >> "$WORK/blocks.tsv"
  kill "$paint_pid" 2>/dev/null
  app_stop
}

for r in $(seq 1 "$ROUNDS"); do
  if [ $((r % 2)) = 1 ]; then ORDER="base all"; else ORDER="all base"; fi
  # VARIANTS=base (stored baseline) or VARIANTS=all (a head against it): run only those, measured once.
  [ -n "${VARIANTS:-}" ] && ORDER=$VARIANTS
  for m in $MODES; do
    for V in $ORDER; do
      case "$V:$m" in base:prev|base:timer|base:aio|base:text|base:scroll) continue;; esac
      echo "$(date -u +%H:%M:%S) round $r $V $m"; quiet_screen
      run_block "$V" "$m" "$r"
    done
  done
done
kill "$(cat "$WORK/fixture.pid")" 2>/dev/null
"$PY" "$SP/mac/analyze.py" speed "$WORK" | tee "$WORK/speed.md"
