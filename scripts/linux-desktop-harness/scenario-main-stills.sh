#!/usr/bin/env bash
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP)=" | sed 's/^/export /')"

: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
wait_log() {
  for _ in $(seq $(($3 * 4))); do
    grep -q -- "$2" "$out/$1.log" 2>/dev/null && return 0
    sleep 0.25
  done
  return 1
}

shot_desktop() {
  local dest="$1"
  local tmp="/tmp/cap-shot-$$.png"
  rm -f "$tmp" "$dest"
  if [[ "${SHOT_TOOL:-gnome}" == "spectacle" ]]; then
    spectacle -b -n -f -o "$tmp" >>"$out/actions.log" 2>&1 || true
    sleep 0.5
    if [[ -s "$tmp" ]]; then cp "$tmp" "$dest"; fi
  else
    gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
      --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1 || true
    sleep 3.0
    bash "$here/shot.sh" "$dest" >>"$out/actions.log" 2>&1 || true
    sleep 0.5
    if [[ ! -s "$dest" || $(stat -c%s "$dest" 2>/dev/null || echo 0) -lt 1000 ]]; then
      sleep 2.0
      bash "$here/shot.sh" "$dest" >>"$out/actions.log" 2>&1 || true
      sleep 0.5
    fi
    if [[ ! -s "$dest" || $(stat -c%s "$dest" 2>/dev/null || echo 0) -lt 1000 ]]; then
      timeout 25 python3 "$here/portal-shot.py" "$dest" >>"$out/actions.log" 2>&1 || true
    fi
  fi
}

for theme in light dark; do
  rm -rf "$out/profile"
  mkdir -p "$out/profile/recordings" "$out/profile/logs"
  printf '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"didAskAboutUrlSchemeApi":true,"allowUrlSchemeApi":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"%s"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}\n' "$theme" > "$out/profile/store"
  if [[ "${SHOT_TOOL:-gnome}" != "spectacle" ]]; then
    export CAP_LAUNCH_PREFIX="systemd-run --user --scope --quiet --unit=app-gnome-Cap-${theme}-$$.scope"
  else
    unset CAP_LAUNCH_PREFIX || true
  fi
  bash "$here/launch-cap.sh" "cap-$theme" CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en >/dev/null
  if wait_log "cap-$theme" "main window opened" 35; then
    sleep 2.5
    shot_desktop "$out/main-$theme.png"
    bytes=$(stat -c%s "$out/main-$theme.png" 2>/dev/null || echo 0)
    result "shot_$theme" "$( [ "$bytes" -gt 1000 ] && echo "ok(${bytes}B)" || echo "empty(${bytes}B)" )"
  else
    result "shot_$theme" "timeout"
  fi
  pid=$(cat "$XDG_RUNTIME_DIR/cap-$theme.pid" 2>/dev/null || true)
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    sleep 0.5
    kill -9 "$pid" 2>/dev/null || true
  fi
  sleep 0.5
done
