#!/usr/bin/env bash
# One user-shaped run: launch Cap the way the desktop's launcher does, start a
# Display recording from the overlay, use whichever Stop control Cap offers
# (tray item or global shortcut) to start and then stop it. Prints key=value
# results to $HARNESS_OUT/result.txt.
#
# Env: HARNESS_OUT, LAUNCH (dock|terminal), RECORD_MODE (studio|instant),
#      PRESS_AFTER (seconds; with no tray item by then, press the shortcut),
#      TRAY_CLICK (host|pointer), AREA (x,y,width,height).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=panics.sh
source "$here/panics.sh"
XDG_RUNTIME_DIR=/run/user/$(id -u)
export XDG_RUNTIME_DIR
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
launch=${LAUNCH:-dock}
mode=${RECORD_MODE:-studio}
log="$out/cap.log"

case "$launch" in
  dock) prefix=(systemd-run --user --scope --quiet --unit="app-gnome-Cap-$$.scope") ;;
  terminal) prefix=() ;;
  *) echo "unknown LAUNCH=$launch" >&2; exit 2 ;;
esac
export CAP_LAUNCH_PREFIX="${prefix[*]:-}"
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE|HYPRLAND_INSTANCE_SIGNATURE)=" | sed 's/^/export /')"

: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
count() { grep -c -- "$1" "$log" 2>/dev/null || true; }

# Stop controls only: Cap's own tray item is there from launch.
tray_items() { python3 "$here/sni-click.py" --count 2>/dev/null || echo 0; }

point() {
  if [[ -z "$1" ]]; then
    echo "nothing to click" >>"$out/actions.log"
    return
  fi
  echo "click-at $1" >&"${POINTER[1]}"
  local line
  read -r -t 10 line <&"${POINTER[0]}"
  echo "$line" >>"$out/actions.log"
}

# Use the Stop control the way a person would.
use_control() {
  case "$1" in
    tray)
      # TRAY_CLICK=pointer clicks the icon in GNOME's top bar and then the
      # entry of the menu it opens, with the pointer. Otherwise the harness
      # activates the item itself.
      if [[ ${TRAY_CLICK:-host} == pointer ]]; then
        point "$(python3 "$here/panel-locate.py" icon)"
        local entry=""
        for _ in $(seq 20); do
          sleep 0.25
          entry=$(python3 "$here/panel-locate.py" entry recording) && break
        done
        point "$entry"
      else
        echo click >&"${TRAY_HOST[1]}"
      fi
      ;;
    shortcut) python3 "$here/mutter-keys.py" Control_L+Shift_L+F9 >>"$out/actions.log" 2>&1 ;;
    approve)
      local scope="Add Keyboard Shortcuts" button="^Add$"
      [[ ${DESKTOP:-gnome} == kde ]] && scope="xdg-desktop-portal-kde" button="^OK$"
      python3 "$here/atspi-press.py" "${2:-$scope}" "${3:-$button}" 20 >>"$out/actions.log" 2>&1
      ;;
    # No tray and no shortcut: Cap records with its controls on screen. Find
    # that window, then click the red Stop button in it with the pointer.
    visible)
      local rect
      # GNOME starts in the overview, which draws windows elsewhere.
      gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
        --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
      sleep 1
      rect=$(gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
        --method org.gnome.Shell.Eval "(() => { const w = global.display.list_all_windows().find(w => /^(Cap|so\.cap\.Cap)$/.test(w.get_wm_class() || '') && w.showing_on_its_workspace() && [352, 384].includes(w.get_frame_rect().width) && w.get_frame_rect().height === 150); if (!w) return ''; const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height].join(' '); })()" \
        2>/dev/null | sed -n "s/^(true, '\\(.*\\)')$/\\1/p" | tr -d '"')
      echo "controls window: ${rect:-not shown}" >>"$out/actions.log"
      result visible_controls_shown "$([[ -n "$rect" ]] && echo yes || echo no)"
      if [[ -n "$rect" ]]; then
        bash "$here/shot.sh" "$out/controls.png" >/dev/null 2>&1
        # shellcheck disable=SC2086
        point "$(python3 "$here/stop-locate.py" "$out/controls.png" $rect)"
      fi
      ;;
  esac
}

wait_log() {
  local pattern=$1 seconds=$2 since=${3:-0}
  for _ in $(seq $((seconds * 4))); do
    [[ $(count "$pattern") -gt $since ]] && return 0
    sleep 0.25
  done
  return 1
}

confirm_visible_controls() {
  [[ ${DESKTOP:-gnome} == gnome && ${GNOME_TRAY:-1} == 0 && $pid =~ ^[0-9]+$ ]] || return 1
  local button=""
  gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
  sleep 1
  button=$(gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "(() => {
      const windows = global.display.list_all_windows().filter(w =>
        w.get_pid() === $pid && /^(Cap|so\.cap\.Cap)$/.test(w.get_wm_class() || '') &&
        w.showing_on_its_workspace() && w.get_frame_rect().width === 360);
      if (windows.length !== 1) return '';
      const r = windows[0].get_frame_rect();
      return [r.x + 180, r.y + Math.round(r.height / 2) + 28].join(' ');
    })()" 2>/dev/null | sed -n "s/^(true, '\\(.*\\)')$/\\1/p" | tr -d '"')
  [[ $button =~ ^[0-9]+[[:space:]][0-9]+$ ]] || return 1
  point "$button"
  wait_log "recording with Cap's controls visible" 5
}

attempt() {
  local n=$1 started_before finished_before restored_before control=none began=$SECONDS
  started_before=$(count "recording started")
  restored_before=$(count "recording UI restored")
  finished_before=$(count "recording finished")
  # GNOME asks before granting the shortcut: a person presses Add.
  if [[ -n "${APPROVE_SHORTCUT_AFTER:-}" ]]; then
    wait_log "overlay start pressed" 30 0
    sleep "$APPROVE_SHORTCUT_AFTER"
    use_control approve
  fi
  for _ in $(seq 120); do
    sleep 0.5
    if [[ $(count "recording started") -gt $started_before ]]; then control=direct; break; fi
    if [[ $(count "recording Stop control ready") -gt 0 ]]; then
      if grep "recording Stop control ready" "$log" | tail -1 | grep -q "tray icon"; then control=tray; else control=shortcut; fi
      break
    fi
    if [[ $(count "waiting for consent to include recording controls") -gt 0 ]]; then
      if confirm_visible_controls; then control=visible; fi
      break
    fi
    if [[ $(tray_items) -gt 0 ]]; then control=tray; break; fi
    if [[ -n "${PRESS_AFTER:-}" && $((SECONDS - began)) -ge $PRESS_AFTER ]]; then control=shortcut; break; fi
  done
  # Cap can keep its controls on screen, outside the capture: the recording
  # then starts by itself, and its tray icon or shortcut, once ready, stops.
  local on_screen=no
  if [[ $(count "recording with the controls on screen") -gt 0 ]]; then
    on_screen=yes
    for _ in $(seq 40); do
      [[ $control == tray || $control == shortcut ]] && break
      if [[ $(count "recording Stop control ready") -gt 0 ]]; then
        if grep "recording Stop control ready" "$log" | tail -1 | grep -q "tray icon"; then control=tray; else control=shortcut; fi
        break
      fi
      if [[ $(tray_items) -gt 0 ]]; then control=tray; break; fi
      sleep 0.5
    done
    echo "controls on screen; $control only stops" >>"$out/actions.log"
  fi
  result "attempt${n}_control" "$control"
  [[ $on_screen == no ]] && [[ $control == tray || $control == shortcut ]] && use_control "$control"
  # The screen-share dialog: a person picks the screen and presses Share.
  # GNOME's portal draws this dialog on GNOME, and on niri, which uses it;
  # KDE's portal on Plasma.
  if [[ ${DESKTOP:-gnome} == gnome || $DESKTOP == niri ]] && ! wait_log "recording started" 4 "$started_before"; then
    use_control approve "Share Screen|xdg-desktop-portal-gnome" "^Share$"
  elif [[ $DESKTOP == kde ]] && ! wait_log "recording started" 4 "$started_before"; then
    # KDE's dialog lists each screen as a button that shares it.
    use_control approve "xdg-desktop-portal-kde" "^Virtual-0$"
  fi
  if wait_log "recording started" 30 "$started_before"; then
    result "attempt${n}_started" yes
    sleep 8
    use_control "$control"
    if wait_log "recording finished" 60 "$finished_before"; then
      result "attempt${n}_finished" yes
    else
      result "attempt${n}_finished" no
    fi
    # The windows Cap hid for the capture must come back after a stop too.
    if wait_log "recording UI restored" 15 "$restored_before"; then
      result "attempt${n}_restored" yes
    else
      result "attempt${n}_restored" no
    fi
  else
    result "attempt${n}_started" no
    # A person whose recording never starts presses Stop: Cap must come back.
    if [[ $control == tray || $control == shortcut ]]; then
      [[ $(count "recording UI restored") -gt $restored_before ]] || use_control "$control"
      if wait_log "recording UI restored" 20 "$restored_before"; then
        result "attempt${n}_recovered" yes
      else
        result "attempt${n}_recovered" no
      fi
    fi
  fi
}

# One tray host connection for the whole run, like a panel (none without a
# tray: GNOME_TRAY=0).
if [[ ${DESKTOP:-gnome} == gnome && ${SKIP_SCREENSHOT_PERMISSION:-0} != 1 ]]; then
  for app in "" Cap so.cap.Cap; do
    gdbus call --session --dest org.freedesktop.impl.portal.PermissionStore \
      --object-path /org/freedesktop/impl/portal/PermissionStore \
      --method org.freedesktop.impl.portal.PermissionStore.SetPermission \
      screenshot true screenshot "$app" "['yes']" >/dev/null 2>&1
  done
fi
if [[ ${GNOME_TRAY:-1} != 0 ]]; then
  coproc TRAY_HOST { python3 -u "$here/sni-click.py" "$out"; }
  if ! read -r -t 10 host_ready <&"${TRAY_HOST[0]}" || [[ $host_ready != ready ]]; then
    echo "The test tray host did not register" >&2
    exit 1
  fi
fi
if [[ ${TRAY_CLICK:-host} == pointer || ${GNOME_TRAY:-1} == 0 ]]; then
  # The pointer must exist before Cap starts (see mutter-pointer.py).
  coproc POINTER { python3 -u "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
  read -r -t 10 ready <&"${POINTER[0]}"
  echo "$ready" >>"$out/actions.log"
fi
target=(CAP_GPUI_AUTO_OVERLAY=display)
[[ -n ${AREA:-} ]] && target=(CAP_GPUI_AUTO_OVERLAY=area CAP_GPUI_AUTO_AREA="$AREA")
pid=$("$here/launch-cap.sh" cap CAP_GPUI_AUTO_RECORD="$mode:${AUTO_STOP_SECS:-900}" "${target[@]}")
attempt 1

result cap_alive "$(kill -0 "$pid" 2>/dev/null && echo yes || echo no)"
result blocked "$(count 'A new recording is blocked')"
result restoration_unconfirmed "$(count 'restoration or Stop cleanup is unconfirmed')"
result superseded "$(count 'superseded')"
result visibility_deadline "$(count 'deadline has elapsed')"
result shortcut_changed "$(count 'recording shortcut changed')"
result app_id_required "$(count 'An app id is required')"
result tray_unavailable "$(count 'Stop tray is no longer available')"
result preflight_failed "$(count 'clean capture preflight failed')"
result pipeline_failed "$(count 'recording pipeline failed')"
result panics "$(cap_panics "$log" "$out/profile/logs")"
result projects "$(find "$out/profile/recordings" -maxdepth 1 -name '*.cap' | wc -l)"
if [[ -n ${AREA:-} ]]; then
  video=$(find "$out/profile/recordings" -path "*segment-0/display.mp4" | head -1)
  size=""
  [[ -n $video ]] && size=$(python3 -c 'import struct, sys
data = open(sys.argv[1], "rb").read()
at = data.find(b"tkhd")
while at != -1:
    body = at + 4
    width, height = struct.unpack(">II", data[body + (88 if data[body] == 1 else 76) :][:8])
    if width and height:
        print(width >> 16, height >> 16)
        break
    at = data.find(b"tkhd", at + 4)' "$video")
  echo "area video: ${video:-none} ${size:-}" >>"$out/actions.log"
  IFS=, read -r _ _ area_width area_height <<<"$AREA"
  result area_video "$([[ $size == "$area_width $area_height" ]] && echo yes || echo no)"
fi
kill "$pid" 2>/dev/null
sleep 1
cat "$out/result.txt"
