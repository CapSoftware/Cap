#!/usr/bin/env bash
# "url ask" on GNOME Wayland: an existing install (onboarded, never asked) runs
# with its main window focused. A cap-desktop:// link from a second launch
# must bring up Cap's prompt in front; choosing Allow (Tab, Return) runs the
# command, and a second link then runs with no prompt. Needs GNOME_UNSAFE=1.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export XDG_RUNTIME_DIR=/run/user/$(id -u)
export DBUS_SESSION_BUS_ADDRESS=unix:path=$XDG_RUNTIME_DIR/bus
out=${HARNESS_OUT:-/out}
eval "$(systemctl --user show-environment | grep -E "^(WAYLAND_DISPLAY|XDG_SESSION_TYPE|XDG_CURRENT_DESKTOP|XDG_SESSION_DESKTOP)=" | sed 's/^/export /')"
url=cap-desktop://screenshot/history
prompt_title="Let another app control Cap?"

: >"$out/result.txt"
result() { printf '%s=%s\n' "$1" "$2" >>"$out/result.txt"; }
shell() {
  gdbus call --timeout 10 --session --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "$1" 2>/dev/null
}
text() { sed -n "s/^(true, '\"\\(.*\\)\"')$/\\1/p"; }
focused() { shell "global.display.focus_window ? global.display.focus_window.get_title() : ''" | text; }
prompt_open() { shell "global.display.list_all_windows().some(w => w.get_title() === '$prompt_title')" | grep -q "true, 'true'"; }
captures() { grep -ac "screenshot entry action=CaptureHistory" "$out/cap.log"; }
wait_log() {
  for _ in $(seq $(($3 * 4))); do
    grep -aq -- "$2" "$out/$1.log" 2>/dev/null && return 0
    sleep 0.25
  done
  return 1
}

profile="$out/profile"
mkdir -p "$profile"
cat >"$profile/store" <<'JSON'
{
  "general_settings": {
    "hasCompletedStartup": true,
    "hasCompletedOnboarding": true,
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

CAP_ARGS=$url bash "$here/launch-cap.sh" second NO_COLOR=1 >/dev/null
shown=no
for _ in $(seq 60); do
  if prompt_open; then shown=yes; break; fi
  sleep 0.25
done
result prompt_shown "$shown"
sleep 1
result focused_with_prompt "$(focused)"
result captures_before_answer "$(captures)"
bash "$here/shot.sh" "$out/prompt.png" >/dev/null 2>&1

# Don't Allow is the default; Tab moves to Allow, Return presses it.
timeout 20 python3 "$here/mutter-keys.py" Tab >>"$out/actions.log" 2>&1
sleep 0.5
timeout 20 python3 "$here/mutter-keys.py" Return >>"$out/actions.log" 2>&1
for _ in $(seq 40); do [[ $(captures) -ge 1 ]] && break; sleep 0.25; done
result first_link_captures "$(captures)"
answer=$(python3 -c 'import json, sys
section = json.load(open(sys.argv[1])).get("general_settings", {})
asked, allowed = section.get("didAskAboutUrlSchemeApi"), section.get("allowUrlSchemeApi")
print("dont-allow" if asked and allowed is False else "allow" if asked and allowed else "none")' "$profile/store" 2>/dev/null)
result answer "${answer:-none}"

sleep 2
CAP_ARGS=$url bash "$here/launch-cap.sh" third NO_COLOR=1 >/dev/null
second_prompt=no
for _ in $(seq 40); do
  prompt_open && second_prompt=yes
  [[ $(captures) -ge 2 ]] && break
  sleep 0.25
done
result second_link_prompt "$second_prompt"
result second_link_captures "$(captures)"
result panics "$(cat "$out"/*.log | grep -ac 'panicked at')"
cat "$out/result.txt"
