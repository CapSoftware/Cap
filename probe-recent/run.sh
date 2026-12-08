#!/usr/bin/env bash
# Recent hand-out rows, real app, editor open with a redaction not yet saved:
#  1. a Recent drag at once: nothing, or the redacted edit;
#  2. a second Recent drag after the editor wrote: the redacted edit;
#  3. a Recent Copy in the same state (fresh capture): the edit as shown;
#  4. a capture with a drawn edit, its editor open with no changes: the band
#     selects it (hover), and the first drag (the next step, 1.5 s later)
#     goes out.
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
    cp "$HERE/project-empty.json" "$1/project-config.json"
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

wait_for() {
    for _ in $(seq 1 120); do
        [ -e "$1" ] && return 0
        kill -0 "$2" 2>/dev/null || return 1
        sleep 0.5
    done
    return 1
}

ocr() {
    echo "== $1" >> "$OUT/ocr.txt"
    if [ -f "$1" ]; then "$TOOLS/ocr" "$1" >> "$OUT/ocr.txt" 2>&1; else echo "(no file)" >> "$OUT/ocr.txt"; fi
}

ocr "$OUT/fixture.png"

# Rows 1 and 2
A="$OUT/profile/screenshots/Drag shot.cap"
seed "$A" "Drag shot"
pid=$(launch "$OUT/drag-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,mask,recentdrag=$OUT/drag1,wait=5000,recentdrag=$OUT/drag2,wait=5000,recentdrag=$OUT/drag3,wait=3000,done")
wait_for "$OUT/drag3/handed.txt" "$pid"
sleep 6
ls -la "$A" > "$OUT/drag-bundle.txt" 2>&1
cp "$A/edited.png" "$OUT/drag-edited-after-done.png" 2>/dev/null
stop "$pid"
for n in 1 2 3; do
    echo "drag$n handed: $(cat "$OUT/drag$n/handed.txt" 2>/dev/null || echo 'no answer')" >> "$OUT/rows.txt"
    ocr "$OUT/drag$n/dropped.png"
done
grep -iE "probe|edit|error|panic|warn" "$OUT/drag-app.log" | tail -n 80 > "$OUT/drag-grep.txt"

# Row 3
B="$OUT/profile/screenshots/Copy shot.cap"
seed "$B" "Copy shot"
osascript -e 'set the clipboard to "empty"' > /dev/null 2>&1
pid=$(launch "$OUT/copy-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$B" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,mask,recentcopy,wait=6000,done")
for _ in $(seq 1 60); do
    grep -q "probe recent copy start" "$OUT/copy-app.log" && break
    sleep 0.5
done
sleep 4
osascript -e "set f to open for access POSIX file \"$OUT/copy-clipboard.png\" with write permission" \
    -e 'set eof f to 0' \
    -e 'write (the clipboard as «class PNGf») to f' \
    -e 'close access f' > /dev/null 2>&1 || echo "no PNG on the clipboard" >> "$OUT/rows.txt"
sleep 8
cp "$B/edited.png" "$OUT/copy-edited-after-done.png" 2>/dev/null
ls -la "$B" > "$OUT/copy-bundle.txt" 2>&1
stop "$pid"
ocr "$OUT/copy-clipboard.png"
ocr "$OUT/copy-edited-after-done.png"
echo "copy clipboard vs edited after Done: $("$TOOLS/diff" "$OUT/copy-clipboard.png" "$OUT/copy-edited-after-done.png")" >> "$OUT/rows.txt"
echo "copy clipboard vs original: $("$TOOLS/diff" "$OUT/copy-clipboard.png" "$OUT/fixture.png")" >> "$OUT/rows.txt"
grep -iE "probe|edit|copy|error|panic|warn" "$OUT/copy-app.log" | tail -n 80 > "$OUT/copy-grep.txt"
# Row 4
C="$OUT/profile/screenshots/Edited shot.cap"
seed "$C" "Edited shot"
pid=$(launch "$OUT/nochange-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$C" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,mask,wait=2000,done")
for _ in $(seq 1 80); do [ -f "$C/edited.png" ] && break; sleep 0.5; done
sleep 3
stop "$pid"
ls -la "$C" > "$OUT/nochange-bundle-before.txt" 2>&1
pid=$(launch "$OUT/nochange-app.log.2" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$C" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,recenthover,recentdrag=$OUT/nochange")
wait_for "$OUT/nochange/handed.txt" "$pid"
sleep 2
stop "$pid"
echo "nochange first drag handed: $(cat "$OUT/nochange/handed.txt" 2>/dev/null || echo 'no answer')" >> "$OUT/rows.txt"
ocr "$OUT/nochange/dropped.png"
grep -iE "probe|edit|error|panic|warn" "$OUT/nochange-app.log.2" | tail -n 60 > "$OUT/nochange-grep.txt"
exit 0
