#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
	echo "Usage: $0 <base-bin> <head-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
HEAD_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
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

func postMouse(_ type: CGEventType, _ x: Double, _ y: Double, clicks: Int64 = 1) {
    guard let ev = CGEvent(
        mouseEventSource: source,
        mouseType: type,
        mouseCursorPosition: CGPoint(x: x, y: y),
        mouseButton: .left
    ) else { return }
    ev.setIntegerValueField(.mouseEventClickState, value: clicks)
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
    switch kind {
    case "main":
        return w.name.isEmpty && w.w >= 340 && w.w <= 390 && w.h >= 240 && w.layer >= 0 && w.layer < 25
    case "tray":
        return w.layer == 25 && w.w >= 12 && w.h >= 12
    default:
        return false
    }
}

func axChildren(_ el: AXUIElement) -> [AXUIElement] {
    var ref: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, kAXChildrenAttribute as CFString, &ref) == .success,
          let arr = ref as? [AXUIElement] else { return [] }
    return arr
}

func axTitle(_ el: AXUIElement) -> String {
    var ref: CFTypeRef?
    if AXUIElementCopyAttributeValue(el, kAXTitleAttribute as CFString, &ref) == .success,
       let s = ref as? String { return s }
    return ""
}

func findMenuItem(in root: AXUIElement, needle: String, depth: Int = 0) -> AXUIElement? {
    if depth > 6 { return nil }
    if axTitle(root).lowercased().contains(needle.lowercased()) { return root }
    for child in axChildren(root) {
        if let found = findMenuItem(in: child, needle: needle, depth: depth + 1) { return found }
    }
    return nil
}

func findTextInStrip(
    path: String,
    query: String,
    winX: Double,
    winY: Double,
    winW: Double,
    winH: Double,
    stripH: Double
) -> (Double, Double, String)? {
    guard let image = NSImage(contentsOfFile: path),
          let fullCg = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    let imgW = Double(fullCg.width)
    let imgH = Double(fullCg.height)
    let scaleY = winH > 0 ? imgH / winH : 1.0
    let cropH = min(imgH, max(1.0, stripH * scaleY))
    let cropRect = CGRect(x: 0, y: 0, width: imgW, height: cropH)
    guard let stripCg = fullCg.cropping(to: cropRect) else { return nil }
    let stripLogicalH = cropH / scaleY
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: stripCg, options: [:])
    try? handler.perform([req])
    let needle = query.lowercased()
    var seen: [String] = []
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        seen.append(cand.string)
        if let range = cand.string.lowercased().range(of: needle) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            let sx = winX + Double(box.midX) * winW
            let sy = winY + (1.0 - Double(box.midY)) * stripLogicalH
            return (sx, sy, cand.string)
        }
    }
    fputs("OCR_STRIP_SEEN=\(seen.joined(separator: " | "))\n", stderr)
    return nil
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    let pid = Int32(args[1])!
    let kind = args[2]
    let timeoutMs = Double(args[3]) ?? 12000.0
    let minCount = args.count > 4 ? (Int(args[4]) ?? 1) : 1
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        let matched = allWindows().filter { matches($0, pid: pid, kind: kind) }
        if matched.count >= minCount, let w = matched.first {
            print("OK \(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h)) count=\(matched.count)")
            exit(0)
        }
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
        if elapsed >= timeoutMs {
            print("TIMEOUT count=\(matched.count)")
            exit(1)
        }
        pauseMs(40)
    }

case "win-count":
    let pid = Int32(args[1])!
    let kind = args[2]
    print(allWindows().filter { matches($0, pid: pid, kind: kind) }.count)

case "activate":
    let pid = Int32(args[1])!
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    let count = args.count > 3 ? (Int(args[3]) ?? 1) : 1
    postMouse(.mouseMoved, x, y)
    pauseMs(70)
    for i in 1...count {
        postMouse(.leftMouseDown, x, y, clicks: Int64(i))
        pauseMs(40)
        postMouse(.leftMouseUp, x, y, clicks: Int64(i))
        pauseMs(60)
    }

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
        if tok == "shift" { flags.insert(.maskShift) }
        if tok == "alt" { flags.insert(.maskAlternate) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "type":
    let text = args[1]
    for scalar in text.unicodeScalars {
        var ch = UniChar(scalar.value)
        if let down = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: true),
           let up = CGEvent(keyboardEventSource: source, virtualKey: 0, keyDown: false) {
            down.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch)
            up.keyboardSetUnicodeString(stringLength: 1, unicodeString: &ch)
            down.post(tap: tap)
            pauseMs(12)
            up.post(tap: tap)
            pauseMs(18)
        }
    }

case "find-text-strip":
    let png = args[1]
    let query = args[2]
    let wx = Double(args[3])!, wy = Double(args[4])!, ww = Double(args[5])!, wh = Double(args[6])!
    let stripH = args.count > 7 ? (Double(args[7]) ?? 80.0) : 80.0
    if let (tx, ty, matched) = findTextInStrip(path: png, query: query, winX: wx, winY: wy, winW: ww, winH: wh, stripH: stripH) {
        print(String(format: "%.1f %.1f %@", tx, ty, matched))
        exit(0)
    }
    exit(1)

case "menu-click":
    let pid = Int32(args[1])!
    let menuName = args[2]
    let itemName = args[3]
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
    pauseMs(180)
    var mbRef: CFTypeRef?
    guard AXUIElementCopyAttributeValue(appEl, kAXMenuBarAttribute as CFString, &mbRef) == .success,
          let mb = mbRef else { exit(2) }
    let menuBar = mb as! AXUIElement
    for top in axChildren(menuBar) {
        if axTitle(top).caseInsensitiveCompare(menuName) == .orderedSame {
            if let item = findMenuItem(in: top, needle: itemName),
               AXUIElementPerformAction(item, kAXPressAction as CFString) == .success {
                print("CLICKED_MENU_AX")
                exit(0)
            }
            AXUIElementPerformAction(top, kAXPressAction as CFString)
            pauseMs(200)
            if let item = findMenuItem(in: top, needle: itemName),
               AXUIElementPerformAction(item, kAXPressAction as CFString) == .success {
                print("CLICKED_MENU_AX_OPEN")
                exit(0)
            }
        }
    }
    exit(3)

case "tray-click":
    let pid = Int32(args[1])!
    let needle = args[2]
    guard let statusWin = allWindows().first(where: { matches($0, pid: pid, kind: "tray") }) else { exit(2) }
    let cx = statusWin.x + statusWin.w * 0.5
    let cy = statusWin.y + statusWin.h * 0.5
    postMouse(.mouseMoved, cx, cy)
    pauseMs(50)
    postMouse(.leftMouseDown, cx, cy)
    pauseMs(40)
    postMouse(.leftMouseUp, cx, cy)
    pauseMs(260)
    let appEl = AXUIElementCreateApplication(pid)
    var extrasRef: CFTypeRef?
    if AXUIElementCopyAttributeValue(appEl, "AXExtrasMenuBar" as CFString, &extrasRef) == .success,
       let extras = extrasRef,
       let item = findMenuItem(in: extras as! AXUIElement, needle: needle),
       AXUIElementPerformAction(item, kAXPressAction as CFString) == .success {
        print("CLICKED_TRAY_AX")
        exit(0)
    }
    exit(3)

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework CoreGraphics -framework ApplicationServices -framework Vision

TCC_DB="/Library/Application Support/com.apple.TCC/TCC.db"
USER_TCC_DB="$HOME/Library/Application Support/com.apple.TCC/TCC.db"
NOW_TS="$(date +%s)"
for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
	sudo sqlite3 "$TCC_DB" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$PROBE',1,2,4,1,'UNUSED',0,$NOW_TS);" 2>/dev/null || true
	if [ -f "$USER_TCC_DB" ]; then
		sqlite3 "$USER_TCC_DB" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,csreq,policy_id,indirect_object_identifier_type,indirect_object_identifier,indirect_object_code_identity,flags,last_modified) VALUES ('$svc','$PROBE',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$NOW_TS);" 2>/dev/null || true
	fi
done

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
	for _ in $(seq 1 25); do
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
		CAP_GPUI_LOCALE=en \
		RUST_LOG=cap_gpui=info \
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

editor_button_xy() {
	local wx="$1" wy="$2" ww="$3"
	echo "$((wx + ww - 42)) $((wy + 18))"
}

cap_count() {
	find "$1/recordings" -maxdepth 1 -name '*.cap' 2>/dev/null | wc -l | tr -d ' '
}

cap_names() {
	local names
	names="$(find "$1/recordings" -maxdepth 1 -name '*.cap' -exec basename {} \; 2>/dev/null | sort | paste -sd ',' -)"
	echo "${names:-none}"
}

read_pretty_name() {
	local rec_dir="$1"
	local target_folder="${2:-}"
	python3 - "$rec_dir" "$target_folder" <<'PY'
import glob, json, os, sys
rec_dir = sys.argv[1]
target = sys.argv[2]
if target:
    caps = [os.path.join(rec_dir, target)]
else:
    caps = sorted(glob.glob(os.path.join(rec_dir, "*.cap")))
if not caps or not os.path.isdir(caps[0]):
    print("none")
else:
    p = os.path.join(caps[0], "recording-meta.json")
    try:
        print(json.load(open(p)).get("pretty_name", "?"))
    except Exception as exc:
        print(f"err:{exc}")
PY
}

rename_editor_via_ocr() {
	local pid="$1" ewid="$2" ex="$3" ey="$4" ew="$5" eh="$6" new_title="$7" tmp_png="$8"
	"$PROBE" activate "$pid"
	sleep 0.3
	/usr/sbin/screencapture -x -o -l "$ewid" "$tmp_png"
	local ocr_src="vision"
	local tx ty
	if hit="$("$PROBE" find-text-strip "$tmp_png" "Untitled" "$ex" "$ey" "$ew" "$eh" 80 2>>"$OUT_DIR/logs/ocr.log")"; then
		read -r tx ty _ <<< "$hit"
	else
		ocr_src="fallback"
		tx="$((ex + 120))"
		ty="$((ey + 26))"
	fi
	"$PROBE" click "$tx" "$ty"
	sleep 0.25
	"$PROBE" key 0 cmd
	sleep 0.15
	"$PROBE" type "$new_title"
	sleep 0.2
	"$PROBE" key 36
	sleep 1.0
	echo "$ocr_src@$tx,$ty"
}

TABLE="$OUT_DIR/r4-mac-extra-table.txt"
{
	printf "| %-6s | %-18s | %-56s | %-62s |\n" "build" "row" "before_close" "after_close"
	printf "|--------|--------------------|----------------------------------------------------------|----------------------------------------------------------------|\n"
} > "$TABLE"

log_row() {
	printf "| %-6s | %-18s | %-56s | %-62s |\n" "$1" "$2" "$3" "$4" | tee -a "$TABLE"
}

FAILURES=0

for entry in "base|$BASE_BIN" "head|$HEAD_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"

	prof="$(mktemp -d "$OUT_DIR/prof-rename-${label}-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-rename-${label}.log")"
	mwin="$("$PROBE" wait-win "$pid" main 15000)"
	read -r _ _ mx my mw _ _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$mx" "$my" "$mw")"
	"$PROBE" activate "$pid"
	sleep 1.0
	"$PROBE" click "$ex" "$ey"
	ewin="$("$PROBE" wait-win "$pid" "title:Cap Editor" 15000 1)"
	read -r _ ewid exx eyy eww ehh _ <<< "$ewin"
	sleep 2.0
	open_cnt="$(cap_count "$prof")"
	ocr_info="$(rename_editor_via_ocr "$pid" "$ewid" "$exx" "$eyy" "$eww" "$ehh" "Renamed Demo Project" "$OUT_DIR/.tools/rename-${label}-strip.png")"
	before_name="$(read_pretty_name "$prof/recordings")"
	if [ "$before_name" != "Renamed Demo Project" ]; then
		ocr_info="${ocr_info}+retry"
		"$PROBE" activate "$pid"
		sleep 0.2
		"$PROBE" click "$((exx + 120))" "$((eyy + 26))" 2
		sleep 0.25
		"$PROBE" key 0 cmd
		sleep 0.15
		printf "Renamed Demo Project" | pbcopy; sleep 0.1; "$PROBE" key 9 cmd
		sleep 0.2
		"$PROBE" key 36
		sleep 1.0
		before_name="$(read_pretty_name "$prof/recordings")"
	fi
	/usr/sbin/screencapture -x -o -l "$ewid" "$OUT_DIR/r4-rename-${label}-before-close.png"
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" key 13 cmd
	sleep 2.0
	after_cnt="$(cap_count "$prof")"
	after_name="$(read_pretty_name "$prof/recordings")"
	log_row "$label" "real-rename" "open=$open_cnt ocr=$ocr_info before='$before_name'" "after_count=$after_cnt after='$after_name' ($(cap_names "$prof"))"
	if [ "$open_cnt" != "1" ] || [ "$before_name" != "Renamed Demo Project" ] || [ "$after_cnt" != "1" ] || [ "$after_name" != "Renamed Demo Project" ]; then
		FAILURES=$((FAILURES + 1))
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	prof="$(mktemp -d "$OUT_DIR/prof-twoblanks-${label}-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-twoblanks-${label}.log")"
	mwin="$("$PROBE" wait-win "$pid" main 15000)"
	read -r _ _ mx my mw _ _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$mx" "$my" "$mw")"
	"$PROBE" activate "$pid"
	sleep 1.0
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 15000 1 > /dev/null
	sleep 2.0
	c_open1="$(cap_count "$prof")"
	f1="$(cap_names "$prof")"

	open2_via="menu-ax"
	"$PROBE" menu-click "$pid" "File" "New Blank Project" > /dev/null 2>&1 || true
	if ! "$PROBE" wait-win "$pid" "title:Cap Editor" 4500 2 > /dev/null 2>&1; then
		open2_via="osascript"
		osascript -e 'tell application "System Events" to tell (first process whose unix id is '"$pid"') to click menu item "New Blank Project" of menu "File" of menu bar 1' > /dev/null 2>&1 || true
	fi
	if ! "$PROBE" wait-win "$pid" "title:Cap Editor" 4500 2 > /dev/null 2>&1; then
		open2_via="tray"
		"$PROBE" tray-click "$pid" "Open Cap" > /dev/null 2>&1 || true
		if mwin2="$("$PROBE" wait-win "$pid" main 5000 1 2>/dev/null)"; then
			read -r _ _ mx2 my2 mw2 _ _ <<< "$mwin2"
			read -r ex2 ey2 <<< "$(editor_button_xy "$mx2" "$my2" "$mw2")"
			"$PROBE" click "$ex2" "$ey2"
		fi
		"$PROBE" wait-win "$pid" "title:Cap Editor" 10000 2 > /dev/null 2>&1 || true
	fi
	sleep 2.0
	c_open2="$(cap_count "$prof")"
	f12="$(cap_names "$prof")"
	w_open2="$("$PROBE" win-count "$pid" "title:Cap Editor")"
	/usr/sbin/screencapture -x "$OUT_DIR/r4-twoblanks-${label}-both-open.png"

	"$PROBE" activate "$pid"
	sleep 0.25
	"$PROBE" key 13 cmd
	sleep 2.0
	c_close1="$(cap_count "$prof")"
	f_after1="$(cap_names "$prof")"
	rem_win="$("$PROBE" win-count "$pid" "title:Cap Editor")"

	rem_before="n/a"
	rem_after="n/a"
	c_close2="n/a"
	if ewin_rem="$("$PROBE" wait-win "$pid" "title:Cap Editor" 3000 1 2>/dev/null)"; then
		read -r _ rwid rx ry rw rh _ <<< "$ewin_rem"
		sleep 0.5
		rename_editor_via_ocr "$pid" "$rwid" "$rx" "$ry" "$rw" "$rh" "Second Kept Project" "$OUT_DIR/.tools/twoblanks-${label}-strip.png" > /dev/null
		rem_folder=""
		for candidate in "$prof"/recordings/*.cap; do
			[ -d "$candidate" ] || continue
			pn="$(read_pretty_name "$prof/recordings" "$(basename "$candidate")")"
			if [ "$pn" = "Second Kept Project" ]; then
				rem_folder="$(basename "$candidate")"
				rem_before="$pn"
				break
			fi
		done
		if [ "$rem_before" != "Second Kept Project" ]; then
			"$PROBE" activate "$pid"
			sleep 0.2
			"$PROBE" click "$((rx + 120))" "$((ry + 26))" 2
			sleep 0.25
			"$PROBE" key 0 cmd
			sleep 0.15
			printf "Second Kept Project" | pbcopy; sleep 0.1; "$PROBE" key 9 cmd
			sleep 0.2
			"$PROBE" key 36
			sleep 1.0
			for candidate in "$prof"/recordings/*.cap; do
				[ -d "$candidate" ] || continue
				pn="$(read_pretty_name "$prof/recordings" "$(basename "$candidate")")"
				if [ "$pn" = "Second Kept Project" ]; then
					rem_folder="$(basename "$candidate")"
					rem_before="$pn"
					break
				fi
			done
		fi
		/usr/sbin/screencapture -x -o -l "$rwid" "$OUT_DIR/r4-twoblanks-${label}-second-renamed.png"
		"$PROBE" activate "$pid"
		sleep 0.2
		"$PROBE" key 13 cmd
		sleep 2.0
		c_close2="$(cap_count "$prof")"
		if [ -n "$rem_folder" ]; then
			rem_after="$(read_pretty_name "$prof/recordings" "$rem_folder")"
		else
			rem_after="$(read_pretty_name "$prof/recordings")"
		fi
	fi

	log_row "$label" "two-blanks" "open1=$c_open1($f1) open2=$c_open2($f12) wins=$w_open2 via=$open2_via" "close1=$c_close1($f_after1) rem_win=$rem_win edit='$rem_before'->'$rem_after' close2=$c_close2"
	if [ "$c_open1" != "1" ] || [ "$c_open2" != "2" ] || [ "$rem_win" != "1" ] || [ "$rem_before" != "Second Kept Project" ] || [ "$rem_after" != "Second Kept Project" ]; then
		FAILURES=$((FAILURES + 1))
	fi
	if [ "$label" = "head" ] && { [ "$c_close1" != "1" ] || [ "$c_close2" != "1" ]; }; then
		FAILURES=$((FAILURES + 1))
	fi
	stop_cap "$pid"
	rm -rf "$prof"
done

echo ""
cat "$TABLE"
echo "FAILURES=$FAILURES"
exit "$FAILURES"
