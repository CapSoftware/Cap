#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
	echo "Usage: $0 <base-bin> <pr-d-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
PR_D_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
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

func ocrCount(path: String, needle: String) -> Int {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return 0 }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cg, options: [:])
    try? handler.perform([req])
    let q = needle.lowercased()
    var n = 0
    for obs in req.results ?? [] {
        if let s = obs.topCandidates(1).first?.string, s.lowercased().contains(q) {
            n += 1
        }
    }
    return n
}

func findTextInImage(path: String, query: String, originX: Double, originY: Double, winW: Double, winH: Double) -> (Double, Double)? {
    guard let image = NSImage(contentsOfFile: path),
          let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
    try? handler.perform([req])
    let needle = query.lowercased()
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        if let range = cand.string.lowercased().range(of: needle) {
            let box = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
            return (originX + Double(box.midX) * winW, originY + (1.0 - Double(box.midY)) * winH)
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
    NSRunningApplication(processIdentifier: pid)?.activate()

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

case "ocr-count":
    print(ocrCount(path: args[1], needle: args[2]))

case "tray-click":
    let pid = Int32(args[1])!
    let needle = args[2]
    let tmpPng = args.count > 3 ? args[3] : "/tmp/cap_r4_tray.png"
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
        print("CLICKED_AX")
        exit(0)
    }
    let capX = max(0, Int(statusWin.x) - 120)
    let capY = Int(statusWin.y + statusWin.h)
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = ["-x", "-R", "\(capX),\(capY),360,560", tmpPng]
    try? proc.run()
    proc.waitUntilExit()
    if let (tx, ty) = findTextInImage(path: tmpPng, query: needle, originX: Double(capX), originY: Double(capY), winW: 360, winH: 560) {
        postMouse(.mouseMoved, tx, ty)
        pauseMs(40)
        postMouse(.leftMouseDown, tx, ty)
        pauseMs(40)
        postMouse(.leftMouseUp, tx, ty)
        print("CLICKED_OCR")
        exit(0)
    }
    postKey(53, down: true)
    pauseMs(30)
    postKey(53, down: false)
    exit(3)

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework CoreGraphics -framework ApplicationServices -framework Vision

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
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

has_four_slot_header() {
	strings "$1" 2>/dev/null | grep -q "open-teleprompter"
}

editor_button_xy() {
	local bin="$1" wx="$2" wy="$3" ww="$4"
	if has_four_slot_header "$bin"; then
		echo "$((wx + ww - 66)) $((wy + 18))"
	else
		echo "$((wx + ww - 42)) $((wy + 18))"
	fi
}

cap_count() {
	find "$1/recordings" -maxdepth 1 -name '*.cap' 2>/dev/null | wc -l | tr -d ' '
}

cap_names() {
	local names
	names="$(find "$1/recordings" -maxdepth 1 -name '*.cap' -exec basename {} \; 2>/dev/null | sort | paste -sd ',' -)"
	echo "${names:-none}"
}

TABLE="$OUT_DIR/r4-table.txt"
{
	printf "| %-6s | %-34s | %-30s | %-28s |\n" "build" "row" "disk_state" "notes"
	printf "|--------|------------------------------------|--------------------------------|------------------------------|\n"
} > "$TABLE"

log_row() {
	printf "| %-6s | %-34s | %-30s | %-28s |\n" "$1" "$2" "$3" "$4" | tee -a "$TABLE"
}

# Pre-create one real untouched blank .cap bundle to seed Row 5 cleanly
SEED_DIR="$OUT_DIR/.tools/seed-older-blank"
rm -rf "$SEED_DIR"
mkdir -p "$SEED_DIR"
stage_prof="$(mktemp -d "$OUT_DIR/prof-seed-XXXXXX")"
stage_pid="$(start_cap "$BASE_BIN" "$stage_prof" "$OUT_DIR/logs/r4-seed.log")"
mwin="$("$PROBE" wait-win "$stage_pid" main 12000)"
read -r _ _ mx my mw _ <<< "$mwin"
read -r ex ey <<< "$(editor_button_xy "$BASE_BIN" "$mx" "$my" "$mw")"
"$PROBE" click "$ex" "$ey"
"$PROBE" wait-win "$stage_pid" "title:Cap Editor" 12000 > /dev/null
sleep 2.0
first_cap="$(find "$stage_prof/recordings" -maxdepth 1 -name '*.cap' | head -n 1)"
if [ -n "$first_cap" ]; then
	cp -R "$first_cap" "$SEED_DIR/Older Blank.cap"
fi
stop_cap "$stage_pid"
rm -rf "$stage_prof"

for entry in "base|$BASE_BIN" "pr-d|$PR_D_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"

	# Row 1: Click Editor -> wait 5s -> check Library & disk -> close -> verify folder GONE on head
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row1-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row1.log")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	ewin="$("$PROBE" wait-win "$pid" "title:Cap Editor" 12000)"
	sleep 5.0
	open_cnt="$(cap_count "$prof")"
	"$PROBE" tray-click "$pid" "Library" "$OUT_DIR/.tools/r4-row1-tray.png" > /dev/null 2>&1 || true
	lib_untitled="n/a"
	if lwin="$("$PROBE" wait-win "$pid" "title:Cap Library" 4000 1 2>/dev/null)"; then
		read -r _ lwid _ _ _ _ <<< "$lwin"
		sleep 0.9
		lpng="$OUT_DIR/r4-${label}-row1-library-while-open.png"
		/usr/sbin/screencapture -x -o -l "$lwid" "$lpng"
		lib_untitled="$("$PROBE" ocr-count "$lpng" "Untitled")"
		"$PROBE" key 13 cmd
		sleep 0.5
	fi
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" key 13 cmd
	sleep 2.5
	after_cnt="$(cap_count "$prof")"
	log_row "$label" "row1: open 5s -> close untouched" "open=$open_cnt after=$after_cnt ($(cap_names "$prof"))" "lib_while_open_Untitled=$lib_untitled"
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 2: Click Editor -> close -> click Editor again -> add text -> close -> "Untitled" listed ONCE
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row2-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row2a.log")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 > /dev/null
	sleep 2.5
	"$PROBE" key 13 cmd
	sleep 2.0
	mid_cnt="$(cap_count "$prof")"
	stop_cap "$pid"

	pid2="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row2b.log" "CAP_GPUI_AUTO_ADD_TRACK=text")"
	mwin="$("$PROBE" wait-win "$pid2" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid2" "title:Cap Editor" 12000 > /dev/null
	sleep 3.5
	"$PROBE" activate "$pid2"
	sleep 0.2
	"$PROBE" key 13 cmd
	sleep 2.5
	end_cnt="$(cap_count "$prof")"
	stop_cap "$pid2"

	pid3="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row2-lib.log" "CAP_GPUI_AUTO_LIBRARY=recordings")"
	lib_cnt="n/a"
	if lwin="$("$PROBE" wait-win "$pid3" "title:Cap Library" 10000 1 2>/dev/null)"; then
		read -r _ lwid _ _ _ _ <<< "$lwin"
		sleep 1.0
		lpng="$OUT_DIR/r4-${label}-row2-library.png"
		/usr/sbin/screencapture -x -o -l "$lwid" "$lpng"
		lib_cnt="$("$PROBE" ocr-count "$lpng" "Untitled")"
	fi
	stop_cap "$pid3"
	log_row "$label" "row2: close -> reopen+text -> close" "mid=$mid_cnt end=$end_cnt ($(cap_names "$prof"))" "library_Untitled_ocr=$lib_cnt"
	rm -rf "$prof"

	# Row 3: Rename only -> close -> kept
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row3-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row3.log")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	ewin="$("$PROBE" wait-win "$pid" "title:Cap Editor" 12000)"
	read -r _ _ exx eyy _ _ _ <<< "$ewin"
	sleep 2.5
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" click "$((exx + 125))" "$((eyy + 26))"
	sleep 0.3
	"$PROBE" key 0 cmd
	sleep 0.15
	"$PROBE" type "Renamed Blank Proof"
	sleep 0.2
	"$PROBE" key 36
	sleep 1.0
	"$PROBE" key 13 cmd
	sleep 2.5
	cnt="$(cap_count "$prof")"
	meta_name="$(python3 - "$prof/recordings" <<'PY'
import glob, json, os, sys
caps = sorted(glob.glob(os.path.join(sys.argv[1], "*.cap")))
if not caps:
    print("none")
else:
    p = os.path.join(caps[0], "recording-meta.json")
    try:
        print(json.load(open(p)).get("pretty_name", "?"))
    except Exception:
        print("err")
PY
)"
	log_row "$label" "row3: rename only -> close" "count=$cnt ($(cap_names "$prof"))" "pretty_name=$meta_name"
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 4: Change background only -> close -> kept
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row4-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row4.log" "CAP_GPUI_AUTO_DESKTOP_BACKGROUND=1")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 > /dev/null
	sleep 3.5
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" key 13 cmd
	sleep 2.5
	cnt="$(cap_count "$prof")"
	log_row "$label" "row4: background only -> close" "count=$cnt ($(cap_names "$prof"))" "kept_expected=1"
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 5: Pre-seeded older untouched blank -> open via CAP_GPUI_AUTO_EDITOR -> close -> STILL THERE
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row5-XXXXXX")"
	mkdir -p "$prof/recordings"
	cp -R "$SEED_DIR/Older Blank.cap" "$prof/recordings/Older Blank.cap"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row5.log" "CAP_GPUI_AUTO_EDITOR=$prof/recordings/Older Blank.cap")"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 > /dev/null
	sleep 3.0
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" key 13 cmd
	sleep 2.5
	kept=0
	[ -d "$prof/recordings/Older Blank.cap" ] && kept=1
	log_row "$label" "row5: older blank -> auto_editor" "kept=$kept ($(cap_names "$prof"))" "kept_expected=1"
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 6: Two blank editors open at once -> close one -> other's folder untouched
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row6-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row6.log")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 1 > /dev/null
	sleep 2.0
	"$PROBE" tray-click "$pid" "Open Cap" "$OUT_DIR/.tools/r4-row6-tray.png" > /dev/null 2>&1 || true
	if mwin2="$("$PROBE" wait-win "$pid" main 5000 1 2>/dev/null)"; then
		read -r _ _ mx2 my2 mw2 _ <<< "$mwin2"
		read -r ex2 ey2 <<< "$(editor_button_xy "$bin" "$mx2" "$my2" "$mw2")"
		"$PROBE" click "$ex2" "$ey2"
		"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 2 > /dev/null || true
		sleep 2.5
		both_open="$(cap_count "$prof")"
		"$PROBE" activate "$pid"
		sleep 0.2
		"$PROBE" key 13 cmd
		sleep 2.5
		after_one="$(cap_count "$prof")"
		names_after1="$(cap_names "$prof")"
		rem_wins="$("$PROBE" win-count "$pid" "title:Cap Editor")"
		"$PROBE" activate "$pid"
		sleep 0.2
		"$PROBE" key 13 cmd
		sleep 2.5
		after_two="$(cap_count "$prof")"
		log_row "$label" "row6: two blank editors -> close 1" "both=$both_open after1=$after_one after2=$after_two" "wins1=$rem_wins kept1=$names_after1"
	else
		log_row "$label" "row6: two blank editors -> close 1" "tray_open_cap_not_reachable_on_runner" "skipped"
	fi
	stop_cap "$pid"
	rm -rf "$prof"

	# Row 7: Quit with blank slate open -> log exact disk result
	prof="$(mktemp -d "$OUT_DIR/prof-r4-${label}-row7-XXXXXX")"
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r4-${label}-row7.log")"
	mwin="$("$PROBE" wait-win "$pid" main 12000)"
	read -r _ _ mx my mw _ <<< "$mwin"
	read -r ex ey <<< "$(editor_button_xy "$bin" "$mx" "$my" "$mw")"
	"$PROBE" click "$ex" "$ey"
	"$PROBE" wait-win "$pid" "title:Cap Editor" 12000 > /dev/null
	sleep 3.0
	"$PROBE" activate "$pid"
	sleep 0.2
	"$PROBE" key 12 cmd
	for _ in $(seq 1 25); do
		kill -0 "$pid" 2>/dev/null || break
		sleep 0.2
	done
	sleep 1.0
	quit_cnt="$(cap_count "$prof")"
	log_row "$label" "row7: Cmd+Q with blank open" "count=$quit_cnt ($(cap_names "$prof"))" "exact disk after quit"
	stop_cap "$pid"
	rm -rf "$prof"
done

echo ""
cat "$TABLE"
echo ""
echo "R4 results written to: $OUT_DIR"
