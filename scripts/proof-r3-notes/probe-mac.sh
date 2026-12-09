#!/bin/bash
# macOS real-app rows for #5249 (A1, Ask select + copy) and #5257 (A2, Ask
# thinking animation). Usage: probe-mac.sh <bins-dir> <frameworks-dir> <out-dir>
# bins-dir holds b54e7/, ae2d4/, ca6d8/ with cap-gpui + header.txt.
set -uo pipefail
BINS=$1; FW=$2; OUT=$3
HERE="$(cd "$(dirname "$0")" && pwd)"
PY=${PYTHON_BIN:-python3}
mkdir -p "$OUT/stills" "$OUT/logs" "$OUT/tmp"
D="$RUNNER_TEMP/macdrv"
swiftc -O -o "$D" "$HERE/macdrv.swift" 2>&1 | grep -v warning | head -5
FX="$OUT/tmp/fixtures"; mkdir -p "$FX"
TITLE="Cap Notes"
A1="$OUT/a1-table.md"; A2="$OUT/a2-table.md"; HDR="$OUT/header-mac.txt"
log() { echo "$(date -u +%T) $*" | tee -a "$OUT/logs/probe.log"; }

printf '%s\n' \
  "Ana Ruiz: Let's start with the numbers from last week." \
  "Ben Okafor: We could ship the smaller version first and learn from it." \
  "Ana Ruiz: I'd like to see the designs before we commit to a date." \
  "Ben Okafor: Ana will share the final designs by Thursday." \
  "Chloe Martin: Chloe will follow up with legal about the contract." \
  "Ana Ruiz: Pricing should stay simple, with one plan for teams." \
  "Ben Okafor: Agreed, let's move on to the next item." > "$FX/transcript.txt"
printf '%s\n' "Title: Launch planning" "### Summary" "" "Ship the smaller version first." > "$FX/notes.md"
ANSWER=$'We agreed to **ship the smaller version first** and learn from it.\n\n- Ana will share the final designs by Thursday.\n- Chloe will follow up with legal about the contract.\n\nPricing should stay simple, with one plan for teams.'
printf '%s' "$ANSWER" > "$FX/answer.txt"
QUESTION="What did we decide about the launch?"

{
  echo "host=$(hostname) runner=${RUNNER_NAME:-} macos=$(sw_vers -productVersion) date=$(date -u +%FT%TZ)"
  echo "probe_branch_HEAD=$(git -C "$HERE/../.." rev-parse HEAD 2>/dev/null)"
  for k in b54e7 ae2d4 ca6d8 da2db; do
    [ -d "$BINS/$k" ] || continue
    echo "--- $k"; cat "$BINS/$k/header.txt"
    echo "sha256_on_runner=$(shasum -a 256 "$BINS/$k/cap-gpui" | cut -d' ' -f1)"
  done
} > "$HDR"
cat "$HDR"

# launch <build> <profile> <theme> <extra env...>; sets PID.
launch() {
  local k=$1 R=$2 theme=$3; shift 3
  mkdir -p "$R/data" "$R/logs"
  printf '%s' "{\"general_settings\":{\"hasCompletedOnboarding\":true,\"hasCompletedStartup\":true,\"enableNotifications\":false,\"enableTelemetry\":false,\"recordingCountdown\":0,\"theme\":\"$theme\",\"serverUrl\":\"http://127.0.0.1:9\"},\"auth\":{\"secret\":{\"api_key\":\"ci-test-key\"},\"user_id\":\"citestuser0001\",\"plan\":{\"upgraded\":true,\"manual\":false,\"last_checked\":$(date +%s)},\"organizations\":[]}}" > "$R/data/store"
  grep -q '"serverUrl":"http://127.0.0.1:9"' "$R/data/store" || { log "store missing serverUrl"; exit 3; }
  env CAP_GPUI_APP_DATA_DIR="$R/data" CAP_GPUI_RECORDINGS_DIR="$R/data/rec" CAP_GPUI_TAURI_STORE="$R/data/store" \
    CAP_GPUI_NO_TRAY=1 CAP_GPUI_LOCALE=en CAP_GPUI_LOG_DIR="$R/logs" CAP_GPUI_TEST_SERVER_IS_CAP=1 \
    NO_PROXY=127.0.0.1,localhost no_proxy=127.0.0.1,localhost \
    CAP_GPUI_DOCS_SEED=0 CAP_GPUI_DOCS_CORPUS="$FX/transcript.txt|$FX/notes.md" CAP_GPUI_DOCS_OPEN=1 \
    DYLD_FRAMEWORK_PATH="$FW" RUST_LOG=warn,cap_gpui=info "$@" \
    "$BINS/$k/cap-gpui" < /dev/null > "$R/app.out" 2> "$R/app.err" &
  PID=$!
  local i=0
  while [ $i -lt 300 ] && ! grep -q "DOCS READY" "$R/app.out" 2>/dev/null; do sleep 0.1; i=$((i+1)); done
  grep -q "DOCS READY" "$R/app.out" || log "WARN no DOCS READY for $k"
  "$D" wid "$PID" "$TITLE" 15000 > /dev/null
  "$D" axframe "$PID" "$TITLE" 40 40 1200 820
  "$D" activate "$PID"; sleep 1.2
  "$D" click 600 52; sleep 0.5
  "$D" move 1500 1000
  sleep 1.5
  read -r WID WX WY WW WH < <("$D" wid "$PID" "$TITLE" 3000)
  if [ "$WID" = "TIMEOUT" ] || [ -z "$WID" ]; then log "FATAL Notes window never opened for $k"; tail -5 "$R/app.err" | tee -a "$OUT/logs/probe.log"; exit 4; fi
}
stop() { kill "$PID" 2> /dev/null; sleep 1; kill -9 "$PID" 2> /dev/null; }
shot() { screencapture -x -o -l "$WID" "$1"; }
scale() { "$PY" -c "from PIL import Image; print(Image.open('$1').width / $WW)"; }
# word <ocr-file> <regex> [nth]: "x y w h" in image px of the nth match.
word() { awk -v re="$2" -v n="${3:-1}" -v mx="${MINX:-0}" '$5 ~ re && $1 >= mx {c++; if (c==n) {print $1, $2, $3, $4; exit}}' "$1"; }
# lowest (max y) match
word_low() { awk -v re="$2" '$5 ~ re && $2 > by {by=$2; r=$1" "$2" "$3" "$4} END {if (r) print r}' "$1"; }
# left edge of the Ask sheet: the question bubble's first word.
sheet_x() { awk '$5=="What" && $1 > 400 {print $1 - 120; exit}' "$1"; }
# to_screen <x_img> <y_img>
to_screen() { "$PY" -c "s=$S; print(int($WX + $1 / s), int($WY + $2 / s))"; }
clip_set() { printf 'SENTINEL-%s' "$1" | pbcopy; }
clip() { pbpaste | "$PY" -c "import sys,json; print(json.dumps(sys.stdin.read()))"; }
cmdkey() { "$D" key "$1" cmd; sleep 0.4; }

######## A1 ########
echo "| build | row | result |" > "$A1"
echo "|---|---|---|" >> "$A1"
row1() { echo "| $1 | $2 | $3 |" >> "$A1"; log "A1 $1 $2 => $3"; }

for k in b54e7 ae2d4; do
  [ $k = b54e7 ] && label="base 54e7511f57" || label="head e2d44231af"
  R="$OUT/tmp/a1-$k"
  launch "$k" "$R" light CAP_GPUI_DOCS_STATE="select:0,sheet" CAP_GPUI_ASK_DEMO="$QUESTION|$ANSWER"
  shot "$OUT/stills/a1-sheet-$k.png"
  S=$(scale "$OUT/stills/a1-sheet-$k.png")
  "$D" ocr "$OUT/stills/a1-sheet-$k.png" > "$OUT/logs/a1-ocr-$k.txt"
  log "A1 $k pid=$PID win=$WID $WX,$WY ${WW}x${WH} scale=$S"
  O="$OUT/logs/a1-ocr-$k.txt"
  MINX=$(sheet_x "$O"); MINX=${MINX:-700}; log "A1 $k sheet starts at x=$MINX"
  read -r ax ay aw ah < <(word "$O" '^agreed$')
  read -r wx wy ww wh < <(awk -v y="$ay" -v mx="$MINX" '$5=="We" && $1 >= mx && ($2-y)^2 < 64 {print $1, $2, $3, $4; exit}' "$O")
  read -r tx ty tw th < <(word "$O" '^Thursday')
  read -r sx sy sw sh < <(word "$O" '^smaller$')
  read -r cx cy cw ch < <(word "$O" '^Chloe$')
  # 1. drag select from "We" to the end of "Thursday."
  clip_set drag
  read -r X1 Y1 < <(to_screen "$((wx - 3))" "$((wy + wh / 2))")
  read -r X2 Y2 < <(to_screen "$((tx + tw + 2))" "$((ty + th / 2))")
  "$D" drag "$X1" "$Y1" "$X2" "$Y2"; sleep 0.3
  shot "$OUT/stills/a1-drag-$k.png"
  cmdkey 8
  row1 "$label" "drag We..Thursday. + Cmd+C (clipboard)" "$(clip)"
  # paste into TextEdit
  : > "$OUT/tmp/paste-$k.txt"
  open -a TextEdit "$OUT/tmp/paste-$k.txt"; sleep 2.5
  TE=$(pgrep -x TextEdit | head -1)
  "$D" activate "$TE"; sleep 0.6
  cmdkey 9
  te=$("$D" textvalue "$TE" | "$PY" -c "import sys,json; print(json.dumps(sys.stdin.read()))")
  row1 "$label" "paste into TextEdit (AX value)" "$te"
  kill "$TE" 2> /dev/null; sleep 0.8
  "$D" activate "$PID"; sleep 0.8
  # 2. double click a word
  clip_set dbl
  read -r X Y < <(to_screen "$((sx + sw / 2))" "$((sy + sh / 2))")
  "$D" click "$X" "$Y" 2; sleep 0.3
  shot "$OUT/stills/a1-dbl-$k.png"
  cmdkey 8
  row1 "$label" "double-click 'smaller' + Cmd+C" "$(clip)"
  # 3. triple click a line
  clip_set tri
  read -r X Y < <(to_screen "$((cx + cw / 2))" "$((cy + ch / 2))")
  "$D" click "$X" "$Y" 3; sleep 0.3
  shot "$OUT/stills/a1-triple-$k.png"
  cmdkey 8
  row1 "$label" "triple-click 'Chloe' line + Cmd+C" "$(clip)"
  # 4. Copy button
  clip_set copybtn
  "$D" move 1500 1000; sleep 0.4
  shot "$OUT/tmp/pre-copy-$k.png"
  "$D" ocr "$OUT/tmp/pre-copy-$k.png" > "$OUT/logs/a1-ocr2-$k.txt"
  read -r bx by bw bh < <(word "$OUT/logs/a1-ocr2-$k.txt" '^Copy$')
  if [ -n "${bx:-}" ]; then
    read -r X Y < <(to_screen "$((bx + bw / 2))" "$((by + bh / 2))")
    "$D" click "$X" "$Y"; sleep 0.3
    shot "$OUT/stills/a1-copied-$k.png"
    row1 "$label" "Copy button (clipboard)" "$(clip)"
  else
    row1 "$label" "Copy button" "no Copy button on screen (OCR)"
  fi
  bx=""; by=""
  # 5. plain click on a timestamp
  "$D" move 1500 1000; sleep 0.3
  shot "$OUT/tmp/pre-ts-$k.png"
  "$D" ocr "$OUT/tmp/pre-ts-$k.png" > "$OUT/logs/a1-ocr3-$k.txt"
  read -r mx my mw mh mt < <(awk -v mx="$MINX" '$5 ~ /^[0-9]{1,2}:[0-9][0-9]$/ && $1 >= mx {print $1, $2, $3, $4, $5; exit}' "$OUT/logs/a1-ocr3-$k.txt")
  if [ -n "${mx:-}" ]; then
    read -r X Y < <(to_screen "$((mx + mw / 2))" "$((my + mh / 2))")
    "$D" click "$X" "$Y"; sleep 1.2
    "$D" move 1500 1000; sleep 0.3
    shot "$OUT/stills/a1-ts-after-$k.png"
    dres=$("$PY" "$HERE/img.py" diff "$OUT/tmp/pre-ts-$k.png" "$OUT/stills/a1-ts-after-$k.png" "$OUT/tmp/ts-diff-$k.png")
    "$D" ocr "$OUT/stills/a1-ts-after-$k.png" > "$OUT/logs/a1-ocr4-$k.txt"
    newtx=$(grep -c -E "numbers|designs|item\.?$" "$OUT/logs/a1-ocr4-$k.txt")
    row1 "$label" "plain click on time $mt" "view changed: $dres; transcript words now on screen: $newtx"
  else
    row1 "$label" "plain click on time" "no time chip found (OCR)"
  fi
  mx=""
  stop
  # 6. Escape closes Ask (fresh launch, focus the answer by a click first)
  R="$OUT/tmp/a1esc-$k"
  launch "$k" "$R" light CAP_GPUI_DOCS_STATE="select:0,sheet" CAP_GPUI_ASK_DEMO="$QUESTION|$ANSWER"
  S=$(scale "$OUT/tmp/pre-ts-$k.png")
  shot "$OUT/tmp/esc-pre-$k.png"
  "$D" ocr "$OUT/tmp/esc-pre-$k.png" > "$OUT/logs/a1-ocr5-$k.txt"
  MINX=$(sheet_x "$OUT/logs/a1-ocr5-$k.txt"); MINX=${MINX:-700}
  read -r ex ey ew eh < <(word "$OUT/logs/a1-ocr5-$k.txt" '^Pricing$')
  read -r X Y < <(to_screen "$((ex + ew / 2))" "$((ey + eh / 2))")
  "$D" click "$X" "$Y"; sleep 0.4
  "$D" key 53; sleep 1.2
  "$D" move 1500 1000; sleep 0.3
  shot "$OUT/stills/a1-esc-after-$k.png"
  "$D" ocr "$OUT/stills/a1-esc-after-$k.png" > "$OUT/logs/a1-ocr6-$k.txt"
  before=$(grep -c -E " (decide|Copy)$" "$OUT/logs/a1-ocr5-$k.txt")
  still=$(grep -c -E " (decide|Copy)$" "$OUT/logs/a1-ocr6-$k.txt")
  row1 "$label" "click answer, Escape" "Ask sheet words (question 'decide', 'Copy') before=$before after=$still (after 0 = Ask closed)"
  stop
done

# Off-path pixels: base vs head sheet, Copy button masked.
"$D" ocr "$OUT/stills/a1-sheet-ae2d4.png" > "$OUT/logs/a1-ocr-head-copy.txt"
read -r bx by bw bh < <(word "$OUT/logs/a1-ocr-head-copy.txt" '^Copy$')
mask=""
[ -n "${bx:-}" ] && mask="$((bx - 30)),$((by - 12)),$((bw + 60)),$((bh + 24))"
d=$("$PY" "$HERE/img.py" diff "$OUT/stills/a1-sheet-b54e7.png" "$OUT/stills/a1-sheet-ae2d4.png" "$OUT/stills/a1-sheet-diff.png" $mask)
row1 "base vs head" "Ask sheet still, Copy button masked ($mask)" "$d"

######## A2 ########
sudo -n true 2> /dev/null && SUDO="sudo" || SUDO=""
HOLDF="$OUT/tmp/hold_ms"; echo 12000 > "$HOLDF"
$SUDO "$PY" "$HERE/mock_server.py" 9 12000 "$FX/answer.txt" "$HOLDF" > "$OUT/logs/mock.log" 2>&1 &
MOCK=$!
sleep 1.5
curl -s -m 3 http://127.0.0.1:9/api/desktop/meetings/capabilities > "$OUT/logs/mock-check.txt"; log "mock: $(cat "$OUT/logs/mock-check.txt")"

echo "| build | theme | motion | stills | distinct frames (16 caps / 2 s) | CPU % thinking (4 s) | after answer |" > "$A2"
echo "|---|---|---|---|---|---|---|" >> "$A2"

set_reduce() {
  defaults write com.apple.universalaccess reduceMotion -bool "$1" 2>> "$OUT/logs/reduce.log"
  if [ "$("$D" reducemotion)" != "$([ "$1" = true ] && echo 1 || echo 0)" ]; then
    local pl="$HOME/Library/Preferences/com.apple.universalaccess.plist"
    sudo -n /usr/libexec/PlistBuddy -c "Delete :reduceMotion" "$pl" 2>> "$OUT/logs/reduce.log"
    sudo -n /usr/libexec/PlistBuddy -c "Add :reduceMotion bool $1" "$pl" 2>> "$OUT/logs/reduce.log"
    sudo -n killall cfprefsd 2>> "$OUT/logs/reduce.log"
    killall cfprefsd 2>> "$OUT/logs/reduce.log"
    sudo -n killall -HUP Dock 2>> "$OUT/logs/reduce.log"
  fi
  sleep 1.5
  log "reduce motion requested=$1 system_reports=$("$D" reducemotion)"
}

a2run() {
  local k=$1 theme=$2 motion=$3 label=$4
  local R="$OUT/tmp/a2-$k-$theme-$motion"
  launch "$k" "$R" "$theme" CAP_GPUI_DOCS_STATE="select:0"
  S=$(scale "$OUT/stills/a1-sheet-b54e7.png")
  shot "$OUT/tmp/a2-pre-$k-$theme-$motion.png"
  "$D" ocr "$OUT/tmp/a2-pre-$k-$theme-$motion.png" > "$OUT/logs/a2-ocr-$k-$theme-$motion.txt"
  read -r qx qy qw qh < <(word_low "$OUT/logs/a2-ocr-$k-$theme-$motion.txt" '^meeting$')
  if [ -z "${qx:-}" ]; then
    echo "| $label | $theme | $motion | Ask input not found (OCR) | - | - | - |" >> "$A2"; stop; return
  fi
  read -r X Y < <(to_screen "$((qx + qw / 2))" "$((qy + qh / 2))")
  "$D" click "$X" "$Y"; sleep 0.4
  "$D" type "What did we decide?"; sleep 0.2
  "$D" key 36
  local t0; t0=$(date +%s)
  "$D" move 1500 1000
  sleep 0.4; shot "$OUT/stills/a2-$k-$theme-$motion-t0.4.png"
  sleep 1.2; shot "$OUT/stills/a2-$k-$theme-$motion-t1.6.png"
  local cpu; cpu=$("$D" cpu "$PID" 2000 0)
  "$D" ocr "$OUT/stills/a2-$k-$theme-$motion-t1.6.png" > "$OUT/logs/a2-ocr-think-$k-$theme-$motion.txt"
  local rect; rect=$(awk '$5 ~ /^Thinking/ {x=$1-90; if (x<0) x=0; printf "%d,%d,%d,%d", x, $2-24, $3+260, $4+48; exit}' "$OUT/logs/a2-ocr-think-$k-$theme-$motion.txt")
  [ -z "$rect" ] && rect="0,0,10,10"
  local i=0
  while [ $i -lt 16 ]; do
    shot "$OUT/tmp/f-$k-$theme-$motion-$i.png"
    "$PY" "$HERE/img.py" crop "$OUT/tmp/f-$k-$theme-$motion-$i.png" "$OUT/tmp/fc-$k-$theme-$motion-$i.png" "$rect"
    sleep 0.125; i=$((i+1))
  done
  local dist; dist="$("$PY" "$HERE/img.py" distinct "$OUT"/tmp/fc-"$k-$theme-$motion"-*.png) crop=$rect"
  cp "$OUT/tmp/fc-$k-$theme-$motion-3.png" "$OUT/stills/a2-$k-$theme-$motion-crop3.png" 2> /dev/null
  cp "$OUT/tmp/fc-$k-$theme-$motion-9.png" "$OUT/stills/a2-$k-$theme-$motion-crop9.png" 2> /dev/null
  shot "$OUT/stills/a2-$k-$theme-$motion-t8.png"
  sleep 6
  shot "$OUT/stills/a2-$k-$theme-$motion-answer.png"
  "$D" ocr "$OUT/stills/a2-$k-$theme-$motion-answer.png" > "$OUT/logs/a2-ocr-ans-$k-$theme-$motion.txt"
  local thought; thought=$(awk '$5=="Thought" {y=$2} y && ($2-y)^2 < 36 {printf "%s ", $5}' "$OUT/logs/a2-ocr-ans-$k-$theme-$motion.txt")
  local thinkw; thinkw=$(grep -c -E "Thinking" "$OUT/logs/a2-ocr-ans-$k-$theme-$motion.txt")
  echo "| $label | $theme | $motion | a2-$k-$theme-$motion-t*.png | $dist | $cpu (2 s window) | ${thought:-no Thought line}; Thinking still shown: $thinkw |" >> "$A2"
  log "A2 $label $theme $motion dist=[$dist] cpu=$cpu thought=[$thought]"
  stop
}

set_reduce false
a2label() { case $1 in ae2d4) echo "base e2d44231af";; ca6d8) echo "old head a6d86c72a6";; da2db) echo "head dbba1208db";; esac; }
for k in ae2d4 ca6d8 da2db; do
  [ -d "$BINS/$k" ] || continue
  a2run "$k" light motion "$(a2label $k)"
  a2run "$k" dark motion "$(a2label $k)"
done
set_reduce true
for k in ae2d4 da2db; do
  [ -d "$BINS/$k" ] || continue
  a2run "$k" light reduced "$(a2label $k)"
done
set_reduce false
$SUDO kill "$MOCK" 2> /dev/null
cp "$OUT/logs/mock.log" "$OUT/mock.log" 2> /dev/null

echo; cat "$A1"; echo; cat "$A2"
# Keep the artifact small: drop scratch frames.
find "$OUT/tmp" -name 'f-*.png' -delete
