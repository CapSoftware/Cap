#!/usr/bin/env bash
# probe-5122-mac.sh <app-binary> <out-dir>
#
# Audit 6 (#5122) — Copy Text uses the frozen screen frame on macOS when freezeScreen=true.
# Base FAIL: Copy Text ignores options.frozen and captures live screen after drag release
#            (+150ms settle), so clipboard timestamp matches T1 (live, >= T0 + 800ms).
# Head PASS: Copy Text crops from the frozen frame captured when the overlay opened, so
#            clipboard timestamp matches T0 (frozen, <= T0 + 350ms and well behind T1).
set -uo pipefail

if [ $# -lt 2 ]; then
    echo "usage: $0 <app-binary> <out-dir>" >&2
    exit 2
fi

APP=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT="$2"
mkdir -p "$OUT/tools" "$OUT/profile/recordings" "$OUT/profile/logs"

CLOCK_PID=""
APP_PID=""
cleanup() {
    [ -n "$APP_PID" ] && { kill "$APP_PID" 2>/dev/null || true; sleep 0.5; kill -9 "$APP_PID" 2>/dev/null || true; }
    [ -n "$CLOCK_PID" ] && { kill "$CLOCK_PID" 2>/dev/null || true; kill -9 "$CLOCK_PID" 2>/dev/null || true; }
}
trap cleanup EXIT

# 1. Ticking high-contrast monospace clock window at screen points (120, 140, 560, 220).
cat > "$OUT/tools/clockwin.swift" <<'SWIFT'
import AppKit
import Foundation

guard CommandLine.arguments.count >= 3 else {
    fputs("usage: clockwin <now-file> <log-file>\n", stderr)
    exit(2)
}
let nowPath = CommandLine.arguments[1]
let logPath = CommandLine.arguments[2]

let app = NSApplication.shared
app.setActivationPolicy(.regular)

guard let screen = NSScreen.main else { exit(2) }
let sf = screen.frame
let winX: CGFloat = 120
let winTopY: CGFloat = 140
let winW: CGFloat = 560
let winH: CGFloat = 220
// Convert top-left screen coords (CGEvent space) to Cocoa bottom-left coords.
let cocoaY = sf.maxY - winTopY - winH

let win = NSWindow(
    contentRect: NSRect(x: winX, y: cocoaY, width: winW, height: winH),
    styleMask: [.borderless],
    backing: .buffered,
    defer: false
)
win.backgroundColor = .black
win.isOpaque = true
win.level = .normal
win.title = "CapClock5122"

let label = NSTextField(labelWithString: "T=00000")
label.font = NSFont.monospacedDigitSystemFont(ofSize: 88, weight: .bold)
label.textColor = .white
label.backgroundColor = .black
label.drawsBackground = true
label.alignment = .center
label.frame = NSRect(x: 10, y: 55, width: winW - 20, height: 110)

let view = NSView(frame: NSRect(x: 0, y: 0, width: winW, height: winH))
view.wantsLayer = true
view.layer?.backgroundColor = NSColor.black.cgColor
view.addSubview(label)
win.contentView = view
win.makeKeyAndOrderFront(nil)
app.activate(ignoringOtherApps: true)

let tStart = CACurrentMediaTime()
FileManager.default.createFile(atPath: logPath, contents: nil)
let logHandle = FileHandle(forWritingAtPath: logPath)

let timer = Timer.scheduledTimer(withTimeInterval: 0.05, repeats: true) { _ in
    let ms = Int(((CACurrentMediaTime() - tStart) * 1000.0).rounded())
    let text = String(format: "T=%05d", ms)
    label.stringValue = text
    let tmp = nowPath + ".tmp"
    try? "\(ms)\n".write(toFile: tmp, atomically: false, encoding: .utf8)
    rename(tmp, nowPath)
    if let data = "\(Date().timeIntervalSince1970) \(text)\n".data(using: .utf8) {
        logHandle?.write(data)
    }
}
RunLoop.current.add(timer, forMode: .common)
app.run()
SWIFT

# 2. CGEvent drag + CGWindowList overlay detector.
cat > "$OUT/tools/dragtool.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

func hasLargeOverlay(pid: pid_t) -> UInt32? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    let mainW = Double(CGDisplayPixelsWide(CGMainDisplayID()))
    let screenW = Double(NSScreen.main?.frame.width ?? CGFloat(mainW))
    for win in list {
        guard let ownerPid = win[kCGWindowOwnerPID as String] as? pid_t, ownerPid == pid else { continue }
        guard let boundsDict = win[kCGWindowBounds as String] as? [String: Any],
              let rect = CGRect(dictionaryRepresentation: boundsDict as CFDictionary) else { continue }
        if Double(rect.width) >= screenW * 0.85, let wid = win[kCGWindowNumber as String] as? UInt32 {
            return wid
        }
    }
    return nil
}

func drag(x1: Double, y1: Double, x2: Double, y2: Double, steps: Int) {
    let p1 = CGPoint(x: x1, y: y1)
    let p2 = CGPoint(x: x2, y: y2)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(80_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(60_000)
    for i in 1...steps {
        let t = Double(i) / Double(steps)
        let p = CGPoint(x: x1 + (x2 - x1) * t, y: y1 + (y2 - y1) * t)
        CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
        usleep(18_000)
    }
    usleep(60_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p2, mouseButton: .left)?.post(tap: .cghidEventTap)
}

let args = CommandLine.arguments
if args.count >= 3 && args[1] == "wait-overlay", let pid = pid_t(args[2]) {
    if let wid = hasLargeOverlay(pid: pid) {
        print(wid)
        exit(0)
    }
    exit(1)
} else if args.count >= 6 && args[1] == "drag",
          let x1 = Double(args[2]), let y1 = Double(args[3]),
          let x2 = Double(args[4]), let y2 = Double(args[5]) {
    drag(x1: x1, y1: y1, x2: x2, y2: y2, steps: 16)
    exit(0)
} else {
    fputs("usage: dragtool wait-overlay <pid> | drag <x1> <y1> <x2> <y2>\n", stderr)
    exit(2)
}
SWIFT

swiftc -O "$OUT/tools/clockwin.swift" -o "$OUT/tools/clockwin" || { echo "ERROR: swiftc clockwin failed" >&2; exit 2; }
swiftc -O "$OUT/tools/dragtool.swift" -o "$OUT/tools/dragtool" || { echo "ERROR: swiftc dragtool failed" >&2; exit 2; }

# Store with screenshotCapture.freezeScreen = true (exact key from capture_overlay/mod.rs).
cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"screenshotCapture":{"freezeScreen":true,"showMagnifier":false,"showCoordinates":false}}
JSON

# Clear clipboard before launch.
printf '' | pbcopy

# Launch ticking clock window.
"$OUT/tools/clockwin" "$OUT/clock-now.txt" "$OUT/clock.log" &
CLOCK_PID=$!
for _ in $(seq 1 40); do
    [ -s "$OUT/clock-now.txt" ] && break
    sleep 0.1
done
[ -s "$OUT/clock-now.txt" ] || { echo "ERROR: clockwin did not start" >&2; exit 2; }
sleep 0.3
screencapture -x "$OUT/screen-before.png"

LAUNCH_ENV=(
    "CAP_GPUI_APP_DATA_DIR=$OUT/profile"
    "CAP_GPUI_RECORDINGS_DIR=$OUT/profile/recordings"
    "CAP_GPUI_LOG_DIR=$OUT/profile/logs"
    "CAP_GPUI_TAURI_STORE=$OUT/profile/store"
    "CAP_GPUI_AUTO_NO_MIC=1"
    "CAP_GPUI_NO_TRAY=1"
    "CAP_GPUI_LOCALE=en"
    "CAP_GPUI_AUTO_HOTKEY=captureTextWithLineBreaks"
    "RUST_LOG=${RUST_LOG:-cap_gpui=info}"
)

APP_DIR=$(dirname "$APP")
if [ -d "$APP_DIR/Frameworks" ]; then
    LAUNCH_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$APP_DIR/Frameworks")
elif [ -d "$APP_DIR/../Frameworks" ]; then
    LAUNCH_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$(cd "$APP_DIR/../Frameworks" && pwd)")
fi

env "${LAUNCH_ENV[@]}" "$APP" > "$OUT/app.log" 2>&1 &
APP_PID=$!

# Wait for the full-screen Copy Text overlay to appear (the exact moment freeze is grabbed).
OVERLAY_WID=""
for _ in $(seq 1 120); do
    if OVERLAY_WID=$("$OUT/tools/dragtool" wait-overlay "$APP_PID" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "ERROR: cap-gpui exited before overlay opened" >&2; exit 2; }
    sleep 0.05
done

if [ -z "$OVERLAY_WID" ]; then
    echo "ERROR: Copy Text overlay did not appear" >&2
    exit 2
fi

T0=$(cat "$OUT/clock-now.txt")
echo "overlay_opened wid=$OVERLAY_WID T0=${T0}ms"
screencapture -x "$OUT/screen-frozen.png"

# Hold frozen for 800ms so live clockwin advances +800ms while frozen frame stays at T0.
sleep 0.85
T1=$(cat "$OUT/clock-now.txt")
echo "before_drag_release T1=${T1}ms (live_advance=$((T1 - T0))ms)"

# Drag across the clock window rect (120,140)-(680,360); mouseUp triggers Copy Text immediately.
"$OUT/tools/dragtool" drag 135 155 665 345
T_AFTER=$(cat "$OUT/clock-now.txt")
echo "after_drag_release T_after=${T_AFTER}ms"

# Poll clipboard for OCR result.
COPIED=""
for _ in $(seq 1 60); do
    COPIED=$(pbpaste 2>/dev/null || true)
    if [ -n "$COPIED" ]; then
        break
    fi
    sleep 0.1
done
screencapture -x "$OUT/screen-after.png"
printf '%s\n' "$COPIED" > "$OUT/clipboard.txt"
echo "clipboard_text=$(printf '%q' "$COPIED")"

# Evaluate base-FAIL vs head-PASS.
python3 - "$T0" "$T1" "$T_AFTER" "$COPIED" <<'PY'
import re, sys

t0 = int(sys.argv[1])
t1 = int(sys.argv[2])
t_after = int(sys.argv[3])
text = sys.argv[4]

m = re.search(r"T\s*=\s*(\d{4,6})", text)
if not m:
    print(f"VERDICT=ERROR could not parse T=XXXXX timestamp from clipboard: {text!r}")
    sys.exit(2)

t_copied = int(m.group(1))
delta_t0 = t_copied - t0
delta_t1 = t_copied - t1
print(f"TIMESTAMPS T0={t0}ms T1={t1}ms T_after={t_after}ms T_copied={t_copied}ms delta_from_T0={delta_t0:+d}ms delta_from_T1={delta_t1:+d}ms")

# Head crops from the frozen frame taken right around T0 (before the 850ms wait).
# Base grabs the live screen after drag release (+150ms settle), so T_copied >= T1 - 150.
if t_copied <= t0 + 350 and (t1 - t_copied) >= 450:
    print("VERDICT=PASS Copy Text OCR read the frozen frame timestamp (matches T0, well behind live T1)")
    sys.exit(0)
else:
    print("VERDICT=FAIL Copy Text OCR read a live/post-wait frame instead of the frozen T0 frame")
    sys.exit(1)
PY
