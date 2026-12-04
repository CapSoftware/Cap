#!/bin/bash
# lib.sh: shared helpers for the macOS screenshot harness. Source it; bash 3.2 safe.
# Env (set by the caller or install.sh's env.sh):
#   SP      harness root on this machine (this file's parent's parent)
#   TOOLS   compiled tools dir (inp, pw, rec120)
#   PY      python3 with numpy + Pillow
#   G       prefix that runs a command in the console GUI session ("" on a CI runner or a mini shell
#           that already owns the console; /Users/Shared/shots064/tools/g.sh on the EC2 Macs)
#   APP_base / APP_all   paths to the two .app bundles
#   WORK    output dir for this session
set -u
: "${SP:=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)}"
: "${TOOLS:=$SP/mac/tools}"
: "${PY:=python3}"
: "${G:=}"
: "${WORK:=$SP/out/$(date -u +%Y%m%dT%H%M%SZ)}"
mkdir -p "$WORK"

I() { $G env EVLOG="${EVLOG:-/dev/null}" "$TOOLS/inp" "$@"; }
wall() { "$TOOLS/pw" wall; }
binof() { local a=$1; echo "$a/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$a/Contents/Info.plist")"; }

# Keycodes for the test shortcuts (cmd+alt+N).
hkcode() { case $1 in 1) echo 18;; 2) echo 19;; 3) echo 20;; 4) echo 21;; 5) echo 23;; 6) echo 22;; 7) echo 26;; 8) echo 28;; 9) echo 25;; 0) echo 29;; p) echo 35;; esac; }
hotkey() { I key "$(hkcode "$1")" cmd,alt "${2:-hk$1}"; }

# app_start <variant base|all> <tag> [scenario] [store overrides...]
# Sets APP_PID, APP_LOG, PROFILE, WINLOG, CLIPLOG. Waits for the hotkeys to register.
app_start() {
  local variant=$1 tag=$2; shift 2
  app_stop
  PROFILE=$WORK/profiles/$tag; rm -rf "$PROFILE"; mkdir -p "$PROFILE/appdata" "$PROFILE/recordings" "$PROFILE/export"
  "$PY" "$SP/mac/mkstore.py" "$variant" "$PROFILE/store" "$@" "screenshot_output.exportPath=\"$PROFILE/export\""
  local app; [ "$variant" = base ] && app=$APP_base || app=$APP_all
  local bin; bin=$(binof "$app")
  APP_LOG=$WORK/$tag.app.log; WINLOG=$WORK/$tag.win.log; CLIPLOG=$WORK/$tag.clip.log
  : > "$WINLOG"; : > "$CLIPLOG"
  $G env CAP_GPUI_APP_DATA_DIR="$PROFILE/appdata" CAP_GPUI_TAURI_STORE="$PROFILE/store" \
    CAP_GPUI_RECORDINGS_DIR="$PROFILE/recordings" RUST_LOG="${APP_RUST_LOG:-info}" NO_COLOR=1 \
    ${APP_ENV:-} "$bin" > "$APP_LOG" 2>&1 &
  local launcher=$!
  APP_PID=""
  for _ in $(seq 1 100); do APP_PID=$(pgrep -n -f "^$bin" || true); [ -n "$APP_PID" ] && break; sleep 0.1; done
  [ -z "$APP_PID" ] && APP_PID=$launcher
  echo "$APP_PID" > "$WORK/app.pid"
  "$TOOLS/pw" winwatch "$APP_PID" "$WINLOG" 4 & echo $! > "$WORK/winwatch.pid"
  "$TOOLS/pw" clip "$CLIPLOG" 2 & echo $! > "$WORK/clip.pid"
  for _ in $(seq 1 300); do grep -q "global hotkeys registered" "$APP_LOG" 2>/dev/null && break; sleep 0.1; done
  sleep "${APP_SETTLE:-4}"
  close_main
}

app_stop() {
  local f
  for f in winwatch clip app; do
    [ -f "$WORK/$f.pid" ] && kill "$(cat "$WORK/$f.pid")" 2>/dev/null
    rm -f "$WORK/$f.pid"
  done
  sleep 1
}

# The main window opens at launch; close it the way a user would (its close button), so captures
# run with Cap in the menu bar only. The button sits 18 pt in from the window's top-left corner.
close_main() {
  [ "${KEEP_MAIN:-0}" = 1 ] && return
  local line; line=$(grep "win+ " "$WINLOG" | awk '{for(i=1;i<=NF;i++){if($i~/^w=/)w=substr($i,3); if($i~/^h=/)h=substr($i,3); if($i~/^x=/)x=substr($i,3); if($i~/^y=/)y=substr($i,3)}; print w*h, x, y}' | sort -n | tail -1)
  [ -z "$line" ] && return
  set -- $line
  I click $(( $2 + 18 )) $(( $3 + 18 )) close_main >/dev/null; sleep 1.2
  I move 5 5 park >/dev/null; sleep 0.3
}

# Log helpers. Lines in the app log look like "2026-12-03T01:24:47.123456Z  INFO target: message k=v".
logcount() { local n; n=$(grep -c "$1" "$APP_LOG" 2>/dev/null); echo "${n:-0}"; }
# wait_log <pattern> <min count> [timeout s]: wait until the pattern has appeared at least N times.
wait_log() {
  local n=0 t=${3:-10}
  local deadline=$(( $(date +%s) + t ))
  while [ "$(date +%s)" -le $deadline ]; do
    n=$(grep -c "$1" "$APP_LOG" 2>/dev/null); [ "$n" -ge "$2" ] && return 0; sleep 0.05
  done
  return 1
}

# Picker windows (display-sized, on screen) winwatch has seen appear so far; PTS_W/PTS_H = display size in points.
picker_count() { grep -cE "win\+ id=[0-9]+ x=-?[0-9]+ y=-?[0-9]+ w=${PTS_W:-0} h=${PTS_H:-0} " "$WINLOG" 2>/dev/null; }
# wait_picker <count before the shortcut> [seconds=5]: until winwatch reports a new picker window, as a user
# waits to see the picker before dragging. Logs "picker <ms>" (or "nopicker") to $WORK/picker.log.
wait_picker() {
  local n0=$1 t=${2:-5} s; s=$(perl -MTime::HiRes=time -e 'printf "%.3f", time')
  local deadline=$(( $(date +%s) + t ))
  while [ "$(date +%s)" -le $deadline ]; do
    if [ "$(picker_count)" -gt "$n0" ]; then
      echo "picker $(perl -MTime::HiRes=time -e "printf '%.0f', (time - $s) * 1000")" >> "$WORK/picker.log"; return 0
    fi
    sleep 0.01
  done
  echo "nopicker" >> "$WORK/picker.log"; return 1
}

# footprint_mb <pid>: phys_footprint in MB (what Activity Monitor shows), "-" when footprint can't read it.
footprint_mb() {
  footprint -p "$1" 2>/dev/null | awk '/phys_footprint:/ { v = $2; u = $3; if (u == "KB") v /= 1024; else if (u == "GB") v *= 1024; printf "%.1f", v; found = 1; exit } END { if (!found) print "-" }'
}
# quiet_screen: close apps that pop up over the fixture on hosted VMs (App Store "What's New", Tips).
quiet_screen() {
  # killall, not osascript: an Apple Event can raise an Automation prompt that hangs a run over SSH.
  for a in "App Store" "Tips"; do pgrep -xq "$a" && killall "$a" 2>/dev/null; done
  # Then hide every other app's windows (Finder's included) so nothing that opened since sits over the
  # fixture; the fixture and the app under test stay.
  "$TOOLS/pw" hideothers $(cat "$WORK/fixture.pid" 2>/dev/null) ${APP_PID:-} >/dev/null 2>&1
  return 0
}

# drag x0 y0 x1 y1: press, move in steps, release. The "up" event is what the analyser calls release.
# The release must find the final position applied: after the stepped moves, the last move is posted again
# at the exact end point on its own and given a frame (inp stays 20 ms after it), then 20 ms more before the
# release. A fast 12-step drag let base's picker take the release with only 10 of 12 moves applied (~83% rects).
drag() {
  I down "$1" "$2" none drag_down >/dev/null
  I dragto "$3" "$4" "${DRAG_STEPS:-24}" 12 >/dev/null
  I wait 20 >/dev/null
  I dragto "$3" "$4" 1 20 >/dev/null
  I wait 20 >/dev/null
  I up "$3" "$4" none release >/dev/null
}

# Cap's primary button (blue): find it on screen and click it. Used where a picker needs a
# confirm click (the base build's overlays). Prints the point or nothing.
click_blue_button() {
  local shot=$WORK/btn.png
  $G screencapture -x "$shot" 2>/dev/null || return 1
  local pt; pt=$("$PY" "$SP/mac/findbtn.py" "$shot" "$@") || return 1
  [ -z "$pt" ] && return 1
  I click $pt confirm >/dev/null; echo "$pt"
}

displays() { "$TOOLS/pw" displays; }
main_display() { displays | head -1; }
