#!/usr/bin/env bash
# Temporary proof for the main window's incomplete recording card in the real
# app on Linux (Xvfb) and Windows: Discard answered Yes, Discard answered No,
# and Recover. A Studio recording is killed mid-flight; each case relaunches
# the app on a copy of that profile. CAP_GPUI_AUTO_DISCARD and
# CAP_GPUI_AUTO_RECOVER press the card's buttons; the confirmation is answered
# from outside the app (X input on Linux, UI Automation on Windows).
# Usage: run.sh <cap-gpui> <out-dir> [VAR=value for the recording launch ...]
set -uo pipefail
bin=$1 out=$2
shift 2
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out" && : >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" | tee -a "$out/result.txt"; }
case "$(uname -s)" in Linux) os=linux ;; *) os=windows ;; esac

launch() {
  local profile=$1 name=$2
  shift 2
  env CAP_GPUI_APP_DATA_DIR="$profile" CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
    CAP_GPUI_LOG_DIR="$profile/logs" CAP_GPUI_NO_TRAY=1 CAP_GPUI_AUTO_NO_MIC=1 \
    RUST_BACKTRACE=1 RUST_LOG=cap_gpui=info,cap_recording=info "$@" \
    "$bin" >"$profile/$name.log" 2>&1 &
  pid=$!
}
alive() { kill -0 "$pid" 2>/dev/null; }
stop_hard() {
  if [[ $os == windows ]]; then taskkill //F //IM cap-gpui.exe >/dev/null 2>&1; else kill -9 "$pid"; fi
  wait "$pid" 2>/dev/null
}
stop() {
  if [[ $os == windows ]]; then taskkill //F //IM cap-gpui.exe >/dev/null 2>&1; else kill "$pid" 2>/dev/null; fi
  wait "$pid" 2>/dev/null
}
project_of() { find "$1/recordings" -maxdepth 1 -name '*.cap' | head -1; }
status_of() { tr -d ' \r\n' <"$1/recording-meta.json" 2>/dev/null | grep -o '"status":{"status":"[A-Za-z]*"' | sed 's/.*"\([A-Za-z]*\)"$/\1/'; }
panics() { grep -a -c -i -E 'already (mutably )?borrowed|panicked at' "$1" 2>/dev/null || true; }

base=$out/recorded
mkdir -p "$base/recordings" "$base/logs"
printf '%s' '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}' >"$base/store"
launch "$base" record CAP_GPUI_AUTO_RECORD=studio:180 "$@"
segments=0
for _ in $(seq 240); do
  segments=$(find "$base/recordings" -name 'segment_*.m4s' 2>/dev/null | wc -l | tr -d ' ')
  [[ $segments -ge 3 ]] && break
  alive || break
  sleep 0.5
done
result finished_segments_before_kill "$segments"
if alive; then result recorder_alive_before_kill yes; else result recorder_alive_before_kill no; fi
stop_hard
sleep 2
project=$(project_of "$base")
result recording_status_after_kill "$(status_of "${project:-/nonexistent}")"
(cd "$base" && find recordings -type f | sort) >"$out/recorded-files.txt"
if [[ -z $project ]]; then
  tail -n 60 "$base/record.log"
  echo "no recording to work with" >&2
  exit 1
fi

answer() {
  local choice=$1 log=$2
  if [[ $os == windows ]]; then
    powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$here/answer-dialog.ps1")" -Answer "$choice" >>"$log" 2>&1
    return
  fi
  local dialog="" win=""
  for _ in $(seq 160); do
    dialog=$(pgrep -f -- '--cap-linux-dialog' | head -1)
    [[ -n $dialog ]] && break
    sleep 0.25
  done
  [[ -n $dialog ]] || { echo "no dialog process" >>"$log"; return 1; }
  for _ in $(seq 40); do
    win=$(xdotool search --pid "$dialog" 2>/dev/null | tail -1)
    [[ -n $win ]] && break
    sleep 0.25
  done
  [[ -n $win ]] || { echo "no dialog window" >>"$log"; return 1; }
  echo "dialog process $dialog window $win ($(xdotool getwindowname "$win" 2>/dev/null))" >>"$log"
  sleep 6
  xdotool windowactivate --sync "$win" >/dev/null 2>&1 || xdotool windowfocus "$win"
  if [[ $choice == yes ]]; then
    xdotool key --window "$win" Tab
    sleep 0.2
    xdotool key --window "$win" Return
  else
    xdotool key --window "$win" Escape
  fi
  for _ in $(seq 40); do
    kill -0 "$dialog" 2>/dev/null || { echo "dialog closed after $choice" >>"$log"; return 0; }
    sleep 0.25
  done
  echo "dialog still open" >>"$log"
  return 1
}

failures=0
expect() {
  local key=$1 want=$2 got=$3
  result "$key" "$got"
  [[ $got == "$want" ]] || failures=$((failures + 1))
}

discard() {
  local choice=$1 want_recording=$2 want_status=$3
  local profile=$out/discard-$choice
  cp -R "$base" "$profile"
  local project
  project=$(project_of "$profile")
  launch "$profile" app CAP_GPUI_AUTO_DISCARD=1
  if answer "$choice" "$profile/answer.log"; then expect "discard_${choice}_dialog_answered" yes yes; else expect "discard_${choice}_dialog_answered" yes no; fi
  cat "$profile/answer.log"
  sleep 8
  if alive; then expect "discard_${choice}_app_alive" yes yes; else expect "discard_${choice}_app_alive" yes no; fi
  if [[ -d $project ]]; then expect "discard_${choice}_recording" "$want_recording" kept; else expect "discard_${choice}_recording" "$want_recording" gone; fi
  expect "discard_${choice}_status" "$want_status" "$(status_of "$project")"
  expect "discard_${choice}_panics" 0 "$(panics "$profile/app.log")"
  stop
}

recover() {
  local profile=$out/recover
  cp -R "$base" "$profile"
  local project
  project=$(project_of "$profile")
  launch "$profile" app CAP_GPUI_AUTO_RECOVER=1
  for _ in $(seq 360); do
    [[ $(status_of "$project") != InProgress ]] && break
    alive || break
    sleep 0.5
  done
  sleep 6
  if alive; then expect recover_app_alive yes yes; else expect recover_app_alive yes no; fi
  if [[ -d $project ]]; then expect recover_recording kept kept; else expect recover_recording kept gone; fi
  expect recover_status Complete "$(status_of "$project")"
  expect recover_panics 0 "$(panics "$profile/app.log")"
  (cd "$profile" && find recordings -type f | sort) >"$out/recovered-files.txt"
  stop
}

discard yes gone ""
discard no kept InProgress
recover
result failures "$failures"
exit "$failures"
