#!/usr/bin/env bash
# run_linux.sh <cap-gpui> <work dir> <arm: b|h> [only names...]: each case in cases.txt for the
# arm on the real app: fresh profile, the same speech played into micA (ALSA "default", the
# note's microphone) and micB (ALSA "jack", the backup), the Notes toggle at 6 s and after the
# note's length, the app's capture streams polled every 0.25 s, then bm_analyze.py.
set -uo pipefail
BIN=$1; WORK=$2; ARM=$3; shift 3
ONLY=" $* "
HERE=$(cd "$(dirname "$0")" && pwd)
MODELS=${CAP_MEETINGS_MODELS:?models dir}
mkdir -p "$WORK"
epoch() { python3 -c 'import time;print(int(time.time()*1000))'; }
export DISPLAY=:93
Xvfb $DISPLAY -screen 0 1920x1080x24 -nolisten tcp > "$WORK/xvfb.log" 2>&1 &
source "$HERE/pulse_setup.sh" "$WORK"
pactl list short sources > "$WORK/sources.txt"
SRC_A=$(awk '$2 == "micA" {print $1}' "$WORK/sources.txt"); SRC_B=$(awk '$2 == "micB" {print $1}' "$WORK/sources.txt")
openbox > "$WORK/openbox.log" 2>&1 &
ffmpeg -v error -y -i "$HERE/speech.ogg" -ac 1 -ar 48000 -f s16le "$WORK/speech.raw"
sleep 1

dev() { case $1 in A) echo default;; B) echo jack;; NOPE) echo "Nope Mic";; *) echo "";; esac; }

run_case() { # <name> <secs> <mic> <backup> <mic audio> <backup audio> <env...>
  local name=$1 secs=$2 mic=$3 backup=$4 mic_audio=$5 backup_audio=$6; shift 6
  local R=$WORK/$name
  rm -rf "$R"; mkdir -p "$R/home" "$R/data/meetings"
  asoundrc_b "$R/home/.asoundrc"
  local M=$R/home/.local/share/so.cap.desktop/transcription_models
  mkdir -p "$M"; for f in "$MODELS"/*; do ln -s "$f" "$M/"; done
  local backup_json=""
  [ "$backup" != "-" ] && backup_json=", \"backupMicrophone\": \"$(dev "$backup")\""
  echo "{\"enabled\": true, \"setupCompleted\": true, \"notifications\": {\"scheduled\": false, \"detected\": false, \"leadSecs\": 120}, \"transcription\": {\"engine\": \"local\", \"live\": true}, \"recording\": {\"keepAudio\": true, \"microphone\": {\"kind\": \"named\", \"name\": \"$(dev "$mic")\"}$backup_json}}" > "$R/data/meetings/settings.json"
  # BM_MAIN_MIC=1: the main window also has the note's microphone selected (its feed is open
  # from launch); unset: the main window has no microphone, so the note opens its own.
  local main_mic=""; [ -n "${BM_MAIN_MIC:-}" ] && main_mic='"micName":"default"'
  echo "{\"general_settings\":{\"hasCompletedOnboarding\":true,\"hasCompletedStartup\":true,\"enableNotifications\":false,\"enableTelemetry\":false,\"recordingCountdown\":0},\"recording_settings\":{$main_mic}}" > "$R/data/store"
  local stop=$((6 + secs))
  : > "$R/marks.txt"; : > "$R/players.pid"
  echo "players $(epoch)" >> "$R/marks.txt"
  # Both microphones carry speech: one player into the combined sink, so they hear the same moment.
  if [ "$mic_audio" = speech ] && [ "$backup_audio" = speech ]; then
    pacat --playback --device=micboth --latency-msec=50 --raw --format=s16le --rate=48000 --channels=1 < "$WORK/speech.raw" &
    echo $! >> "$R/players.pid"
    mic_audio=done; backup_audio=done
  fi
  if [ "$mic_audio" = speech ]; then
    pacat --playback --device=micsinkA --latency-msec=50 --raw --format=s16le --rate=48000 --channels=1 < "$WORK/speech.raw" &
    echo $! >> "$R/players.pid"
  fi
  if [ "$backup_audio" = speech ]; then
    pacat --playback --device=micsinkB --latency-msec=50 --raw --format=s16le --rate=48000 --channels=1 < "$WORK/speech.raw" &
    echo $! >> "$R/players.pid"
  fi
  sleep 1
  echo "launch $(epoch)" >> "$R/marks.txt"
  env HOME="$R/home" CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_RECORDINGS_DIR="$R/rec" CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en \
    CAP_GPUI_BM_STEPS="start@6,stop@$stop" "$@" \
    RUST_LOG=warn,cap_gpui=info,cap_desktop_gpui=info,cap_meetings=info,cap_recording=info \
    "$BIN" < /dev/null > "$R/app.log" 2> "$R/app.err" &
  local P=$!
  echo "pid $P" >> "$R/marks.txt"
  python3 "$HERE/srcpoll.py" "$P" "$R" "$SRC_A" "$SRC_B" &
  local POLL=$!
  sleep $((stop + 15))
  pactl list source-outputs > "$R/source-outputs.txt" 2>&1
  kill $P; sleep 2; kill -9 $P 2> /dev/null; wait $POLL 2> /dev/null
  while read -r pp; do kill "$pp" 2> /dev/null; done < "$R/players.pid"
  python3 "$HERE/bm_analyze.py" "$R" "$HERE/keys.tsv" | tee -a "$WORK/summary.txt"
}

grep -v '^#' "$HERE/cases.txt" | while IFS='|' read -r name arms secs mic backup mic_audio backup_audio envs; do
  [ -z "$name" ] && continue
  [[ "$arms" != *"$ARM"* ]] && continue
  [[ "$ONLY" != "  " && "$ONLY" != *" $name "* ]] && continue
  envlist=()
  [ -n "$envs" ] && IFS=';' read -r -a envlist <<< "$envs"
  run_case "$name" "$secs" "$mic" "$backup" "$mic_audio" "$backup_audio" "${envlist[@]}" < /dev/null
done
echo "== summary"; cat "$WORK/summary.txt"
grep -sh "BM_STEP\|backup microphone\|taken from\|meeting health line\|microphone's health\|panicked" "$WORK"/*/app.log "$WORK"/*/app.err | head -200 || true
exit 0
