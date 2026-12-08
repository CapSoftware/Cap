#!/usr/bin/env bash
# Save All Cards on Linux (X11): a capture's card is up and its editor is
# open; a redaction is added and Save All Cards runs in the same moment. The
# written file is read back with tesseract.
#
#   run-linux.sh <cap-gpui binary> <native lib dir> <out dir>
set -uo pipefail
if [[ -z ${PROBE_BUS:-} ]]; then
    exec env PROBE_BUS=1 dbus-run-session -- bash "$0" "$@"
fi
APP=$1
LIBS=$2
OUT=$3
HERE=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots" "$OUT/export"
unset WAYLAND_DISPLAY
export DISPLAY=:81 XDG_SESSION_TYPE=x11
Xvfb "$DISPLAY" -screen 0 1920x1080x24 >/dev/null 2>&1 &
xvfb=$!
trap 'kill $xvfb 2>/dev/null' EXIT
sleep 1
python3 "$HERE/fixture.py" "$OUT/fixture.png"
cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshot_output":{"exportPath":"$OUT/export"}}
JSON
A="$OUT/profile/screenshots/Save shot.cap"
mkdir -p "$A"
cp "$OUT/fixture.png" "$A/original.png"
sed "s/NAME/Save shot/; s/MacOS/Linux/" "$HERE/meta.json" > "$A/recording-meta.json"
cp "$HERE/project-empty.json" "$A/project-config.json"
env LD_LIBRARY_PATH="$LIBS" \
    CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
    CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_AUTO_NO_MIC=1 \
    CAP_GPUI_PROBE_RESTORE_CARD="$A/original.png" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=15000,saveall,wait=4000,masksaveall,wait=10000" \
    RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
    "$APP" > "$OUT/app.log" 2>&1 &
pid=$!
for _ in $(seq 1 200); do
    grep -q "probe mask added" "$OUT/app.log" && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 10
kill "$pid" 2>/dev/null
sleep 2
kill -9 "$pid" 2>/dev/null
ls -la --time-style=full-iso "$OUT/export" > "$OUT/export.txt" 2>&1
ls -la "$A" > "$OUT/bundle.txt" 2>&1
{
    echo "== fixture"; tesseract "$OUT/fixture.png" - 2>/dev/null
    for f in "$OUT"/export/*; do echo "== $f"; tesseract "$f" - 2>/dev/null; done
} > "$OUT/ocr.txt"
grep -iE "probe|save|card|edit|error|panic|warn" "$OUT/app.log" | tail -n 80 > "$OUT/grep.txt"
exit 0
