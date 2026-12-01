#!/usr/bin/env bash
# editor.sh <bins dir with base/ head/> <projects dir> <out dir>
# Zoom panel shots in light and dark, then timed playback of a project with
# Slow, Fast and Instant zooms, base and head interleaved.
set -uo pipefail
BINS=$1 PROJECTS=$2 OUT=$3
OS=$(uname -s)
mkdir -p "$OUT"

shot() {
  case "$OS" in
    Darwin) screencapture -x "$1" ;;
    Linux) import -window root "$1" ;;
  esac
}

# launch <side> <name> <theme> <project> <wait secs> [ENV=value ...]
launch() {
  local side=$1 name=$2 theme=$3 project=$4 wait=$5
  shift 5
  local app="$BINS/$side/cap-gpui" prof="$OUT/$side/profiles/$name"
  mkdir -p "$prof/recordings" "$prof/logs" "$OUT/$side/shots" "$OUT/$side/logs" "$prof/meetings"
  printf '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"%s","uiLanguage":"en"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}\n' "$theme" > "$prof/store"
  printf '{"enabled": true, "setupCompleted": true}\n' > "$prof/meetings/settings.json"
  cp -R "$PROJECTS/$project.cap" "$prof/recordings/$project.cap"
  env CAP_GPUI_APP_DATA_DIR="$prof" \
      CAP_GPUI_TAURI_STORE="$prof/store" \
      CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
      CAP_GPUI_LOG_DIR="$prof/logs" \
      CAP_GPUI_NO_TRAY=1 \
      CAP_GPUI_AUTO_NO_MIC=1 \
      CAP_GPUI_MUTE_AUDIO=1 \
      CAP_GPUI_AUTO_EDITOR="$prof/recordings/$project.cap" \
      RUST_LOG="warn,cap_gpui=info,cap_editor=info" \
      "$@" \
      "$app" > "$OUT/$side/logs/$name.log" 2>&1 < /dev/null &
  local pid=$!
  sleep "$wait"
  [ "${SHOT:-1}" = 1 ] && shot "$OUT/$side/shots/$name.png"
  if kill -0 "$pid" 2>/dev/null; then echo alive; else echo exited; fi > "$OUT/$side/logs/$name.alive.txt"
  kill "$pid" 2>/dev/null
  sleep 2
  kill -9 "$pid" 2>/dev/null
  cat "$prof"/logs/* "$OUT/$side/logs/$name.log" 2>/dev/null | sed 's/\x1b\[[0-9;]*m//g' > "$OUT/$side/logs/$name.all.log"
  echo "$side $name done"
}

for side in base head; do
  for theme in light dark; do
    launch $side "zoom-slow-$theme" $theme many_speeds 45 CAP_GPUI_AUTO_SELECT=zoom:0
    launch $side "zoom-instant-$theme" $theme many_speeds 35 CAP_GPUI_AUTO_SELECT=zoom:3
    launch $side "zoom-multi-$theme" $theme many_speeds 35 CAP_GPUI_AUTO_SELECT=zoom:0,1,2
  done
done

# Playback: 25 s from the start of a project with Slow, Fast and Instant zooms.
for round in 1 2; do
  order="base head"; [ $round = 2 ] && order="head base"
  for side in $order; do
    SHOT=0 launch $side "play-$round" dark many_speeds 70 CAP_GPUI_AUTO_PLAYBACK=25
  done
done

{
  for side in base head; do
    for round in 1 2; do
      line=$(grep -a "Playback stats" "$OUT/$side/logs/play-$round.all.log" | tail -1)
      echo "PLAYBACK $side round=$round ${line:-no stats line}"
    done
  done
} | tee "$OUT/playback.txt"
grep -a -h -E "panicked|ERROR" "$OUT"/*/logs/*.all.log | head -40 > "$OUT/errors.txt"
exit 0
