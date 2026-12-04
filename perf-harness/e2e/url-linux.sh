#!/bin/bash
# url-linux.sh <cap-gpui binary> <out dir>: every cap-desktop://screenshot/<name> URL on X11
# (Xvfb + openbox), opened through xdg-open and a desktop entry that handles x-scheme-handler/
# cap-desktop the way an installed package does. Each step launches Cap fresh on one shared
# profile, waits for it, opens the URL (the new process forwards it to the running one), then
# checks the routing log line and the picker or capture. Drags and clicks are XTest via xdotool.
set -uo pipefail
BIN=$1; OUT=$2; HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"; OUT=$(cd "$OUT" && pwd)
P=$OUT/profile; rm -rf "$P"; mkdir -p "$P/appdata" "$P/recordings" "$P/export"
RES=$OUT/e2e.tsv; printf 'step\tverdict\tchecks\terrors\n' > "$RES"
read -r SW SH < <(xdpyinfo | awk '/dimensions:/{split($2,a,"x"); print a[1], a[2]}')
echo "display ${SW}x${SH}" | tee "$OUT/run.log"

# The URL handler, as a package installs it.
APPS=$HOME/.local/share/applications; mkdir -p "$APPS"
printf '[Desktop Entry]\nType=Application\nName=Cap URL test\nExec=%s %%u\nMimeType=x-scheme-handler/cap-desktop;\nNoDisplay=true\n' "$BIN" > "$APPS/cap-url-test.desktop"
update-desktop-database "$APPS" 2>/dev/null || true
xdg-mime default cap-url-test.desktop x-scheme-handler/cap-desktop
echo "handler: $(xdg-mime query default x-scheme-handler/cap-desktop)" | tee -a "$OUT/run.log"

xterm -geometry 100x30+300+200 -bg white -fg black -e 'echo screenshot window target; sleep 100000' & XT=$!
sleep 2

export CAP_GPUI_APP_DATA_DIR="$P/appdata" CAP_GPUI_TAURI_STORE="$P/store" CAP_GPUI_RECORDINGS_DIR="$P/recordings" RUST_LOG=info NO_COLOR=1
store() { python3 "$HERE/steps.py" store "$P/store" "screenshot_output.exportPath=\"$P/export\"" "$@"; }
launch() { STEP=$1; LOG=$OUT/$STEP.log; touch "$P/.launched"; "$BIN" > "$LOG" 2>&1 & APP=$!; sleep 7; }
url() { echo "$(date +%T) $STEP xdg-open $1" >> "$OUT/run.log"; xdg-open "$1" >> "$OUT/$STEP.opener.log" 2>&1; }
stop() { kill "$APP" 2>/dev/null; sleep 1; kill -9 "$APP" 2>/dev/null; wait "$APP" 2>/dev/null; }
shot() { import -window root "$OUT/$1.png" 2>/dev/null; }
drag() { xdotool mousemove "$1" "$2" mousedown 1; for s in 1 2 3 4 5 6 7 8; do xdotool mousemove $(( $1 + ($3 - $1) * s / 8 )) $(( $2 + ($4 - $2) * s / 8 )); sleep 0.02; done; sleep 0.1; xdotool mouseup 1; }
check() { python3 "$HERE/steps.py" check "$STEP" "$P" "$LOG" "$@" | tee -a "$RES"; }
waitlog() { for _ in $(seq 1 $(( ${2:-10} * 10 ))); do grep -q "$1" "$LOG" && return 0; sleep 0.1; done; return 1; }
na() { # na <action>: the slot is not on this platform; a pass only if it says so and captures nothing
  if grep -q "screenshot entry action=$1" "$LOG" && ! grep -q "screenshot captured" "$LOG"; then
    printf '%s\tN/A\trouted (screenshot entry action=%s), not on this platform: %s\t\n' "$STEP" "$1" "$(grep -oE 'screenshot action not in this build|scrolling capture is not available[^"]{0,30}' "$LOG" | head -1)" | tee -a "$RES"
  else printf '%s\tFAIL\tno routing line for %s\t\n' "$STEP" "$1" | tee -a "$RES"; fi
}

# fullscreen: capture of the display under the cursor.
# "url ask": this existing install (onboarded, never asked) gets the prompt at its first link, with Cap's
# main window focused. Allow (Tab, then Return) runs the command; a second link runs with no prompt.
PROMPT="Let another app control Cap?"; PROMPT_RE='^Let another app control Cap\?$' 
store; launch fullscreen
MAIN=$(xdotool search --pid "$APP" --onlyvisible --name '^Cap$' 2>/dev/null | head -1)
[ -n "$MAIN" ] && xdotool windowactivate --sync "$MAIN" 2>/dev/null; sleep 1
url cap-desktop://screenshot/fullscreen
for _ in $(seq 60); do xdotool search --name "$PROMPT_RE" >/dev/null 2>&1 && break; sleep 0.25; done
sleep 1; shot url-ask-prompt
ACTIVE=$(xdotool getactivewindow getwindowname 2>/dev/null); BEFORE=$(grep -c "screenshot captured" "$LOG")
printf 'url-ask-prompt\t%s\tactive=%s captures-before-answer=%s\t\n' "$([ "$ACTIVE" = "$PROMPT" ] && [ "$BEFORE" = 0 ] && echo PASS || echo FAIL)" "$ACTIVE" "$BEFORE" | tee -a "$RES"
xdotool key Tab; sleep 0.3; xdotool key Return
waitlog "screenshot captured" 20; sleep 2; shot fullscreen
check bundle file:png size:${SW}x${SH} "log:screenshot entry action=Fullscreen" "log:screenshot captured"
python3 -c "import json; g=json.load(open('$P/store'))['general_settings']; print('url-ask-answer\t'+('PASS' if g.get('allowUrlSchemeApi') is True and g.get('didAskAboutUrlSchemeApi') is True else 'FAIL')+'\tallow='+str(g.get('allowUrlSchemeApi'))+' asked='+str(g.get('didAskAboutUrlSchemeApi'))+'\t')" | tee -a "$RES"
SEEN=no; url cap-desktop://screenshot/fullscreen
for _ in $(seq 40); do xdotool search --name "$PROMPT_RE" >/dev/null 2>&1 && SEEN=yes; [ "$(grep -c "screenshot captured" "$LOG")" -ge 2 ] && break; sleep 0.25; done
printf 'url-ask-second-silent\t%s\tprompt-seen=%s captures=%s\t\n' "$([ $SEEN = no ] && [ "$(grep -c "screenshot captured" "$LOG")" -ge 2 ] && echo PASS || echo FAIL)" $SEEN "$(grep -c "screenshot captured" "$LOG")" | tee -a "$RES"
stop

# area: area picker, real 400x300 drag.
store; launch area; url cap-desktop://screenshot/area
sleep 3; shot area-picker; drag 600 300 1000 600; waitlog "screenshot captured" 10; sleep 2; stop
check file:png size:400x300~6 "log:screenshot entry action=Area" "log:screenshot captured"

# previous: the area from the step before, no picker.
store; launch previous; url cap-desktop://screenshot/previous
waitlog "screenshot captured" 12; sleep 1; stop
check file:png size:400x300~6 "log:screenshot entry action=PreviousArea" "log:screenshot captured"

# window: window picker, hover the xterm, click.
store; launch window; url cap-desktop://screenshot/window
sleep 3; xdotool mousemove 500 350; sleep 0.6; shot window-picker; xdotool click 1; waitlog "screenshot captured" 10; sleep 2; stop
check file:png "log:screenshot entry action=Window" "log:screenshot captured"

# all-in-one: the HUD, then drag + A.
store; launch all-in-one; url cap-desktop://screenshot/all-in-one
sleep 3; shot all-in-one-hud; drag 600 300 1000 600; sleep 0.5; xdotool key a; waitlog "screenshot captured" 8; sleep 2; stop
check file:png "log:screenshot entry action=AllInOne" "log:All-In-One opened" "log:screenshot captured"

# history: the history window with the captures above.
store; launch history; url cap-desktop://screenshot/history
sleep 4; shot history; stop
check "log:screenshot entry action=CaptureHistory" "log:capture history opened"

# timer, scrolling, text: not on Linux (no hook registered); routed, nothing captured.
store; launch timer; url cap-desktop://screenshot/timer; sleep 3; shot timer; stop; na SelfTimer
store; launch scrolling; url cap-desktop://screenshot/scrolling; sleep 3; shot scrolling; stop; na Scrolling
store; launch text; url cap-desktop://screenshot/text; sleep 3; shot text; stop; na Text

# pin-last: pins are macOS/Windows only; the URL is queued and nothing is pinned.
store; launch pin-last; url cap-desktop://screenshot/pin-last; sleep 3; shot pin-last; stop
if grep -q "queueing screenshot URL action action=\"\?pin-last" "$LOG" && ! grep -q "screenshot pinned" "$LOG"; then
  printf 'pin-last\tN/A\tqueued (pin-last), pins not on this platform\t\n' | tee -a "$RES"; else printf 'pin-last\tFAIL\tno queue line\t\n' | tee -a "$RES"; fi

# Cold launch: Cap is not running; xdg-open starts it with the URL. The entry must run after capture
# startup has registered the screenshot entries, never before.
cold() { # cold <step> <name> <expect log>
  STEP=$1; LOG=$OUT/$STEP.opener.log; touch "$P/.launched"; : > "$LOG"
  echo "$(date +%T) $STEP cold xdg-open cap-desktop://screenshot/$2" >> "$OUT/run.log"
  xdg-open "cap-desktop://screenshot/$2" >> "$LOG" 2>&1 &
  waitlog "$3" 20; sleep 2; APP=$(pgrep -n -f "^$BIN"); shot "$STEP"
  local ready entry; ready=$(grep -n "capture startup done" "$LOG" | head -1 | cut -d: -f1); entry=$(grep -n "screenshot entry" "$LOG" | head -1 | cut -d: -f1)
  printf '%s-order\t%s\tstartup line %s, entry line %s\t\n' "$STEP" "$([ -n "$ready" ] && [ -n "$entry" ] && [ "$entry" -gt "$ready" ] && echo PASS || echo FAIL)" "${ready:-none}" "${entry:-none}" | tee -a "$RES"
}
store; cold cold-history history "capture history opened"; stop
check "log:screenshot entry action=CaptureHistory" "log:capture history opened"
# All-In-One keeps the area from the step above; a new drag starts outside it (its corner is a resize handle).
store; cold cold-all-in-one all-in-one "All-In-One opened"; drag 1100 300 1500 600; sleep 0.5; xdotool key a; waitlog "screenshot captured" 8; sleep 2; stop
check file:png "log:screenshot entry action=AllInOne" "log:All-In-One opened" "log:screenshot captured"
store; cold cold-fullscreen fullscreen "screenshot captured"; stop
check file:png "log:screenshot entry action=Fullscreen" "log:screenshot captured"

# Gate, unchanged: a new install not yet asked sees the prompt and nothing runs before an answer.
store "general_settings.didAskAboutUrlSchemeApi=false" "general_settings.urlSchemeApiSeeded=true" "general_settings.allowUrlSchemeApi=true"
# Cap's main window focused first; the prompt must then hold the focus, with Return on "Don't Allow".
launch gate-ask
MAIN=$(xdotool search --pid "$APP" --onlyvisible --name '^Cap$' 2>/dev/null | head -1)
[ -n "$MAIN" ] || MAIN=$(xdotool search --pid "$APP" --onlyvisible 2>/dev/null | head -1)
[ -n "$MAIN" ] && xdotool windowactivate --sync "$MAIN" 2>/dev/null; sleep 1
printf 'gate-ask-main-focused\t%s\tactive=%s\t\n' "$([ -n "$MAIN" ] && [ "$(xdotool getactivewindow)" = "$MAIN" ] && echo PASS || echo FAIL)" "$(xdotool getactivewindow getwindowname 2>/dev/null)" | tee -a "$RES"
url cap-desktop://screenshot/fullscreen; sleep 4; shot gate-ask
ACTIVE=$(xdotool getactivewindow getwindowname 2>/dev/null)
printf 'gate-ask-prompt\t%s\tactive=%s\t\n' "$([ "$ACTIVE" = "Let another app control Cap?" ] && echo PASS || echo FAIL)" "$ACTIVE" | tee -a "$RES"
xdotool key Return; sleep 3; shot gate-ask-after; stop
check "nolog:screenshot entry" "nolog:screenshot captured" "log:URL scheme API turned off from its prompt"
python3 -c "import json; g=json.load(open('$P/store'))['general_settings']; print('gate-ask-store\t'+('PASS' if g.get('allowUrlSchemeApi') is False and g.get('didAskAboutUrlSchemeApi') is True else 'FAIL')+'\tallow='+str(g.get('allowUrlSchemeApi'))+' asked='+str(g.get('didAskAboutUrlSchemeApi'))+'\t')" | tee -a "$RES"
# Gate: the API turned off drops the URL.
store "general_settings.didAskAboutUrlSchemeApi=true" "general_settings.allowUrlSchemeApi=false"
launch gate-off; url cap-desktop://screenshot/fullscreen; sleep 4; stop
check "log:URL scheme API is off" "nolog:screenshot entry" "nolog:screenshot captured"

kill "$XT" 2>/dev/null
echo; column -t -s $'\t' "$RES" | tee "$OUT/e2e.txt"
