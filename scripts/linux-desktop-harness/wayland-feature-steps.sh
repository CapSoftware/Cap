# Sourced by scenario-wayland-shots.sh when STEPS is set, with its helpers.
# STEPS names what runs:
#   live-area the picker and selected area follow a wallpaper change with
#             Freeze and the magnifier off (one GNOME display);
#   freeze     an Area on every display with the screen frozen: the desktop
#              changes under the open picker, and the screenshot must be the
#              desktop from before, pixel for pixel;
#   magnifier  the picker's magnifier over the frozen desktop (GNOME, which
#              takes injected pointer motion);
#   text       Capture Text reads two lines of text and a QR code into the
#              clipboard;
#   timer      the self-timer over another app's window: a click during the
#              countdown goes through Cap's overlay to the window (GNOME).
#              The first countdown asks the desktop to approve its Escape
#              and Space; that is answered once first, as a person would;
#   copy       an area with after-capture Copy on, the clipboard read back
#   scroll     scrolling capture of another app's window, scrolled with the
#              wheel through Cap's backdrop: the stitched image must be one
#              unbroken run of the window's rows (GNOME);
#   pin        a pinned screenshot shows its image exactly, moves when nudged
#              and stays above a window opened after it (Plasma's layer
#              shell; GNOME pins are normal windows).

want() { [[ " $STEPS " == *" $1 "* ]]; }
rect_of() { python3 -c 'import json, sys; print(",".join(map(str, json.loads(sys.argv[1])[int(sys.argv[2])][:4])))' "$monitors" "$1"; }

# desktop_picture <file spanning the whole desktop>: GNOME spans one picture;
# Plasma takes one per screen, cut from it.
desktop_picture() {
  local picture=$1
  if [[ $kde == yes ]]; then
    python3 - "$picture" "$monitors" "$HOME" "$layout_left" "$layout_top" <<'PY'
import json, sys
from PIL import Image
picture, monitors, home, left, top = Image.open(sys.argv[1]), json.loads(sys.argv[2]), sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
for index, (x, y, w, h, _) in enumerate(monitors):
    picture.crop((x - left, y - top, x - left + w, y - top + h)).save(f"{home}/picture-{index}.png")
PY
    local stamp=$RANDOM
    for index in $(seq 0 $((count - 1))); do
      cp "$HOME/picture-$index.png" "$HOME/picture-$index-$stamp.png"
    done
    gdbus call --session --dest org.kde.plasmashell --object-path /PlasmaShell \
      --method org.kde.PlasmaShell.evaluateScript "desktops().forEach(d => { d.wallpaperPlugin = 'org.kde.image'; d.currentConfigGroup = ['Wallpaper', 'org.kde.image', 'General']; d.writeConfig('Image', 'file://$HOME/picture-' + d.screen + '-$stamp.png'); d.writeConfig('FillMode', 6); })" \
      >>"$out/actions.log" 2>&1
  else
    local copy=$HOME/picture-$RANDOM.png
    cp "$picture" "$copy"
    gsettings set org.gnome.desktop.background picture-options spanned
    gsettings set org.gnome.desktop.background picture-uri "file://$copy"
    gsettings set org.gnome.desktop.background picture-uri-dark "file://$copy"
  fi
}
settle() {
  local previous="" current attempt
  for attempt in $(seq 8); do
    sleep 2
    no_overview
    timeout 30 python3 "$here/portal-shot.py" "$out/settle.png" 2>>"$out/actions.log" || continue
    current=$(sha256sum <"$out/settle.png")
    [[ $current == "$previous" ]] && return
    previous=$current
  done
}
capture_settings() { # capture_settings <screenshotCapture json>
  python3 - "$profile/store" "$1" <<'PY'
import json, sys
path, section = sys.argv[1], json.loads(sys.argv[2])
store = json.load(open(path))
store["screenshotCapture"] = dict({"defaultsSeeded": True}, **section)
json.dump(store, open(path, "w"), indent=2)
PY
}
# Which monitor an area matches: offsets are the area's place on its display.
match_area() { # match_area <name> <png> <reference> <x offset> <y offset> <w> <h> <windows>
  local name=$1 png=$2 ref=$3 dx=$4 dy=$5 w=$6 h=$7 windows=$8 monitor
  for monitor in $(seq 0 $((count - 1))); do
    read -r mx my < <(python3 -c 'import json, sys; m = json.loads(sys.argv[1])[int(sys.argv[2])]; print(m[0], m[1])' "$monitors" "$monitor")
    if [[ $(compare "$name-on-$monitor" "$png" "$ref" "$((mx + dx)),$((my + dy)),$w,$h" "$windows" | sed -n 's/.*changed=\([0-9]*\).*/\1/p') == 0 ]]; then
      echo "$monitor"
      return
    fi
  done
  echo none
}
utc_seconds() { python3 -c 'import sys, datetime
text = sys.argv[1].rstrip("Z")
whole, _, fraction = text.partition(".")
moment = datetime.datetime.fromisoformat(whole).replace(tzinfo=datetime.timezone.utc)
print(moment.timestamp() + float("0." + (fraction or "0")))' "$1"; }

# One virtual pointer for every step that needs it: on GNOME Mutter's own
# (mutter-pointer.py); on Plasma with KWin on DRM, kernel uinput devices the
# host made (uinput-pointer.py, through a FIFO pair mounted at /uinput).
kde_input=no
[[ $kde == yes && -p /uinput/in ]] && kde_input=yes
pointer() { # pointer <command>: prints its one-line answer
  if [[ $kde_input == yes ]]; then
    local reply
    if [[ -z ${UINPUT_LAYOUT_SENT:-} ]]; then
      UINPUT_LAYOUT_SENT=1
      echo "layout $layout_width $layout_height" >/uinput/in
      read -r -t 10 reply </uinput/out && note "pointer: $reply"
    fi
    echo "$1" >/uinput/in
    read -r -t "${2:-30}" reply </uinput/out && note "pointer: $reply"
    return
  fi
  if [[ -z ${POINTER_PID:-} ]]; then
    coproc POINTER { python3 "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
    read -r -t 10 ready <&"${POINTER[0]}" && note "$ready"
  fi
  echo "$1" >&"${POINTER[1]}"
  read -r -t "${2:-10}" reply <&"${POINTER[0]}" && note "pointer: $reply"
}

# Steps that move the pointer: GNOME, and Plasma with kernel input.
input=no
[[ $kde == no || $kde_input == yes ]] && input=yes
press_escape() {
  if [[ $kde_input == yes ]]; then
    pointer "key KEY_ESC"
  else
    timeout 20 python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
  fi
}
minimize_cap_main() {
  if [[ $kde == yes ]]; then
    kwin_json "workspace.windowList().filter(w => /cap/i.test(w.resourceClass) && w.frameGeometry.height > 300).forEach(w => { w.minimized = true; })" >/dev/null
  else
    shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '') && w.get_frame_rect().height > 300).forEach(w => w.minimize())" >/dev/null
  fi
}
# A desktop has a pointer from the start; headless GNOME has none until one
# is made.
[[ $input == yes ]] && pointer "move-to 100 600"

# window_rect <title>: x y width height of another app's window, or zeros.
window_rect() {
  local found
  if [[ $kde == yes ]]; then
    found=$(kwin_json "(w => w ? [w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width, w.frameGeometry.height] : [0, 0, 0, 0])(workspace.windowList().find(w => w.caption === '$1'))")
  else
    found=$(shell_json "(w => { if (!w) return [0, 0, 0, 0]; const r = w.get_frame_rect(); return [r.x, r.y, r.width, r.height]; })(global.display.list_all_windows().find(w => w.get_title() === '$1'))")
  fi
  python3 -c 'import json, sys; print(*json.loads(sys.argv[1] or "[0,0,0,0]"))' "$found"
}

# inputcheck: a click through the step pointer reaches another app's window.
if want inputcheck; then
  GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-input.log" 2>&1 &
  target=$!
  sleep 4
  read -r ix iy iw ih < <(window_rect "Harness target")
  note "input target: $ix,$iy ${iw}x$ih"
  pointer "move-to $((ix + 100)) $((iy + 100))"
  sleep 0.5
  pointer "click-at $((ix + iw / 2)) $((iy + ih / 2))"
  sleep 1
  result input_entered "$(grep -c 'target window entered' "$out/target-input.log")"
  result input_click "$(grep -c 'target window clicked' "$out/target-input.log")"
  kill "$target" 2>/dev/null
fi

coded=$HOME/fixture.png
inverted=$HOME/fixture-inverted.png
python3 "$here/fixture-png.py" "$coded" "$layout_width" "$layout_height"
python3 "$here/fixture-png.py" "$inverted" "$layout_width" "$layout_height" 0 0 invert
write_store

if want live-area; then
  if [[ $kde != no || $count != 1 ]]; then
    result live_area requires-one-gnome-display
  else
    name="live-area"
    shots=$out/shots/$name
    desktop_picture "$coded"
    settle
    reference "$shots-before.png"
    capture_settings '{"freezeScreen": false, "showMagnifier": false}'
    launch "$name" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
      CAP_GPUI_AUTO_AREA=120,160,400,300 CAP_GPUI_AUTO_DISPLAY=0 \
      CAP_GPUI_AUTO_RECORD_DELAY=7 CAP_GPUI_AUTO_OVERLAY_WAIT_MS=12000
    if wait_log 'step="overlays opened"' 30; then
      result live_area_open_ms "$(grep -a 'step="overlays opened"' "$log" | head -1 | sed -n 's/.*elapsed_ms=\([0-9.]*\).*/\1/p')"
      for phase in before after; do
        if [[ $phase == after ]]; then desktop_picture "$inverted"; fi
        sleep 2
        hit=$(picked_at 220 180)
        hit=${hit%\"}
        note "$phase picker target: $hit"
        if [[ $hit == *" / Cap" || $hit == *" / so.cap.Cap" ]]; then
          bash "$here/shot.sh" "$shots-picker-$phase.png" >>"$out/actions.log" 2>&1
        fi
      done
    fi
    if wait_log "screenshot captured" 35; then
      cp "$(captured_png)" "$shots.png"
    fi
    stop
    settle
    reference "$shots-after.png"
    for phase in before after; do
      verdict=$(python3 - "$shots-picker-$phase.png" "$shots-$phase.png" "$shots-before.png" <<'PY'
import sys
from PIL import Image

picker = Image.open(sys.argv[1]).convert("RGB")
desktop = Image.open(sys.argv[2]).convert("RGB").resize(picker.size)
opening = Image.open(sys.argv[3]).convert("RGB").resize(picker.size)
visible = still = dark = total = 0
for x in range(0, picker.width, 13):
    for y in range(64, picker.height, 17):
        r, g, _ = desktop.getpixel((x, y))
        or_, og, _ = opening.getpixel((x, y))
        if abs(r - g) < 64:
            continue
        pixel = picker.getpixel((x, y))
        # Dimming preserves which channel is brighter. The wallpaper swap reverses it.
        visible += (pixel[0] - pixel[1]) * (r - g) > 0 and abs(pixel[0] - pixel[1]) > 12
        still += (pixel[0] - pixel[1]) * (or_ - og) > 0 and abs(pixel[0] - pixel[1]) > 12
        dark += max(pixel) <= 12
        total += 1
if total < 100:
    sys.exit("too few distinct wallpaper samples")
print("live" if visible / total > 0.8 else "still" if still / total > 0.8 else "black" if dark / total > 0.8 else "mismatch")
PY
)
      result "live_area_picker_$phase" "${verdict:-no-sample}"
    done
    live=$(match_area live "$shots.png" "$shots-after.png" 120 160 400 300 '[]')
    old=$(match_area old "$shots.png" "$shots-before.png" 120 160 400 300 '[]')
    if [[ $live == 0 && $old == none ]]; then
      result live_area pixels-match-live
    else
      result live_area no-unique-live-match
    fi
  fi
fi

if want freeze; then
  dx=120 dy=160 w=400 h=300
  for index in $(seq 0 $((count - 1))); do
    name=freeze$index
    desktop_picture "$coded"
    settle
    capture_settings '{"freezeScreen": true, "showMagnifier": false}'
    launch "$name" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
      CAP_GPUI_AUTO_AREA="$dx,$dy,$w,$h" CAP_GPUI_AUTO_DISPLAY="$index" \
      CAP_GPUI_AUTO_RECORD_DELAY=7 CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000
    sleep 5
    windows=$(cap_windows)
    reference "$out/shots/$name-before.png"
    if ! wait_log "screen frozen for the screenshot picker" 30; then
      result "$name" "not-frozen ($(grep -a 'overlay backdrop' "$log" | tail -1 | cut -c1-160))"
      stop
      continue
    fi
    # The desktop changes while the frozen picker is up.
    swapped=$(date -u +%Y-%m-%dT%H:%M:%S.%N)
    desktop_picture "$inverted"
    if [[ $kde == yes ]]; then
      placed=$(kwin_json "workspace.windowList().filter(w => /cap/i.test(w.resourceClass)).map(w => [w.caption, w.output ? w.output.name : '', w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width])")
    else
      placed=$(shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '')).map(w => [w.get_title(), w.get_monitor(), w.get_frame_rect().x, w.get_frame_rect().y, w.get_frame_rect().width])")
    fi
    note "$name picker windows (title, monitor, x, y, width): $placed"
    # Every display shows its own frozen desktop: a wallpaper pixel near each
    # display's top-left corner names a point on that display.
    sleep 1
    reference "$out/shots/$name-picker.png"
    result "${name}_pickers_on_their_displays" "$(python3 - "$out/shots/$name-picker.png" "$monitors" "$here" <<'PY'
import json, os, subprocess, sys
shot, monitors, here = sys.argv[1], json.loads(sys.argv[2]), sys.argv[3]
left = min(m[0] for m in monitors); top = min(m[1] for m in monitors)
width = max(m[0] + m[2] for m in monitors) - left; height = max(m[1] + m[3] for m in monitors) - top
verdicts = []
for x, y, w, h, _ in monitors:
    px, py = x - left + 150, y - top + 150
    value = subprocess.run([sys.executable, os.path.join(here, "pixel.py"), shot, str(px / width), str(py / height)], capture_output=True, text=True).stdout.strip()
    r, g, b = map(int, value.split(","))
    sx, sy = ((b >> 4) << 8) | r, ((b & 15) << 8) | g
    verdicts.append("yes" if x - left <= sx < x - left + w and y - top <= sy < y - top + h else f"no({sx},{sy})")
print("yes" if all(v == "yes" for v in verdicts) else " ".join(verdicts))
PY
)"
    if ! wait_log "screenshot captured" 40; then
      result "$name" "no-capture"
      stop
      continue
    fi
    cp "$(captured_png)" "$out/shots/$name.png"
    taken=$(grep -a "taking a screenshot" "$log" | tail -1 | cut -d' ' -f1)
    stop
    settle
    reference "$out/shots/$name-after.png"
    monitor=$(match_area "$name" "$out/shots/$name.png" "$out/shots/$name-before.png" "$dx" "$dy" "$w" "$h" "$windows")
    result "${name}_monitor" "$monitor"
    if [[ $monitor == none ]]; then
      result "$name" "no-match-with-the-frozen-desktop"
      continue
    fi
    result "$name" pixels-match-frozen
    read -r mx my < <(python3 -c 'import json, sys; m = json.loads(sys.argv[1])[int(sys.argv[2])]; print(m[0], m[1])' "$monitors" "$monitor")
    after=$(compare "$name-after" "$out/shots/$name.png" "$out/shots/$name-after.png" "$((mx + dx)),$((my + dy)),$w,$h" "$windows")
    result "${name}_live_desktop_differs" "$([[ $(sed -n 's/.*changed=\([0-9]*\).*/\1/p' <<<"$after") != 0 ]] && echo yes || echo no)"
    result "${name}_changed_before_capture" "$(python3 -c "print('yes' if $(utc_seconds "${swapped}Z") < $(utc_seconds "$taken") else 'no')")"
  done
  desktop_picture "$coded"
  settle
fi

# kdecursor: a Fullscreen with the pointer resting on the desktop has no
# arrow in it: the same spot as in a portal reference taken with the pointer
# elsewhere. The control: a portal shot with the pointer there shows it.
if want kdecursor && [[ $kde == yes && $input == yes ]]; then
  desktop_picture "$coded"
  settle
  capture_settings '{"freezeScreen": false, "showMagnifier": false}'
  pointer "move-to 100 600"
  sleep 1
  reference "$out/shots/cursor-reference.png"
  pointer "move-to 700 500"
  sleep 1
  reference "$out/shots/cursor-portal.png"
  # Pixels that differ by more than a wallpaper's re-render, around the
  # pointer's resting place (both images are the whole desktop).
  arrow_at() { python3 -c '
import sys
from PIL import Image, ImageChops
a, b = (Image.open(path).convert("RGB") for path in sys.argv[1:3])
box = (680, 480, 740, 540)
d = ImageChops.difference(a.crop(box), b.crop(box)).convert("L")
print(sum(d.histogram()[33:]))' "$1" "$2"; }
  result cursor_portal_draws_arrow "$([[ $(arrow_at "$out/shots/cursor-portal.png" "$out/shots/cursor-reference.png") -gt 20 ]] && echo yes || echo no)"
  launch cursor CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=display CAP_GPUI_AUTO_DISPLAY=0 \
    CAP_GPUI_AUTO_RECORD_DELAY=4 CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000
  if wait_log "screenshot captured" 40; then
    cp "$(captured_png)" "$out/shots/cursor-fullscreen.png"
    result cursor_fullscreen "$([[ $(arrow_at "$out/shots/cursor-fullscreen.png" "$out/shots/cursor-reference.png") -le 20 ]] && echo no-arrow || echo arrow)"
  else
    result cursor_fullscreen no-capture
  fi
  result screenshot_path "$(grep -ao 'Wayland screenshots taken through [A-Za-z ]*' "$log" | tail -1 | sed 's/.*through //')"
  stop
fi

if want magnifier && [[ $input == yes ]]; then
  capture_settings '{"freezeScreen": true, "showMagnifier": true, "crosshairMode": "always"}'
  pointer "move-to 700 500"
  launch magnifier CAP_GPUI_AUTO_HOTKEY=wait,screenshotArea
  if wait_log "screen frozen for the screenshot picker" 30; then
    sleep 1
    # Two small moves: the picker follows the pointer once it is over it.
    for point in "702 502" "704 504"; do
      pointer "move-to $point"
      sleep 0.5
    done
    sleep 1
    reference "$out/shots/magnifier-screen.png"
    result magnifier "$(python3 "$here/loupe.py" "$out/shots/magnifier-screen.png" 704 504)"
    press_escape
  else
    result magnifier not-frozen
  fi
  stop
fi

if want timer && [[ $input == yes ]]; then
  capture_settings '{"freezeScreen": false, "showMagnifier": false, "selfTimerSeconds": 5}'
  # Control: with nothing over it, the harness click reaches the window.
  GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-control.log" 2>&1 &
  target=$!
  sleep 3
  read -r cx0 cy0 cw0 ch0 < <(window_rect "Harness target")
  pointer "click-at $((cx0 + cw0 / 2)) $((cy0 + ch0 / 2))"
  sleep 1
  result timer_control_click "$(grep -c 'target window clicked' "$out/target-control.log")"
  # Control: a plain GTK window over it with an empty input region; does the
  # desktop send the click through?
  GDK_BACKEND=wayland gjs -m "$here/passthrough-window.js" >"$out/passthrough.log" 2>&1 &
  passthrough=$!
  sleep 3
  pointer "click-at $((cx0 + 60)) $((cy0 + ch0 / 2 + 4))"
  sleep 1
  controls=$(grep -c 'target window clicked' "$out/target-control.log")
  result passthrough_control_click "$controls (region: $(grep -c 'emptied' "$out/passthrough.log"))"
  # Neither of the harness's own clicks reached its window, with nothing of
  # Cap's over it: the harness pointer (or its test window) failed, and the
  # clicks after this one say nothing about Cap.
  if [[ ${controls:-0} -eq 0 ]]; then
    result harness_pointer dead
  else
    result harness_pointer ok
  fi
  kill "$passthrough" 2>/dev/null
  kill "$target" 2>/dev/null
  sleep 1
  GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-window.log" 2>&1 &
  target=$!
  sleep 3
  read -r tx ty tw th < <(window_rect "Harness target")
  note "timer target: $tx,$ty ${tw}x$th"
  pointer "move-to 100 600"
  # The first countdown asks the desktop to approve its Escape and Space.
  # Answer it once, the way a person would; nothing to do where none shows.
  capture_settings '{"freezeScreen": false, "showMagnifier": false, "selfTimerSeconds": 2}'
  launch timer-keys CAP_GPUI_AUTO_HOTKEY=wait,screenshotSelfTimer
  if wait_log "overlays opened" 30; then
    sleep 1.5
    pointer "drag $((tx - 20)) $((ty - 20)) $((tx + tw + 20)) $((ty + th + 20))"
    keys_dialog="Add Keyboard Shortcuts" keys_button="^Add$"
    [[ $kde == yes ]] && keys_dialog="xdg-desktop-portal-kde" keys_button="^(OK|Allow|Accept|Save)$"
    timeout 30 python3 "$here/atspi-press.py" "$keys_dialog" "$keys_button" 10 >>"$out/actions.log" 2>&1
    result timer_keys "$(wait_log "self-timer keys ready" 10 && echo ready || echo none)"
    wait_log "screenshot captured" 20
  else
    result timer_keys no-picker
  fi
  stop
  capture_settings '{"freezeScreen": false, "showMagnifier": false, "selfTimerSeconds": 5}'
  launch timer WAYLAND_DEBUG=1 CAP_GPUI_AUTO_HOTKEY=wait,screenshotSelfTimer
  if wait_log "overlays opened" 30; then
    sleep 1.5
    pointer "drag $((tx - 20)) $((ty - 20)) $((tx + tw + 20)) $((ty + th + 20))"
    sleep 0.3
    reference "$out/shots/timer-countdown.png"
    note "timer pick at the click: $(picked_at $((tx + 60)) $((ty + th / 2)))"
    # During the countdown: a click on the window under Cap's overlay.
    note "timer first click at $(date -u +%H:%M:%S.%N)"
    pointer "click-at $((tx + 60)) $((ty + th / 2))"
    sleep 0.5
    note "timer second click at $(date -u +%H:%M:%S.%N)"
    pointer "click-at $((tx + 60)) $((ty + th / 2 + 20))"
    result timer_fired "$(wait_log "self-timer fired" 15 && echo yes || echo no)"
    if wait_log "screenshot captured" 20; then
      cp "$(captured_png)" "$out/shots/timer.png"
      centre=$(python3 "$here/pixel.py" "$out/shots/timer.png" "$(python3 -c "print(80 / ($tw + 40))")" 0.5)
      note "timer capture centre: $centre"
      result timer_click_reached_window "$([[ $centre == "0,204,0" ]] && echo yes || echo "no ($centre)")"
      result timer_window_saw_click "$(grep -c 'target window clicked' "$out/target-window.log")"
      # Cap sends its stderr, where the protocol trace goes, to its profile.
      trace="$profile/logs/cap-gpui.log.stderr"
      cp "$trace" "$out/timer-trace.log" 2>/dev/null
      result timer_cap_pointer "buttons=$(grep -ac 'wl_pointer[@#][0-9]*\.button(' "$trace") enters=$(grep -ac 'wl_pointer[@#][0-9]*\.enter(' "$trace") leaves=$(grep -ac 'wl_pointer[@#][0-9]*\.leave(' "$trace") regions=$(grep -ac 'set_input_region(' "$trace")"
      grep -a 'wl_pointer[@#][0-9]*\.\(button\|enter\|leave\)(\|set_input_region(\|wl_region[@#][0-9]*\.add(' "$trace" | cut -c1-200 >"$out/timer-pointer.log"
      note "timer target log: $(tr '\n' ' ' <"$out/target-window.log")"
      cp "$out/target-window.log" "$out/target-timer.log"
    else
      result timer_click_reached_window no-capture
    fi
  else
    result timer_fired "no-picker"
  fi
  stop
  launch timer-cancel CAP_GPUI_AUTO_HOTKEY=wait,screenshotSelfTimer
  if wait_log "overlays opened" 30; then
    sleep 1.5
    pointer "drag $((tx - 20)) $((ty - 20)) $((tx + tw + 20)) $((ty + th + 20))"
    sleep 1
    # The countdown's ring sits in the middle of the selection.
    pointer "click-at $((tx + tw / 2)) $((ty + th / 2))"
    result timer_ring_cancel "$(wait_log "self-timer cancelled from its ring" 5 && echo yes || echo no)"
    sleep 6
    result timer_cancel_took_nothing "$([[ $(count "screenshot captured") == 0 ]] && echo yes || echo no)"
  else
    result timer_ring_cancel no-picker
  fi
  stop
  kill "$target" 2>/dev/null
fi
if want pin; then
  desktop_picture "$coded"
  settle
  python3 "$here/fixture-png.py" "$HOME/pin.png" 300 200 1000 1000 invert
  launch pin CAP_GPUI_AUTO_PIN="$HOME/pin.png" CAP_GPUI_AUTO_PIN_DELAY=6000 \
    "CAP_GPUI_AUTO_PIN_STEPS=wait:4000;nudge:right:fast;nudge:right:fast;wait:20000;toggle;wait:8000;toggle;wait:60000"
  if wait_log "screenshot pinned" 30; then
    sleep 2
    reference "$out/shots/pin-opened.png"
    opened=$(python3 "$here/find-pin.py" "$out/shots/pin-opened.png" "$HOME/pin.png")
    note "pin opened: $opened"
    result pin_shown "$opened"
    sleep 5
    reference "$out/shots/pin-nudged.png"
    nudged=$(python3 "$here/find-pin.py" "$out/shots/pin-nudged.png" "$HOME/pin.png")
    note "pin nudged: $nudged"
    result pin_moved_by "$(python3 -c 'import sys
a, b = sys.argv[1].split()[0], sys.argv[2].split()[0]
if "none" in (a + b):
    print("unknown")
else:
    (x1, y1), (x2, y2) = (map(int, v.split("=")[1].split(",")) for v in (a, b))
    print(f"{x2 - x1},{y2 - y1}")' "$opened" "$nudged")"
    # Another window opened after the pin, over it.
    GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-window.log" 2>&1 &
    target=$!
    sleep 4
    reference "$out/shots/pin-covered.png"
    result pin_above_new_window "$(python3 "$here/find-pin.py" "$out/shots/pin-covered.png" "$HOME/pin.png")"
    kill "$target" 2>/dev/null
    # Hide Pins, then Show Pins, each pictured once Cap has done it.
    wait_log "pins visibility toggled hidden=true" 40
    sleep 1.5
    reference "$out/shots/pin-hidden.png"
    hidden=$(python3 "$here/find-pin.py" "$out/shots/pin-hidden.png" "$HOME/pin.png")
    result pin_hidden "$([[ $hidden == at=none ]] && echo yes || echo "no ($hidden)")"
    wait_log "pins visibility toggled hidden=false" 20
    sleep 1.5
    reference "$out/shots/pin-shown-again.png"
    result pin_shown_again "$(python3 "$here/find-pin.py" "$out/shots/pin-shown-again.png" "$HOME/pin.png")"
  else
    result pin_shown "not-pinned ($(grep -a 'pinned screenshot\|pins open' "$log" | tail -1 | cut -c1-160))"
  fi
  result pin_layer "$(grep -ac 'pins open as normal windows' "$log")"
  stop
  # A locked pin lets clicks through to the window beneath it.
  if [[ $input == yes ]]; then
    GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/target-lock.log" 2>&1 &
    target=$!
    sleep 3
    launch pin-lock CAP_GPUI_AUTO_PIN="$HOME/pin.png" CAP_GPUI_AUTO_PIN_DELAY=6000 \
      "CAP_GPUI_AUTO_PIN_STEPS=wait:3000;lock;wait:8000;toggle;wait:2000;unlock;wait:60000"
    if wait_log "screenshot pinned" 30; then
      # Cap's main window out of the way: the target is under the pin.
      minimize_cap_main
      wait_log "pin lock changed" 15
      sleep 1.5
      reference "$out/shots/pin-locked.png"
      at=$(python3 "$here/find-pin.py" "$out/shots/pin-locked.png" "$HOME/pin.png" | sed -n 's/^at=\([0-9]*\),\([0-9]*\).*/\1 \2/p')
      if [[ -n $at ]]; then
        read -r px py <<<"$at"
        note "locked pin pick: $(picked_at $((px + 150)) $((py + 100)))"
        pointer "click-at $((px + 150)) $((py + 100))"
        sleep 1
        result pin_locked_click_through "$(grep -c 'target window clicked' "$out/target-lock.log")"
        # Hidden, then unlocked: the hidden pin still lets clicks through.
        if wait_log "pin lock changed id=1 locked=false" 20; then
          sleep 1
          pointer "click-at $((px + 150)) $((py + 120))"
          sleep 1
          result pin_hidden_unlocked_click_through "$(grep -c 'target window clicked' "$out/target-lock.log")"
        else
          result pin_hidden_unlocked_click_through no-unlock
        fi
      else
        result pin_locked_click_through no-pin
      fi
    else
      result pin_locked_click_through not-pinned
    fi
    stop
    kill "$target" 2>/dev/null
  fi
fi

wait_scroll_editor() {
  local previous="" bounds
  wait_log "screenshot editor window opened" 15 && wait_log "screenshot frame revision=" 20 || return 1
  for _ in $(seq 20); do
    kill -0 "$pid" 2>/dev/null || return 1
    bounds=$(shell_json "(() => {
      const w = global.display.list_all_windows().find(w =>
        w.get_pid() === $pid && w.get_title() === 'Cap Screenshot Editor' &&
        w.showing_on_its_workspace() && w.get_compositor_private()?.mapped);
      if (!w) return '';
      const f = w.get_frame_rect();
      const work = global.workspace_manager.get_active_workspace().get_work_area_for_monitor(w.get_monitor());
      if (f.width <= 0 || f.height <= 0 || f.x < work.x || f.y < work.y ||
          f.x + f.width > work.x + work.width || f.y + f.height > work.y + work.height) return '';
      return [f.x, f.y, f.width, f.height];
    })()")
    if [[ -n $bounds && $bounds == "$previous" ]]; then
      note "scroll editor bounds: $bounds"
      return 0
    fi
    previous=$bounds
    sleep 0.25
  done
  return 1
}

if want scroll && [[ $input == yes ]]; then
  GDK_BACKEND=wayland gjs -m "$here/scroll-window.js" >"$out/scroll-window.log" 2>&1 &
  scroller=$!
  sleep 3
  read -r wx wy ww wh < <(window_rect "Harness scroll")
  note "scroll window: $wx,$wy ${ww}x$wh"
  python3 - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store.setdefault("scrolling_capture", {})["guideShown"] = True
store.setdefault("screenshot_after_capture", {})["openEditor"] = True
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
  launch scroll RUST_LOG=info,cap_gpui::screenshot_editor=debug \
    CAP_GPUI_AUTO_SCROLLING="$((wx + 20)),$((wy + 80)),$((ww - 40)),400,done=30"
  if wait_log "scrolling capture region chosen" 40; then
    sleep 3
    note "scroll pick at the wheel: $(picked_at $((wx + ww / 2)) $((wy + 280)))"
    pointer "scroll $((wx + ww / 2)) $((wy + 280)) 40 450" 30
    result scroll_window_moved "$(grep -a 'scrolled to' "$out/scroll-window.log" | tail -1 | awk '{print $3}')"
    if wait_log "screenshot captured\|screenshot saved" 60; then
      sleep 1
      stitched=$(captured_png)
      [[ -n $stitched ]] && cp "$stitched" "$out/shots/scroll.png"
      rows=$(python3 "$here/scroll-rows.py" "$out/shots/scroll.png" 2>&1)
      note "scroll rows: $rows"
      result scroll "$rows"
      if [[ $kde != yes ]]; then
        if wait_scroll_editor; then
          result scroll_editor visible-and-fitted
        else
          result scroll_editor failed
        fi
      fi
    else
      result scroll "no-capture ($(grep -a 'scrolling capture' "$log" | tail -2 | cut -c1-160 | tr '\n' ' '))"
    fi
  else
    result scroll "no-region ($(grep -a 'scrolling capture' "$log" | tail -1 | cut -c1-160))"
  fi
  stop
  kill "$scroller" 2>/dev/null
fi

# After-capture Copy: a person drags an area with Copy on; GNOME Shell reads
# back what the clipboard offers.
if want copy && [[ $input == yes ]]; then
  capture_settings '{"freezeScreen": false, "showMagnifier": false}'
  python3 - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store["screenshot_after_capture"] = {"showCard": True, "copy": True, "save": False,
                                     "upload": False, "openEditor": False, "pin": False}
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
  clip_placeholder
  desktop_picture "$coded"
  settle
  # The picker stays up, empty, until the copy is written: the shot must
  # still be the desktop alone.
  reference "$out/shots/copy-before.png"
  pointer "move-to 100 600"
  launch copy CAP_GPUI_AUTO_HOTKEY=wait,screenshotArea
  if wait_log "overlays opened" 30; then
    sleep 1.5
    pointer "drag 120 160 520 460"
    if wait_log "screenshot captured" 30; then
      cp "$(captured_png)" "$out/shots/copy.png"
      result copy_pixels "$(match_area copy "$out/shots/copy.png" "$out/shots/copy-before.png" 120 160 400 300 "")"
      result copy_picker_held "$(count "picker held until the screenshot is copied")"
      sleep 2
      types=$(clip_types)
      note "copy clipboard types: $types"
      note "copy log: $(grep -a 'clipboard' "$log" | tail -3 | cut -c1-200 | tr '\n' ' ')"
      result copy_clipboard "$([[ $types == *image/png* ]] && echo image || echo "missing ($types)")"
    else
      result copy_clipboard no-capture
    fi
  else
    result copy_clipboard no-picker
  fi
  stop
  python3 - "$profile/store" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store.pop("screenshot_after_capture", None)
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
fi

# Capture Text without Tesseract. Cap runs with a PATH of everything in
# /usr/bin but tesseract. The first time, the bubble says how to install it
# (this distribution's command, with a Copy button); after that, the plain
# failure. A still of the hint per language and theme is kept.
if want notess; then
  python3 "$here/text-fixture.py" "$HOME/text.png" "$layout_width" "$layout_height" "$monitors"
  desktop_picture "$HOME/text.png"
  settle
  capture_settings '{"freezeScreen": false, "showMagnifier": false}'
  bin=$HOME/no-tesseract-bin
  mkdir -p "$bin"
  for tool in /usr/bin/*; do
    [[ $(basename "$tool") == tesseract ]] || ln -sf "$tool" "$bin/$(basename "$tool")"
  done
  hint_shown() { # hint_shown <true|false>: the first-use flag in Cap's store
    python3 - "$profile/store" "$1" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store.setdefault("text_recognition", {})["tesseractHintShown"] = sys.argv[2] == "true"
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
  }
  final_notice='text capture notice kind="\(failed\|needs tesseract\|nothing found\|copied\|command copied\)'
  notice_kind() { grep -a 'text capture notice' "$log" | grep -v 'kind="reading"' | tail -1 | sed -n 's/.*kind="\([^"]*\)".*/\1/p'; }
  text_launch() { # text_launch <name> [KEY=VALUE...]: Capture Text on the harness area
    local name=$1
    shift
    launch "$name" PATH="$bin" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
      CAP_GPUI_AUTO_AREA="280,290,700,90" CAP_GPUI_AUTO_DISPLAY=0 CAP_GPUI_AUTO_RECORD_DELAY=1 \
      CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000 CAP_GPUI_AUTO_HOTKEY=wait,screenshotText "$@"
  }
  for theme in light dark; do
    if [[ $theme == dark ]]; then
      if [[ $kde == yes ]]; then
        plasma-apply-colorscheme BreezeDark >>"$out/actions.log" 2>&1 || true
      else
        gsettings set org.gnome.desktop.interface color-scheme prefer-dark
      fi
      sleep 2
    fi
    for locale in en de; do
      name=notess-$locale-$theme
      hint_shown false
      text_launch "$name" CAP_GPUI_LOCALE="$locale"
      if wait_log "$final_notice" 40; then
        sleep 0.8
        timeout 30 python3 "$here/portal-shot.py" "$out/shots/$name.png" 2>>"$out/actions.log"
        result "$name" "$(notice_kind)"
        [[ $locale == en && $theme == light ]] && result notess_command "$(grep -a 'tesseract install hint shown' "$log" | tail -1 | sed -n 's/.*command="\{0,1\}\([^"]*\)"\{0,1\} tesseract.*/\1/p')"
      else
        result "$name" "no-notice ($(grep -a 'capture text\|text capture' "$log" | tail -1 | cut -c1-160))"
      fi
      stop
    done
  done
  if [[ $kde == yes ]]; then
    plasma-apply-colorscheme BreezeLight >>"$out/actions.log" 2>&1 || true
  else
    gsettings set org.gnome.desktop.interface color-scheme default
  fi
  # The hint is not shown again once it has been.
  text_launch notess-again
  wait_log "$final_notice" 40 && result notess_again "$(notice_kind)" || result notess_again no-notice
  stop
  # Copy puts this distribution's command on the clipboard.
  if [[ $input == yes ]]; then
    hint_shown false
    clip_placeholder
    text_launch notess-copy CAP_GPUI_TEXT_CAPTURE_TOAST_RECORDABLE=1
    if wait_log "$final_notice" 40; then
      sleep 0.8
      # Where the desktop put the bubble: a Wayland client cannot place its own
      # window, so the Copy label is found on screen, the rightmost run of the
      # accent blue the bubble's buttons use.
      timeout 30 python3 "$here/portal-shot.py" "$out/shots/notess-copy.png" 2>>"$out/actions.log"
      at=$(python3 - "$out/shots/notess-copy.png" <<'PY'
import sys
from PIL import Image
im = Image.open(sys.argv[1]).convert("RGB")
w, h = im.size
px = im.load()
hits = [(x, y) for y in range(0, h, 2) for x in range(0, w, 2)
        if (lambda r, g, b: b > 200 and r < 90 and 90 < g < 190)(*px[x, y])]
if hits:
    right = max(x for x, _ in hits)
    near = [(x, y) for x, y in hits if x > right - 40]
    print(f"{sum(x for x, _ in near) // len(near)},{sum(y for _, y in near) // len(near)}")
PY
)
      note "notess-copy: Copy label found at ${at:-nowhere}"
      if [[ -n $at ]]; then
        pointer "click-at ${at%,*} ${at#*,}"
        wait_log "tesseract install command copied" 10
        sleep 1
        if [[ $kde == yes ]]; then
          result notess_copy "$(timeout 5 wl-paste --no-newline 2>/dev/null)"
        else
          # GNOME has no data control to read text back: its clipboard types
          # and Cap's own line say the command went on.
          result notess_copy "types=$(clip_types | tr -d ' ') logged=$(count 'tesseract install command copied')"
        fi
      else
        result notess_copy "no-control ($(grep -a 'toast controls' "$log" | tail -1 | cut -c1-160))"
      fi
    else
      result notess_copy no-notice
    fi
    stop
  fi
  # Installed while Cap runs: the next capture in the same process reads text.
  hint_shown false
  launch notess-install PATH="$bin" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
    CAP_GPUI_AUTO_AREA="280,290,700,90" CAP_GPUI_AUTO_DISPLAY=0 CAP_GPUI_AUTO_RECORD_DELAY=1 \
    CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000 \
    CAP_GPUI_AUTO_HOTKEY=wait,screenshotText,wait,wait,wait,wait,wait,wait,wait,wait,wait,wait,wait,wait,screenshotText
  if wait_log "$final_notice" 40; then
    result notess_install_before "$(notice_kind)"
    ln -sf "$(command -v tesseract)" "$bin/tesseract"
    note "notess-install: tesseract now on Cap's PATH ($(readlink "$bin/tesseract"))"
    if wait_log "overlays opened" 30 1; then
      sleep 1.5
      if [[ $input == yes ]]; then
        pointer "drag 280 290 980 380"
      fi
    fi
    wait_log "text recognised" 40 && result notess_install_after recognised || result notess_install_after "none ($(grep -a 'capture text\|text capture' "$log" | tail -1 | cut -c1-160))"
  else
    result notess_install_before no-notice
  fi
  rm -f "$bin/tesseract"
  stop
fi

[[ -n ${POINTER_PID:-} ]] && kill "$POINTER_PID" 2>/dev/null

if want text; then
  python3 "$here/text-fixture.py" "$HOME/text.png" "$layout_width" "$layout_height" "$monitors"
  desktop_picture "$HOME/text.png"
  settle
  capture_settings '{"freezeScreen": true, "showMagnifier": false}'
  want_text="Screenshots are saved to your Desktop by default. Press Escape at any time to cancel the capture."
  want_link="https://cap.so/e2e-qr-check"
  for kind in text qr; do
    area="280,290,700,90"
    [[ $kind == qr ]] && area="290,410,300,300"
    # Capture Text arms the area picker; the harness area and start follow.
    launch "text-$kind" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
      CAP_GPUI_AUTO_AREA="$area" CAP_GPUI_AUTO_DISPLAY=0 CAP_GPUI_AUTO_RECORD_DELAY=1 \
      CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000 CAP_GPUI_AUTO_HOTKEY=wait,screenshotText \
      CAP_GPUI_AUTO_TEXT_LOG="$out/text-$kind.txt"
    if wait_log "text recognised" 40; then
      sleep 1
      got=$(tr -s ' \n' ' ' <"$out/text-$kind.txt" 2>/dev/null | sed 's/ *$//')
      note "text-$kind recognised: $got"
      if [[ $kind == text ]]; then
        result text_cer "$(python3 -c 'import sys
a, b = sys.argv[1], sys.argv[2]
d = list(range(len(b) + 1))
for i, ca in enumerate(a, 1):
    p, d[0] = d[0], i
    for j, cb in enumerate(b, 1):
        p, d[j] = d[j], min(d[j] + 1, d[j - 1] + 1, p + (ca != cb))
print(f"{d[-1] / max(len(b), 1):.4f}")' "$got" "$want_text")"
      else
        result qr "$([[ $got == "$want_link" ]] && echo link-read || echo "got: $got")"
      fi
    else
      result "text_$kind" "not-recognised ($(grep -a 'capture text' "$log" | tail -1 | cut -c1-160))"
    fi
    stop
  done
  # The clipboard, after a person drags the area, read back from the desktop.
  if [[ $input == yes ]]; then
    # The earlier captures left their own text on the clipboard.
    clip_placeholder
    pointer "move-to 100 600"
    launch text-clipboard CAP_GPUI_AUTO_HOTKEY=wait,screenshotText
    if wait_log "overlays opened" 30; then
      sleep 1.5
      pointer "drag 280 290 980 380"
      if wait_log "text recognised" 30 && [[ $kde == yes ]]; then
        sleep 1
        clip=$(timeout 5 wl-paste --no-newline 2>/dev/null | tr -s ' \n' ' ' | sed 's/^ *//; s/ *$//')
        note "text clipboard: $clip (types $(clip_types))"
        result text_clipboard "$([[ $clip == "$want_text" ]] && echo "copied ($(printf '%s' "$clip" | wc -c) bytes)" || echo "not the text (${clip:0:40})")"
      elif [[ $(count "text recognised") -gt 0 ]]; then
        sleep 1
        gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
          --method org.gnome.Shell.Eval "imports.gi.St.Clipboard.get_default().get_text(imports.gi.St.ClipboardType.CLIPBOARD, (_, text) => { global._capClip = text || ''; })" \
          >/dev/null 2>&1
        sleep 1
        clip=$(shell_json "global._capClip || ''" | python3 -c 'import json, sys
text = sys.stdin.read().strip()
try:
    text = json.loads(text)
except ValueError:
    pass
print(" ".join(text.split()))')
        types=$(shell_json "imports.gi.St.Clipboard.get_default().get_mimetypes(imports.gi.St.ClipboardType.CLIPBOARD)")
        note "text clipboard: $clip (types $types)"
        result text_clipboard "$([[ $clip == "$want_text" ]] && echo "copied ($(printf '%s' "$clip" | wc -c) bytes)" || echo "not the text (${clip:0:40})")"
      else
        result text_clipboard not-recognised
      fi
    else
      result text_clipboard no-picker
    fi
    stop
  fi
  desktop_picture "$coded"
fi

# The integration sweep, one pass (wayland-sweep-steps.sh).
if want sweep; then
  # shellcheck source=wayland-sweep-steps.sh
  source "$here/wayland-sweep-steps.sh"
fi

result capture_failed "$(cat "$out"/*.log | grep -ac 'screenshot capture failed')"
result panics "$(cap_panics "$out"/*.log "$profile/logs" "$out"/profile-*/logs)"
cat "$out/result.txt"
