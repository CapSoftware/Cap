#!/usr/bin/env bash
# Launches Cap in a throwaway profile with the harness hooks. Usage:
#   launch-cap.sh <name> [KEY=VALUE...]
# CAP_ARGS is passed to Cap as its one argument (a deep link).
# Logs go to $HARNESS_OUT/<name>.log; the PID to $XDG_RUNTIME_DIR/<name>.pid.
set -euo pipefail
name=$1
shift
: "${CAP_BIN:=/usr/bin/Cap}"
profile="$HARNESS_OUT/profile"
mkdir -p "$profile/recordings" "$profile/logs"
if [[ ! -f "$profile/store" ]]; then
  cat >"$profile/store" <<'JSON'
{
  "general_settings": {
    "hasCompletedOnboarding": true,
    "didAskAboutUrlSchemeApi": true,
    "allowUrlSchemeApi": true,
    "enableNotifications": false,
    "enableTelemetry": false,
    "recordingCountdown": 0
  },
  "recording_start_safety": {
    "confirmBeforeRecordingWithoutMicrophone": false
  }
}
JSON
fi
# rig rule: serverUrl must be the dead local port before Cap starts.
python3 - "$profile/store" <<'PY'
import json, sys
path = sys.argv[1]
store = json.load(open(path))
store.setdefault("general_settings", {})["serverUrl"] = "http://127.0.0.1:9"
json.dump(store, open(path, "w"), indent=2)
PY
server=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1])).get("general_settings", {}).get("serverUrl", ""))' "$profile/store")
if [[ $server != "http://127.0.0.1:9" ]]; then
  echo "launch-cap: refusing to start Cap, serverUrl is '$server' (must be http://127.0.0.1:9)" >&2
  exit 1
fi
env \
  CAP_GPUI_APP_DATA_DIR="$profile" \
  CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
  CAP_GPUI_LOG_DIR="$profile/logs" \
  CAP_GPUI_AUTO_NO_MIC=1 \
  RUST_LOG="${RUST_LOG:-info}" \
  "$@" \
  ${CAP_LAUNCH_PREFIX:-} "$CAP_BIN" ${CAP_ARGS:+"$CAP_ARGS"} >"$HARNESS_OUT/$name.log" 2>&1 &
echo $! >"$XDG_RUNTIME_DIR/$name.pid"
echo $!
