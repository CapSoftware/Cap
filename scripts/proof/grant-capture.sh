#!/usr/bin/env bash
# grant-capture.sh <binary>...: let a Blacksmith macOS runner record the screen.
#
# Blacksmith runs a logged-in GUI session with SIP disabled, but
# ScreenCaptureKit is denied until TCC grants the responsible process, and the
# display starts asleep. This grants Screen Recording and Microphone to the
# given binaries, this script's interpreter chain and the runner's process
# ancestry (system and user TCC databases), wakes the display and keeps it
# awake. The same steps as verify-recording.yml. Not for real Macs: there,
# grant the permission once in System Settings.
set -euo pipefail

sudo pmset -a displaysleep 0 sleep 0 disksleep 0
caffeinate -u -t 2
nohup caffeinate -dimsu > /dev/null 2>&1 &

clients="$(mktemp)"
for binary in "$@"; do
	(cd "$(dirname "$binary")" && echo "$(pwd -P)/$(basename "$binary")") >> "$clients"
done
command -v python3 >> "$clients"
python3 -c 'import os, sys; print(os.path.realpath(sys.executable))' >> "$clients"
p=$$
while [ "$p" -gt 1 ]; do
	ps -o comm= -p "$p" >> "$clients"
	p=$(ps -o ppid= -p "$p" | tr -d ' ')
done

db="/Library/Application Support/com.apple.TCC/TCC.db"
user_db="$HOME/Library/Application Support/com.apple.TCC/TCC.db"
approvals="$HOME/Library/Group Containers/group.com.apple.replayd/ScreenCaptureApprovals.plist"
mkdir -p "$(dirname "$approvals")"
now=$(date +%s)
until_date=$(date -u -v+1y '+%a %b %d %H:%M:%S GMT %Y')
sort -u "$clients" | grep '^/' | while read -r client; do
	for service in kTCCServiceScreenCapture kTCCServiceMicrophone; do
		row="INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$service','$client',1,2,4,1,'UNUSED',0,$now);"
		sudo sqlite3 "$db" "$row"
		sqlite3 "$user_db" "$row"
	done
	/usr/libexec/PlistBuddy -c "Add :$client date $until_date" "$approvals" > /dev/null 2>&1 || true
	echo "granted $client"
done
killall tccd || true
sudo killall tccd || true
sleep 2
rm -f "$clients"
