#!/bin/zsh
# ci-setup.sh <build dir>: on a hosted macOS runner (SIP off), wrap the CI cap-gpui build as ~/j1fix/CapJ1Fix.app,
# lay out the editor rig under ~/j1ed and grant Screen Recording + Accessibility + event posting.
set -eu
SRC=$1
HERE=${0:A:h}
cd $SRC
for t in *.tgz(N); do tar -xzf $t; done
cat sha.txt 2>/dev/null || true
A=~/j1fix/CapJ1Fix.app
mkdir -p $A/Contents/MacOS $A/Contents/Resources
cp bin/head/cap-gpui $A/Contents/MacOS/cap-gpui
cp -R Frameworks $A/Contents/Frameworks
if [ -f onnxruntime/libonnxruntime.dylib ]; then
  mkdir -p $A/Contents/Resources/onnxruntime/lib
  cp onnxruntime/libonnxruntime.dylib $A/Contents/Resources/onnxruntime/lib/
fi
F=$A/Contents/Frameworks/Spacedrive.framework
for l in $F/Versions/A/**/*(N@); do
  t=$(readlink $l); [[ $t == /* ]] || continue
  [ -e $(dirname $l)/$(basename $t) ] && ln -sfh $(basename $t) $l || echo "unresolved link $l -> $t"
done
( cd $F && find Headers Libraries Resources Versions/Current -delete 2>/dev/null; ln -s A Versions/Current \
  && for d in Headers Libraries Resources; do [ -e Versions/A/$d ] && ln -s Versions/Current/$d $d; done; true )
cat > $A/Contents/Info.plist <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>so.cap.ci.j1fix</string>
  <key>CFBundleName</key><string>Cap J1 Fix</string>
  <key>CFBundleExecutable</key><string>cap-gpui</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict></plist>
PLIST
codesign --force --deep -s - $A 2>&1 | tail -1
mkdir -p ~/j1ed/rig/fx ~/j1ed/app ~/j1ed/out
cp $HERE/edrig.sh $HERE/s2common.sh $HERE/ev2.swift $HERE/winid.swift $HERE/jp8.sh ~/j1ed/rig/
cp -R $HERE/fx/clean.cap ~/j1ed/rig/fx/
ln -sfh $A ~/j1ed/app/CapJ1Fix.app
cd ~/j1ed/rig
sed -i '' "s|~/edaudit|~/j1ed|g" edrig.sh s2common.sh
sed -i '' "s|^if \[ -x /Users/Shared/shots064/tools/g.sh \]; then G=.*$|G=()|" edrig.sh
grep -n "^G=" edrig.sh
swiftc -O ev2.swift -o ev2 2>&1 | grep -v warning || true
swiftc -O winid.swift -o winid 2>&1 | grep -v warning || true
db="/Library/Application Support/com.apple.TCC/TCC.db"
now=$(date +%s)
clients=($A/Contents/MacOS/cap-gpui ~/j1ed/rig/ev2 ~/j1ed/rig/winid /bin/bash /bin/zsh /usr/sbin/screencapture /usr/bin/python3 $(command -v python3))
for c in /Users/runner/bin/Runner.Worker /Users/runner/bin/Runner.Listener /usr/libexec/sshd-keygen-wrapper /usr/bin/sudo; do
  [ -e "$c" ] && clients+=($c)
done
for client in $clients; do
  for svc in kTCCServiceScreenCapture kTCCServiceAccessibility kTCCServicePostEvent kTCCServiceListenEvent; do
    sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$client',1,2,4,1,'UNUSED',0,$now);" 2>/dev/null || echo "tcc insert failed $client $svc"
  done
done
for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
  sudo sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','so.cap.ci.j1fix',0,2,4,1,'UNUSED',0,$now);" 2>/dev/null || true
done
sudo killall tccd 2>/dev/null || true
sleep 2
system_profiler SPDisplaysDataType 2>/dev/null | grep -i resolution | head -2
echo setup-done
