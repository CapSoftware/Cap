# Shared helpers for the round 3 macOS probes. Sourced, not run.
# Needs: PROBE (compiled capprobe), PY (python with Pillow), SCRIPTS, OUT.

SERVER_URL="http://127.0.0.1:9"
ACTIVE_PIDS=()
HELPER_PIDS=()

cleanup_all() {
	for p in "${ACTIVE_PIDS[@]:-}" "${HELPER_PIDS[@]:-}"; do
		if [ -n "$p" ] && kill -0 "$p" 2>/dev/null; then
			kill "$p" 2>/dev/null || true
			sleep 0.2
			kill -9 "$p" 2>/dev/null || true
		fi
	done
}
trap cleanup_all EXIT

screen_wh() { "$PROBE" screen | awk '{print $1" "$2}'; }
display_count() { "$PROBE" screen | sed -n 's/.*displays=\([0-9]*\).*/\1/p'; }

backdrop_up() {
	# backdrop_up <png path or #hex>
	backdrop_down
	"$PROBE" backdrop "$1" > "$OUT/logs/backdrop.log" 2>&1 &
	BACKDROP_PID=$!
	HELPER_PIDS+=("$BACKDROP_PID")
	sleep 1.2
}
backdrop_down() {
	if [ -n "${BACKDROP_PID:-}" ] && kill -0 "$BACKDROP_PID" 2>/dev/null; then
		kill "$BACKDROP_PID" 2>/dev/null || true
		wait "$BACKDROP_PID" 2>/dev/null || true
	fi
	BACKDROP_PID=""
}

target_up() {
	# target_up <title> <x> <y> <w> <h> <hex>
	target_down
	"$PROBE" target "$1" "$2" "$3" "$4" "$5" "$6" > "$OUT/logs/target.log" 2>&1 &
	TARGET_PID=$!
	HELPER_PIDS+=("$TARGET_PID")
	"$PROBE" wait-title "$1" 8000 > /dev/null || echo "target window '$1' did not show" >&2
	sleep 0.4
}
target_down() {
	if [ -n "${TARGET_PID:-}" ] && kill -0 "$TARGET_PID" 2>/dev/null; then
		kill "$TARGET_PID" 2>/dev/null || true
		wait "$TARGET_PID" 2>/dev/null || true
	fi
	TARGET_PID=""
}

dyld_for() {
	local dir parent
	dir="$(dirname "$1")"
	parent="$(dirname "$dir")"
	DYLD_FW="$dir/Frameworks:$parent/Frameworks"
	DYLD_LIB="$dir/Frameworks/Spacedrive.framework/Libraries:$parent/Frameworks/Spacedrive.framework/Libraries"
}

# write_store <profile> <theme> <lang> <mode> <extra general json> <extra top-level json>
# serverUrl is always the dead local port so nothing reaches a real server.
write_store() {
	local prof="$1" theme="$2" lang="$3" mode="$4" general_extra="${5:-}" top_extra="${6:-}"
	mkdir -p "$prof/data" "$prof/recordings" "$prof/logs"
	cat > "$prof/data/store" <<JSON
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"serverUrl":"$SERVER_URL","theme":"$theme","uiLanguage":"$lang"${general_extra:+,$general_extra}},"recording_settings":{"mode":"$mode"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"hotkeys":{"hotkeys":{"screenshotAllInOne":{"code":"KeyQ","meta":false,"ctrl":true,"alt":true,"shift":true},"stopRecording":{"code":"KeyS","meta":false,"ctrl":true,"alt":true,"shift":true}}}${top_extra:+,$top_extra}}
JSON
	if ! grep -q "\"serverUrl\":\"$SERVER_URL\"" "$prof/data/store"; then
		echo "store missing serverUrl" >&2
		exit 1
	fi
}

# start_cap <bin> <profile> <log> [ENV=VAL ...] -> sets CAP_PID
start_cap() {
	local bin="$1" prof="$2" log="$3"
	shift 3
	dyld_for "$bin"
	local lang
	lang="$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["general_settings"]["uiLanguage"])' "$prof/data/store")"
	env \
		DYLD_FRAMEWORK_PATH="$DYLD_FW" \
		DYLD_LIBRARY_PATH="$DYLD_LIB" \
		CAP_GPUI_APP_DATA_DIR="$prof/data" \
		CAP_GPUI_TAURI_STORE="$prof/data/store" \
		CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
		CAP_GPUI_LOG_DIR="$prof/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_LOCALE="$lang" \
		RUST_LOG="cap_gpui=info,cap_recording=info" \
		"$@" \
		"$bin" > "$log" 2>&1 < /dev/null &
	CAP_PID=$!
	ACTIVE_PIDS+=("$CAP_PID")
}

stop_cap() {
	local pid="${1:-$CAP_PID}"
	[ -n "$pid" ] || return 0
	kill -0 "$pid" 2>/dev/null || return 0
	kill "$pid" 2>/dev/null || true
	for _ in $(seq 1 20); do
		kill -0 "$pid" 2>/dev/null || break
		sleep 0.2
	done
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

shot() { /usr/sbin/screencapture -x -o "$1"; }
park_mouse() { "$PROBE" move "$1" "$2"; }

cap_count() { find "$1/recordings" "$1/data/screenshots" -maxdepth 1 -name '*.cap' 2>/dev/null | wc -l | tr -d ' '; }
png_count() { find "$1/recordings" "$1/data/screenshots" -name '*.png' -not -name '*thumb*' 2>/dev/null | wc -l | tr -d ' '; }
newest_png() { find "$1/recordings" "$1/data/screenshots" -name '*.png' -not -name '*thumb*' -print0 2>/dev/null | xargs -0 ls -t 2>/dev/null | head -1; }

cap_kinds() {
	python3 "$SCRIPTS/capmeta.py" "$1/recordings" "$1/data/screenshots"
}

# Lines from the app log that say which mode a start used.
start_lines() {
	grep -E -i 'taking a screenshot|screenshot captured|screenshot capture failed|unavailable|Quick Capture records|All-In-One opened|start(ing)? (a )?recording|recording started|studio recording|instant recording|mode=|refusing unavailable|sign.?in|countdown|screenshot (saved|taken)|take_screenshot|too small' "$1" 2>/dev/null \
		| grep -v -i -E 'hotkey|grab starting|overlays open|window list ready|sound' | sed -E 's/\x1b\[[0-9;]*m//g' | cut -c1-220 | tail -n "${2:-8}"
}

header_block() {
	# header_block <label> : proof header from the build stamp files.
	local label="$1"
	echo "### proof header ($label)"
	echo "- runner hostname: $(hostname)"
	echo "- probe commit HEAD: $(git -C "$GITHUB_WORKSPACE" rev-parse HEAD 2>/dev/null || echo n/a)"
	for k in base head; do
		if [ -f "$STAMPS/$k.txt" ]; then
			sed 's/^/- /' "$STAMPS/$k.txt"
		fi
	done
	echo
}

# OCR helpers over a fresh full-screen still.
ocr_find() {
	# ocr_find <png> <needle> [x y w h] -> "cx cy w h text" of the shortest line containing it
	"$PROBE" ocr "$@" 2>/dev/null | awk '{ line=$0; t=""; for(i=5;i<=NF;i++) t=t (i>5?" ":"") $i; print length(t) "\t" line }' | sort -n | head -1 | cut -f2-
}
