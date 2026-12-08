#!/usr/bin/env bash
# PR #5247 target select overlay stills, base vs head, real app on macOS.
# Usage: probe-5247-mac.sh <base-bin> <head-bin> <scripts-dir> <out-dir> <stamps-dir>
set -uo pipefail

BASE_BIN="$1"; HEAD_BIN="$2"; SCRIPTS="$3"; OUT="$4"; STAMPS="$5"
mkdir -p "$OUT/stills" "$OUT/pairs" "$OUT/logs" "$OUT/.tools" "$OUT/.wall"
PROBE="$OUT/.tools/capprobe"
PY="${PYTHON_BIN:-python3}"
swiftc -O "$SCRIPTS/capprobe.swift" -o "$PROBE" -framework AppKit -framework CoreGraphics -framework ApplicationServices -framework Vision
# shellcheck source=lib-mac.sh
. "$SCRIPTS/lib-mac.sh"

read -r SW SH <<< "$(screen_wh)"
DISPLAYS="$(display_count)"
for w in white black photo; do "$PY" "$SCRIPTS/pix.py" wallpaper "$w" "$SW" "$SH" "$OUT/.wall/$w.png"; done

TABLE="$OUT/table-5247-mac.md"
{
	header_block "PR #5247 macOS"
	echo "- screen: ${SW}x${SH} points, displays: $DISPLAYS"
	echo "- serverUrl in every store: $SERVER_URL"
	echo
	echo "| build | wallpaper | case | lang | theme | overlay windows | still |"
	echo "|---|---|---|---|---|---|---|"
} > "$TABLE"

row() { echo "| $1 | $2 | $3 | $4 | $5 | $6 | $7 |" >> "$TABLE"; }

TARGET_TITLE="R3 Target Window"

# run_case <build> <bin> <wall> <case> <lang> <theme>
run_case() {
	local build="$1" bin="$2" wall="$3" kase="$4" lang="$5" theme="$6"
	local name="5247-mac-${wall}-${kase}-${lang}-${theme}"
	local prof
	prof="$(mktemp -d "$OUT/.prof-XXXXXX")"
	local general="" envs=()
	case "$kase" in
		display) envs=(CAP_GPUI_AUTO_OVERLAY=display) ;;
		window) envs=(CAP_GPUI_AUTO_OVERLAY=window "CAP_GPUI_AUTO_WINDOW=$TARGET_TITLE")
			target_up "$TARGET_TITLE" 420 220 980 620 "#3a5f8f" ;;
		window-small-focus) envs=(CAP_GPUI_AUTO_OVERLAY=window "CAP_GPUI_AUTO_WINDOW=$TARGET_TITLE")
			general='"windowCaptureStyle":"focusedWindow"'
			target_up "$TARGET_TITLE" 700 380 360 240 "#3a5f8f" ;;
		area) envs=(CAP_GPUI_AUTO_OVERLAY=area) ;;
		camera) envs=(CAP_GPUI_AUTO_OVERLAY=camera) ;;
		audio) envs=(CAP_GPUI_AUTO_OVERLAY=audio) ;;
	esac
	write_store "$prof" "$theme" "$lang" studio "$general"
	park_mouse 60 $((SH - 60))
	start_cap "$bin" "$prof" "$OUT/logs/$name-$build.log" "${envs[@]}"
	local up="no"
	"$PROBE" wait-overlay "$CAP_PID" 12000 > /dev/null && up="yes"
	sleep 3.2
	park_mouse 60 $((SH - 60))
	sleep 0.6
	shot "$OUT/stills/$name-$build.png"
	local count
	count="$("$PROBE" overlay-count "$CAP_PID")"
	stop_cap
	case "$kase" in window*) target_down ;; esac
	rm -rf "$prof"
	row "$build" "$wall" "$kase" "$lang" "$theme" "up=$up count=$count" "stills/$name-$build.png"
}

pair_case() {
	local wall="$1" kase="$2" lang="$3" theme="$4"
	local name="5247-mac-${wall}-${kase}-${lang}-${theme}"
	if [ -f "$OUT/stills/$name-base.png" ] && [ -f "$OUT/stills/$name-head.png" ]; then
		"$PY" "$SCRIPTS/pix.py" pair "$OUT/stills/$name-base.png" "$OUT/stills/$name-head.png" "$OUT/pairs/PAIR-$name.png" "$wall / $kase / $lang / $theme"
	fi
}

CASES=(display window window-small-focus area camera audio)
for wall in white black photo; do
	backdrop_up "$OUT/.wall/$wall.png"
	theme=dark
	[ "$wall" = white ] && theme=light
	for kase in "${CASES[@]}"; do
		for b in base head; do
			bin="$BASE_BIN"; [ "$b" = head ] && bin="$HEAD_BIN"
			run_case "$b" "$bin" "$wall" "$kase" en "$theme"
		done
		pair_case "$wall" "$kase" en "$theme"
	done
	# Both themes for the plates that follow the theme.
	if [ "$wall" = photo ]; then
		for kase in camera audio display; do
			for b in base head; do
				bin="$BASE_BIN"; [ "$b" = head ] && bin="$HEAD_BIN"
				run_case "$b" "$bin" "$wall" "$kase" en light
			done
			pair_case "$wall" "$kase" en light
		done
	fi
	# Longer and wider scripts on the busy wallpaper.
	if [ "$wall" = photo ]; then
		for lang in de hi; do
			for kase in display window window-small-focus area camera audio; do
				for b in base head; do
					bin="$BASE_BIN"; [ "$b" = head ] && bin="$HEAD_BIN"
					run_case "$b" "$bin" "$wall" "$kase" "$lang" dark
				done
				pair_case "$wall" "$kase" "$lang" dark
			done
		done
	fi
done
backdrop_down

{
	echo
	if [ "${DISPLAYS:-1}" -lt 2 ]; then
		echo "Second display: NOT RUN. The hosted macOS VM has $DISPLAYS display and no virtual display driver, so the two-display stills need the Mac mini."
	fi
} >> "$TABLE"
cat "$TABLE"
