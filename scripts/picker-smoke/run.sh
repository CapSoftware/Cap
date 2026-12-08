#!/usr/bin/env bash
set -euo pipefail

APP=$1
OUT=$2
mkdir -p "$OUT/profile/recordings" "$OUT/profile/logs"
# --- R10 probe-branch only (never in a PR): bar and Settings > Shortcuts stills ---
if [ "$(basename "$OUT")" = picker-smoke ]; then
    r10() {
        local here
        here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
        local py=python3
        case "$(uname -s)" in MINGW*|MSYS*|CYGWIN*) py=python ;; esac
        "$py" -m pip install --quiet --user pillow numpy || "$py" -m pip install --quiet --user --break-system-packages pillow numpy || return 0
        local store='{"general_settings":{"serverUrl":"http://127.0.0.1:9","hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}'
        local dir pid
        # Settings > Shortcuts.
        dir="$OUT/r10-settings"; mkdir -p "$dir/recordings" "$dir/logs"; printf '%s' "$store" > "$dir/store"
        env CAP_GPUI_APP_DATA_DIR="$dir" CAP_GPUI_RECORDINGS_DIR="$dir/recordings" CAP_GPUI_LOG_DIR="$dir/logs" \
            CAP_GPUI_AUTO_SETTINGS=hotkeys RUST_LOG=cap_gpui=info "$APP" > "$dir/app.log" 2>&1 &
        pid=$!
        sleep 25
        "$py" "$here/r10_capture.py" shot "$OUT/r10-settings.png"
        "$py" "$here/r10_capture.py" hash "$OUT/r10-settings.png"
        kill "$pid" 2>/dev/null || true
        sleep 3
        # A Studio display recording: the bar, with its draw button on macOS.
        dir="$OUT/r10-bar"; mkdir -p "$dir/recordings" "$dir/logs"; printf '%s' "$store" > "$dir/store"
        env CAP_GPUI_APP_DATA_DIR="$dir" CAP_GPUI_RECORDINGS_DIR="$dir/recordings" CAP_GPUI_LOG_DIR="$dir/logs" \
            CAP_GPUI_AUTO_NO_MIC=1 CAP_GPUI_AUTO_RECORD=studio:20 RUST_LOG=cap_gpui=info "$APP" > "$dir/app.log" 2>&1 &
        pid=$!
        for _ in $(seq 1 120); do grep -q "recording started" "$dir/app.log" && break; sleep 0.5; done
        echo "R10 recording_started=$(grep -c 'recording started' "$dir/app.log")"
        sleep 5
        "$py" "$here/r10_capture.py" shot "$OUT/r10-bar-full.png"
        "$py" "$here/r10_capture.py" bar "$OUT/r10-bar-full.png" "$OUT/r10-bar.png"
        for _ in $(seq 1 80); do grep -q "recording finished" "$dir/app.log" && break; sleep 0.5; done
        kill "$pid" 2>/dev/null || true
        sleep 3
    }
    r10 || true
fi
# --- end R10 ---
cat > "$OUT/profile/store" <<'JSON'
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON
report="$OUT/report.json"
rm -f "$report"

env CAP_GPUI_APP_DATA_DIR="$OUT/profile" \
    CAP_GPUI_RECORDINGS_DIR="$OUT/profile/recordings" \
    CAP_GPUI_LOG_DIR="$OUT/profile/logs" \
    CAP_GPUI_AUTO_NO_MIC=1 \
    CAP_PICKER_PROBE_OUTPUT="$report" \
    RUST_LOG="${RUST_LOG:-cap_gpui=info}" \
    "$APP" > "$OUT/app.log" 2>&1 &
pid=$!

for _ in $(seq 1 "${PICKER_SMOKE_POLLS:-240}"); do
    [ -s "$report" ] && break
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.5
done
kill "$pid" 2>/dev/null || true

if [ ! -s "$report" ]; then
    echo "picker probe wrote no report" >&2
    tail -n 80 "$OUT/app.log" >&2 || true
    exit 1
fi
cat "$report"
echo
grep -q '^{"passed":true,' "$report"
