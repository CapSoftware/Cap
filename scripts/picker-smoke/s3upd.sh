#!/usr/bin/env bash
# Scratch-only (S3 update dialogs, never in a PR): manual "Check for updates" from Settings against a LOCAL test feed
# on hosted macOS and Windows. Rows: no update; update ready -> Restart now; update ready -> Later. Prints every
# dialog in order (window title, texts, buttons) and the answer given, plus the feed log and the app's update lines.
set -uo pipefail
APP=$1
OUT=$2
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT"
repo=$(cd "$here/../.." && pwd)
echo "S3U == PROOF HEADER $(date -u +%FT%TZ) hostname $(hostname) runner ${RUNNER_NAME:-?} job ${GITHUB_RUN_ID:-?}/${GITHUB_JOB:-?}"
echo "S3U HEAD $(git -C "$repo" rev-parse HEAD) branch ${GITHUB_REF_NAME:-?}"
echo "S3U status_porcelain [$(git -C "$repo" status --porcelain --untracked-files=no | tr '\n' ' ')]"
echo "S3U binary $APP sha256 $( (sha256sum "$APP" 2>/dev/null || shasum -a 256 "$APP") | cut -d' ' -f1)"
echo "S3U == END HEADER"
echo "S3U endpoint in the built source: $(grep -n 'const UPDATE_ENDPOINT' "$here/../../apps/desktop-gpui/src/installer.rs" | cut -c1-120)"
echo "S3U real feed references in installer.rs: $(grep -c 'cdn.crabnebula.app/update' "$here/../../apps/desktop-gpui/src/installer.rs")"

case "$(uname -s)" in
  Darwin)
    os=mac; py=python3
    swiftc -O -o "$OUT/drv" "$here/s3upd-mac.swift" || { echo "S3U swiftc failed"; exit 1; }
    drv() { "$OUT/drv" "$@"; }
    apppid() { echo "$1"; } ;;
  *)
    os=win; py=python
    drv() { powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$here/s3upd-win.ps1")" "$@" | tr -d '\r'; }
    apppid() { powershell.exe -NoProfile -Command "(Get-Process cap-gpui | Select-Object -First 1).Id" | tr -d '\r'; } ;;
esac

# A throwaway self-signed TLS pair for the local feed only (127.0.0.1), committed on the scratch branch.
cp "$here/s3upd-tls-cert.pem" "$OUT/cert.pem"; cp "$here/s3upd-tls-key.pem" "$OUT/key.pem"
env | grep -iE "^(https?|all|no)_proxy=" | sed "s/^/S3U proxy env: /" || true
export NO_PROXY="127.0.0.1,localhost${NO_PROXY:+,$NO_PROXY}" no_proxy="127.0.0.1,localhost${no_proxy:+,$no_proxy}"
feedpid=
feed() {
  [ -n "$feedpid" ] && kill "$feedpid" 2>/dev/null; sleep 1
  if [ "$os" = win ]; then w() { cygpath -w "$1"; }; else w() { echo "$1"; }; fi
  "$py" "$(w "$here/s3upd-feed.py")" "$(w "$here")" "$(w "$OUT/cert.pem")" "$(w "$OUT/key.pem")" "$1" "$(w "$OUT/feed.log")" > "$OUT/feed-$1.err" 2>&1 &
  feedpid=$!; sleep 3
  [ -s "$OUT/feed-$1.err" ] && sed "s/^/S3U $os feed err: /" "$OUT/feed-$1.err" | head -5
  echo "S3U $os feed $1 probe: $(curl -sk --max-time 5 -o /dev/null -w '%{http_code}' https://127.0.0.1:8443/update/cap/cap/probe/0.7.0) (feed pid $feedpid alive: $(kill -0 $feedpid 2>/dev/null && echo yes || echo no))"
}
dialogs() { drv dialogs "$1" | grep -vE '^window "(Cap|Cap Settings|Settings)":' | grep -vE '^window "[^"]*": *$' ; }
wait_dialog() { # wait_dialog <pid> <secs>: print the first dialog that shows
  for _ in $(seq 1 "$2"); do
    d=$(dialogs "$1"); if [ -n "$d" ]; then echo "$d"; return 0; fi; sleep 1
  done
  echo "(no dialog)"; return 1
}
row() { # row <name> <feed mode> <answers...>
  local name=$1 mode=$2; shift 2
  feed "$mode"
  local dir="$OUT/$name"; mkdir -p "$dir/profile/recordings" "$dir/profile/logs"
  printf '%s' '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"serverUrl":"http://127.0.0.1:9","enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}' >"$dir/profile/store"
  env CAP_GPUI_APP_DATA_DIR="$dir/profile" CAP_GPUI_RECORDINGS_DIR="$dir/profile/recordings" \
      CAP_GPUI_LOG_DIR="$dir/profile/logs" CAP_GPUI_AUTO_NO_MIC=1 RUST_LOG="cap_gpui=info" \
      "$APP" >"$dir/app.log" 2>&1 &
  local launched=$!
  sleep 20
  local pid; pid=$(apppid $launched)
  echo "S3U $os row $name (feed $mode) pid $pid"
  local r
  for try in 1 2 3; do r=$(drv press "$pid" Settings); case $r in pressed*|clicked*) break ;; esac; sleep 4; done
  echo "S3U $os $name open settings: $r (try $try)"; sleep 5
  r=$(drv press "$pid" 'Check for updates')
  case $r in
    pressed*|clicked*) ;;
    *) [ "$os" = win ] && r="$r; $(drv clickrel "$pid" 'Cap Settings' 60 62)" ;;
  esac
  echo "S3U $os $name check: $r"
  local step=1
  for answer in "$@"; do
    echo "S3U $os $name dialog $step: $(wait_dialog "$pid" 30 | tr '\n' ' ')"
    echo "S3U $os $name answer $step: $(drv press "$pid" "$answer")"
    step=$((step + 1)); sleep 3
  done
  echo "S3U $os $name after the answers: $(wait_dialog "$pid" 12 | tr '\n' ' ')"
  echo "S3U $os $name app alive: $(kill -0 $launched 2>/dev/null && echo yes || echo no)"
  drv dialogs "$pid" | sed "s/^/S3U $os $name all windows: /" | cut -c1-240
  sed 's/\x1b\[[0-9;]*m//g' "$dir/app.log" | grep -E "cap_gpui::updates|cap_gpui::installer|update|reqwest|WARN|ERROR" | sed -E 's/^[0-9TZ:.-]+ +//' | cut -c1-200 | sed "s/^/S3U $os $name log: /"
  kill $launched 2>/dev/null; sleep 2
  [ "$os" = win ] && powershell.exe -NoProfile -Command "Get-Process cap-gpui -ErrorAction SilentlyContinue | Stop-Process -Force" >/dev/null 2>&1
  sleep 2
}
row no-update none OK
row ready-install available Download "Restart now" OK
row ready-later available Download Later
kill "$feedpid" 2>/dev/null
sed "s/^/S3U $os /" "$OUT/feed.log"
echo "S3U $os done"
