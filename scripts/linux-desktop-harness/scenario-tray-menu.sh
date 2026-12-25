#!/usr/bin/env bash
# Use Cap's tray menu the way a person does and check what each row did. On
# GNOME (GNOME_UNSAFE=1) the pointer clicks Cap's icon in the top bar and the
# row in the menu AppIndicator draws. Rows inside a submenu, and every row on
# other desktops, are clicked from a long-lived host connection
# (sni-menu.py), which sends what Plasma and waybar send. Prints key=value
# results to $HARNESS_OUT/result.txt.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
XDG_RUNTIME_DIR=/run/user/$(id -u)
export XDG_RUNTIME_DIR
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP|HYPRLAND_INSTANCE_SIGNATURE)=" | sed 's/^/export /')"
out=${HARNESS_OUT:-/out}
log="$out/cap.log"
: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
count() { sed 's/\x1b\[[0-9;]*m//g' "$log" 2>/dev/null | grep -c -- "$1" || true; }

# The profile points at no server, so no row can reach a real one.
mkdir -p "$out/profile"
cat >"$out/profile/store" <<'JSON'
{
  "linuxRecordingControls": { "gnome": false, "kwin": false, "xfwm": false },
  "general_settings": {
    "hasCompletedOnboarding": true,
    "didAskAboutUrlSchemeApi": true,
    "allowUrlSchemeApi": true,
    "enableNotifications": false,
    "enableTelemetry": false,
    "recordingCountdown": 0,
    "serverUrl": "http://127.0.0.1:9"
  }
}
JSON

coproc HOST { python3 -u "$here/sni-menu.py" 2>&1; }
if ! read -r -t 10 host_ready <&"${HOST[0]}" || [[ $host_ready != ready ]]; then
  echo "The test tray host did not register" >&2
  exit 1
fi
host() {
  echo "$1" >&"${HOST[1]}"
  local line=""
  read -r -t 15 line <&"${HOST[0]}"
  echo "host: $line" >>"$out/actions.log"
  printf '%s\n' "$line"
}
pointer=no
if [[ ${DESKTOP:-gnome} == gnome && ${GNOME_UNSAFE:-} == 1 ]]; then
  # The pointer must exist before Cap starts (see mutter-pointer.py).
  coproc POINTER { python3 -u "$here/mutter-pointer.py" 2>>"$out/actions.log"; }
  read -r -t 10 ready <&"${POINTER[0]}"
  echo "pointer: $ready" >>"$out/actions.log"
  pointer=yes
fi
point() {
  if [[ -z "$1" ]]; then
    echo "point: nothing to click" >>"$out/actions.log"
    return 1
  fi
  echo "click-at $1" >&"${POINTER[1]}"
  local line=""
  read -r -t 10 line <&"${POINTER[0]}"
  echo "point $1: $line" >>"$out/actions.log"
}

# Click a row: through the panel's own menu where the pointer can reach it.
via_menu() {
  local regex=$1 via=${2:-panel}
  if [[ $pointer == yes && $via == panel ]]; then
    point "$(python3 "$here/panel-locate.py" icon)"
    local entry=""
    for _ in $(seq 20); do
      sleep 0.25
      entry=$(python3 "$here/panel-locate.py" entry "$regex") && break
    done
    if ! point "$entry"; then
      echo "row /$regex/ not in the open menu" >>"$out/actions.log"
      python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
    fi
  else
    host "click $regex" >/dev/null
  fi
}

# check <name> <row path regex> <log line that proves the row ran> [via]
check() {
  local name=$1 regex=$2 expect=$3 via=${4:-panel} before ok=no
  before=$(count "$expect")
  via_menu "$regex" "$via"
  for _ in $(seq 24); do
    sleep 0.25
    if [[ $(count "$expect") -gt $before ]]; then ok=yes; break; fi
  done
  result "$name" "$ok"
}

if [[ ${DESKTOP:-gnome} == gnome ]]; then
  for app in "" Cap so.cap.Cap; do
    gdbus call --session --dest org.freedesktop.impl.portal.PermissionStore \
      --object-path /org/freedesktop/impl/portal/PermissionStore \
      --method org.freedesktop.impl.portal.PermissionStore.SetPermission \
      screenshot true screenshot "$app" "['yes']" >/dev/null 2>&1
  done
fi
pid=$(bash "$here/launch-cap.sh" cap)
found=$(host "wait 30")
result item "$([[ $found == "wait found"* ]] && echo yes || echo no)"
host rows >"$out/rows.txt"
# Cap logs this once the watcher answers, a moment after the item appears.
for _ in $(seq 20); do
  [[ $(count "a tray host shows Cap's icon") -gt 0 ]] && break
  sleep 0.25
done
result host_shown "$(count "a tray host shows Cap's icon")"
[[ ${DESKTOP:-gnome} == gnome ]] && gdbus call --session --dest org.gnome.Shell \
  --object-path /org/gnome/Shell --method org.gnome.Shell.Eval 'Main.overview.hide()' >/dev/null 2>&1
sleep 2

check open_main '^Open main window' 'item=OpenCap'
check settings '^Settings' 'item=OpenSettings'
check library '^Library' 'item=ViewAll'
check streaming_on '^Streaming mode' 'item=StreamingMode'
host rows >"$out/rows-streaming.txt"
result streaming_marked "$(grep -c '✓ Streaming mode' "$out/rows-streaming.txt")"
# What GNOME draws, not only what Cap serves: a relabelled row must update.
if [[ $pointer == yes ]]; then
  point "$(python3 "$here/panel-locate.py" icon)"
  sleep 1
  drawn=$(gdbus call --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "(() => { const e = Object.entries(Main.panel.statusArea).find(([k]) => k.startsWith('appindicator')); return e ? e[1].menu._getMenuItems().map(i => i.label?.text ?? '').filter(t => /Streaming mode/.test(t)).join('|') : ''; })()" 2>/dev/null)
  echo "panel streaming row: $drawn" >>"$out/actions.log"
  result streaming_panel_marked "$(grep -c '✓ Streaming mode' <<<"$drawn")"
  python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
  sleep 0.5
fi
check streaming_off 'Streaming mode' 'item=StreamingMode'
check mode_studio '^Select mode>.*Studio$' 'item=ModeStudio' host
host rows >"$out/rows-studio.txt"
result studio_marked "$(grep -c '✓ Studio' "$out/rows-studio.txt")"
check record_display '^Record>Display$' 'item=RecordDisplay' host
sleep 2
[[ $pointer == yes ]] && python3 "$here/mutter-keys.py" Escape >>"$out/actions.log" 2>&1
sleep 1
check quit '^Quit Cap' 'item=Quit'
for _ in $(seq 40); do
  kill -0 "$pid" 2>/dev/null || break
  sleep 0.25
done
result quit_exited "$(kill -0 "$pid" 2>/dev/null && echo no || echo yes)"
result panics "$(count 'panicked at')"
kill "$pid" 2>/dev/null
sleep 1
cat "$out/result.txt"
