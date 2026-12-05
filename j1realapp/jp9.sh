#!/bin/zsh
# jp9.sh: #4952 real-app pass on the shots064/all test app (hosted macOS, tools run in the runner's own session).
source ~/j1ed/rig/edrig.sh; source ~/j1ed/rig/s2common.sh
G=()
OUT=~/j1ed/out/${1:-pass}; mkdir -p $OUT
H=${0:A:h}
PY3=$(command -v python3)
full() { screencapture -x $OUT/$1.png; }
SCALE=1
prep() { open1; E key $K_ESC; sleep 0.3; E click $((WX+WW-12)) $((WY+WH-12)); sleep 0.3; }
store_favs() { $PY3 -c "import json; print('  stored favoriteColors', json.load(open('$DATA/store.json')).get('screenshot_annotate',{}).get('favoriteColors'))"; }
find_col() { $PY3 $H/find.py "$@"; }

echo "== 1 text on a highlighted (filled) box"; prep
full 0-open; px_w=$($PY3 -c "from PIL import Image; print(Image.open('$OUT/0-open.png').size[0])")
pts_w=$(system_profiler SPDisplaysDataType 2>/dev/null | awk '/UI Looks like/ {print $4; exit}')
[ -n "$pts_w" ] && SCALE=$($PY3 -c "print($px_w/$pts_w)")
echo "  window $WX $WY $WW $WH, screen $px_w px / ${pts_w:-?} pt, scale $SCALE"
E key $K_F; sleep 0.3; dr 100 100 400 250
E key $K_T; sleep 0.3; E click $(IX 250) $(IY 175); sleep 0.6; E type Hi; sleep 0.3; E key $K_ESC; sleep 0.6
ann "1"; full 1-text-in-box
echo "== 2 arrow starting inside a rectangle"
E key $K_R; sleep 0.3; dr 100 300 300 450
E key $K_A; sleep 0.3; dr 150 350 420 520
ann "2"; full 2-arrow-from-rect
echo "== 3 spotlight, then a rectangle inside its hole"
E key $K_H; sleep 0.3; dr 500 300 800 500
E key $K_R; sleep 0.3; dr 560 340 700 440
ann "3"; full 3-rect-in-spotlight
stop

echo "== 4 saved colours: replace the middle one, close, reopen"
EXTRA='{"screenshot_annotate":{"favoriteColors":["#111111","#22AA22","#3333CC"]}}' prep
E key $K_R; sleep 0.3
E click $((WX+296)) $((WY+71)); sleep 0.9; full 4a-colour-popover
read PX PY PN <<< $(find_col $OUT/4a-colour-popover.png FF2E6B $SCALE $((WY+100)))
echo "  pink swatch $PX $PY ($PN px)"
E click $PX $((PY+76)); sleep 1; full 4b-picker
read GX GY GN <<< $(find_col $OUT/4b-picker.png 22AA22 $SCALE $((WY+60)))
read BX BY BN <<< $(find_col $OUT/4b-picker.png 3333CC $SCALE $((WY+60)))
read KX KY KN <<< $(find_col $OUT/4b-picker.png 111111 $SCALE $((WY+60)) $((GX-15)) $((GX+15)))
echo "  saved before: #111111 at $KX,$KY ($KN)  #22AA22 at $GX,$GY ($GN)  #3333CC at $BX,$BY ($BN)"
store_favs
E rclick $GX $GY; sleep 0.7; full 4c-menu
E click $((GX+60)) $((GY+19)); sleep 1; full 4d-replaced
store_favs
E key $K_ESC; sleep 0.7; full 4e-closed
E click $((WX+296)) $((WY+71)); sleep 0.9
E click $PX $((PY+76)); sleep 1; full 4f-reopened
read KX2 KY2 KN2 <<< $(find_col $OUT/4f-reopened.png 111111 $SCALE $((WY+60)) $((GX-15)) $((GX+15)))
read RX2 RY2 RN2 <<< $(find_col $OUT/4f-reopened.png F93442 $SCALE $((GY-12)) $((GX-15)) $((GX+15)))
read BX2 BY2 BN2 <<< $(find_col $OUT/4f-reopened.png 3333CC $SCALE $((WY+60)))
echo "  saved after reopen: #111111 at $KX2,$KY2 ($KN2)  red at $RX2,$RY2 ($RN2)  #3333CC at $BX2,$BY2 ($BN2)"
store_favs
stop
ls $OUT; echo done
