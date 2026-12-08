#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 5 ]; then
	echo "Usage: $0 <base-bin> <pr-a-bin> <pr-b-bin> <pr-c-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
PR_A_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
PR_B_BIN="$(cd "$(dirname "$3")" && pwd)/$(basename "$3")"
PR_C_BIN="$(cd "$(dirname "$4")" && pwd)/$(basename "$4")"
OUT_DIR="$5"

mkdir -p "$OUT_DIR" "$OUT_DIR/.tools" "$OUT_DIR/logs"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

PROBE="$OUT_DIR/.tools/cap_probe"
PROBE_SRC="$OUT_DIR/.tools/cap_probe.swift"

cat <<'SWIFT' > "$PROBE_SRC"
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func pauseMs(_ ms: Double) { usleep(UInt32(max(0.0, ms) * 1000.0)) }

func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { return }
    ev.flags = flags
    ev.post(tap: tap)
}

struct WinInfo {
    let wid: Int
    let pid: Int32
    let layer: Int
    let name: String
    let x: Double
    let y: Double
    let w: Double
    let h: Double
}

func allWindows() -> [WinInfo] {
    let raw = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
    return raw.map { w in
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        return WinInfo(
            wid: w[kCGWindowNumber as String] as? Int ?? 0,
            pid: Int32(w[kCGWindowOwnerPID as String] as? Int ?? 0),
            layer: w[kCGWindowLayer as String] as? Int ?? 0,
            name: w[kCGWindowName as String] as? String ?? "",
            x: b["X"] as? Double ?? Double(b["X"] as? Int ?? 0),
            y: b["Y"] as? Double ?? Double(b["Y"] as? Int ?? 0),
            w: b["Width"] as? Double ?? Double(b["Width"] as? Int ?? 0),
            h: b["Height"] as? Double ?? Double(b["Height"] as? Int ?? 0)
        )
    }
}

func matches(_ w: WinInfo, pid: Int32, kind: String) -> Bool {
    guard w.pid == pid else { return false }
    if kind.hasPrefix("title:") {
        let target = String(kind.dropFirst("title:".count))
        return w.name == target && w.w >= 50 && w.h >= 50
    }
    switch kind {
    case "main":
        return w.name.isEmpty && w.w >= 340 && w.w <= 390 && w.h >= 240 && w.layer >= 0 && w.layer < 25
    case "onboarding":
        return w.w >= 820 && w.h >= 640 && w.layer == 0
    case "controls":
        return w.name.isEmpty && w.w >= 330 && w.w <= 420 && w.h >= 48 && w.h <= 170 && w.layer >= 0 && w.layer < 25
    default:
        return false
    }
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    let pid = Int32(args[1])!
    let kind = args[2]
    let timeoutMs = Double(args[3]) ?? 12000.0
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        if let w = allWindows().first(where: { matches($0, pid: pid, kind: kind) }) {
            print("OK \(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h))")
            exit(0)
        }
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
        if elapsed >= timeoutMs {
            print("TIMEOUT")
            exit(1)
        }
        pauseMs(40)
    }

case "activate":
    let pid = Int32(args[1])!
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate()

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework ApplicationServices -framework CoreGraphics

ACTIVE_PIDS=()
cleanup() {
	for p in "${ACTIVE_PIDS[@]:-}"; do
		if [ -n "$p" ] && kill -0 "$p" 2>/dev/null; then
			kill "$p" 2>/dev/null || true
			sleep 0.3
			kill -9 "$p" 2>/dev/null || true
		fi
	done
}
trap cleanup EXIT

dyld_env_for_bin() {
	local bin="$1" dir parent
	dir="$(dirname "$bin")"
	parent="$(dirname "$dir")"
	printf '%s|%s' "$dir/Frameworks:$parent/Frameworks" "$dir/Frameworks/Spacedrive.framework/Libraries:$parent/Frameworks/Spacedrive.framework/Libraries"
}

stop_cap() {
	local pid="$1"
	if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then return 0; fi
	"$PROBE" activate "$pid" || true
	sleep 0.15
	"$PROBE" key 12 cmd || true
	for _ in $(seq 1 20); do
		kill -0 "$pid" 2>/dev/null || return 0
		sleep 0.2
	done
	kill "$pid" 2>/dev/null || true
	sleep 0.4
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

start_cap() {
	local bin="$1" profile="$2" logfile="$3"
	shift 3
	local dyld fw lib
	dyld="$(dyld_env_for_bin "$bin")"
	fw="${dyld%%|*}"
	lib="${dyld##*|}"
	mkdir -p "$profile/data" "$profile/recordings" "$profile/logs"
	env \
		DYLD_FRAMEWORK_PATH="$fw" \
		DYLD_LIBRARY_PATH="$lib" \
		CAP_GPUI_APP_DATA_DIR="$profile/data" \
		CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
		CAP_GPUI_LOG_DIR="$profile/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

has_onboarding_step_env() {
	strings "$1" 2>/dev/null | grep -q "CAP_GPUI_ONBOARDING_STEP"
}

step_index_for() {
	case "$1" in
		permissions) echo 0 ;;
		overview) echo 1 ;;
		instant) echo 2 ;;
		studio) echo 3 ;;
		screenshot) echo 4 ;;
		toggle) echo 5 ;;
		shortcuts) echo 6 ;;
		faq) echo 7 ;;
		*) echo 0 ;;
	esac
}

MANIFEST="$OUT_DIR/manifest.txt"
: > "$MANIFEST"

record_still() {
	local path="$1" note="$2"
	local dims size
	dims="$(sips -g pixelWidth -g pixelHeight "$path" 2>/dev/null | awk '/pixelWidth|pixelHeight/ {print $2}' | paste -sd 'x' -)"
	size="$(stat -f%z "$path" 2>/dev/null || echo 0)"
	printf "%-44s  %10s  %8sB  %s\n" "$(basename "$path")" "${dims:-?}" "$size" "$note" | tee -a "$MANIFEST"
}

capture_onboarding_slide() {
	local bin="$1" slide="$2" theme="$3" locale="$4" out_png="$5" note="$6"
	local prof pid win_line wid extra_env steps
	prof="$(mktemp -d "$OUT_DIR/prof-onb-XXXXXX")"
	mkdir -p "$prof/data"
	cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":false,"theme":"$theme","uiLanguage":"$locale"}}
JSON
	extra_env=("CAP_GPUI_LOCALE=$locale")
	if has_onboarding_step_env "$bin"; then
		extra_env+=("CAP_GPUI_ONBOARDING_STEP=$slide")
	fi
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/$(basename "$out_png" .png).log" "${extra_env[@]}")"
	win_line="$("$PROBE" wait-win "$pid" onboarding 12000 || true)"
	if [[ "$win_line" != OK* ]]; then
		echo "ERROR: onboarding window failed for $out_png" >&2
		stop_cap "$pid"
		rm -rf "$prof"
		exit 1
	fi
	read -r _ wid _ _ _ _ <<< "$win_line"
	"$PROBE" activate "$pid"
	if ! has_onboarding_step_env "$bin"; then
		steps="$(step_index_for "$slide")"
		sleep 0.4
		for _ in $(seq 1 "$steps"); do
			"$PROBE" key 124
			sleep 0.35
		done
	fi
	sleep 1.2
	/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
	record_still "$out_png" "$note"
	stop_cap "$pid"
	rm -rf "$prof"
}

echo "=== R2: Onboarding Studio & Instant slides + real ControlsWindow (Light & Dark) ==="
for theme in light dark; do
	capture_onboarding_slide "$PR_A_BIN" studio "$theme" en "$OUT_DIR/r2-onboarding-studio-${theme}.png" "R2 pr-a onboarding Studio ($theme)"
	capture_onboarding_slide "$PR_A_BIN" instant "$theme" en "$OUT_DIR/r2-onboarding-instant-${theme}.png" "R2 pr-a onboarding Instant ($theme)"

	prof="$(mktemp -d "$OUT_DIR/prof-controls-XXXXXX")"
	mkdir -p "$prof/data"
	cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"theme":"$theme","uiLanguage":"en"}}
JSON
	pid="$(start_cap "$PR_A_BIN" "$prof" "$OUT_DIR/logs/r2-real-controls-${theme}.log" "CAP_GPUI_LOCALE=en" "CAP_GPUI_AUTO_RECORD=studio:10" "RUST_LOG=cap_gpui=info")"
	win_line="$("$PROBE" wait-win "$pid" controls 15000 || true)"
	if [[ "$win_line" == OK* ]]; then
		read -r _ wid cx cy cw ch <<< "$win_line"
		sleep 1.0
		/usr/sbin/screencapture -x -o -l "$wid" "$OUT_DIR/r2-real-controls-${theme}.png"
		record_still "$OUT_DIR/r2-real-controls-${theme}.png" "R2 real ControlsWindow ${cw}x${ch} ($theme)"
	else
		echo "WARN: real ControlsWindow did not appear for $theme" >&2
	fi
	stop_cap "$pid"
	rm -rf "$prof"
done

echo ""
echo "=== R3: Onboarding 'Switch modes anytime' (toggle) across all 7 locales ==="
LOCALES=(en de es fr hi ja zh-CN)
for loc in "${LOCALES[@]}"; do
	capture_onboarding_slide "$PR_A_BIN" toggle light "$loc" "$OUT_DIR/r3-toggle-${loc}-light.png" "R3 pr-a toggle locale=$loc (light)"
done

echo ""
echo "=== R5: Main Window at min width (360px) Light & Dark across all 7 locales (pr-b) ==="
for loc in "${LOCALES[@]}"; do
	for theme in light dark; do
		prof="$(mktemp -d "$OUT_DIR/prof-r5-XXXXXX")"
		mkdir -p "$prof/data"
		cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"theme":"$theme","uiLanguage":"$loc"},"recording_settings":{"mode":"studio"}}
JSON
		pid="$(start_cap "$PR_B_BIN" "$prof" "$OUT_DIR/logs/r5-main-${loc}-${theme}.log" "CAP_GPUI_LOCALE=$loc")"
		win_line="$("$PROBE" wait-win "$pid" main 12000 || true)"
		if [[ "$win_line" != OK* ]]; then
			echo "ERROR: main window did not appear for R5 $loc/$theme" >&2
			stop_cap "$pid"
			rm -rf "$prof"
			exit 1
		fi
		read -r _ wid mx my mw mh <<< "$win_line"
		"$PROBE" activate "$pid"
		sleep 0.9
		out_png="$OUT_DIR/r5-main-${loc}-${theme}.png"
		/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
		highlight=""
		if [[ "$loc" == "fr" || "$loc" == "de" || "$loc" == "es" ]]; then
			highlight=" [HIGHLIGHT]"
		fi
		record_still "$out_png" "R5 pr-b main ${mw}x${mh} locale=$loc ($theme)$highlight"
		stop_cap "$pid"
		rm -rf "$prof"
	done
done

echo ""
echo "=== R7: Library sidebar Light & Dark BEFORE (base) vs AFTER (pr-c) ==="
for entry in "base|$BASE_BIN" "pr-c|$PR_C_BIN"; do
	build="${entry%%|*}"
	bin="${entry##*|}"
	for page in home recordings; do
		for theme in light dark; do
			prof="$(mktemp -d "$OUT_DIR/prof-r7-XXXXXX")"
			mkdir -p "$prof/data"
			cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"theme":"$theme","uiLanguage":"en"}}
JSON
			pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r7-${build}-${page}-${theme}.log" "CAP_GPUI_LOCALE=en" "CAP_GPUI_AUTO_LIBRARY=$page")"
			win_line="$("$PROBE" wait-win "$pid" "title:Cap Library" 12000 || true)"
			if [[ "$win_line" != OK* ]]; then
				echo "ERROR: Cap Library did not appear for R7 $build/$page/$theme" >&2
				stop_cap "$pid"
				rm -rf "$prof"
				exit 1
			fi
			read -r _ wid lx ly lw lh <<< "$win_line"
			"$PROBE" activate "$pid"
			sleep 1.0
			out_png="$OUT_DIR/r7-library-${build}-${page}-${theme}.png"
			/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
			record_still "$out_png" "R7 $build Library page=$page ${lw}x${lh} ($theme)"
			stop_cap "$pid"
			rm -rf "$prof"
		done
	done
done

echo ""
echo "All R2/R3/R5/R7 stills written to: $OUT_DIR (manifest: $MANIFEST)"
