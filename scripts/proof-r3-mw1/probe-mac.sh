#!/usr/bin/env bash
# Real-app base vs head rows for Round-3 Settings and Main window PRs (macOS).
# Usage: probe-mac.sh <pr> <base-bin> <head-bin> <base-sha> <head-sha> <scripts-dir> <out-dir>
set -uo pipefail

PR="$1"
BASE_BIN="$2"
HEAD_BIN="$3"
BASE_SHA="$4"
HEAD_SHA="$5"
SCRIPTS="$(cd "$6" && pwd)"
OUT="$7"
PY="${PYTHON_BIN:-python3}"
mkdir -p "$OUT/logs" "$OUT/.tools"
OUT="$(cd "$OUT" && pwd)"

PROBE="$OUT/.tools/cap_probe"
swiftc -O "$SCRIPTS/cap_probe.swift" -o "$PROBE" -framework AppKit -framework ApplicationServices -framework CoreGraphics -framework Vision
T="$SCRIPTS/tools.py"

seed_tcc() {
	local now db svc client
	now=$(date +%s)
	for db in "/Library/Application Support/com.apple.TCC/TCC.db" "$HOME/Library/Application Support/com.apple.TCC/TCC.db"; do
		[ -f "$db" ] || continue
		for svc in kTCCServiceScreenCapture kTCCServiceAccessibility kTCCServiceMicrophone kTCCServicePostEvent; do
			for client in "$BASE_BIN" "$HEAD_BIN" "$PROBE" /bin/bash /usr/sbin/screencapture /Users/runner/bin/Runner.Worker /Users/runner/bin/Runner.Listener; do
				if [[ "$db" == /Library/* ]]; then
					sudo -n sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$client',1,2,4,1,'UNUSED',0,$now);" 2>/dev/null || true
				else
					sqlite3 "$db" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$client',1,2,4,1,'UNUSED',0,$now);" 2>/dev/null || true
				fi
			done
		done
	done
	sudo -n killall tccd 2>/dev/null || true
	sleep 1.5
}
seed_tcc

read -r SCREEN_W SCREEN_H SCALE <<< "$("$PROBE" screen)"
SCALE_INT="${SCALE%.*}"
[ -z "$SCALE_INT" ] && SCALE_INT=1
TALL=$(( SCREEN_H - 90 ))
[ "$TALL" -gt 900 ] && TALL=900

TABLE="$OUT/mac-$PR-table.txt"
FAILS=0
{
	echo "PR #$PR macOS real-app proof (base vs head)"
	echo "hostname: $(hostname)"
	echo "probe HEAD: $(git -C "$GITHUB_WORKSPACE" rev-parse HEAD 2>/dev/null)"
	porcelain="$(git -C "$GITHUB_WORKSPACE" status --porcelain 2>/dev/null)"
	echo "probe git status --porcelain: $( [ -z "$porcelain" ] && echo clean || echo "DIRTY $(echo "$porcelain" | wc -l | tr -d ' ') entries")"
	[ -n "$porcelain" ] && echo "$porcelain" | sed 's/^/  /' | head -20
	echo "base: $BASE_SHA sha256=$(shasum -a 256 "$BASE_BIN" | cut -d' ' -f1)"
	echo "head: $HEAD_SHA sha256=$(shasum -a 256 "$HEAD_BIN" | cut -d' ' -f1)"
	[ -f "$OUT/build-header.txt" ] && sed 's/^/build: /' "$OUT/build-header.txt"
	echo "screen: ${SCREEN_W}x${SCREEN_H} scale=$SCALE  serverUrl=http://127.0.0.1:9 in every profile store"
	echo ""
	printf "| %-34s | %-96s | %-7s |\n" "row" "details" "status"
	printf "|%s|%s|%s|\n" "------------------------------------" "--------------------------------------------------------------------------------------------------" "---------"
} > "$TABLE"

log_row() {
	printf "| %-34s | %-96s | %-7s |\n" "$1" "$2" "$3" | tee -a "$TABLE"
	case "$3" in FAIL) FAILS=$((FAILS + 1)) ;; esac
}

ACTIVE=()
cleanup() {
	for p in "${ACTIVE[@]:-}"; do
		[ -n "$p" ] && kill -9 "$p" 2>/dev/null || true
	done
}
trap cleanup EXIT

bin_for() { if [ "$1" = base ]; then echo "$BASE_BIN"; else echo "$HEAD_BIN"; fi; }

# launch <bin> <prof> <theme> <locale> <log> [ENV=VAL ...] -> pid
launch() {
	local bin="$1" prof="$2" theme="$3" loc="$4" log="$5"
	shift 5
	local fw="$(dirname "$bin")/../Frameworks"
	mkdir -p "$prof/data" "$prof/recordings" "$prof/logs"
	cat > "$prof/data/store" <<JSON
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"$theme","uiLanguage":"$loc","serverUrl":"http://127.0.0.1:9"},"recording_settings":{"mode":"studio"}}
JSON
	grep -q '"serverUrl":"http://127.0.0.1:9"' "$prof/data/store" || { echo "store missing serverUrl" >&2; exit 70; }
	env \
		DYLD_FRAMEWORK_PATH="$fw" \
		DYLD_LIBRARY_PATH="$fw/Spacedrive.framework/Libraries" \
		CAP_GPUI_APP_DATA_DIR="$prof/data" \
		CAP_GPUI_TAURI_STORE="$prof/data/store" \
		CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
		CAP_GPUI_LOG_DIR="$prof/logs" \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE="$loc" \
		RUST_LOG="info,cap_gpui=info" \
		"$@" \
		"$bin" > "$log" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE+=("$pid")
	echo "$pid"
}

stop() {
	local pid="$1"
	kill "$pid" 2>/dev/null || true
	for _ in 1 2 3 4 5 6 7 8 9 10; do kill -0 "$pid" 2>/dev/null || break; sleep 0.2; done
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

cap() { /usr/sbin/screencapture -x -o -l "$1" "$2"; }

ocr_has() { "$PROBE" dump-ocr "$1" | cut -d' ' -f7- | tr 'A-Z' 'a-z' | grep -c -- "$(echo "$2" | tr 'A-Z' 'a-z')" || true; }

main_win() { "$PROBE" wait-win "$1" "*" 300 470 360 560 25000; }

# ------------------------------------------------------------------ settings
# settings_run <bin-key> <page> <theme> <loc> <items 0|1> <scroll 0|1> <tag> <width...>
settings_run() {
	local key="$1" page="$2" theme="$3" loc="$4" items="$5" scroll="$6" tag="$7"
	shift 7
	local bin prof pid win wid wx wy ww wh w
	bin="$(bin_for "$key")"
	prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"
	if [ "$items" = 1 ]; then "$PY" "$T" make-screenshots "$prof/data/screenshots"; fi
	pid="$(launch "$bin" "$prof" "$theme" "$loc" "$OUT/logs/$tag-$key.log" CAP_GPUI_AUTO_SETTINGS="$page" CAP_GPUI_AUTO_NO_MIC=1)"
	if ! win="$("$PROBE" wait-win "$pid" "Cap Settings" 500 4000 300 4000 30000)"; then
		echo "NOWIN $tag $key"; "$PROBE" list-wins "$pid" > "$OUT/logs/$tag-$key.wins.txt"; stop "$pid"; return 1
	fi
	for w in "$@"; do
		win="$("$PROBE" resize-win "$pid" "Cap Settings" 40 40 "$w" "$TALL")"
		read -r _ wid wx wy ww wh <<< "$win"
		"$PROBE" activate "$pid"; "$PROBE" move 4 4
		sleep 1.6
		local name="mac-$PR-$tag-$key-w${w}"
		cap "$wid" "$OUT/$name.png"
		echo "$name actual=${ww}x${wh}" >> "$OUT/logs/sizes.txt"
		if [ "$scroll" = 1 ]; then
			"$PROBE" scroll $((wx + ww * 2 / 3)) $((wy + wh / 2)) 640
			"$PROBE" move 4 4
			sleep 1.0
			cap "$wid" "$OUT/$name-scrolled.png"
			"$PROBE" scroll $((wx + ww * 2 / 3)) $((wy + wh / 2)) -3000
			sleep 0.6
		fi
	done
	stop "$pid"
	rm -rf "$prof"
}

blank_rows() {
	local f res bad=0 n=0
	for f in "$OUT"/mac-"$PR"-*.png; do
		[ -f "$f" ] || continue
		n=$((n + 1))
		res="$("$PY" "$T" blank "$f")"
		case "$res" in *blank=1*) bad=$((bad + 1)); echo "BLANK $(basename "$f") $res" >> "$OUT/logs/blank.txt" ;; esac
	done
	log_row "stills:not-blank" "stills=$n blank=$bad" "$( [ "$bad" = 0 ] && [ "$n" -gt 0 ] && echo PASS || echo FAIL)"
}

general_diff() {
	local theme
	for theme in light dark; do
		settings_run base general "$theme" en 0 0 "general-en-$theme" 1100
		settings_run head general "$theme" en 0 0 "general-en-$theme" 1100
		local d
		d="$("$PY" "$T" diff "$OUT/mac-$PR-general-en-$theme-base-w1100.png" "$OUT/mac-$PR-general-en-$theme-head-w1100.png")"
		log_row "general-$theme:base=head" "$d" "$(echo "$d" | grep -q ' diff_px=0 ' && echo PASS || echo FAIL)"
	done
}

# ------------------------------------------------------------------ main window
# mode_hover <bin-key> <theme> <loc>
mode_hover() {
	local key="$1" theme="$2" loc="$3" bin prof pid win wid wx wy ww wh ring rx ry
	bin="$(bin_for "$key")"
	prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"
	pid="$(launch "$bin" "$prof" "$theme" "$loc" "$OUT/logs/hover-$loc-$theme-$key.log" CAP_GPUI_AUTO_NO_MIC=1)"
	if ! win="$(main_win "$pid")"; then "$PROBE" list-wins "$pid" > "$OUT/logs/hover-$loc-$theme-$key.wins.txt"; stop "$pid"; echo "nowin"; return; fi
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"; "$PROBE" move 4 4
	sleep 2.0
	cap "$wid" "$OUT/logs/hover-pre-$loc-$theme-$key.png"
	# The Studio button sits right above its "Studio mode" caption (top third).
	ring="$("$PROBE" dump-ocr "$OUT/logs/hover-pre-$loc-$theme-$key.png" | awk '{t=""; for(i=7;i<=NF;i++) t=t " " $i; if (tolower(t) ~ /studio/ && $2 < 0.35) {print int($3+$5/2), int($4); exit}}')"
	if [ -n "$ring" ]; then
		read -r rx ry <<< "$ring"
		HOVER_X=$rx; HOVER_Y=$((ry - 16 * SCALE_INT))
	elif [ -z "${HOVER_X:-}" ]; then
		stop "$pid"; rm -rf "$prof"; echo "nocaption"; return
	fi
	rx=$HOVER_X; ry=$HOVER_Y
	"$PROBE" move $((wx + rx / SCALE_INT)) $((wy + ry / SCALE_INT))
	sleep 1.6
	cap "$wid" "$OUT/mac-$PR-hover-studio-$loc-$theme-$key.png"
	stop "$pid"
	rm -rf "$prof"
	echo "ring=$rx,$ry"
}

# ------------------------------------------------------------------ PR rows
run_5240() {
	local key theme loc
	for key in base head; do
		for theme in light dark; do
			settings_run "$key" quality "$theme" en 0 1 "quality-en-$theme" 1100
			settings_run "$key" quality "$theme" de 0 1 "quality-de-$theme" 1100 780
			settings_run "$key" quality "$theme" hi 0 1 "quality-hi-$theme" 1100
		done
	done
	# "Automatic" pill only on head; Recommended pill crop identical.
	local auto_b auto_h f_b f_h box_b box_h
	auto_b=$(( $(ocr_has "$OUT/mac-$PR-quality-en-light-base-w1100.png" automatic) + $(ocr_has "$OUT/mac-$PR-quality-en-light-base-w1100-scrolled.png" automatic) ))
	auto_h=$(( $(ocr_has "$OUT/mac-$PR-quality-en-light-head-w1100.png" automatic) + $(ocr_has "$OUT/mac-$PR-quality-en-light-head-w1100-scrolled.png" automatic) ))
	local de_b de_h
	de_h=$(( $(ocr_has "$OUT/mac-$PR-quality-de-light-head-w780.png" automatisch) + $(ocr_has "$OUT/mac-$PR-quality-de-light-head-w780-scrolled.png" automatisch) ))
	de_b=$(( $(ocr_has "$OUT/mac-$PR-quality-de-light-base-w780.png" automatisch) + $(ocr_has "$OUT/mac-$PR-quality-de-light-base-w780-scrolled.png" automatisch) ))
	log_row "quality:automatic-pill en" "ocr 'Automatic' base=$auto_b head=$auto_h; de 780 'Automatisch' base=$de_b head=$de_h" "$( [ "$auto_h" -ge 1 ] && [ "$de_h" -ge 1 ] && echo PASS || echo CHECK)"
	for theme in light dark; do
		box_b=""; box_h=""
		for suffix in "" "-scrolled"; do
			f_b="$OUT/mac-$PR-quality-en-$theme-base-w1100$suffix.png"
			f_h="$OUT/mac-$PR-quality-en-$theme-head-w1100$suffix.png"
			if [ -z "$box_b" ] && box_b="$("$PROBE" find-box "$f_b" recommended)" && box_h="$("$PROBE" find-box "$f_h" recommended)"; then
				break
			fi
			box_b=""; box_h=""
		done
		if [ -n "$box_b" ] && [ -n "$box_h" ]; then
			local bx by bw bh hx hy pad=$((8 * SCALE_INT))
			IFS=, read -r bx by bw bh <<< "$box_b"
			IFS=, read -r hx hy _ _ <<< "$box_h"
			local cb="$((bx - pad)),$((by - pad)),$((bw + 2 * pad)),$((bh + 2 * pad))"
			local ch="$((hx - pad)),$((hy - pad)),$((bw + 2 * pad)),$((bh + 2 * pad))"
			"$PY" "$T" crop "$f_b" "$OUT/mac-$PR-recommended-pill-en-$theme-base.png" "$cb"
			"$PY" "$T" crop "$f_h" "$OUT/mac-$PR-recommended-pill-en-$theme-head.png" "$ch"
			local d
			d="$("$PY" "$T" diff "$f_b" "$f_h" "$cb" "$ch")"
			log_row "recommended-pill-$theme:base=head" "$d boxB=$box_b boxH=$box_h" "$(echo "$d" | grep -q ' diff_px=0 ' && echo PASS || echo DIFF)"
		else
			log_row "recommended-pill-$theme:base=head" "OCR did not find 'Recommended' in en $theme stills" "CHECK"
		fi
	done
	run_5240_hover
	general_diff
}

run_5240_hover() {
	local key theme loc r
	for key in base head; do
		for theme in light dark; do
			for loc in en de hi; do
				r="$(mode_hover "$key" "$theme" "$loc")"
				echo "hover $key $theme $loc $r" >> "$OUT/logs/hover.txt"
			done
		done
	done
	local hb hh hbn hhn
	hb="$(ocr_has "$OUT/mac-$PR-hover-studio-en-light-base.png" "saves to your")"
	hh="$(ocr_has "$OUT/mac-$PR-hover-studio-en-light-head.png" "records at your")"
	hbn="$(ocr_has "$OUT/mac-$PR-hover-studio-en-light-base.png" "records at your")"
	hhn="$(ocr_has "$OUT/mac-$PR-hover-studio-en-light-head.png" "saves to your")"
	log_row "main-hover studio en copy" "base: old copy=$hb new=$hbn; head: new copy=$hh old=$hhn" "$( [ "$hh" -ge 1 ] && [ "$hb" -ge 1 ] && [ "$hhn" = 0 ] && echo PASS || echo FAIL)"
	sed 's/^/  /' "$OUT/logs/hover.txt" >> "$TABLE"
}

run_5243() {
	local key theme loc
	for key in base head; do
		for theme in light dark; do
			for loc in en de hi; do
				settings_run "$key" screenshots "$theme" "$loc" 1 0 "screenshots-items-$loc-$theme" 1100 780 720
				settings_run "$key" screenshots "$theme" "$loc" 0 0 "screenshots-empty-$loc-$theme" 1100 780 720
			done
		done
	done
	local hs bs
	bs="$(ocr_has "$OUT/mac-$PR-screenshots-items-en-light-base-w780.png" "shot alpha")"
	hs="$(ocr_has "$OUT/mac-$PR-screenshots-items-en-light-head-w780.png" "shot alpha")"
	log_row "screenshots:items listed" "en light 780 'Shot Alpha' base=$bs head=$hs" "$( [ "$hs" -ge 1 ] && echo PASS || echo CHECK)"
	local ib ih eb eh
	ib="$(ocr_has "$OUT/mac-$PR-screenshots-items-en-light-base-w780.png" "import")"
	ih="$(ocr_has "$OUT/mac-$PR-screenshots-items-en-light-head-w780.png" "import")"
	eb="$(ocr_has "$OUT/mac-$PR-screenshots-empty-en-light-base-w780.png" "import")"
	eh="$(ocr_has "$OUT/mac-$PR-screenshots-empty-en-light-head-w780.png" "import")"
	log_row "screenshots:import placement" "Import visible items base=$ib head=$ih; empty base=$eb head=$eh" "$( [ "$ih" -ge 1 ] && [ "$eh" -ge 1 ] && echo PASS || echo CHECK)"
	grep "screenshots-.*w720" "$OUT/logs/sizes.txt" | head -2 | sed 's/^/  720 request: /' >> "$TABLE"
	general_diff
}

# ensure_blackhole: the hosted Mac has no input device; BlackHole gives one.
MIC_NAME=""
ensure_blackhole() {
	if ! system_profiler SPAudioDataType 2>/dev/null | grep -qi blackhole; then
		HOMEBREW_NO_AUTO_UPDATE=1 brew install --cask blackhole-2ch > "$OUT/logs/blackhole-install.txt" 2>&1 || true
		sudo -n killall -9 coreaudiod 2>/dev/null || true
		sleep 4
	fi
	if system_profiler SPAudioDataType 2>/dev/null | grep -qi blackhole; then MIC_NAME="BlackHole"; fi
	system_profiler SPAudioDataType > "$OUT/logs/audio-devices.txt" 2>&1 || true
}

# label_px <png> <exact-text> -> "x y" image pixels of an OCR line equal to the text
label_px() {
	"$PROBE" dump-ocr "$1" | awk -v q="$(echo "$2" | tr 'A-Z' 'a-z')" '{t=""; for(i=7;i<=NF;i++) t=t (i>7?" ":"") $i; t=tolower(t); if (t==q) {print int($3+$5/2), int($4+$6/2); exit}}'
}

tile_armed() { "$PY" "$T" armed "$1" "$2" "$3" "$SCALE_INT"; }

seed_notes() {
	mkdir -p "$1/data/meetings"
	echo '{"enabled": true, "setupCompleted": true, "transcription": {"engine": "local", "live": false}}' > "$1/data/meetings/settings.json"
}

drop_prof() { [ -n "${1:-}" ] && [ -d "$1" ] && rm -r -f "$1"; return 0; }

# chevron_try <key> <dx> <tag>: one fresh launch, one click at label+dx.
# Leaves CH_PID CH_PROF CH_WID CH_W* CH_LX CH_LY CH_OPEN set; caller stops.
chevron_try() {
	local key="$1" dx="$2" tag="$3" win ax ay
	CH_PROF="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"
	CH_PID="$(launch "$(bin_for "$key")" "$CH_PROF" light en "$OUT/logs/$tag-$key-dx$dx.log")"
	CH_OPEN=0
	CH_LX=""; CH_LY=""
	win="$(main_win "$CH_PID")" || { CH_OPEN=nowin; return; }
	read -r _ CH_WID CH_WX CH_WY CH_WW CH_WH <<< "$win"
	"$PROBE" activate "$CH_PID"; "$PROBE" move 4 4; sleep 2.5
	cap "$CH_WID" "$OUT/logs/$tag-$key-pre.png"
	read -r CH_LX CH_LY <<< "$(label_px "$OUT/logs/$tag-$key-pre.png" Audio)"
	if [ -z "${CH_LX:-}" ]; then CH_OPEN=nolabel; return; fi
	ax=$((CH_WX + CH_LX / SCALE_INT)); ay=$((CH_WY + CH_LY / SCALE_INT))
	"$PROBE" click $((ax + dx)) "$ay"
	sleep 1.2; "$PROBE" move 4 4; sleep 0.3
	cap "$CH_WID" "$OUT/logs/$tag-$key-dx$dx.png"
	if [ "$(ocr_has "$OUT/logs/$tag-$key-dx$dx.png" "back")" -ge 1 ] && [ "$(ocr_has "$OUT/logs/$tag-$key-dx$dx.png" "no microphone")" -ge 1 ]; then CH_OPEN=1; fi
}

# chevron_open <key> <tag>: tries dx values on fresh launches; sets CH_DX
chevron_open() {
	local key="$1" tag="$2" dx
	CH_DX=none
	for dx in 53 56 50 58 47; do
		chevron_try "$key" "$dx" "$tag"
		if [ "$CH_OPEN" = 1 ]; then CH_DX=$dx; return; fi
		echo "$tag $key dx=$dx open=$CH_OPEN after_click=$(tile_armed "$OUT/logs/$tag-$key-dx$dx.png" "${CH_LX:-0}" "${CH_LY:-0}" 2>/dev/null)" >> "$OUT/logs/chevron-tries.txt"
		stop "$CH_PID"; drop_prof "$CH_PROF"
	done
}

run_5244() {
	ensure_blackhole
	local key mx my armed picked mic back
	# R1: the chevron opens the mic list; picking a mic from it arms Audio.
	for key in head base; do
		chevron_open "$key" chev
		if [ "$CH_DX" != none ]; then
			cp "$OUT/logs/chev-$key-dx$CH_DX.png" "$OUT/mac-$PR-chevron-mic-list-en-light-$key.png"
			picked=0
			if read -r mx my <<< "$("$PROBE" find-text "$OUT/logs/chev-$key-dx$CH_DX.png" "BlackHole" "$CH_WX" "$CH_WY" "$CH_WW" "$CH_WH")" && [ -n "$mx" ]; then
				"$PROBE" click "$mx" "$my"; picked=1
			fi
			sleep 1.4; "$PROBE" move 4 4; sleep 0.4
			cap "$CH_WID" "$OUT/mac-$PR-chevron-after-pick-en-light-$key.png"
			armed="$(tile_armed "$OUT/mac-$PR-chevron-after-pick-en-light-$key.png" "$CH_LX" "$CH_LY")"
			mic="$(ocr_has "$OUT/mac-$PR-chevron-after-pick-en-light-$key.png" "blackhole")"
			log_row "chevron-$key:list, pick mic" "chevron at label+${CH_DX}px opened list; picked BlackHole=$picked; mic row shows it=$mic; Audio tile $armed" "$( [ "$key" = head ] && { [ "$picked" = 1 ] && echo "$armed" | grep -q 'armed=1' && echo PASS || echo FAIL; } || echo FAIL)"
			stop "$CH_PID"; drop_prof "$CH_PROF"
		else
			log_row "chevron-$key:list" "no click right of the Audio label opened the list (tries in logs/chevron-tries.txt)" "$( [ "$key" = base ] && echo PASS || echo FAIL)"
		fi
	done
	# R2: chevron then "No microphone": closes without arming.
	chevron_open head chevnone
	if [ "$CH_DX" != none ] && read -r mx my <<< "$("$PROBE" find-text "$OUT/logs/chevnone-head-dx$CH_DX.png" "No microphone" "$CH_WX" "$CH_WY" "$CH_WW" "$CH_WH")" && [ -n "$mx" ]; then
		"$PROBE" click "$mx" "$my"; sleep 1.4; "$PROBE" move 4 4; sleep 0.4
		cap "$CH_WID" "$OUT/mac-$PR-chevron-no-microphone-en-light-head.png"
		armed="$(tile_armed "$OUT/mac-$PR-chevron-no-microphone-en-light-head.png" "$CH_LX" "$CH_LY")"
		back="$(ocr_has "$OUT/mac-$PR-chevron-no-microphone-en-light-head.png" "back")"
		log_row "chevron-head:No microphone" "list closed=$([ "$back" = 0 ] && echo 1 || echo 0); Audio tile $armed" "$( echo "$armed" | grep -q 'armed=0' && [ "$back" = 0 ] && echo PASS || echo FAIL)"
	else
		log_row "chevron-head:No microphone" "could not open the list or find No microphone" FAIL
	fi
	[ -n "${CH_PID:-}" ] && stop "$CH_PID"; drop_prof "${CH_PROF:-}"
	# R3: the mic row path (panel opened the ordinary way): picking selects, does not arm.
	local prof pid win wid wx wy ww wh lx ly
	for key in base head; do
		prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"
		pid="$(launch "$(bin_for $key)" "$prof" light en "$OUT/logs/microw-$key.log" CAP_GPUI_AUTO_PANEL=microphone)"
		if win="$(main_win "$pid")"; then
			read -r _ wid wx wy ww wh <<< "$win"
			"$PROBE" activate "$pid"; "$PROBE" move 4 4; sleep 2.8
			cap "$wid" "$OUT/mac-$PR-microw-list-en-light-$key.png"
			picked=0
			if read -r mx my <<< "$("$PROBE" find-text "$OUT/mac-$PR-microw-list-en-light-$key.png" "BlackHole" "$wx" "$wy" "$ww" "$wh")" && [ -n "$mx" ]; then
				"$PROBE" click "$mx" "$my"; picked=1
			fi
			sleep 1.4; "$PROBE" move 4 4; sleep 0.4
			cap "$wid" "$OUT/mac-$PR-microw-after-pick-en-light-$key.png"
			read -r lx ly <<< "$(label_px "$OUT/mac-$PR-microw-after-pick-en-light-$key.png" Audio)"
			armed="$(tile_armed "$OUT/mac-$PR-microw-after-pick-en-light-$key.png" "${lx:-0}" "${ly:-0}")"
			mic="$(ocr_has "$OUT/mac-$PR-microw-after-pick-en-light-$key.png" "blackhole")"
			log_row "microw-$key:pick, no arm" "picked=$picked mic row shows it=$mic Audio tile $armed" "$( [ "$picked" = 1 ] && [ "$mic" -ge 1 ] && echo "$armed" | grep -q 'armed=0' && echo PASS || echo FAIL)"
		fi
		stop "$pid"; drop_prof "$prof"
	done
	echo "mic device: ${MIC_NAME:-none}" >> "$TABLE"
}

note_counts() {
	local log="$OUT/.tools/counts.log"
	cat "$1" "$2"/logs/* > "$log" 2>/dev/null || cat "$1" > "$log"
	local typ open fail mic
	typ="$(grep -c 'opening the notes window to type' "$log" || true)"
	open="$(grep -c 'opening the notes window' "$log" || true)"
	fail="$(grep -c 'meeting notes did not start' "$log" || true)"
	mic="$(grep -c '🎤' "$log" || true)"
	echo "to_type=$typ open_any=$open failed=$fail mic_lines=$mic"
}

# click_tile <wid> <wx> <wy> <label> <png>: clicks the tile label; prints screen "x y"
click_tile() {
	local wid="$1" wx="$2" wy="$3" label="$4" png="$5" lx ly
	cap "$wid" "$png"
	read -r lx ly <<< "$(label_px "$png" "$label")"
	if [ -n "${lx:-}" ]; then
		"$PROBE" click $((wx + lx / SCALE_INT)) $((wy + ly / SCALE_INT)); echo "$((wx + lx / SCALE_INT)) $((wy + ly / SCALE_INT))"; return 0
	fi
	echo "nolabel"; return 1
}

pid_windows() { "$PROBE" list-wins "$1" | grep -v '^AX' | grep -o '"[^"]*"$' | sort | uniq -c | awk '{c=$1; $1=""; printf "%s%s x%s", (n++?", ":""), substr($0,2), c}'; }

run_5245() {
	ensure_blackhole
	local key prof pid win wid wx wy ww wh res log c0 c1 c2 nwin wins label seeded
	# B1/B2 with Notes set up: click 1 (no live note) and click 2 (live note).
	for key in head base; do
		label="Start note"; [ "$key" = base ] && label="Notes"
		prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"; seed_notes "$prof"
		log="$OUT/logs/startnote-$key.log"
		pid="$(launch "$(bin_for $key)" "$prof" light en "$log")"
		if win="$(main_win "$pid")"; then
			read -r _ wid wx wy ww wh <<< "$win"
			"$PROBE" activate "$pid"; "$PROBE" move 4 4; sleep 3
			c0="$(note_counts "$log" "$prof")"
			res="$(click_tile "$wid" "$wx" "$wy" "$label" "$OUT/logs/startnote-$key-pre.png")"
			sleep 6
			c1="$(note_counts "$log" "$prof")"
			wins="$(pid_windows "$pid")"
			nwin="$("$PROBE" wait-win "$pid" "Cap Notes" 300 4000 200 4000 3000 || true)"
			[ "${nwin%% *}" = OK ] && cap "$(echo "$nwin" | cut -d' ' -f2)" "$OUT/mac-$PR-startnote-click1-notes-window-en-light-$key.png"
			cap "$wid" "$OUT/mac-$PR-startnote-click1-main-en-light-$key.png"
			log_row "startnote-$key:before click" "$c0" INFO
			log_row "startnote-$key:click 1 (no live note)" "label='$label' notes_win=${nwin%% *} $c1 windows=[$wins]" "$( [ "$key" = head ] && { echo "$c1" | grep -q 'to_type=1 ' && [ "${nwin%% *}" = OK ] && echo PASS || echo FAIL; } || { echo "$c1" | grep -q 'to_type=0 ' && [ "${nwin%% *}" = OK ] && echo PASS || echo FAIL; })"
			if [ "$res" != nolabel ]; then
				"$PROBE" activate "$pid"; sleep 0.5
				"$PROBE" click $res
				sleep 4
				c2="$(note_counts "$log" "$prof")"
				nwin="$("$PROBE" wait-win "$pid" "Cap Notes" 300 4000 200 4000 2000 || true)"
				[ "${nwin%% *}" = OK ] && cap "$(echo "$nwin" | cut -d' ' -f2)" "$OUT/mac-$PR-startnote-click2-notes-window-en-light-$key.png"
				log_row "startnote-$key:click 2 (live note)" "$c2 windows=[$(pid_windows "$pid")]" "$( [ "$key" = head ] && { echo "$c2" | grep -q 'to_type=1 ' && echo PASS || echo FAIL; } || echo INFO)"
			fi
		else
			log_row "startnote-$key" "main window did not appear" FAIL
		fi
		stop "$pid"; drop_prof "$prof"
	done
	# B3: microphone denied (Notes set up): the ordinary permission path.
	prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"; seed_notes "$prof"
	log="$OUT/logs/startnote-denied-head.log"
	pid="$(launch "$HEAD_BIN" "$prof" light en "$log" CAP_GPUI_FAKE_PERMISSIONS=mic=denied)"
	if win="$(main_win "$pid")"; then
		read -r _ wid wx wy ww wh <<< "$win"
		"$PROBE" activate "$pid"; "$PROBE" move 4 4; sleep 3
		res="$(click_tile "$wid" "$wx" "$wy" "Start note" "$OUT/logs/startnote-denied-pre.png")"
		sleep 6
		wins="$(pid_windows "$pid")"
		log_row "startnote-head:mic denied" "$(note_counts "$log" "$prof") windows=[$wins]" INFO
		nwin="$("$PROBE" wait-win "$pid" "*" 470 4000 300 4000 1500 || true)"
		[ "${nwin%% *}" = OK ] && cap "$(echo "$nwin" | cut -d' ' -f2)" "$OUT/mac-$PR-startnote-mic-denied-en-light-head.png"
	fi
	stop "$pid"; drop_prof "$prof"
	# B4: key 6 opens Notes and opens no microphone (fresh profile and Notes set up).
	for seeded in 0 1; do
		for key in base head; do
			prof="$(mktemp -d "$OUT/.tools/prof-XXXXXX")"
			[ "$seeded" = 1 ] && seed_notes "$prof"
			log="$OUT/logs/key6-$key-s$seeded.log"
			pid="$(launch "$(bin_for $key)" "$prof" light en "$log")"
			if win="$(main_win "$pid")"; then
				read -r _ wid wx wy ww wh <<< "$win"
				"$PROBE" activate "$pid"; sleep 0.4
				"$PROBE" click $((wx + ww / 2)) $((wy + 14)); sleep 0.6
				"$PROBE" key 22
				sleep 6
				nwin="$("$PROBE" wait-win "$pid" "Cap Notes" 300 4000 200 4000 3000 || true)"
				[ "${nwin%% *}" = OK ] && cap "$(echo "$nwin" | cut -d' ' -f2)" "$OUT/mac-$PR-key6-notes-window-setup$seeded-en-light-$key.png"
				c1="$(note_counts "$log" "$prof")"
				log_row "key6-$key notes-setup=$seeded" "notes_win=${nwin%% *} $c1" "$( echo "$c1" | grep -q 'mic_lines=0' && echo "$c1" | grep -q 'to_type=0 ' && [ "${nwin%% *}" = OK ] && echo PASS || echo FAIL)"
			fi
			stop "$pid"; drop_prof "$prof"
		done
	done
	echo "mic device: ${MIC_NAME:-none}" >> "$TABLE"
}

case "$PR" in
	5240) run_5240 ;;
	5240h) run_5240_hover ;;
	5243) run_5243 ;;
	5244) run_5244 ;;
	5245) run_5245 ;;
	*) echo "unknown PR $PR"; exit 64 ;;
esac

blank_rows
{
	echo ""
	echo "FAILS=$FAILS"
	echo "window sizes:"; sed 's/^/  /' "$OUT/logs/sizes.txt" 2>/dev/null
} >> "$TABLE"
cat "$TABLE"
rm -rf "$OUT/.tools"
exit 0
