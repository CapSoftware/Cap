# Sourced by scenario-wayland-shots.sh when STEPS is set, with its helpers.
# STEPS names what runs:
#   freeze     an Area on every display with the screen frozen: the desktop
#              changes under the open picker, and the screenshot must be the
#              desktop from before, pixel for pixel;
#   magnifier  the picker's magnifier over the frozen desktop (GNOME, which
#              takes injected pointer motion);
#   text       Capture Text reads two lines of text and a QR code into the
#              clipboard.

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

coded=$HOME/fixture.png
inverted=$HOME/fixture-inverted.png
python3 "$here/fixture-png.py" "$coded" "$layout_width" "$layout_height"
python3 "$here/fixture-png.py" "$inverted" "$layout_width" "$layout_height" 0 0 invert
write_store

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

if want magnifier && [[ $kde == no ]]; then
  capture_settings '{"freezeScreen": true, "showMagnifier": true, "crosshairMode": "always"}'
  coproc POINTER { python3 "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
  read -r -t 10 ready <&"${POINTER[0]}" && note "$ready"
  echo "move-to 700 500" >&"${POINTER[1]}"
  read -r -t 5 reply <&"${POINTER[0]}"
  launch magnifier CAP_GPUI_AUTO_HOTKEY=wait,screenshotArea
  if wait_log "screen frozen for the screenshot picker" 30; then
    sleep 1
    # Two small moves: the picker follows the pointer once it is over it.
    for point in "702 502" "704 504"; do
      echo "move-to $point" >&"${POINTER[1]}"
      read -r -t 5 reply <&"${POINTER[0]}"
      sleep 0.5
    done
    sleep 1
    reference "$out/shots/magnifier-screen.png"
    result magnifier "$(python3 "$here/loupe.py" "$out/shots/magnifier-screen.png" 704 504)"
    timeout 20 python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
  else
    result magnifier not-frozen
  fi
  stop
  kill "$POINTER_PID" 2>/dev/null
fi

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
    printf 'placeholder' | timeout 5 wl-copy 2>>"$out/actions.log"
    # Capture Text arms the area picker; the harness area and start follow.
    launch "text-$kind" CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
      CAP_GPUI_AUTO_AREA="$area" CAP_GPUI_AUTO_DISPLAY=0 CAP_GPUI_AUTO_RECORD_DELAY=1 \
      CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000 CAP_GPUI_AUTO_HOTKEY=wait,screenshotText
    if wait_log "text recognised" 40; then
      sleep 1
      got=$(timeout 5 wl-paste --no-newline 2>>"$out/actions.log" | tr -s ' \n' ' ' | sed 's/ *$//')
      note "text-$kind clipboard: $got"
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
  desktop_picture "$coded"
fi

result capture_failed "$(cat "$out"/*.log | grep -ac 'screenshot capture failed')"
result panics "$(cat "$out"/*.log | grep -ac 'panicked at')"
cat "$out/result.txt"
