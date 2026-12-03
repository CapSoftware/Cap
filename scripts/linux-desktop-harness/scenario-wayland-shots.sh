#!/usr/bin/env bash
# Screenshot modes on GNOME with one display or more (VIRTUAL_MONITORS), each
# compared pixel for pixel with the same place in a portal screenshot of the
# whole desktop taken just before:
#   Fullscreen and an Area on every display, then Previous Area;
#   a Window through the desktop's window picker (the ScreenCast dialog);
#   a screenshot shortcut through the GlobalShortcuts portal: approved in
#   GNOME's dialog, pressed with Mutter's virtual keyboard, and pressed again
#   after a relaunch without asking again.
# PORTAL_FALLBACK=1 instead launches Cap with no app id, which the portal
# refuses, and checks screenshots still work. Needs GNOME_UNSAFE=1.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE)=" | sed 's/^/export /')"
profile=$out/profile
mkdir -p "$profile" "$out/shots" "$HOME/Pictures"
: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
note() { echo "$*" >>"$out/actions.log"; }

# A string from GNOME Shell's Eval: the script returns JSON.
shell_json() {
  gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "JSON.stringify($1)" 2>/dev/null | python3 -c '
import ast, json, sys
text = sys.stdin.read().strip().replace("(true,", "(True,", 1).replace("(false,", "(False,", 1)
ok, value = ast.literal_eval(text) if text else (False, "")
print(json.loads(value) if ok and value else "")'
}

# A quiet desktop: no overview, no animations, a wallpaper with no repeats
# spanning every display, so each display and area has its own pixels.
gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
  --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
gsettings set org.gnome.desktop.interface enable-animations false
monitors=$(shell_json "[...Array(global.display.get_n_monitors()).keys()].map(i => { const r = global.display.get_monitor_geometry(i); return [r.x, r.y, r.width, r.height, global.display.get_monitor_scale(i)]; })")
note "monitors: $monitors"
read -r layout_width layout_height < <(python3 -c '
import json, sys
m = json.loads(sys.argv[1])
print(max(x + w for x, y, w, h, s in m) - min(x for x, y, w, h, s in m),
      max(y + h for x, y, w, h, s in m) - min(y for x, y, w, h, s in m))' "$monitors")
count=$(python3 -c 'import json, sys; print(len(json.loads(sys.argv[1])))' "$monitors")
result displays "$count"
python3 "$here/fixture-png.py" "$HOME/fixture.png" "$layout_width" "$layout_height"
gsettings set org.gnome.desktop.background picture-options spanned
gsettings set org.gnome.desktop.background picture-uri "file://$HOME/fixture.png"
gsettings set org.gnome.desktop.background picture-uri-dark "file://$HOME/fixture.png"
sleep 2

# Cap's screenshots and the harness's references are allowed up front: this
# scenario is about what Cap does with them, not the permission question.
for app in Cap so.cap.Cap ""; do
  gdbus call --session --dest org.freedesktop.impl.portal.PermissionStore \
    --object-path /org/freedesktop/impl/portal/PermissionStore \
    --method org.freedesktop.impl.portal.PermissionStore.SetPermission \
    screenshot true screenshot "$app" "['yes']" >/dev/null 2>&1
done

write_store() { # write_store [hotkeys json]
  cat >"$profile/store" <<JSON
{
  "general_settings": {
    "hasCompletedStartup": true,
    "hasCompletedOnboarding": true,
    "didAskAboutUrlSchemeApi": true,
    "enableNotifications": false,
    "enableTelemetry": false,
    "windowScreenshotBackground": "transparent",
    "windowScreenshotPadding": 0,
    "windowScreenshotShadow": false
  },
  "screenshot_after_capture": { "showCard": false, "copy": false, "save": false },
  "hotkeys": { "hotkeys": ${1:-\{\}} }
}
JSON
}

launch() { # launch <name> [KEY=VALUE...]; the dock's unit unless LAUNCH=terminal
  local name=$1
  shift
  if [[ ${LAUNCH:-dock} == dock ]]; then
    export CAP_LAUNCH_PREFIX="systemd-run --user --scope --quiet --unit=app-gnome-Cap-$RANDOM$RANDOM.scope"
  else
    unset CAP_LAUNCH_PREFIX
  fi
  pid=$(bash "$here/launch-cap.sh" "$name" "$@")
  log=$out/$name.log
}
stop() {
  kill "$pid" 2>/dev/null
  for _ in $(seq 20); do kill -0 "$pid" 2>/dev/null || break; sleep 0.25; done
  kill -9 "$pid" 2>/dev/null
  sleep 1
}
count() {
  local n
  n=$(grep -ac "$1" "$log" 2>/dev/null)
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
captured_png() {
  grep -a "screenshot captured" "$log" | tail -1 | sed -n 's/.*path=\([^ ]*\.png\).*/\1/p'
}
cap_windows() {
  shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '') && w.showing_on_its_workspace()).map(w => { const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; })"
}
reference() { # reference <file>: the whole desktop through the portal
  python3 "$here/portal-shot.py" "$1" 2>>"$out/actions.log"
}

# compare <name> <png> <reference> <logical x,y,w,h> <cap windows json>:
# the region at the reference's scale, Cap's windows left out.
compare() {
  local name=$1 png=$2 ref=$3 region=$4 windows=$5
  local args
  args=$(python3 -c '
import json, struct, sys
ref, region, windows, layout = sys.argv[1], sys.argv[2], json.loads(sys.argv[3] or "[]"), json.loads(sys.argv[4])
width = struct.unpack(">I", open(ref, "rb").read(24)[16:20])[0]
left = min(m[0] for m in layout); top = min(m[1] for m in layout)
span = max(m[0] + m[2] for m in layout) - left
scale = width / span
def px(x, y, w, h):
    return ",".join(str(round(v)) for v in ((x - left) * scale, (y - top) * scale, w * scale, h * scale))
print(px(*map(float, region.split(","))), *(px(*w) for w in windows))' "$ref" "$region" "$windows" "$monitors")
  # shellcheck disable=SC2086
  local diff
  diff=$(python3 "$here/region-diff.py" "$png" "$ref" $args 2>&1)
  note "$name: $png vs $ref at $args: $diff"
  echo "$diff"
}

# shoot <name> <expected logical region> [KEY=VALUE...]: one capture, checked.
shoot() {
  local name=$1 region=$2
  shift 2
  launch "$name" CAP_GPUI_AUTO_RECORD_DELAY=7 "$@"
  sleep 5
  local windows
  windows=$(cap_windows)
  echo "$windows" >"$out/shots/$name-windows.json"
  reference "$out/shots/$name-reference.png"
  if ! wait_log "screenshot captured" 40; then
    note "$name: no screenshot ($(grep -a 'screenshot capture failed' "$log" | tail -1))"
    result "$name" "no-capture"
    stop
    return
  fi
  local png
  png=$(captured_png)
  cp "$png" "$out/shots/$name.png"
  stop
  local diff
  diff=$(compare "$name" "$out/shots/$name.png" "$out/shots/$name-reference.png" "$region" "$windows")
  local changed
  changed=$(sed -n 's/.*changed=\([0-9]*\).*/\1/p' <<<"$diff")
  result "$name" "$([[ $changed == 0 ]] && echo pixels-match || echo "$diff")"
  result "${name}_size" "$(sed -n 's/^size=\([0-9x]*\).*/\1/p' <<<"$diff")"
}

if [[ ${PORTAL_FALLBACK:-} == 1 ]]; then
  LAUNCH=terminal
  write_store '{"screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true}}'
  first=$(python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1])[0][:4])))' "$monitors")
  shoot fallback_fullscreen "$first" CAP_GPUI_PORTAL_APP_ID=0 CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotDisplay
  result fallback_unavailable "$(grep -ac "stay with the X11 grabs only" "$out/fallback_fullscreen.log")"
  result panics "$(cat "$out"/*.log | grep -ac 'panicked at')"
  cat "$out/result.txt"
  exit 0
fi

write_store
area_x=120 area_y=160 area_w=400 area_h=300
last_area=""
for index in $(seq 0 $((count - 1))); do
  # Which monitor Cap's display <index> is: the one its Fullscreen matches.
  rect_of() { python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1])[int(sys.argv[2])][:4])))' "$monitors" "$1"; }
  shoot "fullscreen$index" "$(rect_of "$index")" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=display \
    CAP_GPUI_AUTO_DISPLAY="$index"
  matched=""
  if grep -q "^fullscreen$index=pixels-match" "$out/result.txt"; then
    matched=$index
  elif [[ -f $out/shots/fullscreen$index.png ]]; then
    for monitor in $(seq 0 $((count - 1))); do
      [[ $monitor == "$index" ]] && continue
      diff=$(compare "fullscreen$index-on-$monitor" "$out/shots/fullscreen$index.png" \
        "$out/shots/fullscreen$index-reference.png" "$(rect_of "$monitor")" "$(cat "$out/shots/fullscreen$index-windows.json")")
      if [[ $(sed -n 's/.*changed=\([0-9]*\).*/\1/p' <<<"$diff") == 0 ]]; then
        matched=$monitor
        sed -i "s/^fullscreen$index=.*/fullscreen$index=pixels-match/" "$out/result.txt"
        break
      fi
    done
  fi
  result "fullscreen${index}_monitor" "${matched:-none}"
  if [[ -z $matched ]]; then
    result "fullscreen$index" "no-monitor-matches"
    continue
  fi
  read -r mx my < <(python3 -c 'import json, sys; m = json.loads(sys.argv[1])[int(sys.argv[2])]; print(m[0], m[1])' "$monitors" "$matched")
  last_area="$((mx + area_x)),$((my + area_y)),$area_w,$area_h"
  shoot "area$index" "$last_area" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
    CAP_GPUI_AUTO_AREA="$area_x,$area_y,$area_w,$area_h" CAP_GPUI_AUTO_DISPLAY="$index"
done
monitors_seen=$(grep -a "^fullscreen[0-9]*_monitor=" "$out/result.txt" | cut -d= -f2 | sort -u | grep -vc none)
result distinct_monitors "$monitors_seen"
# The harness hook runs actions two seconds apart; unknown names only wait.
[[ -n $last_area ]] && shoot previous_area "$last_area" CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotPreviousArea

# Window: the desktop's window picker lists Cap's own main window; a person
# picks it and presses Share.
launch window CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,wait,screenshotWindow
sleep 5
main_rect=$(python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1] or "[]"))))' \
  "$(shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '') && w.showing_on_its_workspace()).map(w => { const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; })[0] || []")")
reference "$out/shots/window-reference.png"
before=$(count "screenshot captured")
note "window target: $main_rect"
sleep 4
python3 "$here/atspi-select.py" --dump "Share Screen|xdg-desktop-portal-gnome" >"$out/window-dialog.txt" 2>&1
python3 "$here/atspi-select.py" "Share Screen|xdg-desktop-portal-gnome" "^Cap$" 20 >>"$out/actions.log" 2>&1
sleep 1
python3 "$here/atspi-press.py" "Share Screen|xdg-desktop-portal-gnome" "^Share$" 20 >>"$out/actions.log" 2>&1
if wait_log "screenshot captured" 30 "$before"; then
  png=$(captured_png)
  cp "$png" "$out/shots/window.png"
  diff=$(compare window "$out/shots/window.png" "$out/shots/window-reference.png" "$main_rect" "[]")
  result window_size "$(sed -n 's/^size=\([0-9x]*\).*/\1/p' <<<"$diff")"
  result window_expected_size "$(cut -d, -f3,4 <<<"$main_rect" | tr , x)"
  result window "$diff"
else
  result window "no-capture"
  note "window: $(grep -a 'screenshot capture failed\|window picker' "$log" | tail -2)"
fi
stop

# Shortcuts through the GlobalShortcuts portal: GNOME asks once, then keeps
# the answer for the next launch.
write_store '{"screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true}}'
launch shortcut1
if wait_log "registering screenshot shortcuts" 30; then
  python3 "$here/atspi-press.py" "Add Keyboard Shortcuts" "^Add$" 30 >>"$out/actions.log" 2>&1
fi
result shortcut_approved "$(wait_log "screenshot shortcuts approved by the desktop" 30 && echo yes || echo no)"
grep -a "screenshot shortcuts\|shortcut session" "$log" | tail -3 >>"$out/actions.log"
before=$(count "screenshot captured")
python3 "$here/mutter-keys.py" Control_L+Shift_L+3 >>"$out/actions.log" 2>&1
result shortcut_pressed "$(wait_log "screenshot shortcut from the desktop" 10 && echo yes || echo no)"
result shortcut_capture "$(wait_log "screenshot captured" 30 "$before" && echo yes || echo no)"
[[ -n $(captured_png) ]] && cp "$(captured_png)" "$out/shots/shortcut1.png"
stop
launch shortcut2
result shortcut_remembered "$(wait_log "screenshot shortcuts approved by the desktop" 20 && echo yes || echo no)"
sleep 2
before=$(count "screenshot captured")
python3 "$here/mutter-keys.py" Control_L+Shift_L+3 >>"$out/actions.log" 2>&1
result shortcut_after_relaunch "$(wait_log "screenshot captured" 30 "$before" && echo yes || echo no)"
stop

result capture_failed "$(cat "$out"/*.log | grep -ac 'screenshot capture failed')"
result panics "$(cat "$out"/*.log | grep -ac 'panicked at')"
cat "$out/result.txt"
