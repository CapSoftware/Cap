#!/usr/bin/env bash
# Probe (not for merge): GNOME keeps one approved set of global shortcuts per
# app. LAUNCHES launches of Cap in one GNOME session, ROUNDS Display recordings
# each, started and stopped with the Stop shortcut. With SHOTS=1 the profile
# has two screenshot shortcuts (closeAllPins Ctrl+Shift+4, screenshotDisplay
# Ctrl+Shift+3). Records every GNOME "Add Keyboard Shortcuts" dialog (pressing
# Add), whether Ctrl+Shift+4 reaches Cap before, during and after each
# recording, and whether each recording really ended (project media written
# and no longer growing, Cap back to idle and able to record again).
#
# Env: HARNESS_OUT, SHOTS (0|1), LAUNCHES, ROUNDS, LAUNCH (dock|terminal).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE)=" | sed 's/^/export /')"
out=${HARNESS_OUT:-/out}
shots=${SHOTS:-1}
launches=${LAUNCHES:-2}
rounds=${ROUNDS:-2}
profile=$out/profile
mkdir -p "$profile/recordings" "$profile/logs"
: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
note() { echo "$(date -u +%T) $*" >>"$out/actions.log"; }

hotkeys='{}'
if [[ $shots == 1 ]]; then
  hotkeys='{"closeAllPins": {"code": "Digit4", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true},
            "screenshotArea": {"code": "Digit5", "meta": false, "ctrl": true, "alt": false, "shift": true}}'
fi
cat >"$profile/store" <<JSON
{
  "general_settings": {
    "hasCompletedStartup": true,
    "hasCompletedOnboarding": true,
    "didAskAboutUrlSchemeApi": true,
    "allowUrlSchemeApi": true,
    "enableNotifications": false,
    "enableTelemetry": false,
    "recordingCountdown": 0
  },
  "recording_start_safety": { "confirmBeforeRecordingWithoutMicrophone": false },
  "screenshot_after_capture": { "showCard": false, "copy": false, "save": false, "openEditor": false },
  "hotkeys": { "hotkeys": $hotkeys }
}
JSON

coproc TRAY_HOST { python3 -u "$here/sni-click.py" "$out"; }

count() {
  local n
  n=$(grep -ac -- "$1" "$log" 2>/dev/null)
  echo "${n:-0}"
}
wait_log() { # wait_log <pattern> <seconds> [count before]
  local pattern=$1 seconds=$2 since=${3:-0}
  for _ in $(seq $((seconds * 4))); do
    [[ $(count "$pattern") -gt $since ]] && return 0
    sleep 0.25
  done
  return 1
}
# Presses Add in GNOME's dialog if it shows within <seconds>.
dialog() {
  if timeout $(($1 + 20)) python3 "$here/atspi-press.py" "Add Keyboard Shortcuts" "^Add$" "$1" >>"$out/actions.log" 2>&1; then
    note "dialog: Add pressed"
    sleep 1.5
    echo yes
  else
    echo no
  fi
}
# Ctrl+Shift+4 (closeAllPins), up to three presses; yes when Cap got it
# from the desktop.
pin_key() {
  local before
  before=$(count "screenshot shortcut from the desktop")
  for attempt in 1 2 3; do
    timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+4 >>"$out/actions.log" 2>&1
    if wait_log "screenshot shortcut from the desktop" 3 "$before"; then
      echo "yes"
      return
    fi
  done
  echo "no"
}
stop_key() { timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+F9 >>"$out/actions.log" 2>&1; }
share() { python3 "$here/atspi-press.py" "Share Screen|xdg-desktop-portal-gnome" "^Share$" 6 >>"$out/actions.log" 2>&1; }
media_bytes() { # total bytes of the newest project's media
  local project
  project=$(ls -td "$profile/recordings"/*.cap 2>/dev/null | head -1)
  [[ -n $project ]] || { echo 0; return; }
  find "$project" -type f \( -name '*.mp4' -o -name '*.m4s' -o -name '*.ogg' -o -name '*.mkv' \) -printf '%s\n' 2>/dev/null | awk '{s+=$1} END {print s+0}'
}

# CANCEL_ONLY=1: a recording start cancelled while the screenshot session is
# still closing (its close slowed by the probe build), then a second
# recording in the same process, started and stopped by the shortcut.
if [[ ${CANCEL_ONLY:-0} == 1 ]]; then
  log=$out/launchC.log
  export CAP_LAUNCH_PREFIX="systemd-run --user --scope --quiet --unit=app-gnome-Cap-$RANDOM$RANDOM.scope"
  pid=$(bash "$here/launch-cap.sh" "launchC" NO_COLOR=1 \
    CAP_GPUI_AUTO_RECORD="studio:900" CAP_GPUI_AUTO_OVERLAY=display \
    CAP_GPUI_AUTO_RECORD_DELAY=20 CAP_GPUI_PROBE_CANCEL_AT_SECS=23 \
    CAP_GPUI_PROBE_SLOW_IDLE_CLOSE_SECS=12)
  wait_log "registering screenshot shortcuts" 20 >/dev/null
  result C_launch_dialog "$(dialog 8)"
  wait_log "screenshot shortcuts approved by the desktop" 15 && result C_launch_approved yes
  wait_log "overlay start pressed" 40 || result C_first_start_pressed no
  result C_first_dialog "$(dialog 2)"
  wait_log "probe: recording start cancelled" 20 && result C_first_cancelled yes
  wait_log "probe: second recording requested" 30 && result C_second_requested yes
  if wait_log "overlay start pressed" 20 1; then
    ready_before=$(count "recording Stop control ready")
    result C_second_dialog "$(dialog 10)"
    wait_log "recording Stop control ready" 30 "$ready_before" || result C_second_ready never
    control=shortcut
    grep -a "recording Stop control ready" "$log" | tail -1 | grep -q "tray icon" && control=tray
    result C_second_control "$control"
    sleep 1
    if [[ $control == tray ]]; then echo click >&"${TRAY_HOST[1]}"; else stop_key; fi
    wait_log "recording started" 4 || share
    if wait_log "recording started" 30; then
      result C_second_started yes
      sleep 3
      if [[ $control == tray ]]; then echo click >&"${TRAY_HOST[1]}"; else stop_key; fi
      restored=no
      wait_log "recording UI restored" 30 && restored=yes
      a=$(media_bytes); sleep 3; b=$(media_bytes)
      ended=no
      [[ $restored == yes && $a == "$b" && $b -gt 0 ]] && ended=yes
      result C_second_ended "$ended (restored=$restored media=${b}B)"
      sleep 4
      result C_after_dialog "$(dialog 6)"
      result C_pin_key_after "$(pin_key)"
    else
      result C_second_started no
    fi
  else
    result C_second_start_pressed no
  fi
  result C_cleanup_errors "$(count "ERROR.*cleanup")"
  result C_session_error "$(grep -a "cleanup_incomplete\|could not be cleaned\|Stop cleanup" "$log" | tail -1 | cut -c1-200)"
  grep -a "probe:\|Stop control\|GlobalShortcuts\|shortcut session\|cleanup\|preflight" "$log" | cut -c1-220 >>"$out/actions.log"
  result cap_alive "$(kill -0 "$pid" 2>/dev/null && echo yes || echo no)"
  result panics "$(grep -ac 'panicked at' "$log")"
  kill "$pid" 2>/dev/null
  cat "$out/result.txt"
  exit 0
fi

for launch in $(seq "$launches"); do
  log=$out/launch$launch.log
  unit=""
  [[ ${LAUNCH:-dock} == dock ]] && unit="systemd-run --user --scope --quiet --unit=app-gnome-Cap-$RANDOM$RANDOM.scope"
  export CAP_LAUNCH_PREFIX=$unit
  pid=$(bash "$here/launch-cap.sh" "launch$launch" NO_COLOR=1 \
    CAP_GPUI_AUTO_RECORD="studio:900" CAP_GPUI_AUTO_OVERLAY=display \
    CAP_GPUI_AUTO_RECORD_DELAY=25 CAP_GPUI_AUTO_RECORD_ROUNDS="$rounds" CAP_GPUI_AUTO_ROUND_GAP=28)
  note "launch $launch pid $pid"
  p=L${launch}
  if [[ $shots == 1 ]]; then
    wait_log "registering screenshot shortcuts" 20 >/dev/null
    result "${p}_launch_dialog" "$(dialog 8)"
    wait_log "screenshot shortcuts approved by the desktop\|approved only some\|were not approved\|stay with the X11" 15
    result "${p}_launch_state" "$(grep -ao "screenshot shortcuts approved by the desktop\|approved only some\|were not approved\|stay with the X11 grabs only" "$log" | tail -1 | tr ' ' '_')"
    sleep 1
    result "${p}_pin_key_at_launch" "$(pin_key)"
    result "${p}_dialog_after_first_shortcut" "$(dialog 3)"
  else
    result "${p}_launch_registered" "$(count "registering screenshot shortcuts")"
  fi
  for round in $(seq "$rounds"); do
    p=L${launch}R${round}
    ready_before=$(count "recording Stop control ready")
    started_before=$(count "recording started")
    restored_before=$(count "recording UI restored")
    if ! wait_log "overlay start pressed" 90 $((round - 1)); then
      result "${p}_start_pressed" no
      break
    fi
    result "${p}_dialog" "$(dialog 10)"
    wait_log "recording Stop control ready" 60 "$ready_before" || result "${p}_ready" never
    control=shortcut
    grep -a "recording Stop control ready" "$log" | tail -1 | grep -q "tray icon" && control=tray
    result "${p}_control" "$control"
    sleep 1
    if [[ $control == tray ]]; then echo click >&"${TRAY_HOST[1]}"; else stop_key; fi
    wait_log "recording started" 4 "$started_before" || share
    if ! wait_log "recording started" 30 "$started_before"; then
      result "${p}_started" no
      continue
    fi
    result "${p}_started" yes
    sleep 2
    [[ $shots == 1 ]] && result "${p}_pin_key_during" "$(pin_key)"
    sleep 1
    grow_before=$(media_bytes)
    if [[ $control == tray ]]; then echo click >&"${TRAY_HOST[1]}"; else stop_key; fi
    stopped_at=$(date +%s)
    # Ended = Cap back in its UI, the media stopped growing, and (for all but
    # the last round) the next recording can start.
    restored=no
    wait_log "recording UI restored" 30 "$restored_before" && restored=yes
    a=$(media_bytes); sleep 3; b=$(media_bytes)
    ended=no
    [[ $restored == yes && $a == "$b" && $b -gt 0 ]] && ended=yes
    result "${p}_ended" "$ended (restored=$restored media=${b}B before_stop=${grow_before}B $(($(date +%s) - stopped_at))s)"
    if [[ $shots == 1 ]]; then
      # The screenshot session is bound again after the recording.
      result "${p}_after_dialog" "$(dialog 6)"
      result "${p}_pin_key_after" "$(pin_key)"
    fi
  done
  p=L${launch}
  # Stop pressed while not recording: nothing may happen (no recording, no
  # warning or error), also with the Area picker open (it must stay open).
  sleep 2
  warn_before=$(count " WARN \| ERROR ")
  start_before=$(count "overlay start pressed\|recording started\|Stop control")
  stop_key
  sleep 3
  result "${p}_idle_stop_warn_or_error" "$(($(count " WARN \| ERROR ") - warn_before))"
  result "${p}_idle_stop_recording_or_stop_lines" "$(($(count "overlay start pressed\|recording started\|Stop control") - start_before))"
  if [[ $shots == 1 ]]; then
    picker_before=$(count "picker dismissed")
    hotkey_before=$(count "action=ScreenshotArea")
    for attempt in 1 2 3; do
      timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+5 >>"$out/actions.log" 2>&1
      wait_log "action=ScreenshotArea" 3 "$hotkey_before" && break
    done
    result "${p}_picker_opened" "$(wait_log "action=ScreenshotArea" 1 "$hotkey_before" && echo yes || echo no)"
    sleep 2
    warn_before=$(count " WARN \| ERROR ")
    start_before=$(count "overlay start pressed\|recording started\|Stop control")
    stop_key
    sleep 3
    result "${p}_picker_stop_dismissed_it" "$(($(count "picker dismissed") - picker_before))"
    result "${p}_picker_stop_warn_or_error" "$(($(count " WARN \| ERROR ") - warn_before))"
    result "${p}_picker_stop_recording_or_stop_lines" "$(($(count "overlay start pressed\|recording started\|Stop control") - start_before))"
    timeout 20 python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
    result "${p}_picker_closed_by_escape" "$(wait_log "picker dismissed" 5 "$picker_before" && echo yes || echo no)"
    grep -a " WARN \| ERROR " "$log" | tail -8 | cut -c1-240 >>"$out/actions.log"
  fi
  result "${p}_projects" "$(find "$profile/recordings" -maxdepth 1 -name '*.cap' | wc -l)"
  result "${p}_cap_alive" "$(kill -0 "$pid" 2>/dev/null && echo yes || echo no)"
  grep -a "shortcut\|Stop control\|GlobalShortcuts\|didn't succeed" "$log" | cut -c1-240 >>"$out/actions.log"
  kill "$pid" 2>/dev/null
  for _ in $(seq 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
  kill -9 "$pid" 2>/dev/null
  sleep 2
done

# The two review findings, as rows: one more launch, one recording.
# (a) Shortcut editing while the recording holds the shortcuts: the probe
#     build tries the Shortcuts page's pause 1.5 s after the recording starts
#     and again after it ends (`probe: shortcut editor pause`).
# (b) A screenshot shortcut removed (store saved) during the recording is
#     pressed: it must not reach Cap.
if [[ $shots == 1 && ${P1_ROWS:-1} == 1 ]]; then
  log=$out/launchP.log
  export CAP_LAUNCH_PREFIX="systemd-run --user --scope --quiet --unit=app-gnome-Cap-$RANDOM$RANDOM.scope"
  pid=$(bash "$here/launch-cap.sh" "launchP" NO_COLOR=1 CAP_GPUI_PROBE_EDIT=1 \
    CAP_GPUI_AUTO_RECORD="studio:900" CAP_GPUI_AUTO_OVERLAY=display \
    CAP_GPUI_AUTO_RECORD_DELAY=20 CAP_GPUI_AUTO_RECORD_ROUNDS=1)
  result P_launch_dialog "$(dialog 8)"
  if wait_log "overlay start pressed" 60; then
    result P_rec_dialog "$(dialog 10)"
    wait_log "recording Stop control ready" 60 || result P_ready never
    sleep 1
    stop_key
    wait_log "recording started" 4 || share
    if wait_log "recording started" 30; then
      result P_started yes
      sleep 3
      result P_editor_pause_during_recording "$(grep -a "probe: shortcut editor pause" "$log" | grep -a "recording=true" | tail -1 | grep -ao "allowed=[a-z]*")"
      python3 -I - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store["hotkeys"]["hotkeys"].pop("closeAllPins", None)
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
      note "store saved without closeAllPins"
      sleep 2
      before=$(count "screenshot shortcut from the desktop id=closeAllPins")
      timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+4 >>"$out/actions.log" 2>&1
      sleep 3
      timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+4 >>"$out/actions.log" 2>&1
      sleep 3
      result P_removed_shortcut_fired_during_recording "$(($(count "screenshot shortcut from the desktop id=closeAllPins") - before))"
      restored_before=$(count "recording UI restored")
      grow=$(media_bytes)
      stop_key
      restored=no
      wait_log "recording UI restored" 30 "$restored_before" && restored=yes
      a=$(media_bytes); sleep 3; b=$(media_bytes)
      ended=no
      [[ $restored == yes && $a == "$b" && $b -gt 0 ]] && ended=yes
      result P_ended "$ended (restored=$restored media=${b}B)"
      sleep 4
      result P_editor_pause_after_recording "$(grep -a "probe: shortcut editor pause" "$log" | grep -a "recording=false" | tail -1 | grep -ao "allowed=[a-z]*")"
      result P_after_dialog "$(dialog 6)"
      result P_removed_shortcut_after_recording "$(pin_key | sed "s/yes/fires/;s/no/silent/")"
    else
      result P_started no
    fi
  fi
  grep -a "probe: shortcut editor\|shortcut from the desktop\|Stop control" "$log" | cut -c1-200 >>"$out/actions.log"
  kill "$pid" 2>/dev/null
  sleep 2
  kill -9 "$pid" 2>/dev/null
fi
result panics "$(cat "$out"/launch*.log | grep -ac 'panicked at')"
cat "$out/result.txt"
