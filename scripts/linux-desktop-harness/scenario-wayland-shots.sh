#!/usr/bin/env bash
# Screenshot modes on GNOME (VIRTUAL_MONITORS) or Plasma (KDE_OUTPUTS) with one
# display or more, each
# compared pixel for pixel with the same place in a portal screenshot of the
# whole desktop taken just before:
#   Fullscreen and an Area on every display, then Previous Area;
#   a Window through the desktop's window picker (the ScreenCast dialog);
#   a screenshot shortcut through the GlobalShortcuts portal: approved in
#   GNOME's dialog, pressed with Mutter's virtual keyboard, and pressed again
#   after a relaunch without asking again.
# PORTAL_FALLBACK=1 instead launches Cap with no app id, which the portal
# refuses, and checks screenshots still work. STEPS runs the picker features
# in wayland-feature-steps.sh instead. GNOME needs GNOME_UNSAFE=1.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=panics.sh
source "$here/panics.sh"
XDG_RUNTIME_DIR=/run/user/$(id -u) || exit 1
export XDG_RUNTIME_DIR
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|LIBGL_ALWAYS_SOFTWARE)=" | sed 's/^/export /')"
profile=$out/profile
mkdir -p "$profile" "$out/shots" "$HOME/Pictures"
: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
note() { echo "$*" >>"$out/actions.log"; }

kde=no
[[ ${XDG_CURRENT_DESKTOP:-} == *KDE* ]] && kde=yes

# A string from GNOME Shell's Eval: the script returns JSON.
shell_json() {
  gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "JSON.stringify($1)" 2>/dev/null | python3 -c '
import ast, json, sys
text = sys.stdin.read().strip().replace("(true,", "(True,", 1).replace("(false,", "(False,", 1)
ok, value = ast.literal_eval(text) if text else (False, "")
print(json.loads(value) if ok and value else "")'
}

# GNOME: the window whose surface takes the pointer at x, y (the Shell's own
# pick, which honours input regions), or "none".
picked_at() {
  shell_json "(a => { const hit = a; for (; a; a = a.get_parent()) if (a.get_meta_window) return (a.get_meta_window().get_title() ?? 'untitled') + ' / ' + a.get_meta_window().get_wm_class(); return hit ? 'shell ' + hit.constructor.name : 'none'; })(global.stage.get_actor_at_pos(1, $1, $2))"
}

# The clipboard and the focused window, read back from the desktop: GNOME
# Shell's own clipboard; on Plasma, wl-paste through KWin's data control.
clip_placeholder() {
  if [[ $kde == yes ]]; then
    printf placeholder | timeout 5 wl-copy 2>>"$out/actions.log"
  else
    shell_json "imports.gi.St.Clipboard.get_default().set_text(imports.gi.St.ClipboardType.CLIPBOARD, 'placeholder')" >/dev/null
  fi
}
clip_types() {
  if [[ $kde == yes ]]; then
    timeout 5 wl-paste --list-types 2>/dev/null | tr '\n' ' '
  else
    shell_json "imports.gi.St.Clipboard.get_default().get_mimetypes(imports.gi.St.ClipboardType.CLIPBOARD)"
  fi
}
clip_save_png() { # clip_save_png <path>
  if [[ $kde == yes ]]; then
    timeout 5 wl-paste --type image/png >"$1" 2>/dev/null
  else
    rm -f "$HOME/clip.png"
    gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
      --method org.gnome.Shell.Eval "imports.gi.St.Clipboard.get_default().get_content(imports.gi.St.ClipboardType.CLIPBOARD, 'image/png', (_, bytes) => { if (bytes) imports.gi.Gio.File.new_for_path('$HOME/clip.png').replace_contents(bytes.toArray(), null, false, 0, null); })" \
      >/dev/null 2>&1
    sleep 1
    cp "$HOME/clip.png" "$1" 2>/dev/null
  fi
}
window_copy_pixels() {
  python3 - "$1" "$out/shots/window.png" <<'PY'
import sys
from PIL import Image, ImageChops
try:
    a, b = Image.open(sys.argv[1]).convert("RGB"), Image.open(sys.argv[2]).convert("RGB")
except Exception as error:
    print(f"no-image ({type(error).__name__})")
    raise SystemExit
if a.size != b.size:
    print(f"size {a.size} vs {b.size}")
else:
    print("exact" if ImageChops.difference(a, b).getbbox() is None else "differs")
PY
}

gnome_placeholder_intact() {
  gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "global._capPlaceholder = null; imports.gi.St.Clipboard.get_default().get_text(imports.gi.St.ClipboardType.CLIPBOARD, (_, text) => { global._capPlaceholder = text === 'placeholder'; })" \
    >/dev/null 2>&1 || return 1
  for _ in $(seq 10); do
    [[ $(shell_json 'global._capPlaceholder === true ? 1 : 0') == 1 ]] && return 0
    sleep 0.1
  done
  return 1
}

gnome_retry_window_copy() {
  local response
  gnome_placeholder_intact || return 1
  result window_copy_placeholder intact
  activate_title Cap
  sleep 1
  [[ $(focused_title) == '"Cap"' ]] && gnome_placeholder_intact || return 1
  result window_copy_refocus unchanged
  # The retry button is inset 25 px from the bottom and left, and 28 px high.
  [[ -n ${POINTER_PID:-} ]] || return 1
  echo 'click ^Cap$ 0 1 49 -39' >&"${POINTER[1]}"
  read -r -t 5 response <&"${POINTER[0]}" || return 1
  note "window copy retry: $response"
  wait_log "retrying screenshot copy from the focused main window" 5 || return 1
  result window_copy_retry clicked
  for _ in $(seq 20); do
    [[ $(clip_types) == *image/png* ]] && break
    sleep 0.25
  done
  clip_save_png "$out/shots/window-retry.png" || return 1
  result window_copy_retry_pixels "$(window_copy_pixels "$out/shots/window-retry.png")"
}

focused_title() {
  if [[ $kde == yes ]]; then
    kwin_json "workspace.activeWindow ? workspace.activeWindow.caption : ''"
  else
    shell_json "global.display.focus_window ? global.display.focus_window.get_title() : ''"
  fi
}
activate_title() { # activate_title <title>
  if [[ $kde == yes ]]; then
    kwin_json "(w => { if (w) workspace.activeWindow = w; return !!w; })(workspace.windowList().find(w => w.caption === '$1'))" >/dev/null
  else
    shell_json "(w => { if (w) w.activate(global.get_current_time()); return !!w; })(global.display.list_all_windows().find(w => w.get_title() === '$1'))" >/dev/null
  fi
}

# KWin: a script that prints JSON, read back from the compositor's log.
kwin_json() {
  local script=$HOME/probe-$RANDOM.js marker=capprobe$RANDOM id
  printf 'print("%s " + JSON.stringify(%s));\n' "$marker" "$1" >"$script"
  id=$(gdbus call --session --dest org.kde.KWin --object-path /Scripting \
    --method org.kde.kwin.Scripting.loadScript "$script" "$marker" 2>/dev/null | sed -n 's/^(\([0-9]*\),)$/\1/p')
  gdbus call --session --dest org.kde.KWin --object-path "/Scripting/Script$id" \
    --method org.kde.kwin.Script.run >/dev/null 2>&1
  sleep 0.5
  gdbus call --session --dest org.kde.KWin --object-path /Scripting \
    --method org.kde.kwin.Scripting.unloadScript "$marker" >/dev/null 2>&1
  { journalctl --user --no-pager -n 400 2>/dev/null; cat "$out/compositor.log" 2>/dev/null; } |
    grep -a "$marker " | tail -1 | sed "s/.*$marker //"
}

if [[ $kde == yes ]]; then
  monitors=$(gdbus call --session --dest org.kde.KWin --object-path /KWin \
    --method org.kde.KWin.supportInformation 2>/dev/null | python3 -c '
import json, re, sys
text = sys.stdin.read().replace("\\n", "\n")
screens = []
for block in re.split(r"\nScreen \d+:\n", text)[1:]:
    g = re.search(r"Geometry: (-?\d+),(-?\d+),(\d+)x(\d+)", block)
    s = re.search(r"Scale: ([\d.]+)", block)
    if g:
        screens.append([int(v) for v in g.groups()] + [float(s.group(1)) if s else 1.0])
print(json.dumps(screens))')
else
  # A quiet desktop: no overview, no animations.
  gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
  gsettings set org.gnome.desktop.interface enable-animations false
  monitors=$(shell_json "[...Array(global.display.get_n_monitors()).keys()].map(i => { const r = global.display.get_monitor_geometry(i); return [r.x, r.y, r.width, r.height, global.display.get_monitor_scale(i)]; })")
fi
note "monitors: $monitors"
read -r layout_left layout_top layout_width layout_height < <(python3 -c '
import json, sys
m = json.loads(sys.argv[1])
left, top = min(x for x, y, w, h, s in m), min(y for x, y, w, h, s in m)
print(left, top, max(x + w for x, y, w, h, s in m) - left, max(y + h for x, y, w, h, s in m) - top)' "$monitors")
count=$(python3 -c 'import json, sys; print(len(json.loads(sys.argv[1])))' "$monitors")
result displays "$count"
# A wallpaper with no repeats across the whole desktop, so each display and
# area has pixels of its own: spanned on GNOME, one cut per screen on Plasma.
if [[ $kde == yes ]]; then
  python3 - "$monitors" "$HOME" "$here/fixture-png.py" "$layout_left" "$layout_top" <<'PY'
import json, subprocess, sys
monitors, home, tool, left, top = json.loads(sys.argv[1]), sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
for index, (x, y, w, h, s) in enumerate(monitors):
    subprocess.run([sys.executable, tool, f"{home}/fixture-{index}.png", str(w), str(h), str(x - left), str(y - top)], check=True)
PY
  gdbus call --session --dest org.kde.plasmashell --object-path /PlasmaShell \
    --method org.kde.PlasmaShell.evaluateScript "desktops().forEach(d => { d.wallpaperPlugin = 'org.kde.image'; d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; d.writeConfig('Image', 'file://$HOME/fixture-' + d.screen + '.png'); d.writeConfig('FillMode', 6); })" \
    >>"$out/actions.log" 2>&1
else
  python3 "$here/fixture-png.py" "$HOME/fixture.png" "$layout_width" "$layout_height"
  gsettings set org.gnome.desktop.background picture-options spanned
  gsettings set org.gnome.desktop.background picture-uri "file://$HOME/fixture.png"
  gsettings set org.gnome.desktop.background picture-uri-dark "file://$HOME/fixture.png"
fi

# Cap's screenshots and the harness's references are allowed up front: this
# scenario is about what Cap does with them, not the permission question.
for app in Cap so.cap.Cap ""; do
  gdbus call --session --dest org.freedesktop.impl.portal.PermissionStore \
    --object-path /org/freedesktop/impl/portal/PermissionStore \
    --method org.freedesktop.impl.portal.PermissionStore.SetPermission \
    screenshot true screenshot "$app" "['yes']" >/dev/null 2>&1
done

# The new wallpaper fades in: wait until two screenshots in a row are the same.
previous=""
for attempt in $(seq 8); do
  sleep 2
  [[ $kde == no ]] && gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
  timeout 30 python3 "$here/portal-shot.py" "$out/settle.png" 2>>"$out/actions.log" || continue
  current=$(sha256sum <"$out/settle.png")
  [[ $current == "$previous" ]] && break
  previous=$current
done
note "desktop settled after $attempt screenshots"

# Plasma's portal knows an app only by its desktop entry, which the GNOME
# image gets from Cap's package and this one does not. Like the package's, it
# asks KWin for its screenshot interface (KWIN_ACCESS=no leaves that out, as
# an AppImage without an installed entry does). The frame watcher gets the
# same through its own entry.
if [[ $kde == yes ]]; then
  mkdir -p "$HOME/.local/share/applications"
  kwin_line=""
  [[ ${KWIN_ACCESS:-yes} == yes ]] && kwin_line='X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2\n'
  printf "[Desktop Entry]\\nType=Application\\nName=Cap\\nExec=%s\\n$kwin_line" "${CAP_BIN:-/usr/bin/Cap}" \
    >"$HOME/.local/share/applications/Cap.desktop"
  printf '[Desktop Entry]\nType=Application\nName=Harness frames\nNoDisplay=true\nExec=%s\nX-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2\n' \
    "$(command -v python3)" >"$HOME/.local/share/applications/harness-frames.desktop"
  kbuildsycoca6 >>"$out/actions.log" 2>&1 || true
  note "kde desktop entry: $(tr '\n' ' ' <"$HOME/.local/share/applications/Cap.desktop")"
  # A KWin that no longer checks the entry serves Cap anyway; Cap's own
  # switch keeps it on the portal for the fallback check.
  [[ ${KWIN_ACCESS:-yes} == no ]] && export CAP_KWIN_SCREENSHOTS=off
fi

write_store() { # write_store [hotkeys json]
  local hotkeys=${1:-"{}"}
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
  "screenshot_after_capture": { "showCard": false, "copy": false, "save": false, "openEditor": false },
  "hotkeys": { "hotkeys": $hotkeys }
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
  pid=$(bash "$here/launch-cap.sh" "$name" NO_COLOR=1 "$@")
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
  grep -a "screenshot captured" "$log" | tail -1 | sed -n 's/.*screenshot captured path=\(.*\.png\).*/\1/p'
}
# What may change between a reference and Cap's capture without Cap having
# anything to do with it: Cap's own windows and the desktop's panels and docks
# (clock, the focused or running app).
cap_windows() {
  if [[ $kde == yes ]]; then
    kwin_json "workspace.windowList().filter(w => (/cap/i.test(w.resourceClass) && !w.minimized) || w.dock).map(w => [w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width, w.frameGeometry.height])"
  else
    shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '') && w.showing_on_its_workspace()).map(w => { const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; }).concat(Main.layoutManager._trackedActors.filter(t => t.affectsStruts && t.actor.visible).map(t => { const [x, y] = t.actor.get_transformed_position(); const [w, h] = t.actor.get_transformed_size(); return [Math.round(x), Math.round(y), Math.round(w), Math.round(h)]; }))"
  fi
}
# GNOME opens its overview on its own at times (an app starting with no
# window yet); a person's desktop does not sit in it.
no_overview() {
  [[ $kde == yes ]] && return
  gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
  sleep 1
}
reference() { # reference <file>: the whole desktop through the portal
  no_overview
  timeout 30 python3 "$here/portal-shot.py" "$1" 2>>"$out/actions.log"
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
  local diff
  local -a regions
  read -r -a regions <<<"$args"
  diff=$(python3 "$here/region-diff.py" "$png" "$ref" "${regions[@]}" 2>&1)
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

# STEPS="freeze magnifier text" runs the picker features instead
# (wayland-feature-steps.sh).
if [[ -n ${STEPS:-} ]]; then
  # shellcheck source=wayland-feature-steps.sh
  . "$here/wayland-feature-steps.sh"
  exit 0
fi

if [[ ${PORTAL_FALLBACK:-} == 1 ]]; then
  LAUNCH=terminal
  write_store '{"screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true}}'
  first=$(python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1])[0][:4])))' "$monitors")
  shoot fallback_fullscreen "$first" CAP_GPUI_PORTAL_APP_ID=0 CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotDisplay
  result fallback_unavailable "$(grep -ac "stay with the X11 grabs only" "$out/fallback_fullscreen.log")"
  result panics "$(cap_panics "$out"/*.log "$profile/logs")"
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

# Window: another app's window, picked in the desktop's window picker the way
# a person does (its row, then Share).
GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-window.log" 2>&1 &
target=$!
sleep 3
if [[ $kde == yes ]]; then
  target_rect=$(kwin_json "workspace.windowList().filter(w => w.caption === 'Harness target').map(w => [w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width, w.frameGeometry.height])[0] || []")
else
  target_rect=$(shell_json "(w => { if (!w) return []; const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; })(global.display.list_all_windows().find(w => w.get_title() === 'Harness target'))")
fi
target_rect=$(python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1] or "[]"))))' "$target_rect")
# One virtual pointer for the whole run (see mutter-pointer.py).
if [[ $kde == no ]]; then
  coproc POINTER { python3 "$here/mutter-pointer.py" --with-keyboard 2>>"$out/actions.log"; }
  if ! read -r -t 10 ready <&"${POINTER[0]}" || [[ $ready != "pointer ready" ]]; then
    note "GNOME input session did not start"
    exit 1
  fi
  note "$ready"
fi
# After-capture Copy on (no card), with another app's window in front: the
# copy must land without leaving that window's keyboard focus with Cap.
python3 - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store["screenshot_after_capture"] = {"showCard": False, "copy": True, "save": False,
                                     "upload": False, "openEditor": False, "pin": False}
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
clip_placeholder
launch window CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,wait,screenshotWindow
sleep 5
activate_title "Harness target"
note "window: focused before the shortcut: $(focused_title)"
windows=$(cap_windows)
reference "$out/shots/window-reference.png"
before=$(count "screenshot captured")
note "window target: $target_rect"
sleep 4
dialog="Share Screen|xdg-desktop-portal-gnome"
[[ $kde == yes ]] && dialog="xdg-desktop-portal-kde"
# Every frame the desktop shows through the pick and the copy: anything that
# flashes up is a change between two frames.
timeout 40 python3 "$here/frame-watch.py" 20 "$out/window-frames" >"$out/frame-watch.log" 2>&1 &
# The row is picked the way a person can: through the list's selection, with
# the keyboard on the focused row, or with the pointer on the row; the first
# that makes Cap report the picked window counts.
picked_by=none
for how in select focus pointer; do
  case $how in
    select)
      # Plasma lists each window as a button that shares it.
      if [[ $kde == yes ]]; then
        timeout 60 python3 "$here/atspi-press.py" "$dialog" "^Harness target$" 20 >>"$out/actions.log" 2>&1
      else
        timeout 60 python3 "$here/atspi-select.py" "$dialog" "^Harness target$" 20 select >>"$out/actions.log" 2>&1
      fi
      ;;
    focus)
      timeout 60 python3 "$here/atspi-select.py" "$dialog" "^Harness target$" 5 focus >>"$out/actions.log" 2>&1
      [[ $kde == no ]] && timeout 20 python3 "$here/mutter-keys.py" space >>"$out/actions.log" 2>&1
      ;;
    pointer)
      [[ $kde == yes || -z ${POINTER_PID:-} ]] && continue
      read -r cx cy ww wh < <(timeout 60 python3 "$here/atspi-select.py" "$dialog" "^Harness target$" 5 locate)
      if [[ -n ${wh:-} && $wh != 0 ]]; then
        echo "click ^Share.Screen\$ $(python3 -c "print($cx / $ww, $cy / $wh)")" >&"${POINTER[1]}"
        read -r -t 5 reply <&"${POINTER[0]}" && note "pointer: $reply"
      fi
      ;;
  esac
  sleep 1
  timeout 60 python3 "$here/atspi-select.py" --dump "$dialog" >"$out/window-dialog-$how.txt" 2>&1
  timeout 60 python3 "$here/atspi-press.py" "$dialog" "^(Share|OK)$" 5 >>"$out/actions.log" 2>&1
  if wait_log "window picked for a screenshot" 5; then
    picked_by=$how
    break
  fi
done
result window_picked_by "$picked_by"
if wait_log "screenshot captured" 30 "$before"; then
  png=$(captured_png)
  cp "$png" "$out/shots/window.png"
  diff=$(compare window "$out/shots/window.png" "$out/shots/window-reference.png" "$target_rect" "$windows")
  result window_size "$(sed -n 's/^size=\([0-9x]*\).*/\1/p' <<<"$diff")"
  result window_expected_size "$(cut -d, -f3,4 <<<"$target_rect" | tr , x)"
  result window "$diff"
  # The shutter sounds when the window's frame arrives, not when the picker
  # opens: every shutter line in this launch comes after the frame.
  frame_line=$(grep -an "window frame received" "$log" | head -1 | cut -d: -f1)
  first_shutter=$(grep -an "screenshot sound plays cue=Shutter" "$log" | head -1 | cut -d: -f1)
  result window_shutter_after_frame "$([[ -n $frame_line && -n $first_shutter && $first_shutter -gt $frame_line ]] && echo yes || echo "no (frame ${frame_line:-none}, shutter ${first_shutter:-none})")"
  # The copy: the image on the clipboard, pixel for pixel the capture, and
  # the keyboard back with the window that had it.
  wait_log "held windows close after the copy\|copying the screenshot to the clipboard failed" 10
  sleep 1.5
  result window_copy_types "$(clip_types | tr -d ' ')"
  clip_save_png "$out/shots/window-clip.png"
  result window_copy_pixels "$(window_copy_pixels "$out/shots/window-clip.png")"
  result window_copy_focus_after "$(focused_title)"
  result window_copy_data_control "$(count "clipboard written through the desktop's data control")"
  if [[ $kde == no && $(count "screenshot copy retry offered in the main window") -gt 0 ]]; then
    gnome_retry_window_copy || note "GNOME window copy retry did not finish"
  fi
  note "window copy log: $(grep -a 'clipboard\|held windows' "$log" | tail -4 | cut -c1-200 | tr '\n' ' ')"
else
  result window "no-capture"
  note "window: $(grep -a 'screenshot capture failed\|window picker\|window frame\|window picked' "$log" | tail -3)"
fi
python3 - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store.pop("screenshot_after_capture", None)
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
# A dialog left open would keep the keyboard from the shortcuts below.
timeout 60 python3 "$here/atspi-press.py" "$dialog" "^Cancel$" 2 >>"$out/actions.log" 2>&1
stop
kill "$target" 2>/dev/null

# Shortcuts through the GlobalShortcuts portal: GNOME asks once, then keeps
# the answer for the next launch.
write_store '{"screenshotDisplay": {"code": "Digit3", "meta": false, "ctrl": true, "alt": false, "shift": true}}'
launch shortcut1
# A shortcut press: Mutter's virtual keyboard reaches GNOME Shell's grabs;
# KWin's virtual backend takes no injected keys, so Plasma's shortcut daemon
# is asked to run the shortcut the way its key grab does.
press_shortcut() {
  if [[ $kde == yes ]]; then
    local component
    component=$(gdbus call --session --dest org.kde.kglobalaccel --object-path /kglobalaccel \
      --method org.kde.KGlobalAccel.allComponents 2>/dev/null | grep -o "/component/[A-Za-z0-9_]*" | grep -i cap | head -1)
    note "kglobalaccel component: ${component:-none}"
    gdbus call --session --dest org.kde.kglobalaccel --object-path "$component" \
      --method org.kde.kglobalaccel.Component.invokeShortcut screenshotDisplay >>"$out/actions.log" 2>&1
  else
    timeout 20 python3 "$here/mutter-keys.py" Control_L+Shift_L+3 >>"$out/actions.log" 2>&1
  fi
}
if wait_log "registering screenshot shortcuts" 30; then
  if [[ $kde == yes ]]; then
    timeout 60 python3 "$here/atspi-select.py" --dump "xdg-desktop-portal-kde" >"$out/shortcut-dialog.txt" 2>&1
    timeout 60 python3 "$here/atspi-press.py" "xdg-desktop-portal-kde" "^(OK|Allow|Accept|Save)$" 15 >>"$out/actions.log" 2>&1
  else
    timeout 60 python3 "$here/atspi-press.py" "Add Keyboard Shortcuts" "^Add$" 30 >>"$out/actions.log" 2>&1
  fi
fi
result shortcut_approved "$(wait_log "screenshot shortcuts approved by the desktop" 30 && echo yes || echo no)"
# The approval dialog holds the keyboard until it has closed.
sleep 2
grep -a "screenshot shortcuts\|shortcut session" "$log" | tail -3 >>"$out/actions.log"
before=$(count "screenshot captured")
pressed=no
for attempt in 1 2 3; do
  press_shortcut
  if wait_log "screenshot shortcut from the desktop" 5; then
    pressed="yes (press $attempt)"
    break
  fi
done
result shortcut_pressed "$pressed"
result shortcut_capture "$(wait_log "screenshot captured" 30 "$before" && echo yes || echo no)"
[[ -n $(captured_png) ]] && cp "$(captured_png)" "$out/shots/shortcut1.png"
stop
launch shortcut2
result shortcut_remembered "$(wait_log "screenshot shortcuts approved by the desktop" 20 && echo yes || echo no)"
sleep 2
before=$(count "screenshot captured")
for attempt in 1 2 3; do
  press_shortcut
  wait_log "screenshot shortcut from the desktop" 5 && break
done
result shortcut_after_relaunch "$(wait_log "screenshot captured" 30 "$before" && echo yes || echo no)"
stop

[[ -n ${POINTER_PID:-} ]] && kill "$POINTER_PID" 2>/dev/null
[[ $kde == yes ]] && result screenshot_path "$(cat "$out"/*.log | grep -ao 'Wayland screenshots taken through [A-Za-z ]*' | tail -1 | sed 's/.*through //; s/ path$//')"
result capture_failed "$(cat "$out"/*.log | grep -ac 'screenshot capture failed')"
result panics "$(cap_panics "$out"/*.log "$profile/logs")"
cat "$out/result.txt"
