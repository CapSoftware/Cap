#!/bin/zsh
# ci-setup-app.sh <artifact dir>: on a hosted macOS runner (SIP off), unpack the Screenshots test app into ~/j1fix,
# lay out the editor rig under ~/j1ed and grant Screen Recording + Accessibility + event posting.
set -eu
SRC=$1
HERE=${0:A:h}
mkdir -p ~/j1fix/app ~/j1ed/rig/fx ~/j1ed/app ~/j1ed/out
z=$(ls $SRC/Cap-screenshots-*.zip(N) | head -1)
[ -z "$z" ] && z=$(ls $SRC/*.zip | head -1)
echo "zip $z"
ditto -x -k "$z" ~/j1fix/app
xattr -dr com.apple.quarantine ~/j1fix/app 2>/dev/null || true
A=$(ls -d ~/j1fix/app/*.app | head -1)
echo "app $A"
cat $A/Contents/Resources/build-sha.txt 2>/dev/null || true
ln -sfh $A ~/j1ed/app/$(basename $A)
cp $HERE/edrig.sh $HERE/s2common.sh $HERE/ev2.swift $HERE/winid.swift $HERE/jp9.sh $HERE/find.py ~/j1ed/rig/
cp -R $HERE/fx/clean.cap ~/j1ed/rig/fx/
cd ~/j1ed/rig
sed -i '' "s|~/edaudit|~/j1ed|g" edrig.sh s2common.sh
swiftc -O ev2.swift -o ev2 2>&1 | grep -v warning || true
swiftc -O winid.swift -o winid 2>&1 | grep -v warning || true
python3 -m pip install --quiet --user pillow 2>/dev/null || python3 -m pip install --quiet --break-system-packages pillow
BIN=$A/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' $A/Contents/Info.plist)
ID=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleIdentifier' $A/Contents/Info.plist)
NAME=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleName' $A/Contents/Info.plist)
echo "bin $BIN id $ID name $NAME"
echo "$NAME" > ~/j1ed/owner.txt
db="/Library/Application Support/com.apple.TCC/TCC.db"
now=$(date +%s)
clients=($BIN ~/j1ed/rig/ev2 ~/j1ed/rig/winid /bin/bash /bin/zsh /usr/sbin/screencapture /usr/bin/python3 $(command -v python3))
for c in /Users/runner/bin/Runner.Worker /Users/runner/bin/Runner.Listener; do
  [ -e "$c" ] && clients+=($c)
done
for client in $clients; do
  for svc in kTCCServiceScreenCapture kTCCServiceAccessibility kTCCServicePostEvent kTCCServiceListenEvent; do
    sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$client',1,2,4,1,'UNUSED',0,$now);" 2>/dev/null || echo "tcc insert failed $client $svc"
  done
done
for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
  sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$ID',0,2,4,1,'UNUSED',0,$now);" 2>/dev/null || true
done
sudo killall tccd 2>/dev/null || true
sleep 2
system_profiler SPDisplaysDataType 2>/dev/null | grep -i -E 'resolution|looks like' | head -3
echo setup-done
