#!/bin/zsh
# own-ux-mac.sh <app> <out dir>: stills and a clip for K's own UX on macOS (rmac box, SIP off).
#  1. tray: four captures, then the menu bar menu opened (CAP_GPUI_AUTO_TRAY) + its text dump.
#  2. card: "Use Cap for screenshots?" with the macOS shortcuts on (Open Settings) and screen access
#     allowed; Use Cap opens the Keyboard Shortcuts sheet; the macOS screenshot shortcuts are then
#     turned off the way the sheet does it (cfprefsd), and the card ticks itself and finishes.
#     The user's symbolic hotkeys are restored at the end.
set -u
A=$1; OUT=$2; HERE=${0:A:h}; T=${T:-$HERE/tools}; G=/Users/Shared/shots064/tools/g.sh
[ -e $OUT ] && { echo "out dir exists"; exit 1; }
mkdir -p $OUT; P=$OUT/profile; mkdir -p $P/appdata $P/recordings $P/export
BIN=$A/Contents/MacOS/$(defaults read $A/Contents/Info.plist CFBundleExecutable)
PREV=$($G $T/urlh cap-desktop | awk '/^default/{print $2}')
$G $T/urlh cap-desktop $(defaults read $A/Contents/Info.plist CFBundleIdentifier) > $OUT/run.log
$G defaults export com.apple.symbolichotkeys $OUT/symbolichotkeys.backup.plist
python3 $HERE/steps.py store $P/store "screenshot_output.exportPath=\"$P/export\"" \
  "general_settings.didAskAboutUrlSchemeApi=true" "general_settings.allowUrlSchemeApi=true" "general_settings.theme=\"dark\""
launch() { # launch <name> [--env K=V ...]
  LOG=$OUT/$1.log; : > $LOG; chmod 666 $LOG; shift
  $G open -n -a $A --env CAP_GPUI_APP_DATA_DIR=$P/appdata --env CAP_GPUI_TAURI_STORE=$P/store \
    --env CAP_GPUI_RECORDINGS_DIR=$P/recordings --env RUST_LOG=info --env NO_COLOR=1 "$@" --stdout $LOG --stderr $LOG
  sleep 8; APP=$(pgrep -f "$BIN" | head -1)
}
stop() { [ -n "${APP:-}" ] && { kill $APP 2>/dev/null; sleep 2; kill -9 $APP 2>/dev/null; }; APP=; sleep 1; }
shot() { $G screencapture -x -D 1 $OUT/$1.png; }

# 1. Four captures for Recent, then the menu.
launch captures
for n in 1 2 3 4; do $G /usr/bin/open cap-desktop://screenshot/fullscreen; sleep 3; done
echo "captures: $(grep -c 'screenshot captured' $LOG)" | tee -a $OUT/run.log
stop
launch tray --env CAP_GPUI_AUTO_TRAY=open_menu:10 --env CAP_GPUI_TRAY_DUMP=$OUT/tray-dump.txt
sleep 3; shot tray-menu; sleep 8; stop

# 2. The card, then the main flow on video.
python3 - <<'EOF' $OUT/symbolichotkeys.backup.plist $OUT/on.plist $OUT/off.plist
import plistlib, sys
src, on, off = sys.argv[1:4]
p = plistlib.load(open(src, 'rb'))
hk = p.setdefault('AppleSymbolicHotKeys', {})
defaults = {'28': (51, 20, 1179648), '29': (51, 20, 1441792), '30': (52, 21, 1179648), '31': (52, 21, 1441792), '184': (53, 23, 1179648)}
for enabled, path in ((True, on), (False, off)):
    for key, params in defaults.items():
        hk[key] = {'enabled': enabled, 'value': {'parameters': list(params), 'type': 'standard'}}
    plistlib.dump(p, open(path, 'wb'))
EOF
$G defaults import com.apple.symbolichotkeys $OUT/on.plist
launch card --env CAP_GPUI_DEMO_SHORTCUTS=intro
sleep 3; shot card-before
$G /Users/Shared/shots064/tools/axpress pid:$APP frame > $OUT/card.frames 2>&1
read X Y W H < <(awk -F'|' '$1 == "Use Cap for screenshots?" {print $2; exit}' $OUT/card.frames)
echo "card frame: ${X:-?} ${Y:-?} ${W:-?} ${H:-?}" | tee -a $OUT/run.log
$G screencapture -x -V 18 $OUT/card-flow.mov &
REC=$!
sleep 2
if [ -n "${X:-}" ]; then $G $T/inp click $((X + W - 28 - 60)) $((Y + H - 22 - 16)) > /dev/null; fi
sleep 5; shot card-pane
$G defaults import com.apple.symbolichotkeys $OUT/off.plist
sleep 4; shot card-after
wait $REC
grep -E "screenshot tool checks|left for later" $LOG | tee -a $OUT/run.log
stop
# The card again with the macOS shortcuts off: both checks ticked.
launch card-done --env CAP_GPUI_DEMO_SHORTCUTS=intro
sleep 4; shot card-done; stop
for p in $(pgrep -x "System Settings"); do kill $p; done
$G defaults import com.apple.symbolichotkeys $OUT/symbolichotkeys.backup.plist
[ -n "$PREV" ] && [ "$PREV" != none ] && $G $T/urlh cap-desktop $PREV >> $OUT/run.log
echo done | tee -a $OUT/run.log
