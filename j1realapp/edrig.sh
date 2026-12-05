#!/bin/zsh
# edrig.sh: editor audit helpers on the test box. Source it: `source ~/edaudit/rig/edrig.sh`.
# Box layout: ~/edaudit/{rig,app,out,data}. GUI commands go through $G (console session).
R=~/edaudit/rig
OUT=~/edaudit/out
if [ -x ~/work/mvenv/bin/python3 ]; then PY=~/work/mvenv/bin/python3; else PY=$(command -v python3); fi
mkdir -p $OUT
if [ -x /Users/Shared/shots064/tools/g.sh ]; then G=(/Users/Shared/shots064/tools/g.sh); else G=(sudo launchctl asuser 501 sudo -u $(id -un)); fi
APP=$(ls -d ~/edaudit/app/*.app | head -1)
BIN=$APP/Contents/MacOS/$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' $APP/Contents/Info.plist)
export OWNER=${OWNER:-$(basename $BIN)}

E() { $G env OWNER=$OWNER $R/ev2 "$@"; }
wins() { $G env OWNER=$OWNER $R/ev2 wins; }
# shot <name> [winnum]: capture one window (largest layer-0 window by default) without shadow.
shot() {
  local id=${2:-$($G $R/winid $OWNER)}
  $G screencapture -x -o -l$id $OUT/$1.png && echo "$OUT/$1.png"
}
# shotr <name> x y w h: capture a screen rect (points).
shotr() { $G screencapture -x -R$2,$3,$4,$5 $OUT/$1.png && echo "$OUT/$1.png"; }
shotfull() { $G screencapture -x $OUT/$1.png && echo "$OUT/$1.png"; }

# fresh profile: store.json + app data dir; extra JSON object merged into the store.
fresh() {
  DATA=$(mktemp -d /tmp/eddata.XXXX); mkdir -p $DATA/app $DATA/rec
  python3 - "$DATA/store.json" "${1:-{\}}" <<'PY'
import json, sys
base = {"general_settings": {"theme": "dark", "hasCompletedStartup": True, "hasCompletedOnboarding": True}}
extra = json.loads(sys.argv[2])
for k, v in extra.items():
    if isinstance(v, dict) and isinstance(base.get(k), dict): base[k].update(v)
    else: base[k] = v
json.dump(base, open(sys.argv[1], "w"))
PY
  echo $DATA
}

# fresh0: a new-install profile for the defaults rows. Only the startup flag (skips the welcome window);
# no theme, no editor, tool or after-capture keys. Appearance follows the system.
fresh0() {
  DATA=$(mktemp -d /tmp/eddata0.XXXX); mkdir -p $DATA/app $DATA/rec
  echo '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true}}' > $DATA/store.json
  echo $DATA
}
# freshcard: onboarding done + new-install After Capture (card only).
freshcard() {
  DATA=$(mktemp -d /tmp/eddatac.XXXX); mkdir -p $DATA/app $DATA/rec
  echo '{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true},"screenshot_after_capture":{"showCard":true,"copy":false,"save":false,"upload":false,"openEditor":false,"pin":false}}' > $DATA/store.json
  echo $DATA
}
# freshnone: no store file at all (true first launch; the welcome window shows).
freshnone() { DATA=$(mktemp -d /tmp/eddatan.XXXX); mkdir -p $DATA/app $DATA/rec; echo $DATA; }

# start [env assignments...]: launch the app on $DATA with extra env; pid to ~/edaudit/app.pid
start() {
  stop
  $G env CAP_GPUI_APP_DATA_DIR=$DATA/app CAP_GPUI_TAURI_STORE=$DATA/store.json CAP_GPUI_RECORDINGS_DIR=$DATA/rec "$@" $BIN > $DATA/app.log 2>&1 &
  for i in $(seq 1 60); do pgrep -n -f "$BIN" > ~/edaudit/app.pid && break; sleep 0.5; done
  sleep ${WAIT:-6}
  echo "pid $(cat ~/edaudit/app.pid) data $DATA"
}
stop() {
  [ -f ~/edaudit/app.pid ] && kill $(cat ~/edaudit/app.pid) 2>/dev/null
  sleep 1.5
  rm -f ~/edaudit/app.pid
}

# bundle <fixture> : copy a fixture .cap into $DATA/rec and print its path
bundle() { local b=$DATA/rec/$(basename $1 .cap)-$RANDOM.cap; cp -R $R/fx/$1 $b; echo $b; }

# keycodes
K_ESC=53 K_RET=36 K_DEL=51 K_SPACE=49 K_TAB=48 K_LEFT=123 K_RIGHT=124 K_DOWN=125 K_UP=126
K_A=0 K_S=1 K_D=2 K_F=3 K_H=4 K_G=5 K_Z=6 K_X=7 K_C=8 K_V=9 K_B=11 K_Q=12 K_W=13 K_E=14 K_R=15 K_Y=16 K_T=17
K_1=18 K_2=19 K_3=20 K_4=21 K_6=22 K_5=23 K_EQ=24 K_9=25 K_7=26 K_MINUS=27 K_8=28 K_0=29 K_O=31 K_U=32 K_I=34 K_P=35 K_L=37 K_K=40 K_N=45 K_M=46
dark() { $G $R/appearance dark; }
light() { $G $R/appearance light; }
