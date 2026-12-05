#!/bin/zsh
# jp8.sh: #4952 real-app pass. Drawing tools over existing objects, then a look at the colour menu.
source ~/j1ed/rig/edrig.sh; source ~/j1ed/rig/s2common.sh
OUT=~/j1ed/out/${1:-jp8}; mkdir -p $OUT
prep() { open1; E key $K_ESC; sleep 0.3; E click $((WX+WW-12)) $((WY+WH-12)); sleep 0.3; }
echo "== A text inside a filled box"; prep
E key $K_F; sleep 0.3; dr 100 100 400 250
E key $K_T; sleep 0.3; E click $(IX 250) $(IY 175); sleep 0.5; E type Hi; sleep 0.3; E key $K_ESC; sleep 0.5
ann "A"; shot a-text-in-box >/dev/null
echo "== B text on a highlighter band"
E key $K_M; sleep 0.3; E path $(IX 450) $(IY 150) 20 0 15 0 16; E up $(( $(IX 450)+300 )) $(IY 150); sleep 0.5
E key $K_T; sleep 0.3; E click $(IX 600) $(IY 150); sleep 0.5; E type Yo; sleep 0.3; E key $K_ESC; sleep 0.5
ann "B"; shot b-text-on-band >/dev/null
echo "== C arrow starting inside a rectangle"
E key $K_R; sleep 0.3; dr 100 300 300 450
E key $K_A; sleep 0.3; dr 150 350 420 520
ann "C"; shot c-arrow-from-rect >/dev/null
echo "== D rectangle inside a spotlight hole"
E key $K_H; sleep 0.3; dr 500 300 800 500
E key $K_R; sleep 0.3; dr 560 340 700 440
ann "D"; shot d-rect-in-spotlight >/dev/null
stop
echo "== E colour menu look"
EXTRA='{"screenshot_annotate":{"favoriteColors":["#111111","#22AA22","#3333CC"]}}' prep
E key $K_R; sleep 0.3; shot e-editor >/dev/null
echo "  window $WX $WY $WW $WH"
stop; ls $OUT; echo done
