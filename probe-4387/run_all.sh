#!/usr/bin/env bash
# run_all.sh <bins dir> <out dir> <variant>...   (macOS and Linux; Windows uses run_all.ps1)
# Each scenario: fresh throwaway profile, launch, wait, full-screen capture, kill.
set -uo pipefail
HERE=$(cd "$(dirname "$0")" && pwd)
BINS=$1 OUT=$2
shift 2
OS=$(uname -s)

shot() {
  case "$OS" in
    Darwin) screencapture -x "$1" ;;
    Linux) import -window root "$1" ;;
  esac
}

for v in "$@"; do
  app="$BINS/$v/cap-gpui"
  [ -x "$app" ] || { echo "no binary for $v"; continue; }
  while IFS='|' read -r name theme lang envs wait; do
    case "$name" in ''|'#'*) continue ;; esac
    if [ -n "${ONLY:-}" ] && [[ ",$ONLY," != *",$name,"* ]]; then continue; fi
    prof="$OUT/$v/profiles/$name"
    mkdir -p "$prof/recordings" "$prof/logs" "$OUT/$v/shots" "$OUT/$v/logs"
    printf '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"%s","uiLanguage":"%s"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}\n' "$theme" "$lang" > "$prof/store"
    mkdir -p "$prof/meetings"
    printf '{"enabled": true, "setupCompleted": true}\n' > "$prof/meetings/settings.json"
    args=()
    for kv in $envs; do
      if [ "$kv" = EDITOR ]; then
        cp -R "$HERE/fixture/Probe.cap" "$prof/recordings/Probe.cap"
        args+=("CAP_GPUI_AUTO_EDITOR=$prof/recordings/Probe.cap")
      else
        args+=("$kv")
      fi
    done
    if [ -n "${OWN_WINDOW_SHOTS:-}" ]; then
      args+=("CAP_GPUI_PROBE_SHOT=$OUT/$v/shots/$name" "CAP_GPUI_PROBE_SHOT_AT=$(( (wait - 2) * 1000 ))")
    fi
    env CAP_GPUI_APP_DATA_DIR="$prof" \
        CAP_GPUI_TAURI_STORE="$prof/store" \
        CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
        CAP_GPUI_LOG_DIR="$prof/logs" \
        CAP_GPUI_NO_TRAY=1 \
        CAP_GPUI_AUTO_NO_MIC=1 \
        RUST_LOG="${RUST_LOG:-warn,cap_gpui=info}" \
        "${args[@]}" \
        "$app" > "$OUT/$v/logs/$name.log" 2>&1 < /dev/null &
    pid=$!
    sleep "$wait"
    [ -n "${OWN_WINDOW_SHOTS:-}" ] || shot "$OUT/$v/shots/$name.png"
    if kill -0 "$pid" 2>/dev/null; then echo alive > "$OUT/$v/logs/$name.alive"; else echo exited > "$OUT/$v/logs/$name.alive"; fi
    cp "$prof/store" "$OUT/$v/logs/$name.store.json" 2>/dev/null
    kill "$pid" 2>/dev/null
    sleep 2
    kill -9 "$pid" 2>/dev/null
    cat "$prof"/logs/* 2>/dev/null | grep -a -E 'panicked|ERROR' > "$OUT/$v/logs/$name.probe.txt"
    echo "$v $name done"
  done < "$HERE/scenarios.txt"
done
exit 0
