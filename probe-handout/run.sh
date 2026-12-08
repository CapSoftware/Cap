#!/usr/bin/env bash
# Hand-out rows, real app:
#  1. an editor open on a redacted capture with a change it has not saved
#     yet, and the capture copied the way the Library window copies it;
#  2. the stack card's Open on a redacted capture with no drawn edit.
#
#   run.sh <cap-gpui binary> <out dir>
set -uo pipefail
APP=$1
OUT=$2
HERE=$(cd "$(dirname "$0")" && pwd)
TOOLS="$OUT/tools"
mkdir -p "$TOOLS" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots"
for tool in fixture ocr diff; do
    swiftc -O "$HERE/$tool.swift" -o "$TOOLS/$tool" || echo "swiftc $tool failed"
done
"$TOOLS/fixture" "$OUT/fixture.png"
cat > "$OUT/profile/store" <<'JSON'
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON

seed() {
    mkdir -p "$1"
    cp "$OUT/fixture.png" "$1/original.png"
    sed "s/NAME/$2/" "$HERE/meta.json" > "$1/recording-meta.json"
    cp "$HERE/project-masked.json" "$1/project-config.json"
}

launch() {
    local log=$1
    shift
    env CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
        CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
        CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
        CAP_GPUI_AUTO_NO_MIC=1 \
        RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
        "$@" "$APP" > "$log" 2>&1 &
    echo $!
}

stop() {
    kill "$1" 2>/dev/null
    sleep 2
    kill -9 "$1" 2>/dev/null
}

clipboard_png() {
    osascript -e "set f to open for access POSIX file \"$1\" with write permission" \
        -e 'set eof f to 0' \
        -e 'write (the clipboard as «class PNGf») to f' \
        -e 'close access f' > /dev/null 2>&1 || echo "no PNG on the clipboard" > "$1.txt"
}

ocr() {
    echo "== $1" >> "$OUT/ocr.txt"
    "$TOOLS/ocr" "$1" >> "$OUT/ocr.txt" 2>&1
}

ocr "$OUT/fixture.png"

# Row 1
A="$OUT/profile/screenshots/Open shot.cap"
seed "$A" "Open shot"
osascript -e 'set the clipboard to "empty"' > /dev/null 2>&1
stat -f '%Sm %N' -t '%T' "$A/project-config.json" > "$OUT/row1-times.txt"
pid=$(launch "$OUT/row1-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,bglistcopy,wait=6000,done")
for _ in $(seq 1 120); do
    grep -q "probe list copy done" "$OUT/row1-app.log" && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
date -u +%T >> "$OUT/row1-times.txt"
clipboard_png "$OUT/row1-clipboard.png"
screencapture -x "$OUT/row1-screen-at-copy.png"
stat -f '%Sm %N' -t '%T' "$A/project-config.json" "$A/edited.png" >> "$OUT/row1-times.txt" 2>&1
cp "$A/project-config.json" "$OUT/row1-project-at-copy.json" 2>/dev/null
sleep 14
ls -la "$A" > "$OUT/row1-bundle.txt" 2>&1
cp "$A/edited.png" "$OUT/row1-edited.png" 2>/dev/null
cp "$A/project-config.json" "$OUT/row1-project-after-done.json" 2>/dev/null
stop "$pid"
ocr "$OUT/row1-clipboard.png"
ocr "$OUT/row1-edited.png"
echo "clipboard vs edited after Done: $("$TOOLS/diff" "$OUT/row1-clipboard.png" "$OUT/row1-edited.png")" >> "$OUT/rows.txt"
echo "clipboard vs original: $("$TOOLS/diff" "$OUT/row1-clipboard.png" "$A/original.png")" >> "$OUT/rows.txt"
grep -iE "probe|copy|edit|error|panic|warn" "$OUT/row1-app.log" | tail -n 80 > "$OUT/row1-grep.txt"

# Row 2
B="$OUT/profile/screenshots/Stack shot.cap"
seed "$B" "Stack shot"
ls -la "$B" > "$OUT/row2-bundle-before.txt"
pid=$(launch "$OUT/row2-app.log" CAP_GPUI_PROBE_STACK_OPEN="$B/original.png")
for _ in $(seq 1 80); do
    pgrep -x Preview > /dev/null && break
    sleep 0.5
done
sleep 6
pgrep -x Preview > "$OUT/row2-preview-pid.txt"
lsof -c Preview 2>/dev/null | grep -E "\.png|\.cap" > "$OUT/row2-preview-files.txt"
screencapture -x "$OUT/row2-screen.png"
ls -la "$B" > "$OUT/row2-bundle-after.txt" 2>&1
cp "$B/edited.png" "$OUT/row2-edited.png" 2>/dev/null
ocr "$OUT/row2-screen.png"
ocr "$OUT/row2-edited.png"
for p in $(pgrep -x Preview); do kill "$p"; done
stop "$pid"
grep -iE "probe|stale|redraw|edit|error|panic|warn" "$OUT/row2-app.log" | tail -n 80 > "$OUT/row2-grep.txt"
exit 0
