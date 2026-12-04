#!/bin/bash
# setup.sh <base app zip dir> <combined app zip dir> <apps dir>: prepares a Mac for the harness.
#   - unzips both test-app zips (Cap-screenshots-*.zip) to <apps dir>/{base,all}/*.app
#   - compiles the swift tools (inp, pw, rec120) into mac/tools
#   - grants Screen Recording + Accessibility + PostEvent to the apps, tools and shells in the
#     system TCC database (hosted runners and the EC2 Macs have SIP off; on a mini this needs
#     the grants made by hand once)
# Writes <apps dir>/env.sh with APP_base, APP_all, TOOLS, PY, SP.
set -euo pipefail
BASEZ=$1; ALLZ=$2; APPS=$3
SP=$(cd "$(dirname "$0")/.." && pwd); T=$SP/mac/tools
mkdir -p "$APPS"
for v in base all; do
  src=$([ $v = base ] && echo "$BASEZ" || echo "$ALLZ")
  rm -rf "$APPS/$v"; mkdir -p "$APPS/$v"
  z=$(ls "$src"/Cap-screenshots-*.zip 2>/dev/null | head -1 || true)
  [ -z "$z" ] && z=$(ls "$src"/*.zip | head -1)
  ditto -x -k "$z" "$APPS/$v"
  xattr -dr com.apple.quarantine "$APPS/$v" 2>/dev/null || true
done
APP_base=$(ls -d "$APPS/base/"*.app | head -1); APP_all=$(ls -d "$APPS/all/"*.app | head -1)
for t in inp pw rec120 paint; do swiftc -O "$T/$t.swift" -o "$T/$t" 2>&1 | grep -v warning || true; done
python3 -m pip install --quiet --user numpy pillow 2>/dev/null || python3 -m pip install --quiet --break-system-packages numpy pillow
PY=$(command -v python3)

binof() { echo "$1/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$1/Contents/Info.plist")"; }
db="/Library/Application Support/com.apple.TCC/TCC.db"
now=$(date +%s)
clients="$(binof "$APP_base") $(binof "$APP_all") $T/inp $T/pw $T/rec120 $T/paint /bin/bash /bin/zsh /usr/sbin/screencapture $PY"
for c in /Users/runner/bin/Runner.Worker /Users/runner/bin/Runner.Listener /usr/libexec/sshd-keygen-wrapper; do [ -e "$c" ] && clients="$clients $c"; done
for client in $clients; do
  for svc in kTCCServiceScreenCapture kTCCServiceAccessibility kTCCServicePostEvent kTCCServiceListenEvent; do
    sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$client',1,2,4,1,'UNUSED',0,$now);" 2>/dev/null || echo "tcc insert failed for $client $svc"
  done
done
# Bundle ids too (a .app launched by LaunchServices is matched by id).
for app in "$APP_base" "$APP_all"; do
  id=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' "$app/Contents/Info.plist")
  for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
    sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$id',0,2,4,1,'UNUSED',0,$now);" 2>/dev/null || true
  done
done
sudo killall tccd 2>/dev/null || true; sleep 2
cat > "$APPS/env.sh" <<EOF
export SP="$SP" TOOLS="$T" PY="$PY" APP_base="$APP_base" APP_all="$APP_all"
EOF
echo "base: $APP_base"; echo "all:  $APP_all"; "$T/pw" displays
