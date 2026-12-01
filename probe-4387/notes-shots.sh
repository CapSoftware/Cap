#!/bin/bash
# notes-shots.sh <bins dir> <out dir>: Notes window + its microphone menu on the
# head debug build (588aa0d15e), light and dark, scratch profile, dev seed.
set -u
BINS=$1; OUT=$2
mkdir -p "$OUT"
ts() { date -u +%H:%M:%S; }
WINS=$OUT/wins
swiftc -O -o "$WINS" "$(dirname "$0")/wins.swift" || { echo "wins build failed"; exit 1; }

shoot() { # name theme secs state
  local name=$1 theme=$2 secs=$3 state=$4
  local R=$OUT/$name-$theme
  rm -rf "$R"; mkdir -p "$R/profile/logs" "$R/rec"
  printf '{"general_settings":{"theme":"%s","hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}' "$theme" > "$R/store.json"
  env CAP_GPUI_APP_DATA_DIR="$R/profile" CAP_GPUI_LOG_DIR="$R/profile/logs" CAP_GPUI_RECORDINGS_DIR="$R/rec" \
    CAP_GPUI_TAURI_STORE="$R/store.json" CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en RUST_LOG=warn,cap_gpui=info \
    CAP_GPUI_DOCS_SEED=8 CAP_GPUI_DOCS_OPEN=1 ${state:+CAP_GPUI_DOCS_STATE=$state} \
    "$BINS/head/cap-gpui" > "$R/app.log" 2>&1 &
  local pid=$!
  sleep "$secs"
  "$WINS" "$pid" > "$R/allwins.txt"
  awk '$5>=600' "$R/allwins.txt" | sort -k5,5nr > "$R/wins.txt"
  local n=0
  while read -r id layer x y w h rest; do
    n=$((n + 1))
    screencapture -x -o -l "$id" "$R/win$n-${w}x${h}.png"
  done < "$R/wins.txt"
  screencapture -x "$R/screen.png"
  kill "$pid" 2>/dev/null; sleep 2; kill -9 "$pid" 2>/dev/null
  echo "[$(ts)] $name $theme: $(wc -l < "$R/allwins.txt" | tr -d ' ') windows ($(awk '{printf "%sx%s@L%s ", $5, $6, $2}' "$R/allwins.txt")) panics=$(grep -c -i panicked "$R/app.log") DOCS READY=$(grep -c 'DOCS READY' "$R/app.log")"
}

for theme in light dark; do
  shoot window "$theme" 16 ""
  shoot mic-new "$theme" 20 "wait:2000,new,wait:2000,picker:mic,wait:1500"
  shoot mic-select "$theme" 20 "wait:2000,select:0,wait:2000,picker:mic,wait:1500"
done
echo "[$(ts)] notes shots done"
