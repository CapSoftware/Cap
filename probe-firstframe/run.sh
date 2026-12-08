#!/usr/bin/env bash
# First frame row, real app: a capture opens with PELICAN redacted; its first
# frame is held (probe seam), a padded background is picked while it is on
# its way, the held frame then lands, and Done is pressed before the next
# frame. The edited.png Done writes is read back.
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
A="$OUT/profile/screenshots/Secret shot.cap"
mkdir -p "$A"
cp "$OUT/fixture.png" "$A/original.png"
sed "s/NAME/Secret shot/" "$HERE/meta.json" > "$A/recording-meta.json"
cp "$HERE/project.json" "$A/project-config.json"
env CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
    CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_AUTO_NO_MIC=1 \
    CAP_GPUI_PROBE_SLOW_FIRST_FRAME_MS=4000 \
    CAP_GPUI_PROBE_SLOW_LATER_FRAME_MS=20000 \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="padding=20,wait=9000,done,wait=30000" \
    RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
    "$APP" > "$OUT/app.log" 2>&1 &
pid=$!
# The editor redraws an older edit when it opens; only the file Done writes
# after its harness step counts.
for _ in $(seq 1 160); do
    grep -q "step=Done" "$OUT/app.log" && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
opened=$(md5 -q "$A/edited.png" 2>/dev/null || echo none)
cp "$A/project-config.json" "$OUT/project-before-done.json" 2>/dev/null
echo "edited.png before Done: $opened" > "$OUT/done.txt"
for _ in $(seq 1 60); do
    now=$(md5 -q "$A/edited.png" 2>/dev/null || echo none)
    [ "$now" != "$opened" ] && break
    sleep 0.5
done
echo "edited.png after Done: $(md5 -q "$A/edited.png" 2>/dev/null || echo none)" >> "$OUT/done.txt"
sleep 3
screencapture -x "$OUT/screen.png"
kill "$pid" 2>/dev/null
sleep 2
kill -9 "$pid" 2>/dev/null
cp "$A/project-config.json" "$OUT/project-after.json" 2>/dev/null
cp "$A/edited.png" "$OUT/edited.png" 2>/dev/null
ls -la "$A" > "$OUT/bundle.txt" 2>&1
{
    echo "== fixture"; "$TOOLS/ocr" "$OUT/fixture.png"
    echo "== edited.png"
    if [ -f "$OUT/edited.png" ]; then "$TOOLS/ocr" "$OUT/edited.png"; else echo "NO EDITED PNG"; fi
} > "$OUT/ocr.txt" 2>&1
for f in project-before-done project-after; do
    python3 -c "import json,sys; p=json.load(open(sys.argv[1])); a=p['annotations'][0]; print(sys.argv[2], 'padding', p['background'].get('padding'), 'mask', a['x'], a['y'], a['width'], a['height'])" "$OUT/$f.json" "$f" >> "$OUT/ocr.txt" 2>&1
done
cat "$OUT/done.txt" >> "$OUT/ocr.txt"
echo "secret words in edited.png: $(sed -n '/== edited.png/,$p' "$OUT/ocr.txt" | grep -ci pelican)" >> "$OUT/ocr.txt"
grep -iE "probe|harness|frame|save|edit|error|panic|warn" "$OUT/app.log" | tail -n 80 > "$OUT/grep.txt"
exit 0
