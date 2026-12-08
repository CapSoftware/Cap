#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 4 ]; then
	echo "Usage: $0 <base-bin> <pr-a-bin> <pr-c-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
PR_A_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
PR_C_BIN="$(cd "$(dirname "$3")" && pwd)/$(basename "$3")"
OUT_DIR="$4"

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
    let z: Int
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
    var out: [WinInfo] = []
    for (idx, w) in raw.enumerated() {
        let wid = w[kCGWindowNumber as String] as? Int ?? 0
        let pid = Int32(w[kCGWindowOwnerPID as String] as? Int ?? 0)
        let layer = w[kCGWindowLayer as String] as? Int ?? 0
        let owner = w[kCGWindowOwnerName as String] as? String ?? ""
        let name = w[kCGWindowName as String] as? String ?? ""
        let b = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
        let x = b["X"] as? Double ?? Double(b["X"] as? Int ?? 0)
        let y = b["Y"] as? Double ?? Double(b["Y"] as? Int ?? 0)
        let width = b["Width"] as? Double ?? Double(b["Width"] as? Int ?? 0)
        let height = b["Height"] as? Double ?? Double(b["Height"] as? Int ?? 0)
        out.append(WinInfo(z: idx, wid: wid, pid: pid, layer: layer, owner: owner, name: name, x: x, y: y, w: width, h: height))
    }
    return out
}

func matchesWindow(_ w: WinInfo, pid: Int32, kind: String) -> Bool {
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
    case "tray":
        return w.layer == 25 && w.w >= 12 && w.h >= 12
    default:
        return false
    }
}

func isFrontmostPid(_ pid: Int32) -> Bool {
    NSWorkspace.shared.frontmostApplication?.processIdentifier == pid
}

func windowAboveOwner(_ target: WinInfo, otherOwner: String, windows: [WinInfo]) -> Bool {
    guard let other = windows.first(where: { $0.owner == otherOwner && $0.layer == 0 && $0.w >= 100 && $0.h >= 100 }) else {
        return true
    }
    return target.z < other.z
}

func findTextInImage(path: String, query: String, originX: Double, originY: Double, winW: Double, winH: Double) -> (Double, Double)? {
    guard let image = NSImage(contentsOfFile: path),
          let cgImage = image.cgImage(forProposedRect: nil, context: nil, hints: nil) else {
        return nil
    }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    let handler = VNImageRequestHandler(cgImage: cgImage, options: [:])
    do {
        try handler.perform([req])
    } catch {
        return nil
    }
    let needle = query.lowercased()
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        let text = cand.string
        if let range = text.lowercased().range(of: needle) {
            let box: CGRect
            if let sub = try? cand.boundingBox(for: range) {
                box = sub.boundingBox
            } else {
                box = obs.boundingBox
            }
            let sx = originX + Double(box.midX) * winW
            let sy = originY + (1.0 - Double(box.midY)) * winH
            return (sx, sy)
        }
    }
    return nil
}

func axChildren(_ el: AXUIElement) -> [AXUIElement] {
    var ref: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, kAXChildrenAttribute as CFString, &ref) == .success,
          let arr = ref as? [AXUIElement] else {
        return []
    }
    return arr
}

func axTitle(_ el: AXUIElement) -> String {
    var ref: CFTypeRef?
    if AXUIElementCopyAttributeValue(el, kAXTitleAttribute as CFString, &ref) == .success,
       let s = ref as? String {
        return s
    }
    return ""
}

func findMenuItem(in root: AXUIElement, needle: String, depth: Int = 0) -> AXUIElement? {
    if depth > 6 { return nil }
    let t = axTitle(root)
    if t.lowercased().contains(needle.lowercased()) {
        return root
    }
    for child in axChildren(root) {
        if let found = findMenuItem(in: child, needle: needle, depth: depth + 1) {
            return found
        }
    }
    return nil
}

func percentile(_ sorted: [Double], _ p: Double) -> Double {
    guard !sorted.isEmpty else { return 0 }
    let idx = min(sorted.count - 1, max(0, Int(ceil(p * Double(sorted.count))) - 1))
    return sorted[idx]
}

guard let cmd = args.first else {
    fputs("usage: cap_probe <cmd> ...\n", stderr)
    exit(64)
}

switch cmd {
case "windows":
    let filterPid = args.count > 1 ? Int32(args[1]) : nil
    for w in allWindows() {
        if let fp = filterPid, w.pid != fp { continue }
        print("z=\(w.z) wid=\(w.wid) pid=\(w.pid) layer=\(w.layer) owner=\(w.owner) name=\(w.name) x=\(Int(w.x)) y=\(Int(w.y)) w=\(Int(w.w)) h=\(Int(w.h))")
    }

case "find-win":
    let pid = Int32(args[1])!
    let kind = args[2]
    if let w = allWindows().first(where: { matchesWindow($0, pid: pid, kind: kind) }) {
        print("\(w.wid) \(Int(w.x)) \(Int(w.y)) \(Int(w.w)) \(Int(w.h)) \(w.z)")
        exit(0)
    }
    exit(1)

case "wait-win":
    let pid = Int32(args[1])!
    let kind = args[2]
    let timeoutMs = Double(args[3]) ?? 3000.0
    let pollMs = Double(args[4]) ?? 15.0
    let requireFront = args.count > 5 && args[5] == "front"
    let aboveOwner = args.count > 6 ? args[6] : ""
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        let wins = allWindows()
        if let w = wins.first(where: { matchesWindow($0, pid: pid, kind: kind) }) {
            let frontOk = !requireFront || isFrontmostPid(pid)
            let aboveOk = aboveOwner.isEmpty || windowAboveOwner(w, otherOwner: aboveOwner, windows: wins)
            if frontOk && aboveOk {
                let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
                print(String(format: "OK %.1f %d %d %d %d %d", elapsed, w.wid, Int(w.x), Int(w.y), Int(w.w), Int(w.h)))
                exit(0)
            }
        }
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
        if elapsed >= timeoutMs {
            let visible = allWindows().contains(where: { matchesWindow($0, pid: pid, kind: kind) }) ? 1 : 0
            let front = isFrontmostPid(pid) ? 1 : 0
            print(String(format: "TIMEOUT %.1f visible=%d front=%d", elapsed, visible, front))
            exit(1)
        }
        pauseMs(pollMs)
    }

case "wait-gone":
    let pid = Int32(args[1])!
    let kind = args[2]
    let timeoutMs = Double(args[3]) ?? 2000.0
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        if !allWindows().contains(where: { matchesWindow($0, pid: pid, kind: kind) }) {
            let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
            print(String(format: "GONE %.1f", elapsed))
            exit(0)
        }
        let elapsed = Double(DispatchTime.now().uptimeNanoseconds - start) / 1_000_000.0
        if elapsed >= timeoutMs {
            print(String(format: "STILL_OPEN %.1f", elapsed))
            exit(1)
        }
        pauseMs(20)
    }

case "policy":
    let pid = Int32(args[1])!
    if let app = NSRunningApplication(processIdentifier: pid) {
        print(app.activationPolicy.rawValue)
        exit(0)
    }
    print("-1")
    exit(1)

case "front":
    if let app = NSWorkspace.shared.frontmostApplication {
        print("\(app.processIdentifier) \(app.localizedName ?? "")")
    }

case "activate":
    let pid = Int32(args[1])!
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
    NSRunningApplication(processIdentifier: pid)?.activate()

case "click":
    let x = Double(args[1])!, y = Double(args[2])!
    let count = args.count > 3 ? (Int(args[3]) ?? 1) : 1
    postMouse(.mouseMoved, x, y)
    pauseMs(60)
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
        switch tok {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "alt": flags.insert(.maskAlternate)
        case "ctrl": flags.insert(.maskControl)
        default: break
        }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "hover-bench":
    let pid = Int32(args[1])!
    let wx = Double(args[2])!, wy = Double(args[3])!, ww = Double(args[4])!, wh = Double(args[5])!
    let moves = Int(args[6]) ?? 50
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(appEl, 5.0)
    var samples: [Double] = []
    samples.reserveCapacity(moves)
    for i in 0..<moves {
        let t = Double(i) / Double(max(1, moves - 1))
        let px = wx + ww * (0.20 + 0.60 * t)
        let py = wy + wh * (0.35 + 0.30 * sin(t * Double.pi * 2.0))
        let t0 = DispatchTime.now().uptimeNanoseconds
        postMouse(.mouseMoved, px, py)
        var ref: CFTypeRef?
        _ = AXUIElementCopyAttributeValue(appEl, kAXFocusedWindowAttribute as CFString, &ref)
        let dtMs = Double(DispatchTime.now().uptimeNanoseconds - t0) / 1_000_000.0
        samples.append(dtMs)
        pauseMs(35)
    }
    let sorted = samples.sorted()
    let p50 = percentile(sorted, 0.50)
    let p95 = percentile(sorted, 0.95)
    let maxV = sorted.last ?? 0
    print(String(format: "p50=%.2f p95=%.2f max=%.2f n=%d", p50, p95, maxV, samples.count))

case "tray-click":
    let pid = Int32(args[1])!
    let needle = args[2]
    let tmpPng = args.count > 3 ? args[3] : "/tmp/cap_tray_menu.png"
    guard let statusWin = allWindows().first(where: { matchesWindow($0, pid: pid, kind: "tray") }) else {
        fputs("NO_TRAY_ICON\n", stderr)
        exit(2)
    }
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
       let extras = extrasRef {
        if let item = findMenuItem(in: extras as! AXUIElement, needle: needle) {
            if AXUIElementPerformAction(item, kAXPressAction as CFString) == .success {
                print("CLICKED_AX")
                exit(0)
            }
        }
    }

    let capX = max(0, Int(statusWin.x) - 120)
    let capY = Int(statusWin.y + statusWin.h)
    let capW = 360
    let capH = 560
    let proc = Process()
    proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
    proc.arguments = ["-x", "-R", "\(capX),\(capY),\(capW),\(capH)", tmpPng]
    try? proc.run()
    proc.waitUntilExit()
    if let (tx, ty) = findTextInImage(path: tmpPng, query: needle, originX: Double(capX), originY: Double(capY), winW: Double(capW), winH: Double(capH)) {
        postMouse(.mouseMoved, tx, ty)
        pauseMs(40)
        postMouse(.leftMouseDown, tx, ty)
        pauseMs(40)
        postMouse(.leftMouseUp, tx, ty)
        print(String(format: "CLICKED_OCR %.0f %.0f", tx, ty))
        exit(0)
    }
    postKey(53, down: true)
    pauseMs(30)
    postKey(53, down: false)
    fputs("TRAY_ITEM_NOT_FOUND:\(needle)\n", stderr)
    exit(3)

default:
    fputs("unknown command: \(cmd)\n", stderr)
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework CoreGraphics -framework ApplicationServices -framework Vision

ACTIVE_PIDS=()
cleanup() {
	for p in "${ACTIVE_PIDS[@]:-}"; do
		if [ -n "$p" ] && kill -0 "$p" 2>/dev/null; then
			kill "$p" 2>/dev/null || true
			sleep 0.4
			kill -9 "$p" 2>/dev/null || true
		fi
	done
}
trap cleanup EXIT

dyld_env_for_bin() {
	local bin="$1"
	local dir parent fw_paths lib_paths
	dir="$(dirname "$bin")"
	parent="$(dirname "$dir")"
	fw_paths="$dir/Frameworks:$parent/Frameworks"
	lib_paths="$dir/Frameworks/Spacedrive.framework/Libraries:$parent/Frameworks/Spacedrive.framework/Libraries"
	printf '%s|%s' "$fw_paths" "$lib_paths"
}

stop_cap() {
	local pid="$1"
	if [ -z "$pid" ] || ! kill -0 "$pid" 2>/dev/null; then
		return 0
	fi
	"$PROBE" activate "$pid" || true
	sleep 0.2
	"$PROBE" key 12 cmd || true
	for _ in $(seq 1 25); do
		kill -0 "$pid" 2>/dev/null || return 0
		sleep 0.2
	done
	kill "$pid" 2>/dev/null || true
	for _ in $(seq 1 15); do
		kill -0 "$pid" 2>/dev/null || return 0
		sleep 0.2
	done
	kill -9 "$pid" 2>/dev/null || true
	wait "$pid" 2>/dev/null || true
}

start_cap() {
	local bin="$1"
	local profile="$2"
	local logfile="$3"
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
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

has_four_slot_header() {
	strings "$1" 2>/dev/null | grep -q "open-teleprompter"
}

has_onboarding_step_env() {
	strings "$1" 2>/dev/null | grep -q "CAP_GPUI_ONBOARDING_STEP"
}

library_button_xy() {
	local bin="$1" wx="$2" wy="$3" ww="$4"
	if has_four_slot_header "$bin"; then
		echo "$((wx + ww - 42)) $((wy + 18))"
	else
		echo "$((wx + ww - 66)) $((wy + 18))"
	fi
}

echo "================================================================"
echo "PART 1: R1 Onboarding frame times (base vs pr-a, Studio control)"
echo "================================================================"

R1_TABLE="$OUT_DIR/r1-table.txt"
{
	printf "| %-6s | %-10s | %-8s | %-8s | %-10s | %-10s | %-10s | %-12s | %-11s |\n" \
		"build" "slide" "cpu_avg%" "cpu_max%" "stall_p50" "stall_p95" "stall_max" "SMAppService" "hotkeys_raw"
	printf "|--------|------------|----------|----------|------------|------------|------------|--------------|-------------|\n"
} > "$R1_TABLE"

for entry in "base|$BASE_BIN" "pr-a|$PR_A_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"
	for slide in studio screenshot; do
		prof="$(mktemp -d "$OUT_DIR/r1-${label}-${slide}-XXXXXX")"
		mkdir -p "$prof/data"
		cat <<'JSON' > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":false,"theme":"dark"}}
JSON
		extra_env=("CAP_GPUI_NO_TRAY=1")
		if has_onboarding_step_env "$bin"; then
			extra_env+=("CAP_GPUI_ONBOARDING_STEP=$slide")
		fi
		pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r1-${label}-${slide}.log" "${extra_env[@]}")"
		win_line="$("$PROBE" wait-win "$pid" onboarding 12000 50 front || true)"
		if [[ "$win_line" != OK* ]]; then
			echo "ERROR: onboarding window did not appear for $label/$slide ($win_line)" >&2
			stop_cap "$pid"
			exit 1
		fi
		read -r _ _ wid wx wy ww wh <<< "$win_line"
		if ! has_onboarding_step_env "$bin"; then
			steps=3
			[ "$slide" = "screenshot" ] && steps=4
			"$PROBE" activate "$pid"
			sleep 0.4
			for _ in $(seq 1 "$steps"); do
				"$PROBE" key 124
				sleep 0.35
			done
		fi
		sleep 1.0
		/usr/sbin/screencapture -x -o -l "$wid" "$OUT_DIR/r1-${label}-${slide}.png"

		sample_file="$OUT_DIR/r1-sample-${label}-${slide}.txt"
		/usr/bin/sample "$pid" 4 -file "$sample_file" > /dev/null 2>&1 &
		sample_pid=$!

		cpu_file="$OUT_DIR/r1-cpu-${label}-${slide}.txt"
		: > "$cpu_file"
		(
			for _ in $(seq 1 12); do
				ps -p "$pid" -o %cpu= >> "$cpu_file" 2>/dev/null || true
				sleep 0.5
			done
		) &
		cpu_pid=$!

		hover_out="$("$PROBE" hover-bench "$pid" "$wx" "$wy" "$ww" "$wh" 50)"
		wait "$cpu_pid" || true
		wait "$sample_pid" || true

		cpu_stats="$(awk 'NF { sum += $1; if ($1 > m) m = $1; n++ } END { if (n>0) printf "%.1f %.1f", sum/n, m; else printf "0.0 0.0" }' "$cpu_file")"
		read -r cpu_avg cpu_max <<< "$cpu_stats"
		p50="$(echo "$hover_out" | sed -n 's/.*p50=\([0-9.]*\).*/\1/p')"
		p95="$(echo "$hover_out" | sed -n 's/.*p95=\([0-9.]*\).*/\1/p')"
		maxv="$(echo "$hover_out" | sed -n 's/.*max=\([0-9.]*\).*/\1/p')"
		sm_frames="$(grep -c "SMAppService" "$sample_file" 2>/dev/null || true)"
		hk_frames="$(grep -Ec "hotkeys_raw|screenshot_tool_status|macos_screenshot_keys" "$sample_file" 2>/dev/null || true)"

		printf "| %-6s | %-10s | %8s | %8s | %8sms | %8sms | %8sms | %12d | %11d |\n" \
			"$label" "$slide" "$cpu_avg" "$cpu_max" "$p50" "$p95" "$maxv" "$sm_frames" "$hk_frames" >> "$R1_TABLE"

		stop_cap "$pid"
		rm -rf "$prof"
	done
done

cat "$R1_TABLE"

echo ""
echo "================================================================"
echo "PART 2: R6 Library 20-open + close + hideDockIcon (base vs pr-c)"
echo "================================================================"

R6_TABLE="$OUT_DIR/r6-table.txt"
{
	printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
		"build" "case" "result" "latency_ms(p50/p95/mx)" "notes"
	printf "|--------|------------------------------|--------------------|------------------------|----------------------|\n"
} > "$R6_TABLE"

stats_from_file() {
	python3 - "$1" <<'PY'
import math, sys
vals = []
with open(sys.argv[1]) as f:
    for line in f:
        line = line.strip()
        if line:
            vals.append(float(line))
if not vals:
    print("n/a")
    sys.exit(0)
vals.sort()
def pct(p):
    idx = min(len(vals) - 1, max(0, math.ceil(p * len(vals)) - 1))
    return vals[idx]
print(f"{pct(0.50):.0f}/{pct(0.95):.0f}/{vals[-1]:.0f}")
PY
}

ensure_textedit() {
	/usr/bin/osascript <<'OSA' > /dev/null 2>&1 || true
tell application "TextEdit"
	activate
	if (count of documents) is 0 then
		make new document with properties {text:"Cap R6 frontmost occlusion test window."}
	end if
	set bounds of front window to {160, 120, 860, 620}
end tell
OSA
	sleep 0.35
}

for entry in "base|$BASE_BIN" "pr-c|$PR_C_BIN"; do
	label="${entry%%|*}"
	bin="${entry##*|}"

	# 2a: 20 opens from Main window header Library button (NO CAP_GPUI_AUTO_LIBRARY)
	prof="$(mktemp -d "$OUT_DIR/r6-${label}-header-XXXXXX")"
	mkdir -p "$prof/data"
	cat <<'JSON' > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"hideDockIcon":false,"theme":"dark"}}
JSON
	pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r6-${label}-header.log")"
	main_wait="$("$PROBE" wait-win "$pid" main 10000 50 || true)"
	if [[ "$main_wait" != OK* ]]; then
		echo "ERROR: main window did not appear for $label ($main_wait)" >&2
		stop_cap "$pid"
		exit 1
	fi
	sleep 0.6

	shown=0
	front=0
	restored=0
	lat_file="$OUT_DIR/r6-${label}-header-ms.txt"
	: > "$lat_file"

	for i in $(seq 1 20); do
		main_bounds="$("$PROBE" find-win "$pid" main || true)"
		if [ -z "$main_bounds" ]; then
			"$PROBE" tray-click "$pid" "Open Cap" "$OUT_DIR/.tools/tray-recover.png" > /dev/null 2>&1 || true
			main_wait="$("$PROBE" wait-win "$pid" main 3000 25 || true)"
			main_bounds="$("$PROBE" find-win "$pid" main || true)"
		fi
		if [ -z "$main_bounds" ]; then
			continue
		fi
		read -r _ wx wy ww wh _ <<< "$main_bounds"
		read -r lx ly <<< "$(library_button_xy "$bin" "$wx" "$wy" "$ww")"
		"$PROBE" click "$lx" "$ly"
		res="$("$PROBE" wait-win "$pid" "title:Cap Library" 3000 15 front || true)"
		if [[ "$res" == OK* ]]; then
			shown=$((shown + 1))
			front=$((front + 1))
			ms="$(echo "$res" | awk '{print $2}')"
			echo "$ms" >> "$lat_file"
			"$PROBE" key 13 cmd
			"$PROBE" wait-gone "$pid" "title:Cap Library" 2000 > /dev/null 2>&1 || true
			if "$PROBE" wait-win "$pid" main 1500 25 > /dev/null 2>&1; then
				restored=$((restored + 1))
			fi
		else
			if "$PROBE" find-win "$pid" "title:Cap Library" > /dev/null 2>&1; then
				shown=$((shown + 1))
				"$PROBE" activate "$pid"
				sleep 0.15
				"$PROBE" key 13 cmd
				"$PROBE" wait-gone "$pid" "title:Cap Library" 2000 > /dev/null 2>&1 || true
			fi
		fi
		sleep 0.15
	done
	lat_summary="$(stats_from_file "$lat_file")"
	printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
		"$label" "20x header Library open" "shown=$shown front=$front" "$lat_summary" "main_restored=$restored/20" >> "$R6_TABLE"

	# 2b: 20 opens from tray with TextEdit in front
	ensure_textedit
	tray_shown=0
	tray_front=0
	tray_lat_file="$OUT_DIR/r6-${label}-tray-ms.txt"
	: > "$tray_lat_file"

	for i in $(seq 1 20); do
		ensure_textedit
		if "$PROBE" tray-click "$pid" "Library" "$OUT_DIR/.tools/tray-${label}-${i}.png" > /dev/null 2>&1; then
			res="$("$PROBE" wait-win "$pid" "title:Cap Library" 3000 15 front TextEdit || true)"
			if [[ "$res" == OK* ]]; then
				tray_shown=$((tray_shown + 1))
				tray_front=$((tray_front + 1))
				ms="$(echo "$res" | awk '{print $2}')"
				echo "$ms" >> "$tray_lat_file"
				"$PROBE" key 13 cmd
				"$PROBE" wait-gone "$pid" "title:Cap Library" 2000 > /dev/null 2>&1 || true
			elif "$PROBE" find-win "$pid" "title:Cap Library" > /dev/null 2>&1; then
				tray_shown=$((tray_shown + 1))
				"$PROBE" activate "$pid"
				sleep 0.15
				"$PROBE" key 13 cmd
				"$PROBE" wait-gone "$pid" "title:Cap Library" 2000 > /dev/null 2>&1 || true
			fi
		fi
		sleep 0.15
	done
	tray_lat="$(stats_from_file "$tray_lat_file")"
	printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
		"$label" "20x tray over TextEdit" "shown=$tray_shown front=$tray_front" "$tray_lat" "above TextEdit" >> "$R6_TABLE"

	# 2c: Already-open Library behind TextEdit -> re-open brings Library back to front
	"$PROBE" tray-click "$pid" "Library" "$OUT_DIR/.tools/tray-reopen-1.png" > /dev/null 2>&1 || true
	"$PROBE" wait-win "$pid" "title:Cap Library" 3000 20 > /dev/null 2>&1 || true
	ensure_textedit
	sleep 0.35
	"$PROBE" tray-click "$pid" "Library" "$OUT_DIR/.tools/tray-reopen-2.png" > /dev/null 2>&1 || true
	reopen_res="$("$PROBE" wait-win "$pid" "title:Cap Library" 3000 15 front TextEdit || true)"
	if [[ "$reopen_res" == OK* ]]; then
		reopen_ms="$(echo "$reopen_res" | awk '{print $2}')"
		printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
			"$label" "re-open behind TextEdit" "PASS" "${reopen_ms}ms" "brought to front" >> "$R6_TABLE"
	else
		printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
			"$label" "re-open behind TextEdit" "FAIL" "timeout" "$reopen_res" >> "$R6_TABLE"
	fi
	"$PROBE" activate "$pid" || true
	sleep 0.1
	"$PROBE" key 13 cmd || true
	stop_cap "$pid"
	rm -rf "$prof"

	# 2d: Close Library during recording -> Main stays hidden
	prof_rec="$(mktemp -d "$OUT_DIR/r6-${label}-recording-XXXXXX")"
	mkdir -p "$prof_rec/data"
	cat <<'JSON' > "$prof_rec/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"hideDockIcon":false,"theme":"dark"}}
JSON
	pid_rec="$(start_cap "$bin" "$prof_rec" "$OUT_DIR/logs/r6-${label}-recording.log" "CAP_GPUI_AUTO_RECORD=studio:14" "RUST_LOG=cap_gpui=info")"
	rec_ready=0
	for _ in $(seq 1 60); do
		if grep -q "recording started" "$OUT_DIR/logs/r6-${label}-recording.log" 2>/dev/null || "$PROBE" find-win "$pid_rec" controls > /dev/null 2>&1; then
			rec_ready=1
			break
		fi
		sleep 0.25
	done
	if [ "$rec_ready" -eq 1 ]; then
		sleep 0.5
		"$PROBE" tray-click "$pid_rec" "Library" "$OUT_DIR/.tools/tray-rec.png" > /dev/null 2>&1 || true
		if "$PROBE" wait-win "$pid_rec" "title:Cap Library" 3000 20 > /dev/null 2>&1; then
			sleep 0.4
			"$PROBE" activate "$pid_rec"
			sleep 0.15
			"$PROBE" key 13 cmd
			"$PROBE" wait-gone "$pid_rec" "title:Cap Library" 2000 > /dev/null 2>&1 || true
			sleep 0.8
			if "$PROBE" find-win "$pid_rec" main > /dev/null 2>&1; then
				printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
					"$label" "close during recording" "FAIL" "-" "main reappeared" >> "$R6_TABLE"
			else
				printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
					"$label" "close during recording" "PASS" "-" "main stayed hidden" >> "$R6_TABLE"
			fi
		else
			printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
				"$label" "close during recording" "FAIL_OPEN" "-" "library did not open" >> "$R6_TABLE"
		fi
	else
		printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
			"$label" "close during recording" "SKIP_REC" "-" "rec did not start" >> "$R6_TABLE"
	fi
	stop_cap "$pid_rec"
	rm -rf "$prof_rec"

	# 2e: hideDockIcon ON symmetric row
	prof_dock="$(mktemp -d "$OUT_DIR/r6-${label}-hidedock-XXXXXX")"
	mkdir -p "$prof_dock/data"
	cat <<'JSON' > "$prof_dock/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"hideDockIcon":true,"theme":"dark"}}
JSON
	pid_dock="$(start_cap "$bin" "$prof_dock" "$OUT_DIR/logs/r6-${label}-hidedock.log")"
	"$PROBE" wait-win "$pid_dock" main 10000 50 > /dev/null 2>&1 || true
	sleep 0.5
	"$PROBE" activate "$pid_dock"
	sleep 0.2
	"$PROBE" key 13 cmd
	"$PROBE" wait-gone "$pid_dock" main 2500 > /dev/null 2>&1 || true
	sleep 1.0
	pol_before="$("$PROBE" policy "$pid_dock" || echo -1)"

	"$PROBE" tray-click "$pid_dock" "Library" "$OUT_DIR/.tools/tray-dock.png" > /dev/null 2>&1 || true
	"$PROBE" wait-win "$pid_dock" "title:Cap Library" 3000 20 > /dev/null 2>&1 || true
	sleep 2.5
	lib_still_vis=0
	lib_front=0
	if "$PROBE" find-win "$pid_dock" "title:Cap Library" > /dev/null 2>&1; then
		lib_still_vis=1
	fi
	front_info="$("$PROBE" front || true)"
	if [[ "$front_info" == "$pid_dock "* ]]; then
		lib_front=1
	fi
	pol_open="$("$PROBE" policy "$pid_dock" || echo -1)"

	"$PROBE" activate "$pid_dock" || true
	sleep 0.15
	"$PROBE" key 13 cmd || true
	"$PROBE" wait-gone "$pid_dock" "title:Cap Library" 2000 > /dev/null 2>&1 || true
	sleep 1.0
	pol_after="$("$PROBE" policy "$pid_dock" || echo -1)"

	dock_verdict="FAIL"
	if [ "$lib_still_vis" -eq 1 ] && [ "$lib_front" -eq 1 ] && [ "$pol_open" = "0" ] && [ "$pol_after" = "1" ]; then
		dock_verdict="PASS"
	fi
	printf "| %-6s | %-28s | %-18s | %-22s | %-20s |\n" \
		"$label" "hideDockIcon=true symmetric" "$dock_verdict" "vis=$lib_still_vis front=$lib_front" "pol=$pol_before->$pol_open->$pol_after" >> "$R6_TABLE"

	stop_cap "$pid_dock"
	rm -rf "$prof_dock"
done

cat "$R6_TABLE"
echo ""
echo "Outputs written to: $OUT_DIR"
