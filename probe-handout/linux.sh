#!/usr/bin/env bash
# Linux pixel row, real app under Xvfb: a background picked and Done in the
# same step; edited.png read with tesseract.
#
#   linux.sh <cap-gpui binary> <native libs dir> <out dir>
set -uo pipefail
APP=$1
LIBS=$2
OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots"
export DISPLAY=:99
Xvfb "$DISPLAY" -screen 0 1920x1080x24 >/dev/null 2>&1 &
XVFB=$!
sleep 2
python3 "$HERE/fixture.py" "$OUT/fixture.png"
cat > "$OUT/profile/store" <<'JSON'
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON

ocr() {
    echo "== $1" >> "$OUT/ocr.txt"
    tesseract "$1" - 2>/dev/null | tr -s '\n' >> "$OUT/ocr.txt"
}
ocr "$OUT/fixture.png"

C="$OUT/profile/screenshots/donesametick.cap"
mkdir -p "$C"
cp "$OUT/fixture.png" "$C/original.png"
sed "s/NAME/donesametick/" "$HERE/meta.json" > "$C/recording-meta.json"
cp "$HERE/project-masked.json" "$C/project-config.json"
env LD_LIBRARY_PATH="$LIBS" CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_NO_TRAY=1 CAP_GPUI_AUTO_NO_MIC=1 RUST_LOG="cap_gpui=info" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$C" CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=15000,bgdone" \
    dbus-run-session -- "$APP" > "$OUT/donesametick-app.log" 2>&1 &
pid=$!
for _ in $(seq 1 180); do
    grep -q "probe editor done start" "$OUT/donesametick-app.log" && [ -f "$C/edited.png" ] && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 4
cp "$C/edited.png" "$OUT/donesametick-edited.png" 2>/dev/null || echo "donesametick: no edited.png" >> "$OUT/rows.txt"
cp "$C/project-config.json" "$OUT/donesametick-project.json" 2>/dev/null
kill "$pid" 2>/dev/null
sleep 2
kill -9 "$pid" 2>/dev/null
ocr "$OUT/donesametick-edited.png"
echo "donesametick mask on disk: $(tr -d ' \n' < "$OUT/donesametick-project.json" | grep -o '"x":[0-9.]*,"y":[0-9.]*' | head -1)" >> "$OUT/rows.txt"
grep -iE "probe|edit|error|panic|warn" "$OUT/donesametick-app.log" | tail -n 60 > "$OUT/donesametick-grep.txt"
kill "$XVFB" 2>/dev/null
exit 0
