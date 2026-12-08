#!/usr/bin/env bash
# side.sh <base|head> <sha>: check out <sha> in ./cap, add the probe-only
# "settings" target to the snapshot hook (same edit on both sides), build the
# debug app and take two stills of Settings > General, each in a new profile.
set -euo pipefail

SIDE=$1
SHA=$2
CAP="$GITHUB_WORKSPACE/cap"
OUT="$RUNNER_TEMP/d4"
mkdir -p "$OUT"
PYTHON=$(command -v python3 || command -v python)

git -C "$CAP" checkout --quiet --force "$SHA"
git -C "$CAP" clean -fdq -e target -e node_modules -e apps/desktop-gpui/target
checkout=$(git -C "$CAP" rev-parse HEAD)
echo "D4 side=$SIDE os=$RUNNER_OS host=$(hostname) checkout=$checkout"
echo "$checkout" > "$OUT/$SIDE-sha.txt"
test "$checkout" = "$SHA"

# Probe-only: let CAP_GPUI_SNAPSHOT_WINDOW=settings pick the settings window.
"$PYTHON" - "$CAP/apps/desktop-gpui/src/snapshot.rs" <<'PY'
import sys
path = sys.argv[1]
text = open(path, encoding="utf-8").read()
old = '} else if target == "main" {'
new = ('} else if target == "settings" {\n'
       '                    cx.global::<crate::app_windows::AppWindows>().settings.map(Into::into)\n'
       '                ' + old)
assert text.count(old) == 1, "snapshot.rs anchor not found once"
open(path, "w", encoding="utf-8").write(text.replace(old, new))
PY
git -C "$CAP" diff --stat

cd "$CAP"
node scripts/setup.js
node scripts/sync-desktop-versions.mjs
./scripts/prepare-gpui-dependency.sh
cargo +1.95.0 build --manifest-path apps/desktop-gpui/Cargo.toml --locked --target "$TARGET" --bin cap-gpui
app="$CAP/apps/desktop-gpui/target/$TARGET/debug/cap-gpui"
if [[ "$RUNNER_OS" == macOS ]]; then
  for frameworks in "$CAP/apps/desktop-gpui/target/$TARGET/debug/Frameworks" "$CAP/apps/desktop-gpui/target/$TARGET/Frameworks"; do
    mkdir -p "$frameworks"
    ln -sfn "$CAP/target/Frameworks/Spacedrive.framework" "$frameworks/Spacedrive.framework"
  done
else
  export PATH="$(cygpath "$CAP/target/debug"):$PATH"
  app="$app.exe"
fi

for run in 1 2; do
  profile="$OUT/profile-$SIDE-$run"
  mkdir -p "$profile/recordings" "$profile/logs"
  cat > "$profile/store" <<'JSON'
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"serverUrl":"http://127.0.0.1:9"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON
  # serverUrl guard: refuse to launch unless the profile points at the dead local port.
  "$PYTHON" -c 'import json,sys; s=json.load(open(sys.argv[1]))["general_settings"].get("serverUrl"); sys.exit(0 if s=="http://127.0.0.1:9" else "serverUrl guard: profile has no dead-port serverUrl")' "$profile/store"
  still="$OUT/$SIDE-$run.png"
  rm -f "$still"
  set +e
  if [[ "$RUNNER_OS" == Windows ]]; then
    # Hosted Windows has no window capture API: open Settings > General in
    # the app, then copy the window's on-screen bounds through GDI.
    env CAP_GPUI_APP_DATA_DIR="$profile" \
        CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
        CAP_GPUI_LOG_DIR="$profile/logs" \
        CAP_GPUI_AUTO_NO_MIC=1 \
        CAP_GPUI_AUTO_SETTINGS=general \
        RUST_LOG=cap_gpui=info \
        "$app" > "$OUT/$SIDE-$run.log" 2>&1 &
    pid=$!
    hwnd=""
    for _ in $(seq 1 120); do
      hwnd=$(grep -a -o 'settings window opened number=[0-9]*' "$OUT/$SIDE-$run.log" 2>/dev/null | head -1 | sed 's/.*=//')
      [[ -n $hwnd ]] && break
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.5
    done
    if [[ -n $hwnd ]]; then
      sleep 8
      powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$GITHUB_WORKSPACE/probe/.github/probe-d4/capture.ps1")" \
        -Hwnd "$hwnd" -Out "$(cygpath -w "$still")"
    fi
    kill "$pid" 2>/dev/null
    taskkill //F //IM cap-gpui.exe >/dev/null 2>&1
    sleep 2
  else
    env CAP_GPUI_APP_DATA_DIR="$profile" \
        CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
        CAP_GPUI_LOG_DIR="$profile/logs" \
        CAP_GPUI_AUTO_NO_MIC=1 \
        CAP_GPUI_AUTO_SETTINGS=general \
        CAP_GPUI_SNAPSHOT="$still,8000" \
        CAP_GPUI_SNAPSHOT_WINDOW=settings \
        RUST_LOG=cap_gpui=info \
        "$app" > "$OUT/$SIDE-$run.log" 2>&1 &
    pid=$!
    for _ in $(seq 1 240); do
      kill -0 "$pid" 2>/dev/null || break
      sleep 0.5
    done
    kill "$pid" 2>/dev/null
  fi
  set -e
  if [[ ! -s "$still" ]]; then
    echo "D4 side=$SIDE run=$run wrote no still" >&2
    tail -n 40 "$OUT/$SIDE-$run.log" | sed "s/^/D4 APPLOG /" | cut -c1-300 || true
    find "$profile/logs" -type f -exec cat {} + 2>/dev/null | grep -a -i -E 'snapshot|settings|panic|error' | tail -n 30 | sed "s/^/D4 PROFILELOG /" | cut -c1-300 || true
    exit 1
  fi
  "$D4_PY" -c 'import sys; from PIL import Image; im=Image.open(sys.argv[1]); print("D4 still", sys.argv[1].split("/")[-1], im.size, im.mode)' "$still"
done
