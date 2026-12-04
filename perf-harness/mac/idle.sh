#!/bin/bash
# idle.sh: what Cap costs while it just sits there, with N cards and P pins on screen.
# usage: idle.sh [cards=5] [pins=3] [seconds=60] [variants="base all"]
# States sampled (each for <seconds>, CPU from cumulative CPU time every 5 s):
#   fresh      launched, main window closed, nothing else
#   cards      after <cards> area captures (combined: screenshot cards; base: the capture stack)
#   pins       combined only: plus <pins> pinned screenshots (cmd+alt+P pins the last capture)
# Output: $WORK/idle-<variant>-<state>.tsv, then analyze.py idle.
DIR=$(cd "$(dirname "$0")" && pwd); . "$DIR/lib.sh"
CARDS=${1:-5}; PINS=${2:-3}; SECS=${3:-60}; VARIANTS=${4:-base all}
export EVLOG=$WORK/ev-idle.log; : > "$EVLOG"
read -r _ DX DY DW DH SCALE <<< "$(main_display)"; export PTS_W=$DW
"$TOOLS/pw" fixture --front > "$WORK/fixture.log" 2>&1 & echo $! > "$WORK/fixture.pid"; sleep 2

cputime() { ps -o time= -p "$APP_PID" | awk -F: '{ if (NF==3) print $1*3600+$2*60+$3; else print $1*60+$2 }'; }
measure() { # measure <state>
  local f=$WORK/idle-$V-$1.tsv; printf 't\tcpu\trss_kb\twins\tfootprint_mb\n' > "$f"
  sleep 5
  local c0 t0 c1 t1; c0=$(cputime); t0=$("$TOOLS/pw" wall | awk '{print $2}')
  for _ in $(seq 1 $((SECS / 5))); do
    sleep 5
    c1=$(cputime); t1=$("$TOOLS/pw" wall | awk '{print $2}')
    printf '%s\t%s\t%s\t%s\t%s\n' "$t1" "$(echo "$c0 $c1 $t0 $t1" | awk '{printf "%.3f", ($2-$1)/($4-$3)*100}')" \
      "$(ps -o rss= -p "$APP_PID" | tr -d ' ')" "$("$TOOLS/pw" wins "$APP_PID" | tr ' ' '/')" "$(footprint_mb "$APP_PID")" >> "$f"
    c0=$c1; t0=$t1
  done
}

for V in $VARIANTS; do
  quiet_screen
  app_start "$V" "idle-$V" copy
  measure fresh
  for i in $(seq 1 "$CARDS"); do
    c0=$(logcount "screenshot captured")
    hotkey 1; sleep 0.7; drag $((DW / 2 - 200 + i * 10)) $((DH / 2 - 100 + i * 10)) $((DW / 2 + 100 + i * 10)) $((DH / 2 + 100 + i * 10))
    [ "$V" = base ] && { wait_log "taking a screenshot" $((c0 + 1)) 1 || click_blue_button >/dev/null; }
    wait_log "screenshot captured" $((c0 + 1)) 10; sleep 1
    I move $((DW - 40)) 40 park >/dev/null
  done
  sleep 2
  measure cards
  if [ "$V" = all ]; then
    for i in $(seq 1 "$PINS"); do hotkey p; sleep 1; done
    I move $((DW - 40)) 40 park >/dev/null
    measure pins
  fi
  app_stop
done
kill "$(cat "$WORK/fixture.pid")" 2>/dev/null
"$PY" "$SP/mac/analyze.py" idle "$WORK" | tee "$WORK/idle.md"
