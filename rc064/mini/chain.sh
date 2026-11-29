#!/bin/zsh
# chain.sh: the rest of the macOS gate on the mini, one go.sh session per item
# so other sessions can take the GUI locks in between.
G=$HOME/gate064
O=/Users/rmini/gate064/out
log() { echo "$(date -u) chain: $*" >> $G/go.log; }
[ -x $G/aggdev ] || swiftc -O $G/aggdev.swift -o $G/aggdev
$G/aggdev list > $G/aggdev-list.txt 2>&1
~/caprig/virtualcam/vcam add all >/dev/null 2>&1; ~/caprig/virtualcam/vcam start all >/dev/null 2>&1
for item in "$@"; do
  log "start $item"
  case $item in
    retina)
      $G/go.sh 2700 $O/perfretina perf GATE_PERF_ROUNDS=3 GATE_VDISPLAY=1512x982 ;;
    e2e)
      $G/go.sh 2700 $O/e2e startup,instant,studio,targets,export4k,hotkeys ;;
    devices)
      $G/go.sh 2700 $O/devices devices DEV_ROUNDS=1 "DEV_MIC=Cap Test Mic B" \
        "DEV_MIC_UNPLUG=$G/aggdev destroy cap-test-mic-b" \
        "DEV_MIC_REPLUG=$G/aggdev create 'Cap Test Mic B' cap-test-mic-b" \
        "DEV_CAM_ID=C4F0A1E2-0000-4C61-9000-000000000000" \
        "DEV_CAM_UNPLUG=$HOME/caprig/virtualcam/vcam remove 0" \
        "DEV_CAM_REPLUG=$HOME/caprig/virtualcam/vcam add 0; $HOME/caprig/virtualcam/vcam start 0" \
        "DEV_STIM=$HOME/caprig/stimulus/capstim 1240 200 640 400" ;;
    notes)
      if [ ! -x $G/FilePlayer.app/Contents/MacOS/FilePlayer ]; then
        mkdir -p $G/FilePlayer.app/Contents/MacOS
        swiftc -O $G/fileplayer.swift -o $G/FilePlayer.app/Contents/MacOS/FilePlayer
        printf '<?xml version="1.0" encoding="UTF-8"?>\n<plist version="1.0"><dict><key>CFBundleExecutable</key><string>FilePlayer</string><key>CFBundleIdentifier</key><string>so.cap.testrig.fileplayer</string><key>LSUIElement</key><true/></dict></plist>\n' > $G/FilePlayer.app/Contents/Info.plist
        codesign --force -s - $G/FilePlayer.app
      fi
      $G/hold.sh 2400 sudo launchctl asuser 501 sudo -u rmini open -n -W -a /Applications/CapRigLauncher.app --args $G/notes_mac.sh $O/notes3 $G/notesbin/bin/cap-gpui meeting1 ;;
    ux)
      $G/go.sh 2700 $O/ux ux,editor_ux ;;
    exportab)
      $G/go.sh 1800 $O/exportab exportab GATE_EXPORT_ROUNDS=4 ;;
    playabcam)
      $G/go.sh 2400 $O/playabcam playab GATE_PLAY_CAMERA=1 ;;
    playabcamr)
      $G/go.sh 2400 $O/playabcamr playab GATE_PLAY_CAMERA=1 GATE_VDISPLAY=1512x982 ;;
    exdef60)
      $G/go.sh 2400 $O/exdef60 exportab GATE_EXPORT_PRESET=default GATE_SRC_FPS=60 GATE_EXPORT_ROUNDS=3 \
        "GATE_STIM=$HOME/caprig/stimulus/capstim 300 200 1200 700" ;;
    exdef30)
      $G/go.sh 2400 $O/exdef30 exportab GATE_EXPORT_PRESET=default GATE_SRC_FPS=30 GATE_EXPORT_ROUNDS=3 \
        "GATE_STIM=$HOME/caprig/stimulus/capstim 300 200 1200 700" ;;
    c1)
      $G/hold.sh 2400 /bin/zsh $G/gate-c1.sh ;;
    bisectplay)
      $G/go.sh 1800 $O/bisectplay playab GATE_SIDES=base,p4366,p4508,p4275,p4459,head GATE_PLAY_ROUNDS=3 GATE_PLAY_IDLE=0 ;;
    ax)
      $G/go.sh 900 $O/ax ax ;;
    idle)
      $G/go.sh 1800 $O/idle idle60,memmap ;;
    playab)
      $G/go.sh 1800 $O/playab playab ;;
    playabr)
      $G/go.sh 1800 $O/playabr playab GATE_VDISPLAY=1512x982 ;;
    vtnext)
      # iterations with all 4 runs recorded, across every vt slot so far; 7 more per slot, up to 20
      donei=$(cat $O/vt*/runs.jsonl 2>/dev/null | python3 -c 'import sys,json,collections; c=collections.Counter(json.loads(l)["i"] for l in sys.stdin if l.strip()); print(max([i for i,n in c.items() if n==4] or [0]))')
      left=$((20 - donei)); [ $left -gt 7 ] && left=7
      if [ $left -gt 0 ]; then $G/hold.sh 1800 /bin/zsh $G/vt19092.sh $O/vt-from$((donei + 1)) $left $((donei + 1)); fi ;;
    perf4)
      $G/go.sh 1800 $O/perf4 perf GATE_SIDES=v062,base,pin,head GATE_PERF_ROUNDS=2 ;;
    playsplit)
      $G/go.sh 1800 $O/playsplit playab GATE_SIDES=base,head GATE_PLAY_ROUNDS=6 GATE_PLAY_IDLE=0 ;;
    playsplitr)
      $G/go.sh 1800 $O/playsplitr playab GATE_SIDES=base,head GATE_PLAY_ROUNDS=4 GATE_PLAY_IDLE=0 GATE_VDISPLAY=1512x982 ;;
    exab4)
      $G/go.sh 1800 $O/exab4 exportab GATE_SIDES=v062,base,pin,head GATE_EXPORT_ROUNDS=3 ;;
    stopshort)
      $G/go.sh 1800 $O/stopshort stoplen GATE_SIDES=base,head GATE_STOP_SECS=60,300 GATE_STOP_MODES=studio ;;
    stopinst)
      $G/go.sh 1800 $O/stopinst stoplen GATE_SIDES=base,head GATE_STOP_SECS=60,300 GATE_STOP_MODES=instant ;;
    stop20b)
      $G/go.sh 1800 $O/stop20b stoplen GATE_SIDES=base GATE_STOP_SECS=1200 GATE_STOP_MODES=studio ;;
    stop20h)
      $G/go.sh 1800 $O/stop20h stoplen GATE_SIDES=head GATE_STOP_SECS=1200 GATE_STOP_MODES=studio ;;
    e2ea)
      $G/go.sh 1800 $O/e2ea startup,instant,studio ;;
    e2eb)
      $G/go.sh 1800 $O/e2eb targets,export4k,hotkeys ;;
    notesc1)
      $G/hold.sh 1800 sudo launchctl asuser 501 sudo -u rmini open -n -W -a /Applications/CapRigLauncher.app --args $G/notes_mac2.sh $O/notesc1 $G/apps/head/bin/cap-gpui meeting1 ;;
    notespin)
      $G/hold.sh 1800 sudo launchctl asuser 501 sudo -u rmini open -n -W -a /Applications/CapRigLauncher.app --args $G/notes_mac2.sh $O/notespin $G/apps/pin/bin/cap-gpui meeting1 ;;
    uxd)
      $G/go.sh 1800 $O/uxd ux,editor_ux ;;
    axd)
      $G/go.sh 900 $O/axd ax ;;
    devd)
      $G/go.sh 1800 $O/devd devices DEV_ROUNDS=1 "DEV_MIC=Cap Test Mic B" \
        "DEV_MIC_UNPLUG=$G/aggdev destroy cap-test-mic-b" \
        "DEV_MIC_REPLUG=$G/aggdev create 'Cap Test Mic B' cap-test-mic-b" \
        "DEV_CAM_ID=C4F0A1E2-0000-4C61-9000-000000000000" \
        "DEV_CAM_UNPLUG=$HOME/caprig/virtualcam/vcam remove 0" \
        "DEV_CAM_REPLUG=$HOME/caprig/virtualcam/vcam add 0; $HOME/caprig/virtualcam/vcam start 0" \
        "DEV_STIM=$HOME/caprig/stimulus/capstim 1240 200 640 400" ;;
    notesui)
      $G/go.sh 900 $O/notesui notesui GATE_SIDES=pin,head ;;
    memA)
      $G/go.sh 1800 $O/memA stoplen GATE_SIDES=base,pin,head GATE_STOP_SECS=60,300 GATE_STOP_MODES=studio ;;
    mem20b)
      $G/go.sh 1800 $O/mem20b stoplen GATE_SIDES=base GATE_STOP_SECS=1200 GATE_STOP_MODES=studio ;;
    mem20p)
      $G/go.sh 1800 $O/mem20p stoplen GATE_SIDES=pin GATE_STOP_SECS=1200 GATE_STOP_MODES=studio ;;
    mem20h)
      $G/go.sh 1800 $O/mem20h stoplen GATE_SIDES=head GATE_STOP_SECS=1200 GATE_STOP_MODES=studio ;;
    pbaa)
      $G/hold.sh 1800 /bin/zsh -c "export PATH=/opt/homebrew/bin:/usr/bin:/bin PB_AA=1; python3 -u $G/pbmini.py $O/pbaa 10" ;;
    unprio)
      rm -f $G/PRIORITY ;;
    exab8)
      $G/go.sh 1800 $O/exab8 exportab GATE_SIDES=base,head GATE_EXPORT_ROUNDS=8 ;;
    rb1)
      $G/go.sh 1500 $O/rb1 playab GATE_SIDES=b4385,a4385,b4332,a4332 GATE_PLAY_ROUNDS=6 GATE_PLAY_IDLE=0 GATE_VDISPLAY=1512x982 GATE_POWERMETRICS=1 ;;
    rb2)
      $G/go.sh 1500 $O/rb2 playab GATE_SIDES=p4366,a4366,b4398,a4398 GATE_PLAY_ROUNDS=6 GATE_PLAY_IDLE=0 GATE_VDISPLAY=1512x982 GATE_POWERMETRICS=1 ;;
    idled)
      $G/go.sh 1800 $O/idled idle60,memmap ;;
  esac
  log "end $item"
done
