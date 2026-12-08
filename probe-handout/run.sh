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

# Row 1: <name> <canvas steps> <log line that ends the copy>
row1() {
    local name=$1 steps=$2 marker=$3
    local A="$OUT/profile/screenshots/$name.cap"
    seed "$A" "$name"
    osascript -e 'set the clipboard to "empty"' > /dev/null 2>&1
    local pid
    pid=$(launch "$OUT/$name-app.log" \
        CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$A" \
        CAP_GPUI_AUTO_SCREENSHOT_CANVAS="$steps")
    for _ in $(seq 1 120); do
        grep -q "$marker" "$OUT/$name-app.log" && break
        kill -0 "$pid" 2>/dev/null || break
        sleep 0.5
    done
    sleep 3
    osascript -e "set f to open for access POSIX file \"$OUT/$name-clipboard.png\" with write permission" \
        -e 'set eof f to 0' \
        -e 'write (the clipboard as «class PNGf») to f' \
        -e 'close access f' > /dev/null 2>&1 || echo "$name: no PNG on the clipboard" >> "$OUT/rows.txt"
    sleep 12
    cp "$A/edited.png" "$OUT/$name-edited.png" 2>/dev/null
    stop "$pid"
    ocr "$OUT/$name-clipboard.png"
    ocr "$OUT/$name-edited.png"
    echo "$name clipboard vs edited after Done: $("$TOOLS/diff" "$OUT/$name-clipboard.png" "$OUT/$name-edited.png")" >> "$OUT/rows.txt"
    grep -iE "probe|copy|edit|error|panic|warn" "$OUT/$name-app.log" | tail -n 60 > "$OUT/$name-grep.txt"
}

row1 listsametick "wait=12000,bglistcopy=0,wait=6000,done" "probe list copy done"
row1 editorsametick "wait=12000,bgcopy,wait=6000,done" "probe editor copy start"

# Row 2b: the editor's Save in the same step as the pick; the newest PNG
# written anywhere under the home folder or the profile after a marker.
S="$OUT/profile/screenshots/savesametick.cap"
seed "$S" savesametick
touch "$OUT/save-marker"
sleep 1
pid=$(launch "$OUT/savesametick-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$S" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,bgsave,wait=8000,done")
for _ in $(seq 1 120); do
    grep -q "probe editor save start" "$OUT/savesametick-app.log" && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 20
saved=$(find "$HOME" "$OUT/profile" -newer "$OUT/save-marker" -type f \( -name "*.png" -o -name "*.jpg" \) \
    -not -path "*/screenshots/*" -not -path "*/tools/*" -not -path "*/Library/Caches/*" -not -path "$OUT/*.png" 2>/dev/null | head -1)
if [ -n "$saved" ]; then cp "$saved" "$OUT/savesametick-saved.${saved##*.}"; echo "savesametick saved: $saved" >> "$OUT/rows.txt"; else echo "savesametick: no saved file" >> "$OUT/rows.txt"; fi
cp "$S/edited.png" "$OUT/savesametick-edited.png" 2>/dev/null
stop "$pid"
for f in "$OUT"/savesametick-saved.*; do [ -f "$f" ] && ocr "$f"; done
ocr "$OUT/savesametick-edited.png"
grep -iE "probe|save|export|error|panic" "$OUT/savesametick-app.log" | tail -n 40 > "$OUT/savesametick-grep.txt"

# Left-aligned preset rows: a Left-aligned preset copied in its own step,
# and a Left-aligned preset followed by a centred one, then Done.
row1 leftpresetcopy "wait=12000,presetcopy=01,wait=6000,done" "probe preset copy start"
L="$OUT/profile/screenshots/leftthencentre.cap"
seed "$L" leftthencentre
pid=$(launch "$OUT/leftthencentre-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$L" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,preset=01,wait=5000,preset=11,wait=6000,done")
for _ in $(seq 1 160); do
    grep -q "step=Done" "$OUT/leftthencentre-app.log" && [ -f "$L/edited.png" ] && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 4
cp "$L/edited.png" "$OUT/leftthencentre-edited.png" 2>/dev/null || echo "leftthencentre: no edited.png" >> "$OUT/rows.txt"
cp "$L/project-config.json" "$OUT/leftthencentre-project.json" 2>/dev/null
stop "$pid"
ocr "$OUT/leftthencentre-edited.png"
grep -iE "probe|edit|error|panic" "$OUT/leftthencentre-app.log" | tail -n 40 > "$OUT/leftthencentre-grep.txt"

# Row 3: Done in the same step as the pick; the editor closes.
C="$OUT/profile/screenshots/donesametick.cap"
seed "$C" donesametick
pid=$(launch "$OUT/donesametick-app.log" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$C" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=12000,bgdone")
for _ in $(seq 1 120); do
    grep -q "probe editor done start" "$OUT/donesametick-app.log" && [ -f "$C/edited.png" ] && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
sleep 4
cp "$C/edited.png" "$OUT/donesametick-edited.png" 2>/dev/null || echo "donesametick: no edited.png" >> "$OUT/rows.txt"
cp "$C/project-config.json" "$OUT/donesametick-project.json" 2>/dev/null
stop "$pid"
ocr "$OUT/donesametick-edited.png"
echo "donesametick mask on disk: $(tr -d ' \n' < "$OUT/donesametick-project.json" | grep -o '"x":[0-9.]*,"y":[0-9.]*' | head -1)" >> "$OUT/rows.txt"
grep -iE "probe|copy|edit|error|panic|warn" "$OUT/donesametick-app.log" | tail -n 60 > "$OUT/donesametick-grep.txt"
exit 0
