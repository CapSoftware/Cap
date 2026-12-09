#!/usr/bin/env bash
# PR #5253 Quick Capture follows the selected mode, base vs head, real app on macOS.
# Usage: probe-5253-mac.sh <base-bin> <head-bin> <scripts-dir> <out-dir> <stamps-dir>
set -uo pipefail

BASE_BIN="$1"; HEAD_BIN="$2"; SCRIPTS="$3"; OUT="$4"; STAMPS="$5"
mkdir -p "$OUT/stills" "$OUT/logs" "$OUT/.tools"
PROBE="$OUT/.tools/capprobe"
PY="${PYTHON_BIN:-python3}"
swiftc -O "$SCRIPTS/capprobe.swift" -o "$PROBE" -framework AppKit -framework CoreGraphics -framework ApplicationServices -framework Vision
# shellcheck source=lib-mac.sh
. "$SCRIPTS/lib-mac.sh"

read -r SW SH <<< "$(screen_wh)"
BACK="#7a3fb0"
TT="R3 Quick Target"
TX=80; TY=180; TW=640; TH=420
TCX=$((TX + TW / 2)); TCY=$((TY + TH / 2))

# Desktop icons for the leak and restore rows: real files on the real Desktop.
mkdir -p "$HOME/Desktop"
for i in 1 2 3 4; do : > "$HOME/Desktop/r3-proof-icon-$i.txt"; done
killall Finder 2>/dev/null || true
sleep 3
# Icons sit at the top right of the main display.
ICX=$((SW - 260)); ICY=30; ICW=250; ICH=420

TABLE="$OUT/table-5253-mac.md"
{
	header_block "PR #5253 macOS"
	echo "- screen: ${SW}x${SH} points, displays: $(display_count)"
	echo "- serverUrl in every store: $SERVER_URL (signed out)"
	echo "- Quick Capture opens with the real global shortcut (Ctrl+Alt+Shift+Q via CGEvent); 'open=harness' marks the CAP_GPUI_AUTO_HOTKEY fallback"
	echo "- Stop uses the real global shortcut Ctrl+Alt+Shift+S"
	echo
	echo "| build | row | result | evidence | stills |"
	echo "|---|---|---|---|---|"
} > "$TABLE"
row() { echo "| $1 | $2 | $3 | $4 | $5 |" >> "$TABLE"; }

backdrop_up "$BACK"

# launch <build> <bin> <name> <theme> <lang> <mode> <general extra> <top extra> [env...]
launch() {
	local build="$1" bin="$2" name="$3" theme="$4" lang="$5" mode="$6" gx="$7" tx="$8"
	shift 8
	PROF="$(mktemp -d "$OUT/.prof-XXXXXX")"
	write_store "$PROF" "$theme" "$lang" "$mode" "$gx" "$tx"
	LOG="$OUT/logs/$name-$build.log"
	start_cap "$bin" "$PROF" "$LOG" "$@"
	sleep 5
}

# open_qc: the real shortcut; falls back to a relaunch with the harness hook.
# Sets OPENED to key|harness|failed.
open_qc() {
	"$PROBE" key 12 ctrl alt shift
	if "$PROBE" wait-overlay "$CAP_PID" 3500 > /dev/null; then OPENED=key; sleep 1.2; return 0; fi
	OPENED=failed
	return 1
}
open_qc_first() {
	# open_qc_first <build> <bin> <name> <theme> <lang> <mode> <gx> <tx> [env...]
	if open_qc; then return 0; fi
	stop_cap
	rm -rf "$PROF"
	launch "$@" CAP_GPUI_AUTO_HOTKEY=screenshotAllInOne
	if "$PROBE" wait-overlay "$CAP_PID" 6000 > /dev/null; then OPENED=harness; sleep 1.2; return 0; fi
	OPENED=failed
	return 1
}

stop_rec() {
	"$PROBE" key 1 ctrl alt shift
	sleep 6
}

finish() { stop_cap; rm -rf "$PROF"; }

ocr_xy() {
	# ocr_xy <png> <needle> -> "x y" of the shortest matching line, or empty
	local hit
	hit="$(ocr_find "$1" "$2")"
	[ -n "$hit" ] && echo "$hit" | awk '{printf "%d %d\n", $1, $2}'
}

seg_xy() {
	# seg_xy <png> <label>: the mode picker segment, only in the top half.
	local hit
	hit="$("$PROBE" ocr "$1" "$2" 0 0 "$SW" $((SH / 2)) 2>/dev/null | awk '{ t=""; for(i=5;i<=NF;i++) t=t (i>5?" ":"") $i; print length(t) "\t" $1 " " $2 }' | sort -n | head -1 | cut -f2)"
	if [ -n "$hit" ]; then echo "$hit" | awk '{printf "%d %d\n", $1, $2}'; return; fi
	# OCR found nothing: the bar's measured geometry (run 48189286170 stills).
	case "$2" in
		Screenshot) echo "$((SW / 2 - 266)) 75" ;;
		Studio) echo "$((SW / 2 - 195)) 75" ;;
		Instant) echo "$((SW / 2 - 123)) 75" ;;
	esac
}

# click_until <x> <y>: a click; a second one if the first left no trace in the log.
click_until() {
	local before after
	before="$(wc -l < "$LOG")"
	"$PROBE" click "$1" "$2"
	sleep 2
	after="$(sed -n "$((before + 1)),\$p" "$LOG" | grep -c -E 'taking a screenshot|Quick Capture records|refusing|sign.?in|countdown|recording' || true)"
	if [ "$after" = 0 ]; then "$PROBE" click "$1" "$2"; sleep 1.5; CLICKS=2; else CLICKS=1; fi
}

builds() { echo "base:$BASE_BIN head:$HEAD_BIN"; }

# Row 1-3: click result per mode, and the Instant signed-out guard.
for mode in screenshot studio instant; do
	for pair in $(builds); do
		b="${pair%%:*}"; bin="${pair#*:}"
		name="r1-click-$mode"
		target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
		launch "$b" "$bin" "$name" dark en "$mode" "" ""
		open_qc_first "$b" "$bin" "$name" dark en "$mode" "" ""
		park_mouse $((SW - 300)) $((SH - 200)); sleep 0.6
		shot "$OUT/stills/5253-mac-$name-open-$b.png"
		btn="$(ocr_find "$OUT/stills/5253-mac-$name-open-$b.png" "Sign in" || true)"
		click_until $TCX $TCY
		sleep 1.5
		shot "$OUT/stills/5253-mac-$name-after-$b.png"
		ov="$("$PROBE" overlay-count "$CAP_PID")"
		rec_lines="$(start_lines "$LOG" 6 | tr '\n' ' ' | sed 's/|/\//g')"
		if [ "$mode" != screenshot ]; then stop_rec; fi
		caps="$(cap_kinds "$PROF")"
		row "$b" "click window in $mode (open=$OPENED clicks=$CLICKS)" "caps=$caps overlays_after_click=$ov signin_button=$([ -n "$btn" ] && echo yes || echo no)" "$rec_lines" "stills/5253-mac-$name-open-$b.png, stills/5253-mac-$name-after-$b.png"
		finish
		target_down
	done
done

# Row 4: Studio -> Screenshot in place, with a screenshot card and desktop
# icons on screen; the shot must hold neither. Freeze off, then on.
for freeze in false true; do
	for pair in $(builds); do
		b="${pair%%:*}"; bin="${pair#*:}"
		name="r4-switch-shot-freeze-$freeze"
		target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
		launch "$b" "$bin" "$name" dark en screenshot '"hideDesktopIconsWhileCapturing":true' "\"screenshotCapture\":{\"freezeScreen\":$freeze}"
		# A first screenshot puts a card on screen.
		open_qc_first "$b" "$bin" "$name" dark en screenshot '"hideDesktopIconsWhileCapturing":true' "\"screenshotCapture\":{\"freezeScreen\":$freeze}"
		"$PROBE" click $TCX $TCY
		sleep 4
		target_down
		sleep 1
		"$PROBE" windows "$CAP_PID" > "$OUT/logs/$name-$b-windows-before.txt"
		shot "$OUT/stills/5253-mac-$name-card-and-icons-$b.png"
		icons_before="$("$PY" "$SCRIPTS/pix.py" offcolor "$OUT/stills/5253-mac-$name-card-and-icons-$b.png" "$BACK" $ICX $ICY $ICW $ICH 1)"
		cards_before="$(cap_count "$PROF")"
		# Card: the small Cap window nearest the bottom-left.
		card="$(awk '/rect=/{split($0,a,"rect="); split(a[2],r,","); if (r[3]>=120 && r[3]<=600 && r[4]>=80 && r[4]<=600) print r[1]" "r[2]" "r[3]" "r[4]}' "$OUT/logs/$name-$b-windows-before.txt" | head -1)"
		# Switch: Studio, then Screenshot, in place.
		open_qc; o2="$OPENED"
		sleep 0.8
		shot "$OUT/stills/5253-mac-$name-qc-$b.png"
		sxy="$(seg_xy "$OUT/stills/5253-mac-$name-qc-$b.png" Studio)"
		[ -n "$sxy" ] && "$PROBE" click $sxy && sleep 0.9
		shot "$OUT/stills/5253-mac-$name-studio-$b.png"
		cxy="$(seg_xy "$OUT/stills/5253-mac-$name-studio-$b.png" Screenshot)"
		[ -n "$cxy" ] && "$PROBE" click $cxy && sleep 1.2
		shot "$OUT/stills/5253-mac-$name-back-to-shot-$b.png"
		before_pngs="$(png_count "$PROF")"
		"$PROBE" drag 8 8 $((SW - 8)) $((SH - 8))
		sleep 0.8
		"$PROBE" key 36
		sleep 4
		after_pngs="$(png_count "$PROF")"
		saved="$(newest_png "$PROF")"
		leak_icons="n/a"; leak_card="n/a"; scale=1
		if [ -n "$saved" ]; then
			cp "$saved" "$OUT/stills/5253-mac-$name-SAVED-SHOT-$b.png"
			pw="$("$PY" -c 'import sys;from PIL import Image;print(Image.open(sys.argv[1]).width)' "$saved")"
			scale="$("$PY" -c "print(round($pw/$SW,3))")"
			leak_icons="$("$PY" "$SCRIPTS/pix.py" offcolor "$saved" "$BACK" $((ICX - 8)) $((ICY - 8)) $ICW $ICH "$scale")"
			if [ -n "$card" ]; then
				read -r cx cy cw ch <<< "$card"
				leak_card="$("$PY" "$SCRIPTS/pix.py" offcolor "$saved" "$BACK" $((cx - 8)) $((cy - 8)) "$cw" "$ch" "$scale")"
			fi
		fi
		row "$b" "studio->screenshot in place, freeze=$freeze (open=$OPENED/$o2)" "studio_seg=${sxy:-none} shot_seg=${cxy:-none} pngs $before_pngs->$after_pngs" "icons_visible_before=$icons_before card=${card:-none} | in saved shot: icon_region_off=$leak_icons card_region_off=$leak_card (0.0000 = no leak)" "stills/5253-mac-$name-card-and-icons-$b.png, stills/5253-mac-$name-back-to-shot-$b.png, stills/5253-mac-$name-SAVED-SHOT-$b.png"
		finish
	done
done

# Row 5: countdown on, then cancel.
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="r5-countdown-cancel"
	target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
	launch "$b" "$bin" "$name" dark en studio '"recordingCountdown":3' ""
	open_qc_first "$b" "$bin" "$name" dark en studio '"recordingCountdown":3' ""
	"$PROBE" click $TCX $TCY
	sleep 1.0
	shot "$OUT/stills/5253-mac-$name-countdown-$b.png"
	"$PROBE" key 53
	sleep 5
	shot "$OUT/stills/5253-mac-$name-after-esc-$b.png"
	row "$b" "countdown 3 + Esc (open=$OPENED)" "caps=$(cap_kinds "$PROF") overlays=$("$PROBE" overlay-count "$CAP_PID")" "$(start_lines "$LOG" 6 | tr '\n' ' ' | sed 's/|/\//g')" "stills/5253-mac-$name-countdown-$b.png, stills/5253-mac-$name-after-esc-$b.png"
	finish
	target_down
done

# Row 6: Escape before any click leaves no recording.
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="r6-esc-before-click"
	launch "$b" "$bin" "$name" dark en studio "" ""
	open_qc_first "$b" "$bin" "$name" dark en studio "" ""
	"$PROBE" key 53
	sleep 4
	shot "$OUT/stills/5253-mac-$name-$b.png"
	row "$b" "Esc before click, Studio (open=$OPENED)" "caps=$(cap_kinds "$PROF") overlays=$("$PROBE" overlay-count "$CAP_PID")" "$(start_lines "$LOG" 4 | tr '\n' ' ' | sed 's/|/\//g')" "stills/5253-mac-$name-$b.png"
	finish
done

# Row 7: a selection under 150x150 shows feedback and does not start.
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="r7-small-selection"
	launch "$b" "$bin" "$name" dark en studio "" ""
	open_qc_first "$b" "$bin" "$name" dark en studio "" ""
	"$PROBE" drag 1200 600 1300 700
	sleep 1.0
	shot "$OUT/stills/5253-mac-$name-drawn-$b.png"
	"$PROBE" key 36
	sleep 2.5
	shot "$OUT/stills/5253-mac-$name-after-enter-$b.png"
	fb="$("$PROBE" ocr "$OUT/stills/5253-mac-$name-after-enter-$b.png" "small" 2>/dev/null | head -1 | cut -d' ' -f5-)"
	[ -z "$fb" ] && fb="$("$PROBE" ocr "$OUT/stills/5253-mac-$name-after-enter-$b.png" "Minimum" 2>/dev/null | head -1 | cut -d' ' -f5-)"
	row "$b" "100x100 selection + Enter, Studio (open=$OPENED)" "caps=$(cap_kinds "$PROF") overlays=$("$PROBE" overlay-count "$CAP_PID") feedback='${fb:-none}'" "$(start_lines "$LOG" 4 | tr '\n' ' ' | sed 's/|/\//g')" "stills/5253-mac-$name-drawn-$b.png, stills/5253-mac-$name-after-enter-$b.png"
	finish
done

# Row 8: switch mode, then Record at once; the start must use the new mode.
for dir in "instant:Studio" "studio:Instant"; do
	from="${dir%%:*}"; to="${dir#*:}"
	for pair in $(builds); do
		b="${pair%%:*}"; bin="${pair#*:}"
		name="r8-switch-$from-to-$to"
		launch "$b" "$bin" "$name" dark en "$from" "" ""
		open_qc_first "$b" "$bin" "$name" dark en "$from" "" ""
		"$PROBE" drag 900 420 1500 820
		sleep 0.9
		shot "$OUT/stills/5253-mac-$name-selected-$b.png"
		sxy="$(seg_xy "$OUT/stills/5253-mac-$name-selected-$b.png" "$to")"
		if [ -n "$sxy" ]; then "$PROBE" click $sxy; fi
		"$PROBE" key 36
		sleep 4
		shot "$OUT/stills/5253-mac-$name-after-record-$b.png"
		lines="$(start_lines "$LOG" 8 | tr '\n' ' ' | sed 's/|/\//g')"
		stop_rec
		row "$b" "$from -> $to then Enter at once (open=$OPENED)" "segment=${sxy:-none} caps=$(cap_kinds "$PROF")" "$lines" "stills/5253-mac-$name-selected-$b.png, stills/5253-mac-$name-after-record-$b.png"
		finish
	done
done

# Row 9: the 3-way picker, light and dark, en / de / hi, and the anchored pointer.
for theme in light dark; do
	for lang in en de hi; do
		for pair in $(builds); do
			b="${pair%%:*}"; bin="${pair#*:}"
			name="r9-picker-$theme-$lang"
			launch "$b" "$bin" "$name" "$theme" "$lang" studio "" ""
			open_qc_first "$b" "$bin" "$name" "$theme" "$lang" studio "" ""
			park_mouse $((SW / 2)) $((SH - 120)); sleep 0.6
			shot "$OUT/stills/5253-mac-$name-$b.png"
			row "$b" "picker still $theme/$lang (open=$OPENED)" "-" "-" "stills/5253-mac-$name-$b.png"
			finish
		done
	done
done

for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="r9-anchor"
	launch "$b" "$bin" "$name" dark en studio "" ""
	open_qc_first "$b" "$bin" "$name" dark en studio "" ""
	shot "$OUT/.tools/a0.png"
	res=""
	for to in Screenshot Instant Studio; do
		xy="$(seg_xy "$OUT/.tools/a0.png" "$to")"
		if [ -z "$xy" ]; then res="$res $to:not-found"; continue; fi
		"$PROBE" click $xy
		sleep 0.9
		shot "$OUT/.tools/a1.png"
		xy2="$(seg_xy "$OUT/.tools/a1.png" "$to")"
		dx="n/a"
		if [ -n "$xy2" ]; then
			read -r x1 y1 <<< "$xy"; read -r x2 y2 <<< "$xy2"
			dx="$((x2 - x1)),$((y2 - y1))"
		fi
		cp "$OUT/.tools/a1.png" "$OUT/stills/5253-mac-$name-after-$to-$b.png"
		res="$res $to:moved=$dx"
		cp "$OUT/.tools/a1.png" "$OUT/.tools/a0.png"
	done
	row "$b" "pointer stays on the clicked segment (open=$OPENED)" "label shift under pointer (x,y pt):$res" "0,0 or within 2 pt = anchored" "stills/5253-mac-$name-after-*-$b.png"
	finish
done

# New row 1: camera on, freeze off, Studio -> Screenshot in place.
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="n1-camera-above-dim"
	launch "$b" "$bin" "$name" dark en studio "" '"screenshotCapture":{"freezeScreen":false}' CAP_GPUI_AUTO_CAMERA=1
	cam="$(grep -c 'auto-selecting camera' "$LOG" || true)"
	open_qc_first "$b" "$bin" "$name" dark en studio "" '"screenshotCapture":{"freezeScreen":false}' CAP_GPUI_AUTO_CAMERA=1
	shot "$OUT/.tools/n1.png"
	cxy="$(seg_xy "$OUT/.tools/n1.png" Screenshot)"
	[ -n "$cxy" ] && "$PROBE" click $cxy && sleep 1.2
	park_mouse $((SW / 2)) $((SH - 120)); sleep 0.4
	shot "$OUT/stills/5253-mac-$name-$b.png"
	"$PROBE" windows "$CAP_PID" > "$OUT/logs/$name-$b-windows.txt"
	if [ "$cam" = "0" ]; then
		verdict="NOT RUN: no camera device on the hosted VM (no 'auto-selecting camera' line)"
	else
		verdict="camera selected; window order in logs/$name-$b-windows.txt"
	fi
	row "$b" "camera on, Studio -> Screenshot in place (open=$OPENED)" "$verdict" "segment=${cxy:-none}" "stills/5253-mac-$name-$b.png"
	finish
done

# New row 2: Studio -> Screenshot -> Studio -> record and stop; the Studio
# stack, screenshot cards and history band come back.
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="n2-roundtrip-record"
	target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
	launch "$b" "$bin" "$name" dark en screenshot "" ""
	open_qc_first "$b" "$bin" "$name" dark en screenshot "" ""
	"$PROBE" click $TCX $TCY
	sleep 4
	target_down
	shot "$OUT/stills/5253-mac-$name-before-$b.png"
	"$PROBE" windows "$CAP_PID" > "$OUT/logs/$name-$b-windows-before.txt"
	wb="$(wc -l < "$OUT/logs/$name-$b-windows-before.txt" | tr -d ' ')"
	open_qc
	shot "$OUT/.tools/n2.png"
	s1="$(seg_xy "$OUT/.tools/n2.png" Studio)"; [ -n "$s1" ] && "$PROBE" click $s1 && sleep 0.9
	shot "$OUT/.tools/n2.png"
	s2="$(seg_xy "$OUT/.tools/n2.png" Screenshot)"; [ -n "$s2" ] && "$PROBE" click $s2 && sleep 0.9
	shot "$OUT/.tools/n2.png"
	s3="$(seg_xy "$OUT/.tools/n2.png" Studio)"; [ -n "$s3" ] && "$PROBE" click $s3 && sleep 0.9
	"$PROBE" drag 900 420 1500 820
	sleep 0.8
	"$PROBE" key 36
	sleep 5
	shot "$OUT/stills/5253-mac-$name-recording-$b.png"
	stop_rec
	sleep 3
	shot "$OUT/stills/5253-mac-$name-after-stop-$b.png"
	"$PROBE" windows "$CAP_PID" > "$OUT/logs/$name-$b-windows-after.txt"
	wa="$(wc -l < "$OUT/logs/$name-$b-windows-after.txt" | tr -d ' ')"
	row "$b" "Studio->Shot->Studio->record+stop (open=$OPENED)" "caps=$(cap_kinds "$PROF") cap windows before=$wb after=$wa" "$(start_lines "$LOG" 6 | tr '\n' ' ' | sed 's/|/\//g')" "stills/5253-mac-$name-before-$b.png, stills/5253-mac-$name-after-stop-$b.png"
	finish
done

# New row 3: hide desktop icons on; icons come back after each exit.
icons_off() { shot "$OUT/.tools/ic.png"; "$PY" "$SCRIPTS/pix.py" offcolor "$OUT/.tools/ic.png" "$BACK" $ICX $ICY $ICW $ICH 1; }
for pair in $(builds); do
	b="${pair%%:*}"; bin="${pair#*:}"
	name="n3-icons-return"
	res="baseline=$(icons_off)"
	# a) Screenshot -> Studio, Esc
	launch "$b" "$bin" "$name" dark en screenshot '"hideDesktopIconsWhileCapturing":true' ""
	open_qc_first "$b" "$bin" "$name" dark en screenshot '"hideDesktopIconsWhileCapturing":true' ""
	res="$res open_shot=$(icons_off)"
	shot "$OUT/.tools/n3.png"
	s="$(seg_xy "$OUT/.tools/n3.png" Studio)"; [ -n "$s" ] && "$PROBE" click $s && sleep 1
	res="$res in_studio=$(icons_off)"
	"$PROBE" key 53; sleep 2.5
	res="$res after_esc=$(icons_off)"
	shot "$OUT/stills/5253-mac-$name-after-esc-$b.png"
	# b) capture done
	target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
	open_qc
	shot "$OUT/.tools/n3.png"
	s="$(seg_xy "$OUT/.tools/n3.png" Screenshot)"; [ -n "$s" ] && "$PROBE" click $s && sleep 1
	"$PROBE" click $TCX $TCY; sleep 4
	target_down
	res="$res after_capture=$(icons_off)"
	shot "$OUT/stills/5253-mac-$name-after-capture-$b.png"
	# c) quit while Quick Capture is up in Screenshot
	open_qc
	res="$res open_again=$(icons_off)"
	"$PROBE" activate "$CAP_PID"; "$PROBE" key 12 cmd; sleep 3
	alive=$(kill -0 "$CAP_PID" 2>/dev/null && echo yes || echo no)
	stop_cap
	sleep 1.5
	res="$res after_quit(cmdQ alive=$alive)=$(icons_off)"
	shot "$OUT/stills/5253-mac-$name-after-quit-$b.png"
	row "$b" "hide icons on: Esc / capture / quit (open=$OPENED)" "icon region off-backdrop share: $res" "icons shown when share matches baseline; ~0 = hidden" "stills/5253-mac-$name-after-esc-$b.png, -after-capture-, -after-quit-"
	rm -rf "$PROF"
done

# New row 4: Studio, the clicked window closes before Record.
for variant in window-key countdown; do
	for pair in $(builds); do
		b="${pair%%:*}"; bin="${pair#*:}"
		name="n4-window-gone-$variant"
		gx=""; [ "$variant" = countdown ] && gx='"recordingCountdown":3'
		target_up "$TT" $TX $TY $TW $TH "#2d6cdf"
		launch "$b" "$bin" "$name" dark en studio "$gx" ""
		open_qc_first "$b" "$bin" "$name" dark en studio "$gx" ""
		if [ "$variant" = window-key ]; then
			"$PROBE" key 13
			sleep 0.8
			"$PROBE" move $TCX $TCY; sleep 0.8
			target_down; sleep 0.8
			"$PROBE" click $TCX $TCY
		else
			"$PROBE" click $TCX $TCY
			sleep 0.6
			target_down
		fi
		sleep 5
		shot "$OUT/stills/5253-mac-$name-$b.png"
		row "$b" "Studio, window closed before Record ($variant, open=$OPENED)" "caps=$(cap_kinds "$PROF") overlays=$("$PROBE" overlay-count "$CAP_PID")" "$(start_lines "$LOG" 6 | tr '\n' ' ' | sed 's/|/\//g')" "stills/5253-mac-$name-$b.png"
		stop_rec
		finish
	done
done

backdrop_down
rm -f "$HOME"/Desktop/r3-proof-icon-*.txt
cat "$TABLE"
