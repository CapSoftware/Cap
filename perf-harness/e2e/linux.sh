#!/bin/bash
# linux.sh <cap-gpui binary> <out dir>: end-to-end screenshot run on X11 (Xvfb + openbox), one
# fresh launch per step on one shared profile, so history and Previous Area see earlier captures.
# Entry points use CAP_GPUI_AUTO_HOTKEY (the same dispatch a shortcut runs); drags and clicks are
# real XTest input through xdotool. Card / history steps use their debug harness hooks.
# Needs: DISPLAY with a window manager, xdotool, imagemagick (import), python3 + Pillow, xterm.
set -uo pipefail
BIN=$1; OUT=$2; HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd)
P=$OUT/profile; rm -rf "$P"; mkdir -p "$P/appdata" "$P/recordings" "$P/export"
RES=$OUT/e2e.tsv; printf 'step\tverdict\tchecks\terrors\n' > "$RES"
read -r SW SH < <(xdpyinfo | awk '/dimensions:/{split($2,a,"x"); print a[1], a[2]}')
echo "display ${SW}x${SH}" | tee "$OUT/run.log"
# A known window for Window mode: an xterm at a fixed place.
xterm -geometry 100x30+300+200 -bg white -fg black -e 'echo screenshot window target; sleep 100000' & XT=$!
sleep 2

store() { python3 "$HERE/steps.py" store "$P/store" "screenshot_output.exportPath=\"$P/export\"" "$@"; }
launch() { # launch <step> [env...]
  STEP=$1; shift; LOG=$OUT/$STEP.log; touch "$P/.launched"
  env CAP_GPUI_APP_DATA_DIR="$P/appdata" CAP_GPUI_TAURI_STORE="$P/store" CAP_GPUI_RECORDINGS_DIR="$P/recordings" \
    RUST_LOG=info NO_COLOR=1 "$@" "$BIN" > "$LOG" 2>&1 &
  APP=$!; echo "$APP" > "$OUT/app.pid"
}
stop() { kill "$APP" 2>/dev/null; sleep 1; kill -9 "$APP" 2>/dev/null; wait "$APP" 2>/dev/null; }
shot() { import -window root "$OUT/$1.png" 2>/dev/null; }
drag() { xdotool mousemove "$1" "$2" mousedown 1; for s in 1 2 3 4 5 6 7 8; do xdotool mousemove $(( $1 + ($3 - $1) * s / 8 )) $(( $2 + ($4 - $2) * s / 8 )); sleep 0.02; done; sleep 0.1; xdotool mouseup 1; }
check() { python3 "$HERE/steps.py" check "$STEP" "$P" "$LOG" "$@" | tee -a "$RES"; }
waitlog() { for _ in $(seq 1 $(( ${2:-10} * 10 ))); do grep -q "$1" "$LOG" && return 0; sleep 0.1; done; return 1; }

# 1. Fullscreen: shortcut -> capture -> bundle + export + card.
store; launch full CAP_GPUI_AUTO_HOTKEY=screenshotDisplay
waitlog "screenshot captured" 20; sleep 2; shot full-card; stop
check bundle file:png size:${SW}x${SH} "log:screenshot captured" "log:screenshot saved"

# 2. Area: shortcut -> picker -> real drag 400x300 -> capture.
store; launch area CAP_GPUI_AUTO_HOTKEY=screenshotArea
sleep 4; shot area-picker; drag 600 300 1000 600; waitlog "screenshot captured" 10; sleep 2; shot area-card; stop
check file:png size:400x300~6 "log:screenshot captured"

# 3. Previous Area (needs step 2's area).
store; launch prev CAP_GPUI_AUTO_HOTKEY=screenshotPreviousArea
waitlog "screenshot captured" 12; sleep 1; stop
check file:png size:400x300~6 "log:screenshot captured"

# 4. Window: shortcut -> hover the xterm -> click.
store; launch window CAP_GPUI_AUTO_HOTKEY=screenshotWindow
sleep 4; xdotool mousemove 500 350; sleep 0.6; shot window-picker; xdotool click 1; waitlog "screenshot captured" 10; sleep 2; stop
check file:png "log:screenshot captured"

# 5. Self-timer (Linux may report it unavailable; that is a pass only if it says so cleanly).
store "screenshotCapture.selfTimerSeconds=3"; launch timer CAP_GPUI_AUTO_HOTKEY=screenshotSelfTimer
sleep 4; drag 600 300 900 500; sleep 1; shot timer-countdown; waitlog "screenshot captured" 8; sleep 2; stop
if grep -q "self-timer is not available\|action not in this build action=SelfTimer" "$LOG"; then printf 'timer\tN/A\tnot available on this platform\t\n' | tee -a "$RES"; else check file:png "log:self-timer fired"; fi

# 6. All-In-One: shortcut -> drag -> A (area).
store; launch aio CAP_GPUI_AUTO_HOTKEY=screenshotAllInOne
sleep 4; shot aio-hud; drag 600 300 1000 600; sleep 0.5; xdotool key a; waitlog "screenshot captured" 8; sleep 2; stop
check "log:All-In-One opened" file:png

# 7. Text, Scrolling: record availability.
store; launch text CAP_GPUI_AUTO_HOTKEY=screenshotText; sleep 4; drag 300 200 900 300; sleep 4; shot text; stop
printf 'text\tINFO\t%s\t\n' "$(grep -oE 'capture text[^"]{0,60}' "$LOG" | tail -2 | tr '\n' ' ')" | tee -a "$RES"
store; launch scroll CAP_GPUI_AUTO_HOTKEY=screenshotScrolling; sleep 4; shot scroll; stop
printf 'scrolling\tINFO\t%s\t\n' "$(grep -oE 'scrolling capture[^"]{0,60}' "$LOG" | tail -2 | tr '\n' ' ')" | tee -a "$RES"

# 8. Card actions (debug hook): capture, then copy, save, close, restore through the card.
store "screenshot_after_capture.save=false"
launch card CAP_GPUI_AUTO_HOTKEY=screenshotDisplay "CAP_GPUI_AUTO_SCREENSHOT_CARD=hover,save,wait,restore,wait,key:copy,wait"
sleep 14; shot card-after; stop
check "log:screenshot card auto action" file:png

# 9. Pin the newest capture; drive it through its own steps and log its frame.
NEWEST=$(ls -td "$P/appdata/screenshots/"*.cap | head -1)/original.png
store; launch pin CAP_GPUI_AUTO_PIN="$NEWEST" CAP_GPUI_AUTO_PIN_STEPS="log;wait:500;log" CAP_GPUI_AUTO_PIN_LOG="$OUT/pin.log"
sleep 6; shot pin; stop
if grep -q "pinned screenshots are not available\|action not in this build" "$LOG"; then printf 'pin\tN/A\tnot available on this platform\t\n' | tee -a "$RES"; else check "log:screenshot pinned"; fi

# 10. History: open it with everything captured so far.
store; launch history CAP_GPUI_AUTO_HOTKEY=openCaptureHistory; sleep 5; shot history; stop
check "log:capture history opened"

# 11. Editor: open the newest capture, save with Ctrl+S.
store; launch editor CAP_GPUI_AUTO_SCREENSHOT_EDITOR=1; sleep 8; shot editor; xdotool key ctrl+s; sleep 3; shot editor-saved; stop
check "nolog:screenshot render failed"

# 12. Output settings: JPEG, WebP, 1x + border + name template, each from a fullscreen capture.
for spec in "jpeg:jpg" "webp:webp"; do
  fmt=${spec%%:*}; ext=${spec##*:}
  store "screenshot_output.fileFormat=\"$fmt\"" "screenshot_output.jpegQuality=80"
  launch "out-$fmt" CAP_GPUI_AUTO_HOTKEY=screenshotDisplay; waitlog "screenshot saved" 20; sleep 1; stop
  check file:$ext "log:screenshot saved"
done
store "screenshot_output.addBorder=true" "screenshot_output.fileNameTemplate=\"e2e %y-%m-%d %H.%M.%S\""
launch out-border CAP_GPUI_AUTO_HOTKEY=screenshotDisplay; waitlog "screenshot saved" 20; sleep 1; stop
check file:png border name:e2e\ 20 size:$((SW + 2))x$((SH + 2))~0
ls "$P/export" > "$OUT/export-files.txt"

kill "$XT" 2>/dev/null
echo; column -t -s $'\t' "$RES" | tee "$OUT/e2e.txt"
