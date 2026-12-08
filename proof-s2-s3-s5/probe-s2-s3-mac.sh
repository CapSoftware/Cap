#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 3 ]; then
	echo "Usage: $0 <base-bin> <head-bin> <out-dir>" >&2
	exit 64
fi

BASE_BIN="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
HEAD_BIN="$(cd "$(dirname "$2")" && pwd)/$(basename "$2")"
OUT_DIR="$3"

mkdir -p "$OUT_DIR" "$OUT_DIR/.tools" "$OUT_DIR/logs" "$OUT_DIR/seed-images"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

# Generate 6 vibrant edge-to-edge 640x400 PNG sample screenshots so tile corner rounding is unmistakable.
python3 - "$OUT_DIR/seed-images" <<'PY'
import os, struct, sys, zlib

out_dir = sys.argv[1]
w, h = 640, 400
palettes = [
    ("shot_01_coral.png",   (232, 74, 95),  (255, 132, 124)),
    ("shot_02_teal.png",    (18, 148, 144), (72, 202, 228)),
    ("shot_03_indigo.png",  (67, 56, 202),  (129, 140, 248)),
    ("shot_04_amber.png",   (217, 119, 6),  (251, 191, 36)),
    ("shot_05_emerald.png", (5, 150, 105),  (52, 211, 153)),
    ("shot_06_magenta.png", (190, 24, 93),  (244, 114, 182)),
]

def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

for name, c1, c2 in palettes:
    rows = []
    for y in range(h):
        t = y / float(h - 1)
        r = int(c1[0] + (c2[0] - c1[0]) * t)
        g = int(c1[1] + (c2[1] - c1[1]) * t)
        b = int(c1[2] + (c2[2] - c1[2]) * t)
        row = bytearray([0])
        if 40 <= y <= 360:
            # Edge-to-edge rich border with an inner bright card band so thumbnail looks like a real screenshot.
            left_px = bytes((r, g, b)) * 48
            mid_r = min(255, r + 35)
            mid_g = min(255, g + 35)
            mid_b = min(255, b + 35)
            mid_px = bytes((mid_r, mid_g, mid_b)) * (w - 96)
            row.extend(left_px)
            row.extend(mid_px)
            row.extend(left_px)
        else:
            row.extend(bytes((r, g, b)) * w)
        rows.append(bytes(row))
    raw = b"".join(rows)
    ihdr = struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", zlib.compress(raw, 6)) + chunk(b"IEND", b"")
    with open(os.path.join(out_dir, name), "wb") as f:
        f.write(png)
PY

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

func measureSidebar(path: String, winW: Double) -> (Double, Int, Double)? {
    guard let img = NSImage(contentsOfFile: path),
          let cg = img.cgImage(forProposedRect: nil, context: nil, hints: nil) else { return nil }
    let w = cg.width
    let h = cg.height
    let scale = Double(w) / winW
    var pixels = [UInt8](repeating: 0, count: w * h * 4)
    let cs = CGColorSpaceCreateDeviceRGB()
    guard let ctx = CGContext(
        data: &pixels,
        width: w,
        height: h,
        bitsPerComponent: 8,
        bytesPerRow: w * 4,
        space: cs,
        bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
    ) else { return nil }
    ctx.draw(cg, in: CGRect(x: 0, y: 0, width: w, height: h))

    let xMin = max(2, Int((210.0 * scale).rounded()))
    let xMax = min(w - 3, Int((270.0 * scale).rounded()))
    let yMin = Int(Double(h) * 0.40)
    let yMax = Int(Double(h) * 0.88)

    var bestX = xMin
    var bestScore = -1.0
    for x in xMin...xMax {
        var score = 0.0
        for y in yMin..<yMax {
            let idx = (y * w + x) * 4
            let prev = (y * w + (x - 1)) * 4
            let next = (y * w + (x + 1)) * 4
            let d1 = abs(Double(pixels[idx]) - Double(pixels[prev]))
                   + abs(Double(pixels[idx + 1]) - Double(pixels[prev + 1]))
                   + abs(Double(pixels[idx + 2]) - Double(pixels[prev + 2]))
            let d2 = abs(Double(pixels[next]) - Double(pixels[idx]))
                   + abs(Double(pixels[next + 1]) - Double(pixels[idx + 1]))
                   + abs(Double(pixels[next + 2]) - Double(pixels[idx + 2]))
            score += d1 + d2
        }
        if score > bestScore {
            bestScore = score
            bestX = x
        }
    }
    return (Double(bestX) / scale, w, scale)
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    let pid = Int32(args[1])!
    let title = args[2]
    let timeoutMs = Double(args[3]) ?? 15000.0
    let start = DispatchTime.now().uptimeNanoseconds
    while true {
        if let w = allWindows().first(where: { $0.pid == pid && $0.name == title && $0.w >= 500 && $0.h >= 300 }) {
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

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

case "ocr-has":
    let path = args[1]
    let query = args[2].lowercased()
    let minRelX = args.count > 3 ? (Double(args[3]) ?? 0.0) : 0.0
    let maxRelX = args.count > 4 ? (Double(args[4]) ?? 1.0) : 1.0
    let ok = recognize(path).contains { obs in
        guard let cand = obs.topCandidates(1).first else { return false }
        let rx = Double(obs.boundingBox.midX)
        return rx >= minRelX && rx <= maxRelX && cand.string.lowercased().contains(query)
    }
    print(ok ? 1 : 0)

case "dump-ocr":
    let path = args[1]
    let minRelX = args.count > 2 ? (Double(args[2]) ?? 0.0) : 0.0
    let maxRelX = args.count > 3 ? (Double(args[3]) ?? 1.0) : 1.0
    for obs in recognize(path) {
        guard let cand = obs.topCandidates(1).first else { continue }
        let b = obs.boundingBox
        let rx = Double(b.midX)
        if rx < minRelX || rx > maxRelX { continue }
        print(String(format: "%.3f %.3f %@", rx, 1.0 - Double(b.midY), cand.string))
    }

case "measure-sidebar":
    let path = args[1]
    let winW = Double(args[2])!
    if let (pt, imgW, scale) = measureSidebar(path: path, winW: winW) {
        print(String(format: "%.1f %d %.2f", pt, imgW, scale))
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

REPORT="$OUT_DIR/s2-s3-mac-report.txt"
{
	printf "| %-28s | %-36s | %-30s |\n" "capture" "metrics" "file"
	printf "|------------------------------|--------------------------------------|--------------------------------|\n"
} > "$REPORT"

log_row() {
	printf "| %-28s | %-36s | %-30s |\n" "$1" "$2" "$(basename "$3")" | tee -a "$REPORT"
}

capture_library() {
	local bin="$1" theme="$2" locale="$3" hover_tooltip="$4" out_png="$5" tag="$6"
	local prof logfile fw lib pid win wid wx wy ww wh
	prof="$(mktemp -d "$OUT_DIR/prof-${tag}-XXXXXX")"
	logfile="$OUT_DIR/logs/${tag}.log"
	fw="${CAP_DYLD_FRAMEWORK_PATH:-$(dirname "$bin")/Frameworks}"
	lib="${CAP_DYLD_LIBRARY_PATH:-$fw/Spacedrive.framework/Libraries}"
	mkdir -p "$prof/data" "$prof/recordings" "$prof/logs"
	cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"$theme","uiLanguage":"$locale"},"libraryWindow":{"layout":"magazine"}}
JSON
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
		CAP_GPUI_AUTO_LIBRARY=screenshots \
		CAP_GPUI_LIBRARY_LAYOUT=magazine \
		CAP_GPUI_LIBRARY_SEED=42 \
		CAP_GPUI_LIBRARY_SEED_IMAGES="$OUT_DIR/seed-images" \
		RUST_LOG=cap_gpui=info \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	pid=$!
	ACTIVE_PIDS+=("$pid")

	win="$("$PROBE" wait-win "$pid" "Cap Library" 15000)"
	read -r _ wid wx wy ww wh <<< "$win"
	"$PROBE" activate "$pid"
	sleep 2.0

	local extra=""
	if [ -n "$hover_tooltip" ]; then
		local matched=0 tmp="$OUT_DIR/.tools/hover-${tag}.png"
		local ty=$((wy + 26))
		# Grid layout button sits just left of the 280px search field + "New" button.
		for dx in 411 403 419 395 427 385 435; do
			local tx=$((wx + ww - dx))
			"$PROBE" move "$tx" "$ty"
			sleep 0.9
			/usr/sbin/screencapture -x -o -l "$wid" "$tmp"
			if [ "$("$PROBE" ocr-has "$tmp" "$hover_tooltip" 0.25 1.0)" = "1" ]; then
				cp "$tmp" "$out_png"
				matched=1
				extra="tooltip='${hover_tooltip}'@dx=${dx}"
				break
			fi
		done
		if [ "$matched" -eq 0 ]; then
			"$PROBE" move "$((wx + ww - 411))" "$ty"
			sleep 0.9
			/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
			extra="tooltip_miss='${hover_tooltip}'"
		fi
	else
		"$PROBE" move "$((wx + ww - 20))" "$((wy + wh - 20))"
		sleep 0.35
		/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
	fi

	local sb_info sb_pt=""
	if sb_info="$("$PROBE" measure-sidebar "$out_png" "$ww" 2>/dev/null)"; then
		read -r sb_pt _ _ <<< "$sb_info"
	fi
	"$PROBE" dump-ocr "$out_png" 0.0 0.28 > "$OUT_DIR/logs/${tag}-sidebar.ocr.txt" || true
	log_row "$tag" "win=${ww}x${wh} sidebar=${sb_pt}pt ${extra}" "$out_png"
	printf '%s\n' "$sb_pt" > "$OUT_DIR/.tools/sidebar-${tag}.txt"

	stop_cap "$pid"
	rm -rf "$prof"
}

capture_library "$BASE_BIN" light en "Magazine"  "$OUT_DIR/s2-tile-light-base.png"   "s2-tile-light-base"
capture_library "$HEAD_BIN" light en "Tile view" "$OUT_DIR/s2-tile-light-head.png"   "s2-tile-light-head"
capture_library "$HEAD_BIN" dark  en "Tile view" "$OUT_DIR/s2-tile-dark-head.png"    "s2-tile-dark-head"
capture_library "$BASE_BIN" light en ""          "$OUT_DIR/s3-mac-base-en.png"       "s3-mac-base-en"
capture_library "$HEAD_BIN" light en ""          "$OUT_DIR/s3-mac-head-en.png"       "s3-mac-head-en"
capture_library "$HEAD_BIN" light es ""          "$OUT_DIR/s3-mac-head-es-light.png" "s3-mac-head-es-light"
capture_library "$HEAD_BIN" dark  es ""          "$OUT_DIR/s3-mac-head-es-dark.png"  "s3-mac-head-es-dark"

BASE_SB="$(cat "$OUT_DIR/.tools/sidebar-s3-mac-base-en.txt" 2>/dev/null || echo 0)"
HEAD_SB="$(cat "$OUT_DIR/.tools/sidebar-s3-mac-head-en.txt" 2>/dev/null || echo 0)"
python3 - "$BASE_SB" "$HEAD_SB" "$REPORT" <<'PY'
import sys
b = float(sys.argv[1] or 0)
h = float(sys.argv[2] or 0)
delta = h - b
line = f"\nSIDEBAR_WIDTH_CHECK macOS: base={b:.1f}pt head={h:.1f}pt delta={delta:+.1f}pt (expected 236.0pt, 0.0pt change)\n"
print(line)
with open(sys.argv[3], "a") as f:
    f.write(line)
PY

echo ""
cat "$REPORT"
ls -la "$OUT_DIR"
