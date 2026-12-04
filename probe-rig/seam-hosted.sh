#!/bin/zsh
# seam-hosted.sh <app> <out dir> [seams|late|flingback]: G's seam run on a hosted macOS runner (any display size).
# late: the lazy page that draws each row 900 ms after it scrolls in, slow steps only, then Return; the
# saved image must hold no grey placeholder rows.
# The barcode page in a window, a region from its left edge, 30 slow wheel steps, a fling well past the
# region, a scroll back, 90 more slow steps, then Return (Done). The app logs its prompts; the stitcher
# writes a per-frame trace and a stats line (stitch time).
set -u
APP=$1; OUT=$2; MODE=${3:-seams}
PAGE=page.html; [ $MODE = late ] && PAGE=lazy-late.html
R=${0:A:h}; T=$R/bin
mkdir -p $OUT/appdata
BIN=$APP/Contents/MacOS/cap-gpui
export EVLOG=$OUT/events.ev; rm -f $EVLOG
cat > $OUT/store <<JSON
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true},
 "hotkeys":{"hotkeys":{"scrollingCapture":{"code":"KeyS","meta":false,"ctrl":true,"alt":true,"shift":false}}}}
JSON
SIZE=$(osascript -l JavaScript -e 'ObjC.import("AppKit"); var f = $.NSScreen.screens.objectAtIndex(0).frame; Math.round(f.size.width) + " " + Math.round(f.size.height)' 2>/dev/null)
read W H <<< "${SIZE:-1024 768}"
[ -z "${W:-}" ] || [ -z "${H:-}" ] && { W=1024; H=768; }
echo "display $W x $H" > $OUT/display.txt
# Window, region and clicks from the display size.
PW=$(( W - 24 )); PH=$(( H - 60 ))
X0=2; Y0=$(( 30 + 80 )); X1=$(( W * 55 / 100 )); Y1=$(( H - 170 ))
CX=$(( (X0 + X1) / 2 )); START_Y=$(( Y1 + 20 + 16 ))
MX=$(( (X0 + X1) / 2 )); MY=$(( (Y0 + Y1) / 2 ))
echo "region $X0,$Y0-$X1,$Y1 start $CX,$START_Y wheel $MX,$MY" >> $OUT/display.txt
$T/tw $R/$PAGE 0 30 $PW $PH "Scroll Test" > $OUT/tw.log 2>&1 &
echo $! > $OUT/tw.pid
sleep 4
open -n -a $APP --env CAP_GPUI_APP_DATA_DIR=$OUT/appdata --env CAP_GPUI_TAURI_STORE=$OUT/store \
  --env CAP_GPUI_SCROLL_STATS=$OUT/stats.txt --env CAP_GPUI_SCROLL_TRACE=$OUT/trace.txt --env RUST_LOG=info \
  --stdout $OUT/app.log --stderr $OUT/app.log
sleep 10
pgrep -nf "$BIN" > $OUT/app.pid
$T/inp click $(( PW / 2 )) 60 focus_page; $T/inp wait 800
# macOS 15 asks once per app to let it bypass the private window picker; its alert would sit over the
# region for the whole run. Press Allow wherever it shows (UserNotificationCenter), as the test Macs did.
allow() {
  for i in 1 2 3; do
    osascript -e 'tell application "System Events" to tell process "UserNotificationCenter" to repeat with w in windows
      try
        click button "Allow" of w
      end try
    end repeat' >> $OUT/allow.log 2>&1
    sleep 0.6
  done
}
$T/inp key 1 ctrl,alt shortcut; $T/inp wait 1500
allow
$T/inp move $X0 $Y0; $T/inp wait 300
$T/inp down $X0 $Y0 ""; $T/inp dragto $X1 $Y1 30 16; $T/inp up $X1 $Y1 sel_up; $T/inp wait 300
$T/inp click $X1 $Y1 ""; $T/inp wait 900
screencapture -x $OUT/picker.png
$T/inp click $CX $START_Y ""; $T/inp mark start_click; $T/inp wait 1200
allow
osascript -e 'tell application "System Events" to count windows of process "UserNotificationCenter"' > $OUT/alerts-left.txt 2>&1
$T/inp move $MX $MY; $T/inp wait 200; $T/inp move $(( MX + 1 )) $MY; $T/inp wait 200; $T/inp move $MX $MY; $T/inp wait 300
if [ $MODE = flingback ]; then
  # Only the fling and the scroll back, with a few slow steps either side.
  for i in $(seq 1 10); do $T/inp gscroll 0 -12 20 slow$i; $T/inp wait 150; done
  $T/inp gscroll 0 -400 6 fling; $T/inp wait 1500
  $T/inp gscroll 0 350 6 back; $T/inp wait 1000
  for i in $(seq 1 30); do $T/inp gscroll 0 -12 20 more$i; $T/inp wait 150; done
elif [ $MODE = late ]; then
  for i in $(seq 1 40); do $T/inp gscroll 0 -12 20 slow$i; $T/inp wait 300; done
  $T/inp wait 2000
else
  for i in $(seq 1 30); do $T/inp gscroll 0 -12 20 slow$i; $T/inp wait 150; done
  $T/inp gscroll 0 -400 6 fling; $T/inp wait 700; screencapture -x $OUT/fling.png; $T/inp wait 800
  $T/inp gscroll 0 350 6 back; $T/inp wait 1000
  for i in $(seq 1 90); do $T/inp gscroll 0 -12 20 more$i; $T/inp wait 150; done
fi
screencapture -x $OUT/bar.png
$T/inp key 36 "" return_done; $T/inp wait 5000
kill $(cat $OUT/app.pid) 2>/dev/null
kill $(cat $OUT/tw.pid) 2>/dev/null
PNG=$(ls -t $OUT/appdata/screenshots/*.cap/original.png 2>/dev/null | head -1)
[ -n "$PNG" ] && cp "$PNG" $OUT/result.png
echo done > $OUT/finished
