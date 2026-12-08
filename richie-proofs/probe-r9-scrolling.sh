#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
	echo "Usage: $0 <base-bin> <pr-e-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
PR_E_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
OUT_DIR="$3"

mkdir -p "$OUT_DIR" "$OUT_DIR/.tools" "$OUT_DIR/logs"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

PROBE="$OUT_DIR/.tools/cap_probe"
PROBE_SRC="$OUT_DIR/.tools/cap_probe.swift"

cat <<'SWIFT' > "$PROBE_SRC"
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation
import Vision

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func pauseMs(_ ms: Double) { usleep(UInt32(max(0.0, ms) * 1000.0)) }

func postMouse(_ type: CGEventType, _ x: Double, _ y: Double) {
    guard let ev = CGEvent(
        mouseEventSource: source,
        mouseType: type,
        mouseCursorPosition: CGPoint(x: x, y: y),
        mouseButton: .left
    ) else { return }
    ev.post(tap: tap)
}

func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { return }
    ev.flags = flags
    ev.post(tap: tap)
}

struct WinInfo {
    let wid: Int
    let pid: Int32
    let layer: Int
    let owner: String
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
            owner: w[kCGWindowOwnerName as String] as? String ?? "",
            name: w[kCGWindowName as String] as? String ?? "",
            x: b["X"] as? Double ?? Double(b["X"] as? Int ?? 0),
            y: b["Y"] as? Double ?? Double(b["Y"] as? Int ?? 0),
            w: b["Width"] as? Double ?? Double(b["Width"] as? Int ?? 0),
            h: b["Height"] as? Double ?? Double(b["Height"] as? Int ?? 0)
        )
    }
}

func matchesOverlay(_ w: WinInfo, pid: Int32) -> Bool {
    w.pid == pid && w.w >= 800 && w.h >= 500
}

func ocrLines(path: String) -> [String] {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    func run(_ image: CGImage) -> [String] {
        let req = VNRecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.usesLanguageCorrection = false
        req.minimumTextHeight = 0.004
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        try? handler.perform([req])
        return (req.results ?? []).compactMap { $0.topCandidates(1).first?.string }
    }
    var out = run(cg)
    // Also scan left-half crop where the TextEdit window + Start pill sit for higher effective resolution.
    if let sub = cg.cropping(to: CGRect(x: 0, y: 0, width: cg.width / 2, height: cg.height)) {
        out.append(contentsOf: run(sub))
    }
    return out
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-overlay":
    let pid = Int32(args[1])!
    let timeoutMs = Double(args[2]) ?? 10000.0
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        if let w = allWindows().first(where: { matchesOverlay($0, pid: pid) }) {
            print("OK \(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h)) layer=\(w.layer)")
            exit(0)
        }
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
        if elapsed >= timeoutMs {
            print("TIMEOUT")
            exit(1)
        }
        pauseMs(40)
    }

case "overlay-count":
    let pid = Int32(args[1])!
    let count = allWindows().filter { matchesOverlay($0, pid: pid) }.count
    print(count)

case "has-title":
    let pid = Int32(args[1])!
    let title = args[2]
    let found = allWindows().contains { $0.pid == pid && $0.name == title }
    print(found ? 1 : 0)

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y)
    pauseMs(80)
    postMouse(.leftMouseDown, x, y)
    pauseMs(50)
    postMouse(.leftMouseUp, x, y)

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "activate":
    let pid = Int32(args[1])!
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate()

case "ocr-has":
    let path = args[1]
    let needle = args[2].lowercased()
    let lines = ocrLines(path: path)
    let matched = lines.contains { $0.lowercased().contains(needle) }
    print(matched ? 1 : 0)

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework ApplicationServices -framework CoreGraphics -framework Vision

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
	"$PROBE" key 53 || true
	sleep 0.15
	"$PROBE" activate "$pid" || true
	sleep 0.15
	"$PROBE" key 12 cmd || true
	for _ in $(seq 1 20); do
		kill -0 "$pid" 2>/dev/null || return 0
		sleep 0.2
	done
	kill "$pid" 2>/dev/null || true
	sleep 0.3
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
	cat <<'JSON' > "$profile/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"theme":"dark","uiLanguage":"en"}}
JSON
	env \
		DYLD_FRAMEWORK_PATH="$fw" \
		DYLD_LIBRARY_PATH="$lib" \
		CAP_GPUI_APP_DATA_DIR="$profile/data" \
		CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
		CAP_GPUI_LOG_DIR="$profile/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE=en \
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

prepare_target_window() {
	local target="/tmp/cap-r9-target.txt"
	if [ ! -f "$target" ]; then
		for i in $(seq 1 80); do
			echo "Cap R9 scrolling capture target line $i -- visible scrolling window content"
		done > "$target"
	fi
	open -a TextEdit "$target"
	sleep 1.0
	# Position TextEdit front window via AX without hanging osascript on File Open dialog
	python3 -c '
import subprocess, time
subprocess.run(["osascript", "-e", "tell application \"System Events\" to tell process \"TextEdit\" to set {position, size} of window 1 to {{260, 140}, {600, 500}}"], timeout=4, check=False)
' >/dev/null 2>&1 || true
	sleep 0.4
}

count_screenshots() {
	local dir="$1/data/screenshots"
	if [ ! -d "$dir" ]; then
		echo 0
		return
	fi
	find "$dir" -maxdepth 1 -name '*.cap' | wc -l | tr -d ' '
}

TARGET_X=560
TARGET_Y=390
EMPTY_X=60
EMPTY_Y=90

TABLE="$OUT_DIR/r9-table.txt"
{
	printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
		"build" "row" "hint_pill" "start_btn" "stills" "overlay_up" "shot_ed"
	printf "|--------|--------------------------------|------------|------------|----------|------------|------------|\n"
} > "$TABLE"

for entry in "base|$BASE_BIN" "pr-e|$PR_E_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"

	# Row 1: Scrolling dim-step hint + bare-click target window
	prepare_target_window
	prof="$(mktemp -d "$OUT_DIR/prof-r9-${label}-row1-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r9-${label}-row1.log" "CAP_GPUI_AUTO_HOTKEY=screenshotScrolling")"
	if "$PROBE" wait-overlay "$pid" 12000 > /dev/null; then
		sleep 0.8
		dim_png="$OUT_DIR/r9-${label}-row1-dim.png"
		/usr/sbin/screencapture -x "$dim_png"
		hint_seen="$("$PROBE" ocr-has "$dim_png" "Drag over the area to scroll")"

		"$PROBE" click "$TARGET_X" "$TARGET_Y"
		sleep 1.2
		after_png="$OUT_DIR/r9-${label}-row1-after-click.png"
		/usr/sbin/screencapture -x "$after_png"
		start_seen="$("$PROBE" ocr-has "$after_png" "Start")"
		stills="$(count_screenshots "$prof")"
		ov_up="$("$PROBE" overlay-count "$pid")"
		shot_ed="$("$PROBE" has-title "$pid" "Cap Screenshot Editor")"
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row1: scroll bare-click win" "$hint_seen" "$start_seen" "$stills" "$ov_up" "$shot_ed" >> "$TABLE"
	else
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row1: scroll bare-click win" "TIMEOUT" "-" "-" "-" "-" >> "$TABLE"
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 2: Scrolling bare-click empty desktop -> stays armed on head
	prepare_target_window
	prof="$(mktemp -d "$OUT_DIR/prof-r9-${label}-row2-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r9-${label}-row2.log" "CAP_GPUI_AUTO_HOTKEY=screenshotScrolling")"
	if "$PROBE" wait-overlay "$pid" 12000 > /dev/null; then
		sleep 0.6
		"$PROBE" click "$EMPTY_X" "$EMPTY_Y"
		sleep 0.9
		/usr/sbin/screencapture -x "$OUT_DIR/r9-${label}-row2-empty-desktop.png"
		stills="$(count_screenshots "$prof")"
		ov_up="$("$PROBE" overlay-count "$pid")"
		shot_ed="$("$PROBE" has-title "$pid" "Cap Screenshot Editor")"
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row2: scroll bare-click empty" "-" "-" "$stills" "$ov_up" "$shot_ed" >> "$TABLE"
	else
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row2: scroll bare-click empty" "TIMEOUT" "-" "-" "-" "-" >> "$TABLE"
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 3: Plain Screenshot Area bare-click over window -> takes window on BOTH base & head
	prepare_target_window
	prof="$(mktemp -d "$OUT_DIR/prof-r9-${label}-row3-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r9-${label}-row3.log" "CAP_GPUI_AUTO_HOTKEY=screenshotArea")"
	if "$PROBE" wait-overlay "$pid" 12000 > /dev/null; then
		sleep 0.6
		"$PROBE" click "$TARGET_X" "$TARGET_Y"
		sleep 1.6
		/usr/sbin/screencapture -x "$OUT_DIR/r9-${label}-row3-plain-area.png"
		stills="$(count_screenshots "$prof")"
		ov_up="$("$PROBE" overlay-count "$pid")"
		shot_ed="$("$PROBE" has-title "$pid" "Cap Screenshot Editor")"
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row3: area bare-click win" "-" "-" "$stills" "$ov_up" "$shot_ed" >> "$TABLE"
	else
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row3: area bare-click win" "TIMEOUT" "-" "-" "-" "-" >> "$TABLE"
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 4: Scrolling press Esc -> dismisses cleanly
	prepare_target_window
	prof="$(mktemp -d "$OUT_DIR/prof-r9-${label}-row4-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r9-${label}-row4.log" "CAP_GPUI_AUTO_HOTKEY=screenshotScrolling")"
	if "$PROBE" wait-overlay "$pid" 12000 > /dev/null; then
		sleep 0.5
		"$PROBE" key 53
		sleep 0.8
		stills="$(count_screenshots "$prof")"
		ov_up="$("$PROBE" overlay-count "$pid")"
		shot_ed="$("$PROBE" has-title "$pid" "Cap Screenshot Editor")"
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row4: scroll Esc dismiss" "-" "-" "$stills" "$ov_up" "$shot_ed" >> "$TABLE"
	else
		printf "| %-6s | %-30s | %-10s | %-10s | %-8s | %-10s | %-10s |\n" \
			"$label" "row4: scroll Esc dismiss" "TIMEOUT" "-" "-" "-" "-" >> "$TABLE"
	fi
	stop_cap "$pid"
	rm -rf "$prof"
done

cat "$TABLE"
echo ""
echo "R9 stills and table written to: $OUT_DIR"
