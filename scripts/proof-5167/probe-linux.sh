#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 5 ]; then
	echo "Usage: $0 <base-bin> <head-bin> <libs-dir> <scripts-dir> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$1"
HEAD_BIN="$2"
LIBS_DIR="$3"
SCRIPTS_DIR="$4"
OUT_DIR="$5"
PYTHON_BIN="${PYTHON_BIN:-python3}"

mkdir -p "$OUT_DIR" "$OUT_DIR/logs" "$OUT_DIR/.tools"

openbox &
OB_PID=$!
sleep 1.0
xsetroot -solid "#2b3a4a" 2>/dev/null || true

ACTIVE_PIDS=()
cleanup() {
	for p in "${ACTIVE_PIDS[@]:-}"; do
		if [ -n "$p" ] && kill -0 "$p" 2>/dev/null; then
			kill "$p" 2>/dev/null || true
			sleep 0.3
			kill -9 "$p" 2>/dev/null || true
		fi
	done
	kill "$OB_PID" 2>/dev/null || true
}
trap cleanup EXIT

ASSETS_DIR="$OUT_DIR/.tools/assets"
SHARED_REC="$OUT_DIR/.tools/shared-recordings"
SHARED_SHOTS="$OUT_DIR/.tools/shared-screenshots"

"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-assets "$ASSETS_DIR"
"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-recordings "$SHARED_REC" "$ASSETS_DIR"
"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-screenshots "$SHARED_SHOTS" "$ASSETS_DIR"

xwin_geom() {
	local wid="$1"
	xwininfo -id "$wid" 2>/dev/null | awk '
		/Absolute upper-left X:/ { x=$4 }
		/Absolute upper-left Y:/ { y=$4 }
		/Width:/ { w=$2 }
		/Height:/ { h=$2 }
		END { print x, y, w, h }
	'
}

wait_library_win() {
	local pid="$1" wid="" cand="" w="" h=""
	for _ in $(seq 1 80); do
		wid="$(xdotool search --pid "$pid" --name "Cap Library" 2>/dev/null | head -n 1 || true)"
		if [ -n "$wid" ]; then
			read -r _ _ w h <<< "$(xwin_geom "$wid")"
			if [ "${w:-0}" -ge 450 ] && [ "${h:-0}" -ge 300 ]; then
				echo "$wid"
				return 0
			fi
		fi
		for cand in $(xdotool search --pid "$pid" 2>/dev/null || true); do
			read -r _ _ w h <<< "$(xwin_geom "$cand")"
			if [ "${w:-0}" -ge 500 ] && [ "${h:-0}" -ge 350 ]; then
				echo "$cand"
				return 0
			fi
		done
		sleep 0.25
	done
	return 1
}

stop_cap() {
	local pid="$1"
	kill "$pid" 2>/dev/null || true
	sleep 0.4
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

TABLE="$OUT_DIR/linux-5167-table.txt"
{
	echo "PR #5167 Linux Real-App Proof"
	echo "base=c939bae17a5a3112cdae01b441b3355e29360bee head=c54066aca64f9dde091f7f4bdd6685160737ee52"
	echo ""
	printf "| %-24s | %-68s | %-10s |\n" "capture_or_check" "details" "status"
	printf "|--------------------------|----------------------------------------------------------------------|------------|\n"
} > "$TABLE"

log_row() {
	printf "| %-24s | %-68s | %-10s |\n" "$1" "$2" "$3" | tee -a "$TABLE"
}

get_metric() {
	local summary="$1" key="$2"
	echo "$summary" | tr ' ' '\n' | awk -F= -v k="$key" '$1 == k { print $2; exit }'
}

capture_linux() {
	local bin="$1" page="$2" layout="$3" use_seed="$4" inc_rec="$5" inc_shots="$6" out_png="$7" tag="$8"
	local prof logfile pid wid wx wy ww wh
	prof="$(mktemp -d "$OUT_DIR/prof-${tag}-XXXXXX")"
	logfile="$OUT_DIR/logs/${tag}.log"
	mkdir -p "$prof/data" "$prof/logs"
	if [ "$inc_rec" = "1" ]; then
		ln -sfn "$SHARED_REC" "$prof/recordings"
	else
		mkdir -p "$prof/recordings"
	fi
	if [ "$inc_shots" = "1" ]; then
		ln -sfn "$SHARED_SHOTS" "$prof/data/screenshots"
	else
		mkdir -p "$prof/data/screenshots"
	fi
	cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"light","uiLanguage":"en"},"libraryWindow":{"layout":"$layout"}}
JSON
	local extra_env=()
	if [ "$use_seed" = "1" ]; then
		extra_env+=("CAP_GPUI_LIBRARY_SEED=2" "CAP_GPUI_LIBRARY_SEED_IMAGES=$ASSETS_DIR/seed")
	fi
	env \
		LD_LIBRARY_PATH="$LIBS_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
		CAP_GPUI_APP_DATA_DIR="$prof/data" \
		CAP_GPUI_TAURI_STORE="$prof/data/store" \
		CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
		CAP_GPUI_LOG_DIR="$prof/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE=en \
		CAP_GPUI_AUTO_LIBRARY="$page" \
		CAP_GPUI_LIBRARY_LAYOUT="$layout" \
		RUST_LOG=cap_gpui=info \
		"${extra_env[@]}" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	pid=$!
	ACTIVE_PIDS+=("$pid")

	wid="$(wait_library_win "$pid")"
	sleep 1.2
	xdotool windowactivate --sync "$wid" 2>/dev/null || true
	wmctrl -i -r "$wid" -b remove,maximized_vert,maximized_horz 2>/dev/null || true
	xdotool windowmove --sync "$wid" 80 40 2>/dev/null || true
	xdotool windowsize --sync "$wid" 1040 700 2>/dev/null || true
	sleep 1.8
	xdotool mousemove 10 10 2>/dev/null || true
	sleep 0.35
	read -r wx wy ww wh <<< "$(xwin_geom "$wid")"
	import -window "$wid" "$out_png"
	log_row "$tag" "win=${ww}x${wh} pos=${wx},${wy} file=$(basename "$out_png")" "OK"

	stop_cap "$pid"
	rm -rf "$prof"
}

capture_linux "$HEAD_BIN" recordings  magazine 1 1 0 "$OUT_DIR/linux-rec-tile-head.png"   "linux-rec-tile-head"
capture_linux "$HEAD_BIN" recordings  list     1 1 0 "$OUT_DIR/linux-rec-list-head.png"   "linux-rec-list-head"
capture_linux "$BASE_BIN" screenshots magazine 0 0 1 "$OUT_DIR/linux-shots-tile-base.png" "linux-shots-tile-base"
capture_linux "$HEAD_BIN" screenshots magazine 0 0 1 "$OUT_DIR/linux-shots-tile-head.png" "linux-shots-tile-head"
capture_linux "$BASE_BIN" screenshots list     0 0 1 "$OUT_DIR/linux-shots-list-base.png" "linux-shots-list-base"
capture_linux "$HEAD_BIN" screenshots list     0 0 1 "$OUT_DIR/linux-shots-list-head.png" "linux-shots-list-head"

diff_tile="$("$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" diff-pngs "$OUT_DIR/linux-shots-tile-base.png" "$OUT_DIR/linux-shots-tile-head.png")"
diff_list="$("$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" diff-pngs "$OUT_DIR/linux-shots-list-base.png" "$OUT_DIR/linux-shots-list-head.png")"

tile_status="PASS"
if [ "$(get_metric "$diff_tile" diff_px)" != "0" ]; then
	tile_status="DIFF"
fi
list_status="PASS"
if [ "$(get_metric "$diff_list" diff_px)" != "0" ]; then
	list_status="DIFF"
fi

log_row "shots-tile-diff" "$diff_tile" "$tile_status"
log_row "shots-list-diff" "$diff_list" "$list_status"

{
	echo ""
	echo "RAW_DIFF_TILE: $diff_tile"
	echo "RAW_DIFF_LIST: $diff_list"
} >> "$TABLE"

echo ""
cat "$TABLE"
ls -la "$OUT_DIR"
