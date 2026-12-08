#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
	echo "Usage: $0 <cap-gpui-bin> <out-dir>" >&2
	exit 64
fi

APP_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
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
        return w.name.isEmpty && w.w >= 320 && w.w <= 420 && w.h >= 220 && w.layer >= 0 && w.layer < 25
    }
    return false
}

func recognize(_ path: String) -> [VNRecognizedTextObservation] {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return [] }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    return req.results ?? []
}

func findSubstringBox(
    path: String,
    lineNeedle: String?,
    clickNeedle: String,
    winX: Double,
    winY: Double,
    winW: Double,
    winH: Double,
    minRelX: Double,
    nearY: Double? = nil,
    tolPx: Double = 60.0
) -> (Double, Double, Double, Double)? {
    let obsList = recognize(path)
    let lineKey = lineNeedle?.lowercased()
    let clickKey = clickNeedle.lowercased()
    for obs in obsList {
        guard let cand = obs.topCandidates(1).first else { continue }
        if Double(obs.boundingBox.midX) < minRelX { continue }
        let lower = cand.string.lowercased()
        if let lk = lineKey, !lower.contains(lk) { continue }
        if let range = lower.range(of: clickKey) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            let rx = Double(box.midX)
            let ry = 1.0 - Double(box.midY)
            let sx = winX + rx * winW
            let sy = winY + ry * winH
            if let ny = nearY, abs(sy - ny) > tolPx { continue }
            return (sx, sy, rx, ry)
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

case "move":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y)

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    postMouse(.mouseMoved, x, y)
    pauseMs(70)
    postMouse(.leftMouseDown, x, y)
    pauseMs(50)
    postMouse(.leftMouseUp, x, y)

case "scroll":
    let x = Double(args[1])!, y = Double(args[2])!
    let dy = Int32(args[3]) ?? -160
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
    if let (sx, sy, _, _) = findSubstringBox(path: path, lineNeedle: nil, clickNeedle: query, winX: wx, winY: wy, winW: ww, winH: wh, minRelX: minRelX) {
        print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
        exit(0)
    }
    exit(1)

case "find-text-rel":
    let path = args[1]
    let query = args[2]
    let minRelX = args.count > 3 ? (Double(args[3]) ?? 0.0) : 0.0
    if let (_, _, rx, ry) = findSubstringBox(path: path, lineNeedle: nil, clickNeedle: query, winX: 0, winY: 0, winW: 1, winH: 1, minRelX: minRelX) {
        print(String(format: "%.3f %.3f", rx, ry))
        exit(0)
    }
    exit(1)

case "find-line-substring":
    let path = args[1]
    let lineNeedle = args[2]
    let clickNeedle = args[3]
    let wx = Double(args[4])!, wy = Double(args[5])!, ww = Double(args[6])!, wh = Double(args[7])!
    let minRelX = args.count > 8 ? (Double(args[8]) ?? 0.0) : 0.0
    if let (sx, sy, _, _) = findSubstringBox(path: path, lineNeedle: lineNeedle, clickNeedle: clickNeedle, winX: wx, winY: wy, winW: ww, winH: wh, minRelX: minRelX) {
        print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
        exit(0)
    }
    exit(1)

case "find-text-near-y":
    let path = args[1]
    let query = args[2]
    let wx = Double(args[3])!, wy = Double(args[4])!, ww = Double(args[5])!, wh = Double(args[6])!
    let minRelX = Double(args[7])!
    let nearY = Double(args[8])!
    let tolPx = args.count > 9 ? (Double(args[9]) ?? 60.0) : 60.0
    if let (sx, sy, _, _) = findSubstringBox(path: path, lineNeedle: nil, clickNeedle: query, winX: wx, winY: wy, winW: ww, winH: wh, minRelX: minRelX, nearY: nearY, tolPx: tolPx) {
        print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
        exit(0)
    }
    exit(1)

case "ocr-has":
    let path = args[1]
    let query = args[2].lowercased()
    let minRelX = args.count > 3 ? (Double(args[3]) ?? 0.0) : 0.0
    let ok = recognize(path).contains { obs in
        guard let cand = obs.topCandidates(1).first else { return false }
        return Double(obs.boundingBox.midX) >= minRelX && cand.string.lowercased().contains(query)
    }
    print(ok ? 1 : 0)

case "dump-ocr":
    let path = args[1]
    let minRelX = args.count > 2 ? (Double(args[2]) ?? 0.0) : 0.0
    for obs in recognize(path) {
        guard let cand = obs.topCandidates(1).first else { continue }
        let b = obs.boundingBox
        if Double(b.midX) < minRelX { continue }
        print(String(format: "%.3f %.3f %@", Double(b.midX), 1.0 - Double(b.midY), cand.string))
    }

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework ApplicationServices -framework CoreGraphics -framework Vision

seed_tcc() {
	local now db
	now=$(date +%s)
	for db in "/Library/Application Support/com.apple.TCC/TCC.db" "$HOME/Library/Application Support/com.apple.TCC/TCC.db"; do
		[ -f "$db" ] || continue
		for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
			for client in "$APP_BIN" "$PROBE" /bin/bash /usr/sbin/screencapture /Users/runner/bin/Runner.Worker /Users/runner/bin/Runner.Listener; do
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
	local bin="$1" dir parent fw lib
	dir="$(dirname "$bin")"
	parent="$(dirname "$dir")"
	fw="${CAP_DYLD_FRAMEWORK_PATH:-$dir/Frameworks:$parent/Frameworks}"
	lib="${CAP_DYLD_LIBRARY_PATH:-$dir/Frameworks/Spacedrive.framework/Libraries:$parent/Frameworks/Spacedrive.framework/Libraries}"
	printf '%s|%s' "$fw" "$lib"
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
	dyld="$(dyld_env_for_bin "$APP_BIN")"
	fw="${dyld%%|*}"
	lib="${dyld##*|}"
	mkdir -p "$profile/data" "$profile/recordings" "$profile/logs"
	cat <<JSON > "$profile/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"$theme","uiLanguage":"en"},"recording_settings":{"mode":"$mode"}}
JSON
	env \
		DYLD_FRAMEWORK_PATH="$fw" \
		DYLD_LIBRARY_PATH="$lib" \
		CAP_GPUI_APP_DATA_DIR="$profile/data" \
		CAP_GPUI_TAURI_STORE="$profile/data/store" \
		CAP_GPUI_RECORDINGS_DIR="$profile/recordings" \
		CAP_GPUI_LOG_DIR="$profile/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE=en \
		RUST_LOG=cap_gpui=info \
		"$@" \
		"$APP_BIN" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

REPORT="$OUT_DIR/s5-report.txt"
{
	printf "| %-42s | %-28s | %-34s |\n" "check" "verification" "still"
	printf "|--------------------------------------------|------------------------------|------------------------------------|\n"
} > "$REPORT"

log_row() {
	printf "| %-42s | %-28s | %-34s |\n" "$1" "$2" "$(basename "$3")" | tee -a "$REPORT"
}

# 1. General scrolled to bottom showing new "Screenshots" heading + moved sections (Light & Dark)
for theme in light dark; do
	prof="$(mktemp -d "$OUT_DIR/prof-general-${theme}-XXXXXX")"
	pid="$(start_cap "$prof" "$OUT_DIR/logs/general-end-${theme}.log" "$theme" studio "CAP_GPUI_AUTO_SETTINGS=general" "CAP_GPUI_SETTINGS_SCROLL_Y=1100")"
	win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 15000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 1.0

	tmp="$OUT_DIR/.tools/scan-general-${theme}.png"
	found_rel=""
	for _ in $(seq 1 24); do
		/usr/sbin/screencapture -x -o -l "$wid" "$tmp"
		if found_rel="$("$PROBE" find-text-rel "$tmp" "After you capture" 0.25 2>/dev/null)"; then
			read -r _ ry <<< "$found_rel"
			if awk -v y="$ry" 'BEGIN{exit !(y <= 0.58)}'; then
				break
			fi
			"$PROBE" scroll "$((wx + ww * 65 / 100))" "$((wy + wh / 2))" -140 2
			sleep 0.35
		else
			"$PROBE" scroll "$((wx + ww * 65 / 100))" "$((wy + wh / 2))" -220 4
			sleep 0.35
		fi
	done
	png="$OUT_DIR/general-end-${theme}.png"
	/usr/sbin/screencapture -x -o -l "$wid" "$png"
	has_shots="$("$PROBE" ocr-has "$png" "Screenshots" 0.25)"
	has_after="$("$PROBE" ocr-has "$png" "After you capture" 0.25)"
	"$PROBE" dump-ocr "$png" 0.25 > "$OUT_DIR/logs/general-end-${theme}.ocr.txt" || true
	log_row "General end (${theme})" "shots=$has_shots after=$has_after" "$png"
	stop_cap "$pid"
	rm -rf "$prof"
done

# 2 & 6. Direct Page::Screenshots -> click "Screenshot settings" -> Page::General at "Screenshots" heading
prof="$(mktemp -d "$OUT_DIR/prof-jump1-XXXXXX")"
pid="$(start_cap "$prof" "$OUT_DIR/logs/jump1-jump6.log" light studio "CAP_GPUI_AUTO_SETTINGS=screenshots")"
win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 15000)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.0
png6="$OUT_DIR/jump6-direct-screenshots-tab.png"
/usr/sbin/screencapture -x -o -l "$wid" "$png6"
has_btn="$("$PROBE" ocr-has "$png6" "Screenshot settings" 0.25)"
"$PROBE" dump-ocr "$png6" 0.25 > "$OUT_DIR/logs/jump6.ocr.txt" || true
log_row "Jump 6: Direct Page::Screenshots" "btn=$has_btn" "$png6"

xy="$("$PROBE" find-text "$png6" "Screenshot settings" "$wx" "$wy" "$ww" "$wh" 0.25 || echo "$((wx + ww - 220)) $((wy + 52))")"
read -r cx cy <<< "$xy"
"$PROBE" click "$cx" "$cy"
sleep 1.1
png1="$OUT_DIR/jump1-screenshots-tab-button.png"
/usr/sbin/screencapture -x -o -l "$wid" "$png1"
has_shots="$("$PROBE" ocr-has "$png1" "Screenshots" 0.25)"
has_after="$("$PROBE" ocr-has "$png1" "After you capture" 0.25)"
"$PROBE" dump-ocr "$png1" 0.25 > "$OUT_DIR/logs/jump1.ocr.txt" || true
log_row "Jump 1: Screenshots btn -> General" "shots=$has_shots after=$has_after" "$png1"
stop_cap "$pid"
rm -rf "$prof"

# 3. Main window (Screenshot mode) -> click "Change" -> Page::General at "After you capture"
prof="$(mktemp -d "$OUT_DIR/prof-jump2-XXXXXX")"
pid="$(start_cap "$prof" "$OUT_DIR/logs/jump2-main.log" light screenshot)"
mwin="$("$PROBE" wait-win "$pid" main 15000)"
read -r _ mwid mx my mw mh <<< "$mwin"
"$PROBE" activate "$pid"
sleep 1.0
tmp_main="$OUT_DIR/logs/jump2-main-before.png"
/usr/sbin/screencapture -x -o -l "$mwid" "$tmp_main"
"$PROBE" dump-ocr "$tmp_main" 0.0 > "$OUT_DIR/logs/jump2-main-before.ocr.txt" || true
if xy="$("$PROBE" find-text "$tmp_main" "Change" "$mx" "$my" "$mw" "$mh" 0.0 2>/dev/null)"; then
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	swin="$("$PROBE" wait-win "$pid" "title:Cap Settings" 8000 || true)"
	if [[ "$swin" == OK* ]]; then
		read -r _ swid _ _ _ _ <<< "$swin"
		"$PROBE" activate "$pid"
		sleep 1.1
		png2="$OUT_DIR/jump2-main-after-capture.png"
		/usr/sbin/screencapture -x -o -l "$swid" "$png2"
		has_after="$("$PROBE" ocr-has "$png2" "After you capture" 0.25)"
		"$PROBE" dump-ocr "$png2" 0.25 > "$OUT_DIR/logs/jump2.ocr.txt" || true
		log_row "Jump 2: Main Change -> After capture" "after=$has_after" "$png2"
	else
		cp "$tmp_main" "$OUT_DIR/jump2-main-after-capture.png"
		log_row "Jump 2: Main Change -> After capture" "NO_SETTINGS_WIN" "$OUT_DIR/jump2-main-after-capture.png"
	fi
else
	cp "$tmp_main" "$OUT_DIR/jump2-main-after-capture.png"
	log_row "Jump 2: Main Change -> After capture" "NO_CHANGE_TEXT" "$OUT_DIR/jump2-main-after-capture.png"
fi
stop_cap "$pid"
rm -rf "$prof"

# 4. Page::Shortcuts -> click "Change" on "After a screenshot" -> Page::General at "After you capture"
prof="$(mktemp -d "$OUT_DIR/prof-jump3-XXXXXX")"
pid="$(start_cap "$prof" "$OUT_DIR/logs/jump3-shortcuts.log" light studio "CAP_GPUI_AUTO_SETTINGS=hotkeys" "CAP_GPUI_SETTINGS_SCROLL_Y=400")"
win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 15000)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.0
tmp_sc="$OUT_DIR/logs/jump3-shortcuts-before.png"
xy=""
for _ in $(seq 1 12); do
	/usr/sbin/screencapture -x -o -l "$wid" "$tmp_sc"
	if axy="$("$PROBE" find-text "$tmp_sc" "After a screenshot" "$wx" "$wy" "$ww" "$wh" 0.25 2>/dev/null)"; then
		read -r _ ay <<< "$axy"
		if xy="$("$PROBE" find-text-near-y "$tmp_sc" "Change" "$wx" "$wy" "$ww" "$wh" 0.60 "$ay" 55 2>/dev/null)"; then
			break
		fi
		if xy="$("$PROBE" find-text "$tmp_sc" "Change" "$wx" "$wy" "$ww" "$wh" 0.65 2>/dev/null)"; then
			break
		fi
	fi
	"$PROBE" scroll "$((wx + ww * 65 / 100))" "$((wy + wh / 2))" -180 3
	sleep 0.35
done
"$PROBE" dump-ocr "$tmp_sc" 0.25 > "$OUT_DIR/logs/jump3-before.ocr.txt" || true
if [ -n "$xy" ]; then
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	sleep 1.1
fi
png3="$OUT_DIR/jump3-shortcuts-after-capture.png"
/usr/sbin/screencapture -x -o -l "$wid" "$png3"
has_after="$("$PROBE" ocr-has "$png3" "After you capture" 0.25)"
"$PROBE" dump-ocr "$png3" 0.25 > "$OUT_DIR/logs/jump3.ocr.txt" || true
log_row "Jump 3: Shortcuts -> After capture" "clicked=${xy:+1} after=$has_after" "$png3"
stop_cap "$pid"
rm -rf "$prof"

# 5. Page::General Window screenshots -> click inline "wallpaper" link -> scrolls to Wallpaper
prof="$(mktemp -d "$OUT_DIR/prof-jump4-XXXXXX")"
pid="$(start_cap "$prof" "$OUT_DIR/logs/jump4-wallpaper.log" light studio "CAP_GPUI_AUTO_SETTINGS=screenshots")"
win="$("$PROBE" wait-win "$pid" "title:Cap Settings" 15000)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.0
tmp_s="$OUT_DIR/.tools/jump4-start.png"
/usr/sbin/screencapture -x -o -l "$wid" "$tmp_s"
if sxy="$("$PROBE" find-text "$tmp_s" "Screenshot settings" "$wx" "$wy" "$ww" "$wh" 0.25 2>/dev/null)"; then
	read -r sx sy <<< "$sxy"
	"$PROBE" click "$sx" "$sy"
	sleep 1.0
fi
tmp_wp="$OUT_DIR/logs/jump4-before.png"
xy=""
for _ in $(seq 1 20); do
	/usr/sbin/screencapture -x -o -l "$wid" "$tmp_wp"
	if xy="$("$PROBE" find-line-substring "$tmp_wp" "uses the wallpaper" "wallpaper" "$wx" "$wy" "$ww" "$wh" 0.25 2>/dev/null)"; then
		break
	fi
	"$PROBE" scroll "$((wx + ww * 65 / 100))" "$((wy + wh / 2))" -200 3
	sleep 0.35
done
"$PROBE" dump-ocr "$tmp_wp" 0.25 > "$OUT_DIR/logs/jump4-before.ocr.txt" || true
if [ -n "$xy" ]; then
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	sleep 1.1
fi
png4="$OUT_DIR/jump4-window-wallpaper-link.png"
/usr/sbin/screencapture -x -o -l "$wid" "$png4"
has_wp="$("$PROBE" ocr-has "$png4" "Covers desktop icons" 0.25)"
has_wp_title="$("$PROBE" ocr-has "$png4" "Wallpaper" 0.25)"
"$PROBE" dump-ocr "$png4" 0.25 > "$OUT_DIR/logs/jump4.ocr.txt" || true
log_row "Jump 4: Window wallpaper link" "clicked=${xy:+1} wp=$has_wp_title/$has_wp" "$png4"
stop_cap "$pid"
rm -rf "$prof"

# 6. Main window (Screenshot mode) -> click "Keyboard shortcuts" -> Page::Shortcuts (Screenshots group)
prof="$(mktemp -d "$OUT_DIR/prof-jump5-XXXXXX")"
pid="$(start_cap "$prof" "$OUT_DIR/logs/jump5-shortcuts.log" light screenshot)"
mwin="$("$PROBE" wait-win "$pid" main 15000)"
read -r _ mwid mx my mw mh <<< "$mwin"
"$PROBE" activate "$pid"
sleep 1.0
tmp_main5="$OUT_DIR/logs/jump5-main-before.png"
/usr/sbin/screencapture -x -o -l "$mwid" "$tmp_main5"
xy="$("$PROBE" find-text "$tmp_main5" "Keyboard shortcuts" "$mx" "$my" "$mw" "$mh" 0.0 2>/dev/null || "$PROBE" find-text "$tmp_main5" "Set up" "$mx" "$my" "$mw" "$mh" 0.0 2>/dev/null || true)"
if [ -n "$xy" ]; then
	read -r cx cy <<< "$xy"
	"$PROBE" click "$cx" "$cy"
	swin="$("$PROBE" wait-win "$pid" "title:Cap Settings" 8000 || true)"
	if [[ "$swin" == OK* ]]; then
		read -r _ swid _ _ _ _ <<< "$swin"
		"$PROBE" activate "$pid"
		sleep 1.1
		png5="$OUT_DIR/jump5-screenshot-shortcuts.png"
		/usr/sbin/screencapture -x -o -l "$swid" "$png5"
		has_sc="$("$PROBE" ocr-has "$png5" "Screenshot" 0.25)"
		"$PROBE" dump-ocr "$png5" 0.25 > "$OUT_DIR/logs/jump5.ocr.txt" || true
		log_row "Jump 5: Screenshot shortcuts" "seen=$has_sc" "$png5"
	else
		cp "$tmp_main5" "$OUT_DIR/jump5-screenshot-shortcuts.png"
		log_row "Jump 5: Screenshot shortcuts" "NO_SETTINGS_WIN" "$OUT_DIR/jump5-screenshot-shortcuts.png"
	fi
else
	cp "$tmp_main5" "$OUT_DIR/jump5-screenshot-shortcuts.png"
	log_row "Jump 5: Screenshot shortcuts" "NO_SHORTCUTS_ROW" "$OUT_DIR/jump5-screenshot-shortcuts.png"
fi
stop_cap "$pid"
rm -rf "$prof"

echo ""
cat "$REPORT"
ls -la "$OUT_DIR"
