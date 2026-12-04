#!/bin/bash
# reliab.sh: long capture loops with randomised sizes; every output checked against the fixture.
# usage: reliab.sh <variant base|all> <count per mode> [modes...]   (default modes: area full prev window aio text)
# Env: SEED (default 1), CHURN=1 (every 50 captures bring another app to the front and back),
#      SAMPLE_EVERY (default 25), SCEN (default copysave).
# Output: $WORK/results.tsv (one row per capture), $WORK/samples.tsv (rss/fds/windows/threads), then
# analyze.py reliab. One app launch per mode: growth is measured across the whole loop.
DIR=$(cd "$(dirname "$0")" && pwd); . "$DIR/lib.sh"
V=$1; N=$2; shift 2
MODES=${*:-area full prev window aio text}
SEED=${SEED:-1}; EVERY=${SAMPLE_EVERY:-25}; SCEN=${SCEN:-copysave}
export EVLOG=$WORK/ev-reliab.log; : > "$EVLOG"
read -r _ DX DY DW DH SCALE <<< "$(main_display)"; export PTS_W=$DW PTS_H=$DH
"$TOOLS/pw" fixture --front > "$WORK/fixture.log" 2>&1 & echo $! > "$WORK/fixture.pid"; sleep 2
# The lines a picker snaps to on this box (Dock, display centre, widgets), read once with the screen quiet.
quiet_screen
SNAP_EDGES_X=$("$TOOLS/pw" snapedges | awk '/^x /{$1=""; print}')
SNAP_EDGES_Y=$("$TOOLS/pw" snapedges | awk '/^y /{$1=""; print}')
echo "snap lines x:$SNAP_EDGES_X y:$SNAP_EDGES_Y" > "$WORK/snap-lines.txt"
[ -f "$WORK/results.tsv" ] || printf 'variant\tmode\tn\tx\ty\tw\th\tverdict\tow\toh\tox\toy\tmatch\tclip\tfaillog\tms\n' > "$WORK/results.tsv"
[ -f "$WORK/samples.tsv" ] || printf 'variant\tmode\tn\trss_kb\tcpu\tfds\twins\tthreads\tfixture\tscreen\tfootprint_mb\n' > "$WORK/samples.tsv"

RANDOM=$SEED
rnd_rect() { # random rect inside the fixture, clear of the text band (top-left) and the card stack (bottom-left)
  local minx=$(( DW * 4 / 10 > 420 ? DW * 4 / 10 : 420 )) miny=$(( DH * 4 / 10 > 400 ? DH * 4 / 10 : 400 ))
  # Keep 110 pt clear at the bottom (the Dock covers ~90 where it does not autohide) and 30 at the right, so
  # an edge never lands within a picker's snap distance of the Dock or the display edge: a snapped edge
  # would read as a wrong size.
  local maxw=$(( DW - minx - 30 )) maxh=$(( DH - miny - 110 ))
  local w h x y tries=0
  while :; do
    w=$(( 40 + RANDOM % (maxw - 40) )); h=$(( 30 + RANDOM % (maxh - 30) ))
    x=$(( minx + RANDOM % (maxw - w + 1) )); y=$(( miny + RANDOM % (maxh - h + 1) ))
    # Redraw a rect with an edge or centre within 9 pt of a snap line (SNAP_EDGES_X/Y): the picker would
    # snap it there and the capture would read as a wrong size.
    clear_of "$x $((x + w)) $((x + w / 2))" "$SNAP_EDGES_X" && clear_of "$y $((y + h)) $((y + h / 2))" "$SNAP_EDGES_Y" && break
    tries=$((tries + 1)); [ $tries -ge 200 ] && break
  done
  echo "$x $y $w $h"
}
clear_of() { # clear_of "<values>" "<snap lines>": no value within 9 pt of any line
  local v e
  for v in $1; do for e in $2; do [ $(( v > e ? v - e : e - v )) -le 9 ] && return 1; done; done
  return 0
}
sample() { # sample <mode> <n>
  quiet_screen
  local fp; fp=$(footprint_mb "$APP_PID")
  local rc; rc=$(ps -o rss=,%cpu= -p "$APP_PID" 2>/dev/null)
  local fds; fds=$(lsof -p "$APP_PID" 2>/dev/null | wc -l | tr -d ' ')
  local wins; wins=$("$TOOLS/pw" wins "$APP_PID" | tr ' ' '/')
  local th; th=$(( $(ps -M -p "$APP_PID" 2>/dev/null | wc -l) - 1 ))
  # Independent of Cap: is the fixture still up, and does the screen itself still show it?
  local fx fpid; fpid=$(cat "$WORK/fixture.pid"); fx=$(kill -0 "$fpid" 2>/dev/null && "$TOOLS/pw" wins "$fpid" | tr ' ' '/' || echo dead)
  local px=$(( DW - 160 )) py=$(( DH / 2 - 40 ))
  $G screencapture -x -R$px,$py,100,60 "$WORK/probe.png" 2>/dev/null
  local scr; scr=$("$PY" "$SP/mac/check_out.py" "$WORK/probe.png" $px $py 100 60 "$SCALE" | awk '{print $1}')
  [ "$scr" != ok ] && cp "$WORK/probe.png" "$WORK/probe-$V-$1-$2.png" && $G screencapture -x "$WORK/probe-full-$V-$1-$2.png"
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$V" "$1" "$2" $(echo $rc | awk '{print $1}') $(echo $rc | awk '{print $2}') "$fds" "$wins" "$th" "$fx" "$scr" "$fp" >> "$WORK/samples.tsv"
}
newest_png() { ls -td "$PROFILE/appdata/screenshots/"*.cap 2>/dev/null | head -1 | sed 's|$|/original.png|'; }

for m in $MODES; do
  case "$V:$m" in base:prev|base:aio|base:text|base:timer) continue;; esac
  quiet_screen
  AIO_STORE=; [ "$m" = aio ] && AIO_STORE="gpui_all_in_one.rememberLastSelection=false"
  app_start "$V" "reliab-$V-$m" "$SCEN" "screenshotCapture.selfTimerSeconds=3" ${AIO_STORE:+"$AIO_STORE"}
  PX=$(( DW / 2 )); PY0=$(( DH / 2 )); [ "$m" = prev ] && { p0=$(picker_count); hotkey 1; wait_picker "$p0"; drag $PX $PY0 $((PX + 300)) $((PY0 + 200)); sleep 2; }
  sample "$m" 0
  for n in $(seq 1 "$N"); do
    read -r x y w h <<< "$(rnd_rect)"
    c0=$(logcount "screenshot captured"); f0=$(logcount "capture failed"); k0=$(grep -c '^.* clip ' "$CLIPLOG")
    t0=$(date +%s)
    case $m in
      area)   p0=$(picker_count); hotkey 1; wait_picker "$p0"; drag "$x" "$y" $((x + w)) $((y + h))
              [ "$V" = base ] && { wait_log "taking a screenshot" $((c0 + 1)) 1 || click_blue_button >/dev/null; } ;;
      full)   hotkey 3; wait_log "taking a screenshot" $((c0 + 1)) 1 || { I click $((DW / 2)) $((DH / 2)) release >/dev/null
              [ "$V" = base ] && { wait_log "taking a screenshot" $((c0 + 1)) 1 || click_blue_button >/dev/null; }; }
              x=0; y=0; w=$DW; h=$DH ;;
      prev)   hotkey 5; x=$PX; y=$PY0; w=300; h=200 ;;
      window) hotkey 2; sleep 0.5; I click $((x + w / 2)) $((y + h / 2)) release >/dev/null
              [ "$V" = base ] && { wait_log "taking a screenshot" $((c0 + 1)) 1 || click_blue_button >/dev/null; } ;;
      aio)    p0=$(picker_count); hotkey 4; wait_picker "$p0"; drag "$x" "$y" $((x + w)) $((y + h)); sleep 0.2; I key 0 "" release >/dev/null ;;
      text)   echo none | pbcopy; hotkey 8; sleep 0.5; drag 40 80 840 380 ;;
    esac
    if [ "$m" = text ]; then
      ok=miss; for _ in $(seq 1 60); do pbpaste 2>/dev/null | grep -qi "quick brown" && { ok=ok; break; }; sleep 0.1; done
      verdict=$([ $ok = ok ] && echo ok || echo nofile); out="- - - - -"; clip=$ok
    else
      if wait_log "screenshot captured" $((c0 + 1)) 10; then
        png=$(newest_png)
        if [ "$m" = window ]; then out=$("$PY" "$SP/mac/check_out.py" "$png"); else out=$("$PY" "$SP/mac/check_out.py" "$png" "$x" "$y" "$w" "$h" "$SCALE"); fi
        verdict=${out%% *}; out=${out#* }
        # window shots carry their own background and shadow: the fixture does not decode there.
        [ "$m" = window ] && [ "$verdict" = nofixture ] && verdict=ok
      else
        verdict=nofile; out="- - - - -"
      fi
      sleep 0.6
      clip=$([ "$(grep -c '^.* clip ' "$CLIPLOG")" -gt "$k0" ] && echo ok || echo miss)
      case $SCEN in copy*) ;; *) clip=-;; esac
    fi
    fl=$([ "$(logcount "capture failed")" -gt "$f0" ] && echo 1 || echo 0)
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$V" "$m" "$n" "$x" "$y" "$w" "$h" "$verdict" "$(echo $out | tr ' ' '\t')" "$clip	$fl	$(( $(date +%s) - t0 ))" >> "$WORK/results.tsv"
    [ "$verdict" != ok ] && cp "$(newest_png 2>/dev/null)" "$WORK/bad-$V-$m-$n.png" 2>/dev/null
    I key 53 "" esc >/dev/null; sleep 0.25
    [ $((n % EVERY)) = 0 ] && sample "$m" "$n"
    if [ "${CHURN:-0}" = 1 ] && [ $((n % 50)) = 0 ]; then open -a Calculator; sleep 1.5; killall Calculator 2>/dev/null; sleep 0.5; fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "app died at $m $n"; printf '%s\t%s\t%s\tCRASH\n' "$V" "$m" "$n" >> "$WORK/results.tsv"; break; }
  done
  sample "$m" "$N"
  app_stop
done
kill "$(cat "$WORK/fixture.pid")" 2>/dev/null
"$PY" "$SP/mac/analyze.py" reliab "$WORK" | tee "$WORK/reliab.md"
