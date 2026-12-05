# Sourced by wayland-feature-steps.sh when STEPS has "sweep": one pass of the
# integration sweep (scenarios 1 to 7 of qa-1204/SWEEP.md) as far as a
# headless Wayland desktop allows. Stills go to $out/sweep, with a line in
# actions.log for each; what can be read from Cap's log or store is a result.
# Scenarios that need a pointer or keys run where the desktop takes input
# ($input == yes).

sweep=$out/sweep
mkdir -p "$sweep"
still() { # still <name> [seconds to wait first]
  sleep "${2:-1.5}"
  reference "$sweep/$1.png"
  note "sweep still $1"
}
press_key() { # press_key <Escape | a letter | a digit>
  if [[ $kde_input == yes ]]; then
    local name=$1
    [[ $name == Escape ]] && name=ESC
    pointer "key KEY_${name^^}"
  else
    timeout 20 python3 "$here/mutter-keys.py" "$1" >>"$out/actions.log" 2>&1
  fi
}
# A profile of its own for the first-run checks, the harness's own put back after.
swap_profile() { # swap_profile <name> <store json>
  mv "$profile" "$out/profile-harness"
  mkdir -p "$profile"
  printf '%s' "$2" >"$profile/store"
}
restore_profile() { # restore_profile <name>
  mv "$profile" "$out/profile-$1"
  mv "$out/profile-harness" "$profile"
}
# SWEEP_ONLY="2 4": only those scenarios (a re-check of the rows that failed).
scenario() { [[ -z ${SWEEP_ONLY:-} || " $SWEEP_ONLY " == *" $1 "* ]]; }
# The pointer has to exist before Cap starts (mutter-pointer.py), so it is
# made, or made again, before a launch that will take clicks.
pointer_before_launch() { [[ $input == yes ]] && pointer "move-to 100 600"; }
# Cap's own windows as the compositor has them: where each is, which output,
# and whether its buffer covers its frame.
cap_window_dump() {
  if [[ $kde == yes ]]; then
    kwin_json "workspace.windowList().filter(w => /cap/i.test(w.resourceClass)).map(w => [w.caption, w.layer, w.output ? w.output.name : '', w.hidden, w.opacity, w.excludeFromCapture, w.frameGeometry.x, w.frameGeometry.y, w.frameGeometry.width, w.frameGeometry.height])"
  else
    shell_json "global.display.list_all_windows().filter(w => /^(Cap|so\\.cap\\.Cap)\$/.test(w.get_wm_class() || '')).map(w => { const f = w.get_frame_rect(), b = w.get_buffer_rect(); return [w.get_title(), w.get_monitor(), w.is_fullscreen(), f.x, f.y, f.width, f.height, b.x, b.y, b.width, b.height]; })"
  fi
}
after_capture() { # after_capture <screenshot_after_capture json>
  python3 - "$profile/store" "$1" <<'PY'
import json, sys
store = json.load(open(sys.argv[1]))
store["screenshot_after_capture"] = json.loads(sys.argv[2])
json.dump(store, open(sys.argv[1], "w"), indent=2)
PY
}
store_defaults() { # the screenshot defaults a profile's store holds now
  python3 - "$profile/store" <<'PY'
import json, sys
try:
    store = json.load(open(sys.argv[1]))
except Exception as error:
    print(f"unreadable ({type(error).__name__})")
    raise SystemExit
capture = store.get("screenshotCapture", {})
after = store.get("screenshot_after_capture", {})
general = store.get("general_settings", {})
print(f"freeze={capture.get('freezeScreen')} magnifier={capture.get('showMagnifier')} "
      f"after={','.join(k for k, v in after.items() if v is True) or 'none'} "
      f"onboarded={general.get('hasCompletedOnboarding')}")
PY
}

# 1. First run and onboarding: a fresh profile and an existing install.
if scenario 1; then
swap_profile fresh '{}'
launch s1-fresh
still s1-fresh-04s 4
still s1-fresh-10s 5
result s1_fresh_defaults "$(store_defaults)"
result s1_fresh_windows "$(cap_windows)"
stop
restore_profile fresh
swap_profile updater '{"general_settings": {"hasCompletedStartup": true, "hasCompletedOnboarding": true, "postScreenshotBehaviour": "openEditor"}}'
launch s1-updater
still s1-updater-06s 6
result s1_updater_defaults "$(store_defaults)"
stop
restore_profile updater
fi

desktop_picture "$coded"
settle
capture_settings '{"freezeScreen": false, "showMagnifier": true}'

# 2. Layering and focus: the main window, a pin and a card up; then a
# Display capture, which shows the pin (the person's own content) and none of
# Cap's other windows.
if scenario 2; then
pointer_before_launch
after_capture '{"showCard": true, "copy": false, "save": false, "upload": false, "openEditor": false, "pin": false}'
python3 "$here/fixture-png.py" "$HOME/pin.png" 300 200 1000 1000 invert
launch s2 CAP_GPUI_AUTO_PIN="$HOME/pin.png" CAP_GPUI_AUTO_PIN_DELAY=2000 \
  CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotArea
if wait_log "overlays opened" 30; then
  still s2-picker-over-main-and-pin 1
  result s2_windows_with_picker "$(cap_window_dump)"
  if [[ $input == yes ]]; then
    pointer "drag 200 200 600 500"
    wait_log "screenshot captured" 20
    still s2-card-up 2
    result s2_windows_after_area "$(cap_window_dump)"
    # Esc with the card and pin up: the topmost thing goes first.
    press_key Escape
    still s2-after-escape 1
  fi
fi
result s2_area_captured "$(count "screenshot captured")"
stop
launch s2-display CAP_GPUI_AUTO_PIN="$HOME/pin.png" CAP_GPUI_AUTO_PIN_DELAY=2000 \
  CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=display CAP_GPUI_AUTO_DISPLAY=0 \
  CAP_GPUI_AUTO_RECORD_DELAY=7 CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000
still s2-before-display 5
result s2_windows_before_display "$(cap_window_dump)"
if wait_log "screenshot captured" 30; then
  cp "$(captured_png)" "$sweep/s2-display-capture.png"
  result s2_display_has_pin "$(python3 "$here/find-pin.py" "$sweep/s2-display-capture.png" "$HOME/pin.png" | cut -d' ' -f1)"
  still s2-after-display 2
fi
stop
# The same Display capture through the portal, where KWin's own path is the
# default: which of the two leaves the pin out.
if [[ $kde == yes ]]; then
  launch s2-display-portal CAP_KWIN_SCREENSHOTS=off CAP_GPUI_AUTO_PIN="$HOME/pin.png" CAP_GPUI_AUTO_PIN_DELAY=2000 \
    CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=display CAP_GPUI_AUTO_DISPLAY=0 \
    CAP_GPUI_AUTO_RECORD_DELAY=7 CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000
  if wait_log "screenshot captured" 40; then
    cp "$(captured_png)" "$sweep/s2-display-capture-portal.png"
    result s2_display_has_pin_portal "$(python3 "$here/find-pin.py" "$sweep/s2-display-capture-portal.png" "$HOME/pin.png" | cut -d' ' -f1)"
  fi
  stop
fi
# Focus after a capture: another app's window in front, an Area through it.
if [[ $input == yes ]]; then
  GDK_BACKEND=wayland gjs -m "$here/target-window.js" >"$out/sweep-target.log" 2>&1 &
  target=$!
  sleep 3
  launch s2-focus CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotArea
  sleep 4
  activate_title "Harness target"
  if wait_log "overlays opened" 30; then
    sleep 1.5
    pointer "drag 150 150 450 400"
    wait_log "screenshot captured" 20
    sleep 2
    result s2_focus_after_area "$(focused_title)"
  fi
  stop
  kill "$target" 2>/dev/null
fi
fi

# 3. More than one display (as many as this desktop has).
if ! scenario 3; then
  :
elif [[ $count -gt 1 ]]; then
  read -r second_x second_y second_w second_h < <(python3 -c 'import json, sys; m = json.loads(sys.argv[1])[1]; print(*m[:4])' "$monitors")
  if [[ $input == yes ]]; then
    pointer "move-to $((second_x + second_w / 2)) $((second_y + second_h / 2))"
    launch s3-quick CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotAllInOne
    wait_log "overlays opened\|quick capture\|all-in-one" 30
    still s3-quick-capture-on-second 2
    press_key Escape
    stop
    launch s3-area CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotArea
    if wait_log "overlays opened" 30; then
      still s3-area-picker-pointer-on-second 1
      result s3_overlay_windows "$(cap_window_dump)"
      still s3-area-picker-3s-later 3
      # Back over the first display: which display shows what now.
      pointer "move-to 960 540"
      still s3-area-picker-pointer-back-on-first 1.5
      pointer "move-to $((second_x + 200)) $((second_y + 300))"
      # A drag across the edge between the displays.
      pointer "drag $((second_x - 200)) $((second_y + 300)) $((second_x + 200)) $((second_y + 500))"
      wait_log "screenshot captured" 15
      still s3-after-cross-drag 2
    fi
    stop
    launch s3-second CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotArea
    if wait_log "overlays opened" 30; then
      sleep 1.5
      pointer "drag $((second_x + 300)) $((second_y + 300)) $((second_x + 700)) $((second_y + 600))"
      if wait_log "screenshot captured" 20; then
        cp "$(captured_png)" "$sweep/s3-area-on-second.png"
        still s3-card-after-second 2
      fi
    fi
    stop
  fi
  # Same Area Again on the second display, after an Area there.
  launch s3-previous CAP_GPUI_AUTO_RECORD=screenshot CAP_GPUI_AUTO_OVERLAY=area \
    CAP_GPUI_AUTO_AREA="300,300,400,300" CAP_GPUI_AUTO_DISPLAY=1 CAP_GPUI_AUTO_RECORD_DELAY=2 \
    CAP_GPUI_AUTO_OVERLAY_WAIT_MS=6000 CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,wait,wait,screenshotPreviousArea
  if wait_log "screenshot captured" 30 && wait_log "screenshot captured" 30 1; then
    result s3_previous_area "$(python3 -c 'import sys
from PIL import Image
a, b = (Image.open(p) for p in sys.argv[1:3])
print("same size" if a.size == b.size else f"{a.size} then {b.size}")' \
      "$(grep -a "screenshot captured" "$log" | head -1 | sed -n 's/.*path=\(.*\.png\).*/\1/p')" "$(captured_png)")"
  else
    result s3_previous_area "captures=$(count "screenshot captured")"
  fi
  stop
  # The timer ring on the second display.
  if [[ $input == yes ]]; then
    capture_settings '{"freezeScreen": false, "showMagnifier": false, "selfTimerSeconds": 5}'
    launch s3-timer CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotSelfTimer
    if wait_log "overlays opened" 30; then
      sleep 1.5
      pointer "drag $((second_x + 200)) $((second_y + 200)) $((second_x + 1000)) $((second_y + 800))"
      still s3-timer-ring-on-second 1
      wait_log "screenshot captured" 15
    fi
    stop
    capture_settings '{"freezeScreen": false, "showMagnifier": true}'
  fi
else
  result s3 "one display on this desktop"
fi

# 4. Keys: Quick Capture's mode keys, and Esc. W hands the keyboard to the
# desktop's window picker on Wayland, so it goes last.
if scenario 4 && [[ $input == yes ]]; then
  pointer "move-to 700 500"
  launch s4-quick CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotAllInOne
  wait_log "All-In-One opened" 30
  still s4-quick-capture 1.5
  for key in a s o t w; do
    press_key "$key"
    still "s4-quick-after-$key" 0.8
  done
  press_key Escape
  still s4-quick-after-escape 1
  stop
fi

# 5. Interruptions: a second picker while one is open.
if scenario 5; then
launch s5-second-picker CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotArea,wait,screenshotWindow
sleep 9
still s5-second-picker 1
result s5_second_picker_log "$(grep -ac 'overlays opened' "$log") pickers opened, $(grep -ac 'panicked at' "$log") panics"
stop
fi

# 6. Settings: the Screenshots page.
if scenario 6; then
launch s6-settings CAP_GPUI_AUTO_SETTINGS=screenshots
still s6-settings-screenshots 6
stop
fi

# 7. Small UX: the longest languages and dark mode.
if scenario 7; then
for locale in de fr; do
  launch "s7-$locale" CAP_GPUI_LOCALE="$locale" CAP_GPUI_AUTO_SETTINGS=screenshots
  still "s7-$locale-settings" 6
  stop
  launch "s7-$locale-main" CAP_GPUI_LOCALE="$locale"
  still "s7-$locale-main" 5
  stop
done
if [[ $kde == yes ]]; then
  plasma-apply-colorscheme BreezeDark >>"$out/actions.log" 2>&1 || true
else
  gsettings set org.gnome.desktop.interface color-scheme prefer-dark
fi
launch s7-dark-settings CAP_GPUI_AUTO_SETTINGS=screenshots
still s7-dark-settings 6
stop
launch s7-dark-quick CAP_GPUI_AUTO_HOTKEY=wait,wait,wait,screenshotAllInOne
wait_log "All-In-One opened" 30
still s7-dark-quick-capture 2
stop
if [[ $kde == yes ]]; then
  plasma-apply-colorscheme BreezeLight >>"$out/actions.log" 2>&1 || true
else
  gsettings set org.gnome.desktop.interface color-scheme default
fi
launch s7-tray CAP_GPUI_TRAY_DUMP="$sweep/tray-menu.txt"
sleep 6
stop
fi
result sweep_panics "$(cat "$out"/s[0-9]*.log 2>/dev/null | grep -ac 'panicked at')"
