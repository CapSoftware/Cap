#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 4 ]; then
	echo "Usage: $0 <base-bin> <head-bin> <scripts-dir> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
HEAD_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
SCRIPTS_DIR="$(cd "$3" && pwd)"
OUT_DIR="$4"
PYTHON_BIN="${PYTHON_BIN:-python3}"

mkdir -p "$OUT_DIR" "$OUT_DIR/.tools" "$OUT_DIR/logs"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

ASSETS_DIR="$OUT_DIR/.tools/assets"
SHARED_REC="$OUT_DIR/.tools/shared-recordings"
SHARED_SHOTS="$OUT_DIR/.tools/shared-screenshots"

"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-assets "$ASSETS_DIR"
"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-recordings "$SHARED_REC" "$ASSETS_DIR"
"$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" make-screenshots "$SHARED_SHOTS" "$ASSETS_DIR"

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

func typeString(_ text: String) {
    for unit in text.utf16 {
        var ch = unit
        if let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true) {
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch)
            down.post(tap: tap)
        }
        pauseMs(18)
        if let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) {
            up.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch)
            up.post(tap: tap)
        }
        pauseMs(22)
    }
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

func findAXWindow(pid: Int32, title: String) -> AXUIElement? {
    let appEl = AXUIElementCreateApplication(pid)
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &value) == .success,
          let windows = value as? [AXUIElement] else { return nil }
    for win in windows {
        var tRef: CFTypeRef?
        if AXUIElementCopyAttributeValue(win, kAXTitleAttribute as CFString, &tRef) == .success,
           let t = tRef as? String, t == title {
            return win
        }
    }
    return windows.first
}

func setWinFrame(pid: Int32, title: String, x: Double, y: Double, w: Double, h: Double) {
    guard let win = findAXWindow(pid: pid, title: title) else { return }
    for _ in 0..<2 {
        var size = CGSize(width: w, height: h)
        if let sizeVal = AXValueCreate(.cgSize, &size) {
            AXUIElementSetAttributeValue(win, kAXSizeAttribute as CFString, sizeVal)
        }
        var pt = CGPoint(x: x, y: y)
        if let posVal = AXValueCreate(.cgPoint, &pt) {
            AXUIElementSetAttributeValue(win, kAXPositionAttribute as CFString, posVal)
        }
        pauseMs(160)
    }
}

func axString(_ el: AXUIElement, _ attr: String) -> String {
    var val: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, attr as CFString, &val) == .success, let v = val else { return "" }
    if let s = v as? String { return s }
    if let n = v as? NSNumber { return n.stringValue }
    return ""
}

func dumpAX(_ el: AXUIElement, depth: Int, count: inout Int) {
    if depth > 14 || count > 350 { return }
    count += 1
    let role = axString(el, kAXRoleAttribute)
    let title = axString(el, kAXTitleAttribute)
    let desc = axString(el, kAXDescriptionAttribute)
    let value = axString(el, kAXValueAttribute)
    let selected = axString(el, kAXSelectedAttribute)
    if !title.isEmpty || !desc.isEmpty || !value.isEmpty || role == "AXButton" || role == "AXGroup" || role == "AXStaticText" {
        let indent = String(repeating: "  ", count: depth)
        print("\(indent)\(role) title=\(title.debugDescription) desc=\(desc.debugDescription) val=\(value.debugDescription) sel=\(selected)")
    }
    var childrenRef: CFTypeRef?
    if AXUIElementCopyAttributeValue(el, kAXChildrenAttribute as CFString, &childrenRef) == .success,
       let children = childrenRef as? [AXUIElement] {
        for child in children {
            dumpAX(child, depth: depth + 1, count: &count)
            if count > 350 { break }
        }
    }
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

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    let pid = Int32(args[1])!
    let title = args[2]
    let timeoutMs = Double(args[3]) ?? 15000.0
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        if let w = allWindows().first(where: { $0.pid == pid && $0.name == title && $0.w >= 450 && $0.h >= 300 }) {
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

case "resize-win":
    let pid = Int32(args[1])!
    let title = args[2]
    let x = Double(args[3])!, y = Double(args[4])!, w = Double(args[5])!, h = Double(args[6])!
    setWinFrame(pid: pid, title: title, x: x, y: y, w: w, h: h)
    pauseMs(220)
    if let cur = allWindows().first(where: { $0.pid == pid && $0.name == title && $0.w >= 450 && $0.h >= 300 }) {
        print("OK \(cur.wid) \(Int(cur.x)) \(Int(cur.y)) \(Int(cur.w)) \(Int(cur.h))")
        exit(0)
    }
    exit(1)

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
    pauseMs(60)
    postMouse(.leftMouseDown, x, y)
    pauseMs(45)
    postMouse(.leftMouseUp, x, y)

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
        if tok == "shift" { flags.insert(.maskShift) }
        if tok == "ctrl" { flags.insert(.maskControl) }
        if tok == "alt" { flags.insert(.maskAlternate) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(45)
    postKey(code, down: false, flags: flags)

case "type":
    typeString(args[1])

case "ax-dump":
    let pid = Int32(args[1])!
    let title = args.count > 2 ? args[2] : "Cap Library"
    if let win = findAXWindow(pid: pid, title: title) {
        var count = 0
        dumpAX(win, depth: 0, count: &count)
    }

case "dump-ocr":
    let path = args[1]
    let minRelX = args.count > 2 ? (Double(args[2]) ?? 0.0) : 0.0
    let maxRelX = args.count > 3 ? (Double(args[3]) ?? 1.0) : 1.0
    let minRelY = args.count > 4 ? (Double(args[4]) ?? 0.0) : 0.0
    let maxRelY = args.count > 5 ? (Double(args[5]) ?? 1.0) : 1.0
    for obs in recognize(path) {
        guard let cand = obs.topCandidates(1).first else { continue }
        let b = obs.boundingBox
        let rx = Double(b.midX)
        let ry = 1.0 - Double(b.midY)
        if rx < minRelX || rx > maxRelX || ry < minRelY || ry > maxRelY { continue }
        print(String(format: "%.3f %.3f %@", rx, ry, cand.string))
    }

case "find-text":
    let path = args[1]
    let query = args[2].lowercased()
    let wx = Double(args[3])!, wy = Double(args[4])!, ww = Double(args[5])!, wh = Double(args[6])!
    let minRelX = args.count > 7 ? (Double(args[7]) ?? 0.0) : 0.0
    let maxRelX = args.count > 8 ? (Double(args[8]) ?? 1.0) : 1.0
    let minRelY = args.count > 9 ? (Double(args[9]) ?? 0.0) : 0.0
    let maxRelY = args.count > 10 ? (Double(args[10]) ?? 1.0) : 1.0
    let obsList = recognize(path)
    var fallback: (Double, Double)? = nil
    for obs in obsList {
        guard let cand = obs.topCandidates(1).first else { continue }
        let text = cand.string
        let lower = text.lowercased()
        let midX = Double(obs.boundingBox.midX)
        let midY = 1.0 - Double(obs.boundingBox.midY)
        if midX < minRelX || midX > maxRelX || midY < minRelY || midY > maxRelY { continue }
        if lower.trimmingCharacters(in: .whitespacesAndNewlines) == query {
            let sx = wx + midX * ww
            let sy = wy + midY * wh
            print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
            exit(0)
        }
        if fallback == nil, let range = lower.range(of: query) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            let sx = wx + Double(box.midX) * ww
            let sy = wy + (1.0 - Double(box.midY)) * wh
            fallback = (sx, sy)
        }
    }
    if let (sx, sy) = fallback {
        print("\(Int(sx.rounded())) \(Int(sy.rounded()))")
        exit(0)
    }
    exit(1)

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

start_library() {
	local bin="$1" prof="$2" logfile="$3" theme="$4" locale="$5" layout="$6" auto_page="$7" use_seed="$8" include_rec="$9" include_shots="${10}"
	local fw lib
	fw="${CAP_DYLD_FRAMEWORK_PATH:-$(dirname "$bin")/Frameworks}"
	lib="${CAP_DYLD_LIBRARY_PATH:-$fw/Spacedrive.framework/Libraries}"
	mkdir -p "$prof/data" "$prof/logs"
	if [ "$include_rec" = "1" ]; then
		ln -sfn "$SHARED_REC" "$prof/recordings"
	else
		mkdir -p "$prof/recordings"
	fi
	if [ "$include_shots" = "1" ]; then
		ln -sfn "$SHARED_SHOTS" "$prof/data/screenshots"
	else
		mkdir -p "$prof/data/screenshots"
	fi
	cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"$theme","uiLanguage":"$locale"},"libraryWindow":{"layout":"$layout"}}
JSON
	local extra_env=()
	if [ "$use_seed" = "1" ]; then
		extra_env+=("CAP_GPUI_LIBRARY_SEED=2" "CAP_GPUI_LIBRARY_SEED_IMAGES=$ASSETS_DIR/seed")
	fi
	env \
		DYLD_FRAMEWORK_PATH="$fw" \
		DYLD_LIBRARY_PATH="$lib" \
		CAP_GPUI_APP_DATA_DIR="$prof/data" \
		CAP_GPUI_TAURI_STORE="$prof/data/store" \
		CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
		CAP_GPUI_LOG_DIR="$prof/logs" \
		CAP_GPUI_AUTO_NO_MIC=1 \
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE="$locale" \
		CAP_GPUI_AUTO_LIBRARY="$auto_page" \
		CAP_GPUI_LIBRARY_LAYOUT="$layout" \
		RUST_LOG=cap_gpui=info \
		${extra_env[@]+"${extra_env[@]}"} \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

analyze_ocr() {
	local png="$1" ocr_log="$2"
	"$PROBE" dump-ocr "$png" 0.0 1.0 0.0 1.0 > "$ocr_log"
	"$PYTHON_BIN" - "$ocr_log" <<'PY'
import sys

lines = []
with open(sys.argv[1], encoding="utf-8", errors="ignore") as f:
	for raw in f:
		parts = raw.strip().split(" ", 2)
		if len(parts) == 3:
			lines.append((float(parts[0]), float(parts[1]), parts[2]))

content = [(x, y, t) for x, y, t in lines if x >= 0.21 and y >= 0.128]
filter_band = [(x, y, t) for x, y, t in lines if x >= 0.20 and 0.065 <= y <= 0.125]

studio_titles = [(x, y, t) for x, y, t in content if "studio demo" in t.lower()]
instant_titles = [(x, y, t) for x, y, t in content if "instant demo" in t.lower()]
untyped_titles = [(x, y, t) for x, y, t in content if "export flow" in t.lower()]

has_studio = 1 if studio_titles else 0
has_instant = 1 if instant_titles else 0
has_untyped = 1 if untyped_titles else 0
count = has_studio + has_instant + has_untyped

badge_studio = 0
badge_instant = 0
for x, y, t in content:
	tl = t.lower()
	if "demo" in tl or "no matching" in tl or "no studio" in tl or "no instant" in tl:
		continue
	if "studio" in tl:
		badge_studio += 1
	if "instant" in tl:
		badge_instant += 1

untyped_badge = 0
if untyped_titles:
	ux, uy, _ = untyped_titles[0]
	for x, y, t in content:
		tl = t.lower()
		if "demo" in tl or "export flow" in tl:
			continue
		if abs(y - uy) < 0.065 and abs(x - ux) < 0.18:
			if "studio" in tl or "instant" in tl:
				untyped_badge = 1

fb_text = " ".join(t.lower() for _, _, t in filter_band)
fb_present = 1 if ("all" in fb_text and "studio" in fb_text and "instant" in fb_text) else 0
empty_studio = 1 if any("no matching studio recordings" in t.lower() for _, _, t in content) else 0
has_shot_alpha = 1 if any("shot alpha" in t.lower() for _, _, t in content) else 0

print(
	f"count={count} studio={has_studio} instant={has_instant} untyped={has_untyped} "
	f"fb={fb_present} badge_studio={badge_studio} badge_instant={badge_instant} "
	f"untyped_badge={untyped_badge} empty_studio={empty_studio} shot_alpha={has_shot_alpha}"
)
PY
}

get_metric() {
	local summary="$1" key="$2"
	echo "$summary" | tr ' ' '\n' | awk -F= -v k="$key" '$1 == k { print $2; exit }'
}

capture_win() {
	local wid="$1" out_png="$2"
	"$PROBE" move 20 20
	sleep 0.25
	/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
}

TABLE="$OUT_DIR/mac-5167-table.txt"
{
	echo "PR #5167 macOS Real-App Proof"
	echo "base=c939bae17a5a3112cdae01b441b3355e29360bee head=c54066aca64f9dde091f7f4bdd6685160737ee52"
	echo ""
	printf "| %-24s | %-62s | %-10s |\n" "row" "details" "status"
	printf "|--------------------------|----------------------------------------------------------------|------------|\n"
} > "$TABLE"

log_row() {
	printf "| %-24s | %-62s | %-10s |\n" "$1" "$2" "$3" | tee -a "$TABLE"
}

FAILURES=0

# Row 1: Base vs Head Recordings filter counts + badges
prof="$(mktemp -d "$OUT_DIR/prof-row1-base-XXXXXX")"
pid="$(start_library "$BASE_BIN" "$prof" "$OUT_DIR/logs/row1-base.log" light en magazine home 1 1 1)"
win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
win="$("$PROBE" resize-win "$pid" "Cap Library" 100 80 1040 700)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.6
"$PROBE" key 19 cmd
sleep 1.4
capture_win "$wid" "$OUT_DIR/logs/mac-row1-base.png"
r1_base="$(analyze_ocr "$OUT_DIR/logs/mac-row1-base.png" "$OUT_DIR/logs/mac-row1-base.ocr.txt")"
stop_cap "$pid"
rm -rf "$prof"

prof="$(mktemp -d "$OUT_DIR/prof-row1-head-XXXXXX")"
pid="$(start_library "$HEAD_BIN" "$prof" "$OUT_DIR/logs/row1-head.log" light en magazine home 1 1 1)"
win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
win="$("$PROBE" resize-win "$pid" "Cap Library" 100 80 1040 700)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.6
"$PROBE" key 19 cmd
sleep 1.4
capture_win "$wid" "$OUT_DIR/mac-rec-tile-en-light.png"
"$PROBE" ax-dump "$pid" "Cap Library" > "$OUT_DIR/logs/mac-row1-head-all.ax.txt" || true
r1_all="$(analyze_ocr "$OUT_DIR/mac-rec-tile-en-light.png" "$OUT_DIR/logs/mac-row1-head-all.ocr.txt")"

read -r sx sy <<< "$("$PROBE" find-text "$OUT_DIR/mac-rec-tile-en-light.png" "Studio" "$wx" "$wy" "$ww" "$wh" 0.21 0.65 0.065 0.125)"
"$PROBE" click "$sx" "$sy"
sleep 0.9
capture_win "$wid" "$OUT_DIR/mac-rec-filter-studio-head.png"
r1_studio="$(analyze_ocr "$OUT_DIR/mac-rec-filter-studio-head.png" "$OUT_DIR/logs/mac-row1-head-studio.ocr.txt")"

read -r ix iy <<< "$("$PROBE" find-text "$OUT_DIR/mac-rec-tile-en-light.png" "Instant" "$wx" "$wy" "$ww" "$wh" 0.21 0.65 0.065 0.125)"
"$PROBE" click "$ix" "$iy"
sleep 0.9
capture_win "$wid" "$OUT_DIR/mac-rec-filter-instant-head.png"
r1_instant="$(analyze_ocr "$OUT_DIR/mac-rec-filter-instant-head.png" "$OUT_DIR/logs/mac-row1-head-instant.ocr.txt")"

read -r ax ay <<< "$("$PROBE" find-text "$OUT_DIR/mac-rec-tile-en-light.png" "All" "$wx" "$wy" "$ww" "$wh" 0.21 0.65 0.065 0.125)"
"$PROBE" click "$ax" "$ay"
sleep 0.9
capture_win "$wid" "$OUT_DIR/logs/mac-row1-head-all-back.png"
r1_all_back="$(analyze_ocr "$OUT_DIR/logs/mac-row1-head-all-back.png" "$OUT_DIR/logs/mac-row1-head-all-back.ocr.txt")"
stop_cap "$pid"
rm -rf "$prof"

r1_status="PASS"
if [ "$(get_metric "$r1_base" count)" != "3" ] \
	|| [ "$(get_metric "$r1_base" fb)" != "0" ] \
	|| [ "$(get_metric "$r1_all" count)" != "3" ] \
	|| [ "$(get_metric "$r1_all" fb)" != "1" ] \
	|| [ "$(get_metric "$r1_all" badge_studio)" -lt 1 ] \
	|| [ "$(get_metric "$r1_all" badge_instant)" -lt 1 ] \
	|| [ "$(get_metric "$r1_all" untyped_badge)" != "0" ] \
	|| [ "$(get_metric "$r1_studio" count)" != "1" ] \
	|| [ "$(get_metric "$r1_studio" studio)" != "1" ] \
	|| [ "$(get_metric "$r1_instant" count)" != "1" ] \
	|| [ "$(get_metric "$r1_instant" instant)" != "1" ] \
	|| [ "$(get_metric "$r1_all_back" count)" != "3" ]; then
	r1_status="FAIL"
	FAILURES=$((FAILURES + 1))
fi
log_row "row1:filter+badges" "base(c=$(get_metric "$r1_base" count),fb=$(get_metric "$r1_base" fb)) head(all=$(get_metric "$r1_all" count),stu=$(get_metric "$r1_studio" count),ins=$(get_metric "$r1_instant" count),bS=$(get_metric "$r1_all" badge_studio),bI=$(get_metric "$r1_all" badge_instant),uB=$(get_metric "$r1_all" untyped_badge))" "$r1_status"

# Row 2: List view + Search composition
prof="$(mktemp -d "$OUT_DIR/prof-row2-list-XXXXXX")"
pid="$(start_library "$HEAD_BIN" "$prof" "$OUT_DIR/logs/row2-list.log" light en list recordings 1 1 1)"
win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
win="$("$PROBE" resize-win "$pid" "Cap Library" 100 80 1040 700)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.8
capture_win "$wid" "$OUT_DIR/mac-rec-list-en-light.png"
r2_list="$(analyze_ocr "$OUT_DIR/mac-rec-list-en-light.png" "$OUT_DIR/logs/mac-row2-list-all.ocr.txt")"

read -r sx sy <<< "$("$PROBE" find-text "$OUT_DIR/mac-rec-list-en-light.png" "Studio" "$wx" "$wy" "$ww" "$wh" 0.21 0.65 0.065 0.125)"
"$PROBE" click "$sx" "$sy"
sleep 0.7

if search_pos="$("$PROBE" find-text "$OUT_DIR/mac-rec-list-en-light.png" "Search" "$wx" "$wy" "$ww" "$wh" 0.45 0.95 0.00 0.08 2>/dev/null)"; then
	read -r qx qy <<< "$search_pos"
else
	qx=$((wx + ww - 220))
	qy=$((wy + 26))
fi

"$PROBE" click "$qx" "$qy"
sleep 0.3
"$PROBE" type "Studio"
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row2-search-studio.png"
r2_match="$(analyze_ocr "$OUT_DIR/logs/mac-row2-search-studio.png" "$OUT_DIR/logs/mac-row2-search-studio.ocr.txt")"

"$PROBE" key 0 cmd
sleep 0.15
"$PROBE" key 51
sleep 0.15
"$PROBE" type "Instant"
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row2-search-empty.png"
r2_empty="$(analyze_ocr "$OUT_DIR/logs/mac-row2-search-empty.png" "$OUT_DIR/logs/mac-row2-search-empty.ocr.txt")"

"$PROBE" key 0 cmd
sleep 0.15
"$PROBE" key 51
sleep 0.15
"$PROBE" key 53
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row2-search-cleared.png"
r2_cleared="$(analyze_ocr "$OUT_DIR/logs/mac-row2-search-cleared.png" "$OUT_DIR/logs/mac-row2-search-cleared.ocr.txt")"
stop_cap "$pid"
rm -rf "$prof"

r2_status="PASS"
if [ "$(get_metric "$r2_list" count)" != "3" ] \
	|| [ "$(get_metric "$r2_match" count)" != "1" ] \
	|| [ "$(get_metric "$r2_match" studio)" != "1" ] \
	|| [ "$(get_metric "$r2_empty" count)" != "0" ] \
	|| [ "$(get_metric "$r2_empty" empty_studio)" != "1" ] \
	|| [ "$(get_metric "$r2_cleared" count)" != "1" ] \
	|| [ "$(get_metric "$r2_cleared" studio)" != "1" ]; then
	r2_status="FAIL"
	FAILURES=$((FAILURES + 1))
fi
log_row "row2:list+search" "list=$(get_metric "$r2_list" count) stu+qStu=$(get_metric "$r2_match" count) stu+qIns=$(get_metric "$r2_empty" count)/empty=$(get_metric "$r2_empty" empty_studio) clr=$(get_metric "$r2_cleared" count)" "$r2_status"

# Row 3: Keyboard reachability (Tab + Right/Left) + mouse focus recovery (Cmd+3, Up/Down)
prof="$(mktemp -d "$OUT_DIR/prof-row3-kbd-XXXXXX")"
pid="$(start_library "$HEAD_BIN" "$prof" "$OUT_DIR/logs/row3-kbd.log" light en magazine recordings 1 1 1)"
win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
win="$("$PROBE" resize-win "$pid" "Cap Library" 100 80 1040 700)"
read -r _ wid wx wy ww wh <<< "$win"
"$PROBE" activate "$pid"
sleep 1.8

tabs_used=0
r3_right1=""
for attempt in 1 2 3 4; do
	"$PROBE" key 48
	tabs_used=$((tabs_used + 1))
	sleep 0.35
	if [ "$attempt" -ge 2 ]; then
		capture_win "$wid" "$OUT_DIR/logs/mac-row3-tab-${tabs_used}.png"
		"$PROBE" key 124
		sleep 0.65
		capture_win "$wid" "$OUT_DIR/logs/mac-row3-right1.png"
		r3_right1="$(analyze_ocr "$OUT_DIR/logs/mac-row3-right1.png" "$OUT_DIR/logs/mac-row3-right1.ocr.txt")"
		if [ "$(get_metric "$r3_right1" count)" = "1" ] && [ "$(get_metric "$r3_right1" studio)" = "1" ]; then
			break
		fi
	fi
done

"$PROBE" key 124
sleep 0.65
capture_win "$wid" "$OUT_DIR/logs/mac-row3-right2.png"
r3_right2="$(analyze_ocr "$OUT_DIR/logs/mac-row3-right2.png" "$OUT_DIR/logs/mac-row3-right2.ocr.txt")"

"$PROBE" key 124
sleep 0.65
capture_win "$wid" "$OUT_DIR/logs/mac-row3-right3.png"
r3_right3="$(analyze_ocr "$OUT_DIR/logs/mac-row3-right3.png" "$OUT_DIR/logs/mac-row3-right3.ocr.txt")"

"$PROBE" key 123
sleep 0.65
capture_win "$wid" "$OUT_DIR/logs/mac-row3-left1.png"
r3_left1="$(analyze_ocr "$OUT_DIR/logs/mac-row3-left1.png" "$OUT_DIR/logs/mac-row3-left1.ocr.txt")"

"$PROBE" key 123
sleep 0.65
capture_win "$wid" "$OUT_DIR/logs/mac-row3-left2.png"
r3_left2="$(analyze_ocr "$OUT_DIR/logs/mac-row3-left2.png" "$OUT_DIR/logs/mac-row3-left2.ocr.txt")"

"$PROBE" key 123
sleep 0.65
capture_win "$wid" "$OUT_DIR/logs/mac-row3-left3.png"
r3_left3="$(analyze_ocr "$OUT_DIR/logs/mac-row3-left3.png" "$OUT_DIR/logs/mac-row3-left3.ocr.txt")"

read -r sx sy <<< "$("$PROBE" find-text "$OUT_DIR/logs/mac-row3-left3.png" "Studio" "$wx" "$wy" "$ww" "$wh" 0.21 0.65 0.065 0.125)"
"$PROBE" click "$sx" "$sy"
sleep 0.7
capture_win "$wid" "$OUT_DIR/logs/mac-row3-mouse-studio.png"
r3_mstu="$(analyze_ocr "$OUT_DIR/logs/mac-row3-mouse-studio.png" "$OUT_DIR/logs/mac-row3-mouse-studio.ocr.txt")"

"$PROBE" key 20 cmd
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row3-cmd3.png"
r3_cmd3="$(analyze_ocr "$OUT_DIR/logs/mac-row3-cmd3.png" "$OUT_DIR/logs/mac-row3-cmd3.ocr.txt")"

"$PROBE" key 126
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row3-up.png"
r3_up="$(analyze_ocr "$OUT_DIR/logs/mac-row3-up.png" "$OUT_DIR/logs/mac-row3-up.ocr.txt")"

"$PROBE" key 125
sleep 0.8
capture_win "$wid" "$OUT_DIR/logs/mac-row3-down.png"
r3_down="$(analyze_ocr "$OUT_DIR/logs/mac-row3-down.png" "$OUT_DIR/logs/mac-row3-down.ocr.txt")"
stop_cap "$pid"
rm -rf "$prof"

r3_status="PASS"
if [ "$(get_metric "$r3_right1" studio)" != "1" ] \
	|| [ "$(get_metric "$r3_right1" count)" != "1" ] \
	|| [ "$(get_metric "$r3_right2" instant)" != "1" ] \
	|| [ "$(get_metric "$r3_right2" count)" != "1" ] \
	|| [ "$(get_metric "$r3_right3" count)" != "3" ] \
	|| [ "$(get_metric "$r3_left1" instant)" != "1" ] \
	|| [ "$(get_metric "$r3_left2" studio)" != "1" ] \
	|| [ "$(get_metric "$r3_left3" count)" != "3" ] \
	|| [ "$(get_metric "$r3_mstu" studio)" != "1" ] \
	|| [ "$(get_metric "$r3_cmd3" shot_alpha)" != "1" ] \
	|| [ "$(get_metric "$r3_up" studio)" != "1" ] \
	|| [ "$(get_metric "$r3_down" shot_alpha)" != "1" ]; then
	r3_status="FAIL"
	FAILURES=$((FAILURES + 1))
fi
log_row "row3:kbd+focus" "tabs=$tabs_used R=$(get_metric "$r3_right1" count)/$(get_metric "$r3_right2" count)/$(get_metric "$r3_right3" count) L=$(get_metric "$r3_left1" count)/$(get_metric "$r3_left2" count)/$(get_metric "$r3_left3" count) cmd3=$(get_metric "$r3_cmd3" shot_alpha) up=$(get_metric "$r3_up" studio) dn=$(get_metric "$r3_down" shot_alpha)" "$r3_status"

# Additional required head Recordings stills (en dark + de light/dark 720px)
capture_still() {
	local bin="$1" theme="$2" locale="$3" layout="$4" page="$5" use_seed="$6" inc_rec="$7" inc_shots="$8" w="$9" h="${10}" out_png="${11}" tag="${12}"
	local prof pid win wid wx wy ww wh
	prof="$(mktemp -d "$OUT_DIR/prof-${tag}-XXXXXX")"
	pid="$(start_library "$bin" "$prof" "$OUT_DIR/logs/${tag}.log" "$theme" "$locale" "$layout" "$page" "$use_seed" "$inc_rec" "$inc_shots")"
	win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
	win="$("$PROBE" resize-win "$pid" "Cap Library" 100 80 "$w" "$h")"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 1.8
	capture_win "$wid" "$out_png"
	stop_cap "$pid"
	rm -rf "$prof"
}

capture_still "$HEAD_BIN" dark  en magazine recordings 1 1 0 1040 700 "$OUT_DIR/mac-rec-tile-en-dark.png"     "rec-tile-en-dark"
capture_still "$HEAD_BIN" dark  en list     recordings 1 1 0 1040 700 "$OUT_DIR/mac-rec-list-en-dark.png"     "rec-list-en-dark"
capture_still "$HEAD_BIN" light de magazine recordings 1 1 0 720  700 "$OUT_DIR/mac-rec-tile-de-light-720.png"  "rec-tile-de-light-720"
capture_still "$HEAD_BIN" dark  de magazine recordings 1 1 0 720  700 "$OUT_DIR/mac-rec-tile-de-dark-720.png"   "rec-tile-de-dark-720"
capture_still "$HEAD_BIN" light de list     recordings 1 1 0 720  700 "$OUT_DIR/mac-rec-list-de-light-720.png"  "rec-list-de-light-720"
capture_still "$HEAD_BIN" dark  de list     recordings 1 1 0 720  700 "$OUT_DIR/mac-rec-list-de-dark-720.png"   "rec-list-de-dark-720"

# Row 4: Screenshots section pixel-identical base vs head (en, light, 1040x700, no seed)
capture_still "$BASE_BIN" light en magazine screenshots 0 0 1 1040 700 "$OUT_DIR/mac-shots-tile-base.png" "shots-tile-base"
capture_still "$HEAD_BIN" light en magazine screenshots 0 0 1 1040 700 "$OUT_DIR/mac-shots-tile-head.png" "shots-tile-head"
capture_still "$BASE_BIN" light en list     screenshots 0 0 1 1040 700 "$OUT_DIR/mac-shots-list-base.png" "shots-list-base"
capture_still "$HEAD_BIN" light en list     screenshots 0 0 1 1040 700 "$OUT_DIR/mac-shots-list-head.png" "shots-list-head"

diff_tile="$("$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" diff-pngs "$OUT_DIR/mac-shots-tile-base.png" "$OUT_DIR/mac-shots-tile-head.png")"
diff_list="$("$PYTHON_BIN" "$SCRIPTS_DIR/fixtures.py" diff-pngs "$OUT_DIR/mac-shots-list-base.png" "$OUT_DIR/mac-shots-list-head.png")"

r4_tile_status="PASS"
if [ "$(get_metric "$diff_tile" diff_px)" != "0" ]; then
	r4_tile_status="DIFF"
fi
r4_list_status="PASS"
if [ "$(get_metric "$diff_list" diff_px)" != "0" ]; then
	r4_list_status="DIFF"
fi
log_row "row4:shots-tile-diff" "$diff_tile" "$r4_tile_status"
log_row "row4:shots-list-diff" "$diff_list" "$r4_list_status"

{
	echo ""
	echo "RAW_DIFF_TILE: $diff_tile"
	echo "RAW_DIFF_LIST: $diff_list"
	echo "FAILURES=$FAILURES"
} >> "$TABLE"

echo ""
cat "$TABLE"
ls -la "$OUT_DIR"
exit "$FAILURES"
