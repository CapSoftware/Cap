#!/usr/bin/env bash
# Real-app proof for window screenshots and desktop icons on a hosted Mac.
#   run.sh <cap-gpui> <out dir> <mouse tool>
set -uo pipefail
APP=$1; OUT=$2; MOUSE=$3
mkdir -p "$OUT/shots" "$OUT/png"
PROFILE=""

store() { # $1 = profile name, $2 = extra general_settings members
  PROFILE="$OUT/profile-$1"
  mkdir -p "$PROFILE/recordings" "$PROFILE/logs"
  cat > "$PROFILE/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"postScreenshotBehaviour":"save"$2}}
JSON
}
launch() { # $1 = log name, rest = env
  local name=$1; shift
  env CAP_GPUI_APP_DATA_DIR="$PROFILE" CAP_GPUI_RECORDINGS_DIR="$PROFILE/recordings" \
      CAP_GPUI_LOG_DIR="$PROFILE/logs" CAP_GPUI_AUTO_NO_MIC=1 RUST_LOG=cap_gpui=info "$@" \
      "$APP" > "$OUT/app-$name.log" 2>&1 &
  echo $! > "$OUT/pid"
}
stop() { kill "$(cat "$OUT/pid")" 2>/dev/null; sleep 3; }
collect() { # $1 = prefix; bundles in creation order
  local i=0
  while IFS= read -r png; do
    i=$((i+1))
    cp "$png" "$OUT/png/$1-$i.png"
    local dir; dir=$(dirname "$png")
    [ -f "$dir/window-shot.json" ] && cp "$dir/window-shot.json" "$OUT/png/$1-$i.json"
    [ -f "$dir/window.png" ] && cp "$dir/window.png" "$OUT/png/$1-$i-bare.png"
  done < <(ls -tr "$PROFILE"/screenshots/*/original.png 2>/dev/null)
  echo "$1: $i screenshot(s)"
}

# A colourful desktop picture, so "with wallpaper" is visible.
PICTURE=$(ls "/System/Library/Desktop Pictures/"*.heic 2>/dev/null | head -1)
echo "desktop picture: $PICTURE"
if [ -n "$PICTURE" ]; then
  # A prompt would block it, so it gets ten seconds.
  osascript -e "tell application \"System Events\" to tell every desktop to set picture to \"$PICTURE\"" &
  setter=$!
  for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 $setter 2>/dev/null || break; sleep 1; done
  kill $setter 2>/dev/null && echo "setting the desktop picture timed out"
  wait $setter 2>/dev/null; echo "desktop picture setter exit: $?"
fi

# A desktop with icons and a window to capture.
mkdir -p ~/Desktop/Projects ~/Desktop/Invoices
for name in Notes.txt Budget.csv Roadmap.md Draft.md; do echo "$name" > ~/Desktop/$name; done
killall Finder 2>/dev/null; sleep 5
cat > /tmp/journal.txt <<'TXT'
Window screenshot proof

The window under the pointer is tinted and outlined. A click captures it on the wallpaper with padding and the system shadow. Shift gives a transparent background, Option leaves out the shadow.
TXT
open -a TextEdit /tmp/journal.txt; sleep 6
screencapture -x "$OUT/shots/00-start.png"

echo "== run 1: window shots on the desktop wallpaper (default, shift, option)"
store shots ''
launch shots CAP_GPUI_AUTO_WINDOW_SHOT="TextEdit,TextEdit+shift,TextEdit+option"
sleep 28; stop; collect shot

echo "== run 1b: window shot on a chosen image"
store image ",\"captureWallpaper\":\"image\",\"captureWallpaperImage\":\"$PICTURE\""
launch image CAP_GPUI_AUTO_WINDOW_SHOT="TextEdit"
sleep 16; stop; collect image

echo "== run 2: picker hover + click"
store picker ''
launch picker CAP_GPUI_AUTO_HOTKEY=screenshotWindow
sleep 8
center=$("$MOUSE" center TextEdit); echo "TextEdit centre: $center"
"$MOUSE" move $center; sleep 0.5; "$MOUSE" move $center; sleep 2
screencapture -x "$OUT/shots/10-hover-highlight.png"
"$MOUSE" click $center; sleep 7
screencapture -x "$OUT/shots/11-after-click.png"
stop; collect click

echo "== run 3: tray Hide Desktop Icons (desktop wallpaper)"
store tray ''
screencapture -x "$OUT/shots/20-icons-shown.png"
launch tray CAP_GPUI_AUTO_TRAY=desktop_icons CAP_GPUI_AUTO_TRAY_DELAY=3000 CAP_GPUI_TRAY_DUMP="$OUT/tray-dump.txt"
sleep 10
screencapture -x "$OUT/shots/21-icons-hidden.png"
stop
screencapture -x "$OUT/shots/22-icons-back-after-quit.png"

echo "== run 3b: tray Hide Desktop Icons (plain colour)"
store traycolor ',"captureWallpaper":"color","captureWallpaperColor":"#1F6FEB"'
launch traycolor CAP_GPUI_AUTO_TRAY=desktop_icons CAP_GPUI_AUTO_TRAY_DELAY=3000
sleep 10
screencapture -x "$OUT/shots/23-icons-hidden-colour.png"
stop

echo "== run 4: hide icons while capturing, display screenshot"
store capture ',"hideDesktopIconsWhileCapturing":true'
launch capture CAP_GPUI_AUTO_HOTKEY=screenshotDisplay
sleep 15; stop; collect display-icons-hidden

echo "== run 5: editor on the default window shot"
first=$(ls -dtr "$OUT"/profile-shots/screenshots/*.cap 2>/dev/null | head -1)
if [ -n "$first" ]; then
  store editor ''
  mkdir -p "$PROFILE/screenshots"; cp -R "$first" "$PROFILE/screenshots/"
  launch editor CAP_GPUI_AUTO_SCREENSHOT_EDITOR=1
  sleep 15; screencapture -x "$OUT/shots/30-editor.png"; stop
fi

grep -h "CAP_GPUI_AUTO_WINDOW_SHOT\|screenshot captured\|screenshot capture failed\|desktop icons\|window picked\|wallpaper" "$OUT"/app-*.log | head -60
ls -la "$OUT/png" "$OUT/shots"
exit 0
