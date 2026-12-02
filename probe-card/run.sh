#!/bin/bash
# Real-app proof for the screenshot card. Usage: run.sh <cap-gpui> <out dir>
# Takes real screenshots through the hotkey path in an isolated profile,
# drives the card with the debug harness and grabs full-screen stills.
set -u
BIN="$1"
W="$2"
mkdir -p "$W/stills" "$W/export"
case "$(uname -s)" in
  Darwin) OS=mac ;;
  Linux) OS=linux ;;
  *) OS=windows ;;
esac
SHOT() {
  case "$OS" in
    mac) /usr/sbin/screencapture -x "$W/stills/$1.png" ;;
    linux) import -window root "$W/stills/$1.png" ;;
    windows) powershell -NoProfile -Command "Add-Type -AssemblyName System.Windows.Forms,System.Drawing; \$b=[System.Windows.Forms.Screen]::PrimaryScreen.Bounds; \$i=New-Object System.Drawing.Bitmap \$b.Width,\$b.Height; \$g=[System.Drawing.Graphics]::FromImage(\$i); \$g.CopyFromScreen(\$b.Location,[System.Drawing.Point]::Empty,\$b.Size); \$i.Save('$(cygpath -w "$W/stills/$1.png" 2>/dev/null || echo "$W/stills/$1.png")')" ;;
  esac
  echo "still $1"
}
CLIP() {
  [ "$OS" = mac ] && osascript -e 'clipboard info' > "$W/stills/$1.txt" 2>&1
}
run_app() {
  local name="$1"; shift
  mkdir -p "$W/$name/appdata"
  if [ "$OS" = windows ]; then
    local envs=""
    for kv in "$@" "CAP_GPUI_APP_DATA_DIR=$(cygpath -w "$W/$name/appdata")" "CAP_GPUI_TAURI_STORE=$(cygpath -w "$W/$name/store")" "RUST_LOG=info"; do
      envs="$envs \$env:${kv%%=*}='${kv#*=}';"
    done
    powershell -NoProfile -Command "$envs Start-Process -FilePath '$(cygpath -w "$BIN")' -RedirectStandardError '$(cygpath -w "$W/$name/app.log")' -RedirectStandardOutput '$(cygpath -w "$W/$name/out.log")'"
  else
    env "$@" CAP_GPUI_APP_DATA_DIR="$W/$name/appdata" CAP_GPUI_TAURI_STORE="$W/$name/store" \
      RUST_LOG=info "$BIN" > "$W/$name/app.log" 2>&1 < /dev/null &
    echo $! > "$W/$name/pid"
  fi
}
stop_app() {
  if [ "$OS" = windows ]; then
    taskkill //F //IM cap-gpui.exe > /dev/null 2>&1
  else
    kill "$(cat "$W/$1/pid")" 2>/dev/null
  fi
  sleep 3
}
EXPORT="$W/export"
[ "$OS" = windows ] && EXPORT="$(cygpath -m "$W/export")"
CARD='{"showCard":true,"copy":false,"save":false,"upload":false,"openEditor":false,"pin":false,"exportLocation":"'"$EXPORT"'"}'
seed() {
  mkdir -p "$W/$1/appdata"
  echo '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true'"$3"'},"screenshot_after_capture":'"$2"'}' > "$W/$1/store"
}

# 1. Card after hotkey screenshots: keys before hover are not held, hover,
#    stack of two, key copy, fold and unfold, close, restore, save, drag end
#    (closes), drag end with Option (stays).
seed card "$CARD" ""
run_app card CAP_GPUI_AUTO_HOTKEY=screenshotDisplay,screenshotDisplay \
  CAP_GPUI_AUTO_SCREENSHOT_CARD=key:close,wait,wait,wait,wait,hover,wait,wait,key:preview,wait,wait,key:preview,wait,key:copy,wait,wait,wait,fold,wait,wait,unfold,wait,swipe:-90:0,wait,swipe:90:0,wait,restore,wait,wait,save,wait,wait,wait,restore,wait,drag_end,wait,wait,restore,drag_end_keep,wait,wait,wait
sleep 6;  SHOT 01-card-after-first-shot
sleep 3;  SHOT 02-stack-of-two
sleep 2;  SHOT 03-hover-controls
sleep 2;  SHOT 03b-space-preview
sleep 3;  SHOT 03c-preview-closed
sleep 2;  SHOT 04-after-key-copy
CLIP 04-clipboard
sleep 3;  SHOT 05-folded-tab
sleep 3;  SHOT 06-unfolded
sleep 2;  SHOT 07a-after-swipe-wrong-way
sleep 2;  SHOT 07-after-swipe-close
sleep 2;  SHOT 08-after-restore
sleep 4;  SHOT 09-after-save
ls -la "$W/export" > "$W/stills/09-export-dir.txt" 2>&1
sleep 9;  SHOT 10-after-drag-and-keep
stop_app card

# 2. Migration: an older "copy" choice keeps copying, with no card.
mkdir -p "$W/migrate/appdata"
echo '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"postScreenshotBehaviour":"copy"}}' > "$W/migrate/store"
run_app migrate CAP_GPUI_AUTO_HOTKEY=screenshotDisplay
sleep 9; SHOT 11-migrated-copy-no-card
CLIP 11-clipboard
stop_app migrate
cp "$W/migrate/store" "$W/stills/11-store-after.json"

# 3. Tray Restore Last Capture (macOS and Windows have a tray).
if [ "$OS" != linux ]; then
  seed tray "$CARD" ""
  run_app tray CAP_GPUI_AUTO_HOTKEY=screenshotDisplay CAP_GPUI_AUTO_SCREENSHOT_CARD=wait,wait,close \
    CAP_GPUI_AUTO_TRAY=restore_last_capture CAP_GPUI_AUTO_TRAY_DELAY=10000 \
    CAP_GPUI_TRAY_DUMP="$W/stills/12-tray-menu.txt"
  sleep 8;  SHOT 12-closed
  sleep 6;  SHOT 13-restored-from-tray
  stop_app tray
fi
grep -h "screenshot card\|screenshot cards\|screenshot preview\|after-capture\|global hotkey\|panicked" "$W"/*/app.log > "$W/stills/log-excerpt.txt" 2>/dev/null
echo done
exit 0
