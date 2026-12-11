#!/usr/bin/env bash
# The URL scheme's first prompt on GNOME: Cap runs with its main window
# focused, and a cap-desktop:// screenshot link reaches it through a second
# launch, from a terminal (no activation token, URL_TOKEN=none) or the way
# GNOME Shell launches an app for a link (with one, URL_TOKEN=shell). Cap's
# prompt must come up in front with the keyboard, and Return must answer
# "Don't Allow". Needs GNOME_UNSAFE=1 (Shell.Eval).
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
# shellcheck source=panics.sh
source "$here/panics.sh"
lib=$here/../lib/cap-profile.sh
[[ -f $lib ]] || lib=/harness-lib/cap-profile.sh
. "$lib"
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP)=" | sed 's/^/export /')"
url=${URL:-cap-desktop://screenshot/area}
prompt_title="An external application wants to control Cap"

: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
note() { echo "$*" >>"$out/actions.log"; }
shell() {
  gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "$1" 2>/dev/null
}
text() { sed -n "s/^(true, '\"\\(.*\\)\"')$/\\1/p"; }
focused() { shell "global.display.focus_window ? global.display.focus_window.get_title() : ''" | text; }
top() {
  shell "(() => { const w = global.display.sort_windows_by_stacking(global.display.list_all_windows().filter(w => w.showing_on_its_workspace())); return w.length ? w[w.length - 1].get_title() : ''; })()" | text
}
wait_log() {
  for _ in $(seq $(($3 * 4))); do
    grep -aq -- "$2" "$out/$1.log" 2>/dev/null && return 0
    sleep 0.25
  done
  return 1
}

# A new install past onboarding that was never asked about the URL scheme
# (an install from before the prompt counts as already asked).
profile="$out/profile"
mkdir -p "$profile"
cat >"$profile/store" <<'JSON'
{
  "general_settings": {
    "hasCompletedStartup": true,
    "hasCompletedOnboarding": true,
    "urlSchemeApiSeeded": true,
    "enableNotifications": false,
    "enableTelemetry": false
  }
}
JSON

export CAP_LAUNCH_PREFIX="systemd-run --user --scope --quiet --unit=app-gnome-Cap-$$.scope"
bash "$here/launch-cap.sh" cap NO_COLOR=1 >/dev/null
unset CAP_LAUNCH_PREFIX
if ! wait_log cap "capture startup done" 40; then
  result first_ready no
  cat "$out/result.txt"
  exit 0
fi
sleep 3
shell 'Main.overview.hide()' >/dev/null
sleep 1
shell "global.display.list_all_windows().find(w => w.get_title() === 'Cap').activate(global.display.get_current_time_roundtrip())" >/dev/null
sleep 1
result focused_before "$(focused)"

if [[ ${URL_TOKEN:-none} == shell ]]; then
  # As GNOME launches the handler for a link: the same build and profile, as
  # an app with an activation token.
  cap_profile_guard "$profile" || exit 1
  mkdir -p "$HOME/.local/share/applications"
  cat >"$HOME/.local/share/applications/cap-under-test.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=Cap under test
StartupNotify=true
Exec=env CAP_GPUI_APP_DATA_DIR=$profile CAP_GPUI_RECORDINGS_DIR=$profile/recordings CAP_GPUI_LOG_DIR=$profile/logs LD_LIBRARY_PATH=${LD_LIBRARY_PATH:-} RUST_LOG=info NO_COLOR=1 sh -c 'echo "launch token: \${XDG_ACTIVATION_TOKEN:-none}" >"$out/second.log"; exec "\$0" "\$1" >>"$out/second.log" 2>&1' ${CAP_BIN:-/usr/bin/Cap} %u
DESKTOP
  shell "imports.gi.Gio.DesktopAppInfo.new_from_filename('$HOME/.local/share/applications/cap-under-test.desktop').launch_uris(['$url'], global.create_app_launch_context(global.display.get_current_time_roundtrip(), -1))" >>"$out/actions.log"
else
  CAP_ARGS=$url bash "$here/launch-cap.sh" second NO_COLOR=1 >/dev/null
fi
wait_log second "forwarding\|Requested the existing" 20
grep -aq "forwarding the launcher's activation token" "$out/second.log" && result link_had_token yes || result link_had_token no

shown=no
for _ in $(seq 60); do
  if shell "global.display.list_all_windows().some(w => w.get_title() === '$prompt_title')" | grep -q "true, 'true'"; then
    shown=yes
    break
  fi
  sleep 0.25
done
result prompt_shown "$shown"
sleep 1
result focused_with_prompt "$(focused)"
result top_with_prompt "$(top)"
bash "$here/shot.sh" "$out/prompt.png" >/dev/null 2>&1

# Return answers whatever button is the default, in whatever has the keyboard.
timeout 20 python3 "$here/mutter-keys.py" Return >>"$out/actions.log" 2>&1
sleep 2
result prompt_after_return "$(shell "global.display.list_all_windows().some(w => w.get_title() === '$prompt_title')" | grep -q "true, 'true'" && echo open || echo closed)"
answer=$(python3 -c 'import json, sys
section = json.load(open(sys.argv[1])).get("general_settings", {})
asked, allowed = section.get("didAskAboutUrlSchemeApi"), section.get("allowUrlSchemeApi")
print("dont-allow" if asked and allowed is False else "allow" if asked and allowed else "none")' "$profile/store" 2>/dev/null)
result answer "${answer:-none}"
result picker_opened "$(grep -ac "screenshot picker entry\|overlays opened" "$out/cap.log")"
result panics "$(cap_panics "$out"/*.log "$profile/logs")"
cat "$out/result.txt"
