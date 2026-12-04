#!/bin/zsh
# url-mac.sh <app> <out dir>: every cap-desktop://screenshot/<name> URL on macOS (rmac box, SIP off).
# The app must declare the cap-desktop and cap schemes (CFBundleURLTypes). Each step launches Cap
# fresh through LaunchServices on one shared profile, opens the URL with /usr/bin/open (the GURL
# Apple Event goes to the running app), then checks the routing log line and the picker or capture.
# Targets: pw fixture (full-screen window with a text band at 40,80-840,380). Input: inp (CGEvent).
# Needs: $T with inp + pw built, steps.py beside this script, python3 + Pillow.
set -u
A=$1; OUT=$2; HERE=${0:A:h}; T=${T:-$HERE/tools}; G=/Users/Shared/shots064/tools/g.sh
[ -e $OUT ] && { echo "out dir exists"; exit 1; }
mkdir -p $OUT; P=$OUT/profile; mkdir -p $P/appdata $P/recordings $P/export
RES=$OUT/e2e.tsv; printf 'step\tverdict\tchecks\terrors\n' > $RES
LSREG=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
$G $LSREG -f $A
# Other Cap test bundles on the box also claim cap-desktop: make this app the default handler, as an
# install with one Cap is, and put the previous default back at the end.
PREV=$($G $T/urlh cap-desktop | awk '/^default/{print $2}')
ID=$(defaults read $A/Contents/Info.plist CFBundleIdentifier)
echo "handler before: $PREV; $($G $T/urlh cap-desktop $ID | tr '\n' ' ')" | tee $OUT/run.log
BIN=$A/Contents/MacOS/$(defaults read $A/Contents/Info.plist CFBundleExecutable)

$G $T/pw fixture > $OUT/fixture.log 2>&1 &
sleep 3
ps -axo pid=,command= | awk -v c="$T/pw" '$2 == c && $3 == "fixture" {print $1}' > $OUT/fixture.pid
store() { python3 $HERE/steps.py store $P/store "screenshot_output.exportPath=\"$P/export\"" "$@"; }
launch() {
  STEP=$1; LOG=$OUT/$STEP.log; : > $LOG; chmod 666 $LOG; touch $P/.launched
  $G open -n -a $A --env CAP_GPUI_APP_DATA_DIR=$P/appdata --env CAP_GPUI_TAURI_STORE=$P/store \
    --env CAP_GPUI_RECORDINGS_DIR=$P/recordings --env RUST_LOG=info --env NO_COLOR=1 --stdout $LOG --stderr $LOG
  sleep 7; APP=$(pgrep -f "$BIN" | head -1)
}
url() { echo "$(date +%T) $STEP open $1" >> $OUT/run.log; $G /usr/bin/open "$1"; }
stop() { [ -n "${APP:-}" ] && { kill $APP 2>/dev/null; sleep 2; kill -9 $APP 2>/dev/null; }; APP=; sleep 1; }
shot() { $G screencapture -x -D 1 $OUT/$1.png; }
I() { $G $T/inp "$@" > /dev/null; }
# Releases from a process that exits at once are sometimes dropped: upw stays alive 200 ms.
drag() { I down $1 $2; I dragto $3 $4 10 15; $G $T/upw $3 $4; }
check() { python3 $HERE/steps.py check $STEP $P $LOG "$@" | tee -a $RES; }
waitlog() { for _ in {1..$(( ${2:-10} * 10 ))}; do grep -q "$1" $LOG && return 0; sleep 0.1; done; return 1; }

# fullscreen: the display under the cursor.
# "url ask": this existing install (onboarded, never asked) gets the prompt at its first link, with Cap's
# main window in front. Allow runs the command; a second link in the same session runs with no prompt.
store; launch fullscreen; url cap-desktop://screenshot/fullscreen; sleep 3; shot url-ask-prompt
$G $T/axfocus $APP > $OUT/url-ask.prompt 2>&1
printf 'url-ask-prompt\t%s\t%s\t\n' "$(grep -q 'frontmost=true' $OUT/url-ask.prompt && grep -q 'Let another app control Cap?' $OUT/url-ask.prompt && ! grep -q 'screenshot captured' $LOG && echo PASS || echo FAIL)" "$(tr '\n' ' ' < $OUT/url-ask.prompt | cut -c1-220)" | tee -a $RES
$G $T/axfocus $APP press Allow >> $OUT/url-ask.prompt 2>&1
waitlog "screenshot captured" 20; sleep 2; shot fullscreen
check bundle file:png "log:screenshot entry action=Fullscreen" "log:screenshot captured"
python3 -c "import json; g=json.load(open('$P/store'))['general_settings']; print('url-ask-answer\t'+('PASS' if g.get('allowUrlSchemeApi') is True and g.get('didAskAboutUrlSchemeApi') is True else 'FAIL')+'\tallow='+str(g.get('allowUrlSchemeApi'))+' asked='+str(g.get('didAskAboutUrlSchemeApi'))+'\t')" | tee -a $RES
url cap-desktop://screenshot/fullscreen; seen=no
for _ in {1..40}; do $G $T/axfocus $APP 2>/dev/null | grep -q 'Let another app control Cap?' && seen=yes; [ $(grep -c "screenshot captured" $LOG) -ge 2 ] && break; sleep 0.25; done
printf 'url-ask-second-silent\t%s\tprompt-seen=%s captures=%s\t\n' "$([ $seen = no ] && [ $(grep -c 'screenshot captured' $LOG) -ge 2 ] && echo PASS || echo FAIL)" $seen "$(grep -c 'screenshot captured' $LOG)" | tee -a $RES
stop

# area: the area picker, a 400x300 point drag (scale 1 on the box display).
store; launch area; url cap-desktop://screenshot/area
sleep 2; shot area-picker; drag 600 450 1000 750; waitlog "screenshot captured" 10; sleep 2; stop
check file:png size:400x300~6 "log:screenshot entry action=Area" "log:screenshot captured"

# previous: the area above again, no picker.
store; launch previous; url cap-desktop://screenshot/previous
waitlog "screenshot captured" 12; sleep 1; stop
check file:png size:400x300~6 "log:screenshot entry action=PreviousArea" "log:screenshot captured"

# window: the window picker over the fixture window, click it.
store; launch window; url cap-desktop://screenshot/window
sleep 2; I move 1000 600; sleep 0.6; shot window-picker; I click 1000 600; waitlog "screenshot captured" 10; sleep 2; stop
check file:png "log:screenshot entry action=Window" "log:screenshot captured"

# timer: drag an area, the countdown runs, then it captures.
store "screenshotCapture.selfTimerSeconds=3"; launch timer; url cap-desktop://screenshot/timer
sleep 2; drag 600 450 900 650; sleep 1; shot timer-countdown; waitlog "screenshot captured" 8; sleep 2; stop
check file:png "log:screenshot entry action=SelfTimer" "log:self-timer fired" "log:screenshot captured"

# all-in-one: the HUD, then drag + A.
store; launch all-in-one; url cap-desktop://screenshot/all-in-one
sleep 2; shot all-in-one-hud; drag 600 450 1000 750; sleep 0.5; I key 0; waitlog "screenshot captured" 8; sleep 2; stop
check file:png "log:screenshot entry action=AllInOne" "log:All-In-One opened" "log:screenshot captured"

# text: drag over the fixture's text band; the text lands on the clipboard.
echo none | $G pbcopy
store; launch text; url cap-desktop://screenshot/text
sleep 2; drag 40 80 840 380; sleep 5; shot text; stop
check "log:screenshot entry action=Text" "log:capture text"
clip=$($G pbpaste | tr '\n' ' ')
printf 'text-clipboard\t%s\tclipboard=%s\t\n' "$([[ $clip == *quick\ brown* || $clip == *line\ two* ]] && echo PASS || echo FAIL)" "${clip[1,120]}" | tee -a $RES

# scrolling: the scrolling capture area chooser.
store; launch scrolling; url cap-desktop://screenshot/scrolling
sleep 3; shot scrolling; stop
check "log:screenshot entry action=Scrolling" "log:scrolling capture: choose the area"

# pin-last: the newest screenshot pinned to the screen.
store; launch pin-last; url cap-desktop://screenshot/pin-last
waitlog "screenshot pinned" 8; sleep 1; shot pin-last; stop
check "log:queueing screenshot URL action" "log:screenshot pinned"

# history: the history window with the captures above.
store; launch history; url cap-desktop://screenshot/history
sleep 3; shot history; stop
check "log:screenshot entry action=CaptureHistory" "log:capture history opened"

# Cold launch: the URL opens Cap (not running). It must wait for the screenshot entries, then run.
cold() { # cold <step> <name> <expect log>
  STEP=$1; LOG=$OUT/$STEP.log; : > $LOG; chmod 666 $LOG; touch $P/.launched
  echo "$(date +%T) $STEP cold open cap-desktop://screenshot/$2" >> $OUT/run.log
  $G open -n -a $A --env CAP_GPUI_APP_DATA_DIR=$P/appdata --env CAP_GPUI_TAURI_STORE=$P/store \
    --env CAP_GPUI_RECORDINGS_DIR=$P/recordings --env RUST_LOG=info --env NO_COLOR=1 --stdout $LOG --stderr $LOG \
    cap-desktop://screenshot/$2
  waitlog "$3" 15; sleep 2; APP=$(pgrep -f "$BIN" | head -1); shot $STEP
  # The entry runs after capture startup, never before.
  local ready=$(grep -n "capture startup done" $LOG | head -1 | cut -d: -f1) entry=$(grep -n "screenshot entry" $LOG | head -1 | cut -d: -f1)
  printf '%s-order\t%s\tstartup line %s, entry line %s\t\n' $STEP "$([ -n "$ready" ] && [ -n "$entry" ] && [ $entry -gt $ready ] && echo PASS || echo FAIL)" "${ready:-none}" "${entry:-none}" | tee -a $RES
}
store; cold cold-history history "capture history opened"; stop
check "log:screenshot entry action=CaptureHistory" "log:capture history opened"
# All-In-One keeps the area from the step above; a new drag starts outside it (its corner is a resize handle).
store; cold cold-all-in-one all-in-one "All-In-One opened"; drag 1100 300 1500 600; sleep 0.5; I key 0; waitlog "screenshot captured" 8; sleep 2; stop
check file:png "log:screenshot entry action=AllInOne" "log:All-In-One opened" "log:screenshot captured"
store; cold cold-fullscreen fullscreen "screenshot captured"; stop
check file:png "log:screenshot entry action=Fullscreen" "log:screenshot captured"

# Gate, unchanged: an install not yet asked sees the prompt with the URL; Don't Allow (the default
# button, Return) runs nothing and turns the API off.
store "general_settings.didAskAboutUrlSchemeApi=false" "general_settings.urlSchemeApiSeeded=true" "general_settings.allowUrlSchemeApi=true"
launch gate-ask; url cap-desktop://screenshot/fullscreen; sleep 4; shot gate-ask
$G /Users/Shared/shots064/tools/alerts "$(defaults read $A/Contents/Info.plist CFBundleName)" > $OUT/gate-ask.alert 2>&1
printf 'gate-ask-prompt\t%s\t%s\t\n' "$(grep -q 'cap-desktop://screenshot/fullscreen' $OUT/gate-ask.alert && echo PASS || echo FAIL)" "$(tr '\n' ' ' < $OUT/gate-ask.alert | cut -c1-200)" | tee -a $RES
$G /Users/Shared/shots064/tools/axpress pid:$APP "Don't Allow" > $OUT/gate-ask.press 2>&1; sleep 2; shot gate-ask-after; stop
check "nolog:screenshot entry" "nolog:screenshot captured" "log:URL scheme API turned off from its prompt"
python3 -c "import json,sys; g=json.load(open('$P/store'))['general_settings']; print('gate-ask-store\t'+('PASS' if g.get('allowUrlSchemeApi') is False and g.get('didAskAboutUrlSchemeApi') is True else 'FAIL')+'\tallow='+str(g.get('allowUrlSchemeApi'))+' asked='+str(g.get('didAskAboutUrlSchemeApi'))+'\t')" | tee -a $RES
# Gate: off drops the URL.
launch gate-off; url cap-desktop://screenshot/fullscreen; sleep 4; stop
check "log:URL scheme API is off" "nolog:screenshot entry" "nolog:screenshot captured"
# Gate: an existing install from before the switch (onboarded, never seeded) runs with no prompt.
python3 - $P/store <<'EOF'
import json, sys
s = json.load(open(sys.argv[1])); g = s["general_settings"]
for k in ("didAskAboutUrlSchemeApi", "allowUrlSchemeApi", "urlSchemeApiSeeded"): g.pop(k, None)
json.dump(s, open(sys.argv[1], "w"), indent=1)
EOF
launch gate-existing; url cap-desktop://screenshot/fullscreen; waitlog "screenshot captured" 20; sleep 1; stop
check "log:screenshot entry action=Fullscreen" "log:screenshot captured"

for f in $(cat $OUT/fixture.pid); do kill $f 2>/dev/null; done
[ -n "$PREV" ] && [ "$PREV" != none ] && $G $T/urlh cap-desktop $PREV >> $OUT/run.log
echo; column -t -s $'\t' $RES | tee $OUT/e2e.txt
