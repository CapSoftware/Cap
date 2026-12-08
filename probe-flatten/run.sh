#!/usr/bin/env bash
# Flatten then Inset, real app, with each canvas reload held 4 s
# (CAP_GPUI_PROBE_SLOW_RELOAD_MS) so the flatten ends while the inset
# reload runs.
#   run.sh <cap-gpui binary> <out dir> <close|undo>
set -uo pipefail
APP=$1
OUT=$2
MODE=$3
HERE=$(cd "$(dirname "$0")" && pwd)
TOOLS="$OUT/tools"
mkdir -p "$TOOLS" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots" "$OUT/export"
for tool in fixture red; do
    swiftc -O "$HERE/$tool.swift" -o "$TOOLS/$tool" || echo "swiftc $tool failed"
done
"$TOOLS/fixture" "$OUT/fixture.png"
cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshot_output":{"exportPath":"$OUT/export"}}
JSON
A="$OUT/profile/screenshots/Flatten shot.cap"
mkdir -p "$A"
cp "$OUT/fixture.png" "$A/original.png"
sed "s/NAME/Flatten shot/" "$HERE/meta.json" > "$A/recording-meta.json"
cp "$HERE/project-empty.json" "$A/project-config.json"
if [ "$MODE" = close ]; then
    STEPS="wait=10000,draw,flatteninset,wait=7000,state,wait=3000,escape"
    WANT=1
elif [ "$MODE" = plain ]; then
    STEPS="wait=10000,draw,crop,flattenon,commit,wait=7000,state,wait=3000,escape"
    WANT=1
elif [ "$MODE" = plainundo ]; then
    STEPS="wait=10000,draw,crop,flattenon,commit,wait=7000,state,undo,wait=7000,state"
    WANT=2
else
    STEPS="wait=10000,draw,flatteninset,wait=7000,state,undo,wait=7000,state,undo,wait=7000,state"
    WANT=3
fi
env CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
    CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_AUTO_NO_MIC=1 \
    CAP_GPUI_PROBE_SLOW_RELOAD_MS=4000 \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="$STEPS" \
    RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
    "$APP" > "$OUT/app.log" 2>&1 &
pid=$!
shot=0
for _ in $(seq 1 240); do
    n=$(grep -c "probe state" "$OUT/app.log")
    if [ "$n" -gt "$shot" ]; then
        sleep 1
        shot=$n
        screencapture -x "$OUT/screen-$shot.png"
        [ "$shot" -ge "$WANT" ] && break
    fi
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 15
kill "$pid" 2>/dev/null
sleep 2
kill -9 "$pid" 2>/dev/null
ls -la "$A" > "$OUT/bundle.txt" 2>&1
(cd "$A" && md5 -r *.png) > "$OUT/md5.txt" 2>&1
for f in "$A"/*.json; do echo "== $f"; cat "$f"; echo; done > "$OUT/bundle-json.txt" 2>&1
{
    for f in "$OUT"/screen-*.png "$A"/*.png; do echo "== $f"; "$TOOLS/red" "$f"; done
} > "$OUT/red.txt" 2>&1
grep -iE "probe|flatten|canvas|error|panic" "$OUT/app.log" | tail -n 80 > "$OUT/grep.txt"
exit 0
