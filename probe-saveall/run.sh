#!/usr/bin/env bash
# Save All Cards, real app: a capture's card is up and its editor is open;
# a redaction is added and Save All Cards runs in the same moment, before the
# editor's delayed save. The written file is read back.
#
#   run.sh <cap-gpui binary> <out dir>
set -uo pipefail
APP=$1
OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd)
TOOLS="$OUT/tools"
mkdir -p "$TOOLS" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots" "$OUT/export"
for tool in fixture ocr; do
    swiftc -O "$HERE/$tool.swift" -o "$TOOLS/$tool" || echo "swiftc $tool failed"
done
"$TOOLS/fixture" "$OUT/fixture.png"
cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshot_output":{"exportPath":"$OUT/export"}}
JSON
A="$OUT/profile/screenshots/Save shot.cap"
mkdir -p "$A"
cp "$OUT/fixture.png" "$A/original.png"
sed "s/NAME/Save shot/" "$HERE/meta.json" > "$A/recording-meta.json"
cp "$HERE/project-empty.json" "$A/project-config.json"
env CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
    CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_AUTO_NO_MIC=1 \
    CAP_GPUI_PROBE_RESTORE_CARD="$A/original.png" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,saveall,wait=4000,masksaveall,wait=10000" \
    RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
    "$APP" > "$OUT/app.log" 2>&1 &
pid=$!
for _ in $(seq 1 160); do
    grep -q "probe mask added" "$OUT/app.log" && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 10
screencapture -x "$OUT/screen.png"
kill "$pid" 2>/dev/null
sleep 2
kill -9 "$pid" 2>/dev/null
ls -laT "$OUT/export" > "$OUT/export.txt" 2>&1
ls -la "$A" > "$OUT/bundle.txt" 2>&1
{
    echo "== fixture"; "$TOOLS/ocr" "$OUT/fixture.png"
    for f in "$OUT"/export/*; do echo "== $f"; "$TOOLS/ocr" "$f"; done
} > "$OUT/ocr.txt" 2>&1
grep -iE "probe|save|card|edit|error|panic|warn" "$OUT/app.log" | tail -n 80 > "$OUT/grep.txt"
exit 0
