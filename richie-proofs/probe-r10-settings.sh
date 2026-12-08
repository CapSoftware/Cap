#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
	echo "Usage: $0 <pr-f-bin> <out-dir>" >&2
	exit 64
fi

PR_F_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
OUT_DIR="$2"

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
    if kind == "main" {
        return w.name.isEmpty && w.w >= 340 && w.w <= 390 && w.h >= 240 && w.layer >= 0 && w.layer < 25
    }
    return false
}

struct TextHit {
    let text: String
    let x: Double
    let y: Double
}

func ocrHits(path: String, winX: Double, winY: Double, winW: Double, winH: Double, minRelX: Double = 0.0) -> [TextHit] {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    var hits: [TextHit] = []
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        let b = obs.boundingBox
        if Double(b.midX) < minRelX { continue }
        hits.append(TextHit(
            text: cand.string,
            x: winX + Double(b.midX) * winW,
            y: winY + (1.0 - Double(b.midY)) * winH
        ))
    }
    return hits
}

func findSubstringBox(path: String, query: String, winX: Double, winY: Double, winW: Double, winH: Double, minRelX: Double) -> (Double, Double)? {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    let needle = query.lowercased()
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        if Double(obs.boundingBox.midX) < minRelX { continue }
        if let range = cand.string.lowercased().range(of: needle) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            let sx = winX + Double(box.midX) * winW
            let sy = winY + (1.0 - Double(box.midY)) * winH
            return (sx, sy)
        }
    }
    return nil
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

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y)
    pauseMs(70)
    postMouse(.leftMouseDown, x, y)
    pauseMs(50)
    postMouse(.leftMouseUp, x, y)

case "scroll":
    let x = Double(args[1])!, y = Double(args[2])!
    let dy = Int32(args[3]) ?? -120
    let steps = args.count > 4 ? (Int(args[4]) ?? 4) : 4
    postMouse(.mouseMoved, x, y)
    pauseMs(80)
    for _ in 0..<steps {
        if let ev = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 1, wheel1: dy, wheel2: 0, wheel3: 0) {
            ev.location = CGPoint(x: x, y: y)
            ev.post(tap: tap)
        }
        pauseMs(30)
    }

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "find-text":
    let path = args[1]
    let query = args[2]
    let wx = Double(args[3])!, wy = Double(args[4])!, ww = Double(args[5])!, wh = Double(args[6])!
    let minRelX = args.count > 7 ? (Double(args[7]) ?? 0.0) : 0.0
    if let (sx, sy) = findSubstringBox(path: path, query: query, winX: wx, winY: wy, winW: ww, winH: wh, minRelX: minRelX) {
        print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
        exit(0)
    }
    exit(1)

case "ocr-has":
    let path = args[1]
    let query = args[2].lowercased()
    let minRelX = args.count > 3 ? (Double(args[3]) ?? 0.0) : 0.0
    let hits = ocrHits(path: path, winX: 0, winY: 0, winW: 1, winH: 1, minRelX: minRelX)
    print(hits.contains { $0.text.lowercased().contains(query) } ? 1 : 0)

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
	local profile="$1" logfile="$2" theme="$3" mode="$4"
	shift 4
	local dyld fw lib
	dyld="$(dyld_env_for_bin "$PR_F_BIN")"
	fw="${dyld%%|*}"
	lib="${dyld##*|}"
	mkdir -p "$profile/data" "$profile/recordings" "$profile/logs"
	cat <<JSON > "$profile/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"theme":"$theme","uiLanguage":"en"},"recording_settings":{"mode":"$mode"}}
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
		"$PR_F_BIN" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

REPORT="$OUT_DIR/r10-report.txt"
{
	printf "| %-5s | %-44s | %-10s | %-34s |\n" "theme" "check" "ocr_check" "still"
	printf "|-------|----------------------------------------------|------------|------------------------------------|\n"
} > "$REPORT"

log_row() {
	printf "| %-5s | %-44s | %-10s | %-34s |\n" "$1" "$2" "$3" "$(basename "$4")" | tee -a "$REPORT"
}

for theme in light dark; do
	# 1. Page::Recordings + click "Recording settings" -> lands on General Recording section
	prof="$(mktemp -d "$OUT_DIR/prof-r10-rec-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-recordings-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=recordings")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	png1="$OUT_DIR/r10-recordings-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png1"
	has_btn="$("$PROBE" ocr-has "$png1" "Recording settings" 0.30)"
	log_row "$theme" "Page::Recordings (Recording settings btn)" "seen=$has_btn" "$png1"

	xy="$("$PROBE" find-text "$png1" "Recording settings" "$wx" "$wy" "$ww" "$wh" 0.30 || echo "$((wx + ww - 184)) $((wy + 42))")"
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	sleep 1.0
	png2="$OUT_DIR/r10-recordings-jump-general-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png2"
	has_rec="$("$PROBE" ocr-has "$png2" "Recording" 0.30)"
	log_row "$theme" "Click Recording settings -> General Recording" "seen=$has_rec" "$png2"
	stop_cap "$pid"
	rm -rf "$prof"

	# 2. Page::Meetings showing "Open Notes" button
	prof="$(mktemp -d "$OUT_DIR/prof-r10-meet-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-meetings-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=meetings")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	png="$OUT_DIR/r10-meetings-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	has_notes="$("$PROBE" ocr-has "$png" "Open Notes" 0.30)"
	log_row "$theme" "Page::Meetings (Open Notes button)" "seen=$has_notes" "$png"
	stop_cap "$pid"
	rm -rf "$prof"

	# 3. Page::Screenshots (list-only + "Screenshot settings") -> click -> Page::ScreenshotSettings
	prof="$(mktemp -d "$OUT_DIR/prof-r10-shots-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-screenshots-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=screenshots")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	png1="$OUT_DIR/r10-screenshots-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png1"
	has_btn="$("$PROBE" ocr-has "$png1" "Screenshot settings" 0.30)"
	log_row "$theme" "Page::Screenshots (list + settings btn)" "seen=$has_btn" "$png1"

	xy="$("$PROBE" find-text "$png1" "Screenshot settings" "$wx" "$wy" "$ww" "$wh" 0.30 || echo "$((wx + ww - 184)) $((wy + 42))")"
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	sleep 1.0
	png2="$OUT_DIR/r10-screenshots-jump-settings-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png2"
	has_after="$("$PROBE" ocr-has "$png2" "After" 0.30)"
	log_row "$theme" "Click Screenshot settings -> ScreenshotSettings" "seen=$has_after" "$png2"
	stop_cap "$pid"
	rm -rf "$prof"

	# 4. Sidebar "Screenshot settings" entry (top) + CAP_GPUI_SETTINGS_SCROLL_Y=400
	prof="$(mktemp -d "$OUT_DIR/prof-r10-ss-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-screenshot-settings-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=screenshot-settings")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	png="$OUT_DIR/r10-screenshot-settings-top-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	has_sidebar="$("$PROBE" ocr-has "$png" "Screenshot settings" 0.0)"
	log_row "$theme" "Sidebar Screenshot settings (top)" "seen=$has_sidebar" "$png"
	stop_cap "$pid"
	rm -rf "$prof"

	prof="$(mktemp -d "$OUT_DIR/prof-r10-ss400-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-screenshot-settings-400-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=screenshot-settings" "CAP_GPUI_SETTINGS_SCROLL_Y=400")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	png="$OUT_DIR/r10-screenshot-settings-scroll400-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	log_row "$theme" "Screenshot settings SCROLL_Y=400" "scrolled" "$png"
	stop_cap "$pid"
	rm -rf "$prof"

	# 5a. Re-pointed jump: After-capture from Shortcuts card -> ScreenshotSettings with After capture in view
	prof="$(mktemp -d "$OUT_DIR/prof-r10-jump-card-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-jump-shortcuts-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=hotkeys" "CAP_GPUI_SETTINGS_SCROLL_Y=520")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	tmp_png="$OUT_DIR/.tools/r10-shortcuts-scan-${theme}.png"
	xy=""
	for _ in $(seq 1 5); do
		/usr/sbin/screencapture -x -o -l "$wid" "$tmp_png"
		if xy="$("$PROBE" find-text "$tmp_png" "Change" "$wx" "$wy" "$ww" "$wh" 0.65 2>/dev/null)"; then
			break
		fi
		"$PROBE" scroll "$((wx + ww / 2 + 80))" "$((wy + wh / 2))" -160 3
		sleep 0.4
	done
	if [ -n "$xy" ]; then
		read -r cx cy <<< "$xy"
		"$PROBE" click "$cx" "$cy"
		sleep 1.0
	fi
	png="$OUT_DIR/r10-jump-after-capture-card-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	has_after="$("$PROBE" ocr-has "$png" "After" 0.30)"
	log_row "$theme" "Jump: After-capture from Shortcuts card" "seen=$has_after" "$png"
	stop_cap "$pid"
	rm -rf "$prof"

	# 5b. Re-pointed jump: After-capture from Main window (Screenshot mode) -> ScreenshotSettings
	prof="$(mktemp -d "$OUT_DIR/prof-r10-jump-main-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-jump-main-${theme}.log" "$theme" screenshot)"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ mwid mx my mw mh <<< "$mwin"
	"$PROBE" activate "$pid"
	sleep 0.9
	tmp_main="$OUT_DIR/.tools/r10-main-shot-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$mwid" "$tmp_main"
	if xy="$("$PROBE" find-text "$tmp_main" "Change" "$mx" "$my" "$mw" "$mh" 0.0 2>/dev/null)"; then
		read -r cx cy <<< "$xy"
		"$PROBE" click "$cx" "$cy"
		swin="$("$PROBE" wait-win "$pid" "title:Cap Settings" 6000 || true)"
		if [[ "$swin" == OK* ]]; then
			read -r _ swid _ _ _ _ <<< "$swin"
			sleep 0.9
			png="$OUT_DIR/r10-jump-after-capture-main-${theme}.png"
			/usr/sbin/screencapture -x -o -l "$swid" "$png"
			has_after="$("$PROBE" ocr-has "$png" "After" 0.30)"
			log_row "$theme" "Jump: After-capture from Main (Screenshot)" "seen=$has_after" "$png"
		else
			log_row "$theme" "Jump: After-capture from Main (Screenshot)" "NO_WIN" "$tmp_main"
		fi
	else
		log_row "$theme" "Jump: After-capture from Main (Screenshot)" "NO_CHANGE" "$tmp_main"
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	# 5c. Re-pointed jump: Wallpaper link from Capture Output -> scrolls Wallpaper anchor in view
	prof="$(mktemp -d "$OUT_DIR/prof-r10-jump-wp-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/r10-jump-wallpaper-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=screenshot-settings" "CAP_GPUI_SETTINGS_SCROLL_Y=850")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 12000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 0.9
	tmp_wp="$OUT_DIR/.tools/r10-wp-scan-${theme}.png"
	xy=""
	for _ in $(seq 1 6); do
		/usr/sbin/screencapture -x -o -l "$wid" "$tmp_wp"
		if xy="$("$PROBE" find-text "$tmp_wp" "wallpaper" "$wx" "$wy" "$ww" "$wh" 0.30 2>/dev/null)"; then
			break
		fi
		"$PROBE" scroll "$((wx + ww / 2 + 80))" "$((wy + wh / 2))" -140 3
		sleep 0.4
	done
	if [ -n "$xy" ]; then
		read -r cx cy <<< "$xy"
		"$PROBE" click "$cx" "$cy"
		sleep 1.0
	fi
	png="$OUT_DIR/r10-jump-wallpaper-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	has_wp="$("$PROBE" ocr-has "$png" "Wallpaper" 0.30)"
	log_row "$theme" "Jump: Wallpaper from Capture Output" "seen=$has_wp" "$png"
	stop_cap "$pid"
	rm -rf "$prof"
done

echo ""
cat "$REPORT"
echo ""
echo "R10 stills and report written to: $OUT_DIR"
