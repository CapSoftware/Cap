#!/usr/bin/env bash
# Temporary. Launches a Cap binary on Xvfb and prints what the bundled
# wallpaper and music lookups resolved to (CAP_GPUI_AUTO_RESOURCE_PROBE).
# Usage: probe.sh <name> <binary> <out-dir> <ffmpeg lib dir>
set -uo pipefail
name=$1 exe=$2 out=$3 libs=$4
profile=$out/$name
mkdir -p "$profile/recordings" "$profile/logs"
printf '%s' '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false}}' >"$profile/store"
env -u WAYLAND_DISPLAY DISPLAY=:78 XDG_SESSION_TYPE=x11 LD_LIBRARY_PATH="$libs" \
  CAP_GPUI_APP_DATA_DIR="$profile" CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
  CAP_GPUI_LOG_DIR="$profile/logs" CAP_GPUI_NO_TRAY=1 CAP_GPUI_AUTO_NO_MIC=1 \
  CAP_GPUI_AUTO_RESOURCE_PROBE=1 RUST_LOG=cap_gpui=info \
  dbus-run-session -- "$exe" >"$profile/app.log" 2>&1 &
runner=$!
for _ in $(seq 120); do
  grep -aq "bundled resources probe" "$profile/app.log" && break
  kill -0 "$runner" 2>/dev/null || break
  sleep 0.5
done
pkill -x "$(basename "$exe")" 2>/dev/null
kill "$runner" 2>/dev/null
wait "$runner" 2>/dev/null
sleep 1
line=$(grep -a "bundled resources probe" "$profile/app.log" | sed 's/\x1b\[[0-9;]*m//g' | head -1)
echo "$name: ${line:-NO PROBE LINE}"
[[ -n $line ]] || tail -n 40 "$profile/app.log"
printf '%s\n' "$line" >"$out/$name.txt"
