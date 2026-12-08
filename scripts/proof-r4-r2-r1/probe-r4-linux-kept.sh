#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 4 ]; then
	echo "Usage: $0 <base-bin> <head-bin> <libs-dir> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$1"
HEAD_BIN="$2"
LIBS_DIR="$3"
OUT_DIR="$4"

mkdir -p "$OUT_DIR" "$OUT_DIR/logs" "$OUT_DIR/tools"

openbox &
OB_PID=$!
sleep 1.0
xsetroot -solid "#2b3a4a" 2>/dev/null || true

cleanup() {
	kill "$OB_PID" 2>/dev/null || true
}
trap cleanup EXIT

SEED_WALL="$OUT_DIR/tools/r4-wallpaper.jpg"
convert -size 640x360 xc:"#285aa0" "$SEED_WALL"

cap_count() {
	find "$1/recordings" -maxdepth 1 -name '*.cap' 2>/dev/null | wc -l | tr -d ' '
}

cap_names() {
	local names
	names="$(find "$1/recordings" -maxdepth 1 -name '*.cap' -exec basename {} \; 2>/dev/null | sort | paste -sd ',' -)"
	echo "${names:-none}"
}

read_pretty_name() {
	python3 - "$1/recordings" <<'PY'
import glob, json, os, sys
caps = sorted(glob.glob(os.path.join(sys.argv[1], "*.cap")))
if not caps:
    print("none")
else:
    p = os.path.join(caps[0], "recording-meta.json")
    try:
        print(json.load(open(p)).get("pretty_name", "?"))
    except Exception as exc:
        print(f"err:{exc}")
PY
}

read_project_summary() {
	python3 - "$1/recordings" <<'PY'
import glob, json, os, sys
caps = sorted(glob.glob(os.path.join(sys.argv[1], "*.cap")))
if not caps:
    print("0 none 0")
    sys.exit(0)
p = os.path.join(caps[0], "project-config.json")
if not os.path.exists(p):
    print("0 missing 0")
    sys.exit(0)
cfg = json.load(open(p))
texts = len((cfg.get("timeline") or {}).get("textSegments") or [])
src = ((cfg.get("background") or {}).get("source") or {})
bg_type = str(src.get("type") or "none")
bg_changed = 1 if (bg_type == "wallpaper" and bool(src.get("path"))) else 0
print(f"{texts} {bg_type} {bg_changed}")
PY
}

xwin_client_geom() {
	local wid="$1"
	xwininfo -id "$wid" | awk '
		/Absolute upper-left X:/ { x=$4 }
		/Absolute upper-left Y:/ { y=$4 }
		/Width:/ { w=$2 }
		/Height:/ { h=$2 }
		END { print x, y, w, h }
	'
}

wait_editor_win() {
	local wid=""
	for _ in $(seq 1 60); do
		wid="$(xdotool search --name "Cap Editor" 2>/dev/null | head -n 1 || true)"
		if [ -n "$wid" ]; then
			echo "$wid"
			return 0
		fi
		sleep 0.25
	done
	return 1
}

wait_main_win() {
	local pid="$1"
	local wid=""
	for _ in $(seq 1 60); do
		wid="$(xdotool search --pid "$pid" 2>/dev/null | head -n 1 || true)"
		if [ -n "$wid" ]; then
			echo "$wid"
			return 0
		fi
		sleep 0.25
	done
	return 1
}

locate_untitled_ocr() {
	local wid="$1" ex="$2" ey="$3" ew="$4" eh="$5" strip_png="$6"
	import -window "$wid" "$strip_png.full.png"
	local crop_h=80
	[ "$eh" -lt 80 ] && crop_h="$eh"
	convert "$strip_png.full.png" -crop "${ew}x${crop_h}+0+0" +repage -resize 200% "$strip_png"
	local tsv="$strip_png.tsv"
	if tesseract "$strip_png" "${tsv%.tsv}" --psm 6 tsv >/dev/null 2>&1; then
		local hit
		hit="$(python3 - "$tsv" "$ex" "$ey" <<'PY'
import csv, sys
tsv_path, ex, ey = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
with open(tsv_path, newline="", encoding="utf-8", errors="ignore") as f:
    reader = csv.DictReader(f, delimiter="\t")
    for row in reader:
        txt = (row.get("text") or "").strip().lower()
        if "untitled" in txt:
            l = int(row["left"])
            t = int(row["top"])
            w = int(row["width"])
            h = int(row["height"])
            cx = ex + int((l + w / 2.0) / 2.0)
            cy = ey + int((t + h / 2.0) / 2.0)
            print(f"tesseract {cx} {cy}")
            sys.exit(0)
sys.exit(1)
PY
)" && { echo "$hit"; return 0; }
	fi
	echo "fallback $((ex + 120)) $((ey + 26))"
}

start_cap() {
	local bin="$1" prof="$2" logfile="$3"
	shift 3
	mkdir -p "$prof/recordings" "$prof/logs"
	printf '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"dark","uiLanguage":"en"}}\n' > "$prof/store"
	env \
		LD_LIBRARY_PATH="$LIBS_DIR${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" \
		CAP_GPUI_APP_DATA_DIR="$prof" \
		CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
		CAP_GPUI_LOG_DIR="$prof/logs" \
		CAP_GPUI_TAURI_STORE="$prof/store" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE=en \
		RUST_LOG=cap_gpui=info \
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	echo "$!"
}

stop_cap() {
	local pid="$1"
	kill "$pid" 2>/dev/null || true
	sleep 0.4
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

TABLE="$OUT_DIR/r4-linux-kept-table.txt"
{
	printf "| %-6s | %-20s | %-52s | %-52s |\n" "build" "row" "before_close" "after_close"
	printf "|--------|----------------------|------------------------------------------------------|------------------------------------------------------|\n"
} > "$TABLE"

log_row() {
	printf "| %-6s | %-20s | %-52s | %-52s |\n" "$1" "$2" "$3" "$4" | tee -a "$TABLE"
}

FAILURES=0

for entry in "base|$BASE_BIN" "head|$HEAD_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"

	prof="$(mktemp -d "$OUT_DIR/prof-r2-${label}-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r2-${label}.log" "CAP_GPUI_AUTO_ADD_TRACK=text")"
	mwin="$(wait_main_win "$pid")"
	read -r mx my mw mh <<< "$(xwin_client_geom "$mwin")"
	xdotool mousemove "$((mx + mw - 42))" "$((my + 18))" click 1
	ewin="$(wait_editor_win)"
	sleep 3.5
	open_cnt="$(cap_count "$prof")"
	read -r text_cnt _ _ <<< "$(read_project_summary "$prof")"
	import -window "$ewin" "$OUT_DIR/r4-linux-text-${label}-before.png" || true
	wmctrl -i -c "$ewin" || xdotool windowclose "$ewin" || true
	sleep 2.5
	after_cnt="$(cap_count "$prof")"
	log_row "$label" "row2:add-text" "open=$open_cnt textSegments=$text_cnt" "after_count=$after_cnt ($(cap_names "$prof"))"
	if [ "$open_cnt" != "1" ] || [ "$text_cnt" -lt 1 ] || [ "$after_cnt" != "1" ]; then
		FAILURES=$((FAILURES + 1))
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	prof="$(mktemp -d "$OUT_DIR/prof-r3-${label}-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r3-${label}.log")"
	mwin="$(wait_main_win "$pid")"
	read -r mx my mw mh <<< "$(xwin_client_geom "$mwin")"
	xdotool mousemove "$((mx + mw - 42))" "$((my + 18))" click 1
	ewin="$(wait_editor_win)"
	sleep 2.2
	open_cnt="$(cap_count "$prof")"
	xdotool windowactivate --sync "$ewin" || true
	sleep 0.3
	read -r ex ey ew eh <<< "$(xwin_client_geom "$ewin")"
	read -r ocr_src tx ty <<< "$(locate_untitled_ocr "$ewin" "$ex" "$ey" "$ew" "$eh" "$OUT_DIR/tools/linux-strip-${label}.png")"
	xdotool mousemove "$tx" "$ty" click 1
	sleep 0.25
	xdotool key --clearmodifiers ctrl+a
	sleep 0.15
	xdotool type --clearmodifiers --delay 25 "Renamed Demo Project"
	sleep 0.2
	xdotool key --clearmodifiers Return
	sleep 1.1
	before_name="$(read_pretty_name "$prof")"
	if [ "$before_name" != "Renamed Demo Project" ]; then
		ocr_src="${ocr_src}+retry"
		xdotool windowactivate --sync "$ewin" || true
		sleep 0.2
		xdotool mousemove "$((ex + 120))" "$((ey + 26))" click --repeat 2 1
		sleep 0.25
		xdotool key --clearmodifiers ctrl+a
		sleep 0.15
		xdotool type --clearmodifiers --delay 25 "Renamed Demo Project"
		sleep 0.2
		xdotool key --clearmodifiers Return
		sleep 1.1
		before_name="$(read_pretty_name "$prof")"
	fi
	import -window "$ewin" "$OUT_DIR/r4-linux-rename-${label}-before.png" || true
	wmctrl -i -c "$ewin" || xdotool windowclose "$ewin" || true
	sleep 2.5
	after_cnt="$(cap_count "$prof")"
	after_name="$(read_pretty_name "$prof")"
	log_row "$label" "row3:real-rename" "open=$open_cnt ocr=$ocr_src before='$before_name'" "after_count=$after_cnt after='$after_name'"
	if [ "$open_cnt" != "1" ] || [ "$before_name" != "Renamed Demo Project" ] || [ "$after_cnt" != "1" ] || [ "$after_name" != "Renamed Demo Project" ]; then
		FAILURES=$((FAILURES + 1))
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-XXXXXX")"
	mkdir -p "$prof/xdg-config"
	cat <<INI > "$prof/xdg-config/plasma-org.kde.plasma.desktop-appletsrc"
[Containments][1][Wallpaper][org.kde.image][General]
Image=file://$SEED_WALL
INI
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}.log" "XDG_CURRENT_DESKTOP=KDE" "XDG_CONFIG_HOME=$prof/xdg-config" "CAP_GPUI_AUTO_DESKTOP_BACKGROUND=1")"
	mwin="$(wait_main_win "$pid")"
	read -r mx my mw mh <<< "$(xwin_client_geom "$mwin")"
	xdotool mousemove "$((mx + mw - 42))" "$((my + 18))" click 1
	ewin="$(wait_editor_win)"
	sleep 3.5
	open_cnt="$(cap_count "$prof")"
	read -r _ bg_type bg_changed <<< "$(read_project_summary "$prof")"
	import -window "$ewin" "$OUT_DIR/r4-linux-bg-${label}-before.png" || true
	wmctrl -i -c "$ewin" || xdotool windowclose "$ewin" || true
	sleep 2.5
	after_cnt="$(cap_count "$prof")"
	log_row "$label" "row4:bg-only" "open=$open_cnt bgType=$bg_type changed=$bg_changed" "after_count=$after_cnt ($(cap_names "$prof"))"
	if [ "$open_cnt" != "1" ] || [ "$bg_changed" != "1" ] || [ "$after_cnt" != "1" ]; then
		FAILURES=$((FAILURES + 1))
	fi
	stop_cap "$pid"
	rm -rf "$prof"
done

echo ""
cat "$TABLE"
echo "FAILURES=$FAILURES"
exit "$FAILURES"
