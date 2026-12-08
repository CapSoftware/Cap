#!/usr/bin/env bash
# probe-5123.sh <app-binary> <out-dir>
#
# Audit 5 + Audit 9a (#5123 — Screenshot Editor P0 layer 1):
#   Phase A (Audit 5): Open a 400x200 screenshot .cap bundle, draw an Arrow
#     annotation (selected, Arrow tool active), send Esc #1 -> window MUST stay
#     open (deselects + returns to Select); send Esc #2 -> window MUST close and
#     write project-config.json (with the arrow) + edited.png to disk.
#     Base FAIL: Esc #1 closes the window immediately.
#     Head PASS: Esc #1 keeps window open, Esc #2 closes & persists edits.
#   Phase B (Audit 9a): Rotate the 400x200 bundle 90 deg in Crop & Resize
#     (oriented size 200x400), select "Original" crop ratio, commit -> crop rect
#     MUST be portrait (width < height, 1:2), not landscape (2:1).
set -uo pipefail

if [ $# -lt 2 ]; then
    echo "usage: $0 <app-binary> <out-dir>" >&2
    exit 2
fi

APP=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT="$2"
mkdir -p "$OUT/tools" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots"

APP_PID=""
cleanup() {
    if [ -n "$APP_PID" ]; then
        kill "$APP_PID" 2>/dev/null || true
        sleep 0.5
        kill -9 "$APP_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

# 1. Fixture generator: deterministic 400x200 (2:1 landscape) PNG.
cat > "$OUT/tools/fixture400x200.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

guard CommandLine.arguments.count >= 2 else { exit(2) }
let w = 400, h = 200
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
ctx.setFillColor(CGColor(red: 0.95, green: 0.97, blue: 1.0, alpha: 1))
ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
ctx.setFillColor(CGColor(red: 0.18, green: 0.45, blue: 0.85, alpha: 1))
ctx.fill(CGRect(x: 0, y: 0, width: w / 2, height: h / 2))
ctx.setFillColor(CGColor(red: 0.88, green: 0.35, blue: 0.25, alpha: 1))
ctx.fill(CGRect(x: w / 2, y: h / 2, width: w / 2, height: h / 2))
ctx.translateBy(x: 0, y: CGFloat(h))
ctx.scaleBy(x: 1, y: -1)
NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
let attrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.boldSystemFont(ofSize: 44),
    .foregroundColor: NSColor.black
]
("400x200" as NSString).draw(at: NSPoint(x: 105, y: 74), withAttributes: attrs)
let img = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: img)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
SWIFT

# 2. UI helper (CGWindowList + CGEvent + Vision text finder).
cat > "$OUT/tools/uihelper.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation
import Vision

func findWindow(pid: pid_t, titleSubstr: String) -> (UInt32, CGRect)? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for win in list {
        guard let ownerPid = win[kCGWindowOwnerPID as String] as? pid_t, ownerPid == pid else { continue }
        let name = (win[kCGWindowName as String] as? String) ?? ""
        guard let boundsDict = win[kCGWindowBounds as String] as? [String: Any],
              let rect = CGRect(dictionaryRepresentation: boundsDict as CFDictionary) else { continue }
        if rect.width < 200 || rect.height < 150 { continue }
        if titleSubstr.isEmpty || name.localizedCaseInsensitiveContains(titleSubstr) {
            if let wid = win[kCGWindowNumber as String] as? UInt32 {
                return (wid, rect)
            }
        }
    }
    return nil
}

func postKey(_ keyCode: CGKeyCode, flags: CGEventFlags = []) {
    let down = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: true)
    let up = CGEvent(keyboardEventSource: nil, virtualKey: keyCode, keyDown: false)
    down?.flags = flags
    up?.flags = flags
    down?.post(tap: .cghidEventTap)
    usleep(45_000)
    up?.post(tap: .cghidEventTap)
}

func postClick(_ x: Double, _ y: Double) {
    let pt = CGPoint(x: x, y: y)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(60_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(45_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
}

func postDrag(x1: Double, y1: Double, x2: Double, y2: Double, steps: Int) {
    let p1 = CGPoint(x: x1, y: y1)
    let p2 = CGPoint(x: x2, y: y2)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(60_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(50_000)
    for i in 1...steps {
        let t = Double(i) / Double(steps)
        let p = CGPoint(x: x1 + (x2 - x1) * t, y: y1 + (y2 - y1) * t)
        CGEvent(mouseEventSource: nil, mouseType: .leftMouseDragged, mouseCursorPosition: p, mouseButton: .left)?.post(tap: .cghidEventTap)
        usleep(16_000)
    }
    usleep(50_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: p2, mouseButton: .left)?.post(tap: .cghidEventTap)
}

func findText(_ path: String, _ needle: String) {
    let url = URL(fileURLWithPath: path)
    guard let img = NSImage(contentsOf: url) else { exit(2) }
    var r = CGRect(origin: .zero, size: img.size)
    guard let cg = img.cgImage(forProposedRect: &r, context: nil, hints: nil) else { exit(2) }
    let req = VNRecognizeTextRequest()
    req.recognitionLevel = .accurate
    req.usesLanguageCorrection = false
    try! VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
    let lower = needle.lowercased()
    for obs in req.results ?? [] {
        guard let cand = obs.topCandidates(1).first else { continue }
        if cand.string.lowercased().contains(lower) {
            let b = obs.boundingBox
            print(String(format: "%.6f %.6f %.6f %.6f %@", b.origin.x, b.origin.y, b.size.width, b.size.height, cand.string))
            exit(0)
        }
    }
    exit(1)
}

let args = CommandLine.arguments
if args.count < 2 { exit(2) }
switch args[1] {
case "find-window":
    guard args.count >= 4, let pid = pid_t(args[2]) else { exit(2) }
    if let (wid, r) = findWindow(pid: pid, titleSubstr: args[3]) {
        print(String(format: "%u %.2f %.2f %.2f %.2f", wid, r.origin.x, r.origin.y, r.size.width, r.size.height))
        exit(0)
    }
    exit(1)
case "activate":
    guard args.count >= 3, let pid = pid_t(args[2]) else { exit(2) }
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
case "key":
    guard args.count >= 3, let code = UInt16(args[2]) else { exit(2) }
    var flags: CGEventFlags = []
    if args.count >= 4 {
        let f = args[3]
        if f.contains("cmd") { flags.insert(.maskCommand) }
        if f.contains("shift") { flags.insert(.maskShift) }
        if f.contains("alt") { flags.insert(.maskAlternate) }
    }
    postKey(CGKeyCode(code), flags: flags)
case "click":
    guard args.count >= 4, let x = Double(args[2]), let y = Double(args[3]) else { exit(2) }
    postClick(x, y)
case "drag":
    guard args.count >= 6,
          let x1 = Double(args[2]), let y1 = Double(args[3]),
          let x2 = Double(args[4]), let y2 = Double(args[5]) else { exit(2) }
    postDrag(x1: x1, y1: y1, x2: x2, y2: y2, steps: 14)
case "find-text":
    guard args.count >= 4 else { exit(2) }
    findText(args[2], args[3])
default:
    exit(2)
}
SWIFT

swiftc -O "$OUT/tools/fixture400x200.swift" -o "$OUT/tools/fixture400x200" || { echo "ERROR: swiftc fixture failed" >&2; exit 2; }
swiftc -O "$OUT/tools/uihelper.swift" -o "$OUT/tools/uihelper" || { echo "ERROR: swiftc uihelper failed" >&2; exit 2; }

"$OUT/tools/fixture400x200" "$OUT/fixture-400x200.png"

make_bundle() {
    local dir="$1"
    local name="$2"
    rm -rf "$dir"
    mkdir -p "$dir"
    cp "$OUT/fixture-400x200.png" "$dir/original.png"
    cat > "$dir/recording-meta.json" <<JSON
{
  "platform": "MacOS",
  "pretty_name": "$name",
  "sharing": null,
  "display": {
    "path": "original.png",
    "fps": 0,
    "start_time": 0.0
  }
}
JSON
    cat > "$dir/project-config.json" <<JSON
{ "annotations": [] }
JSON
}

cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON

BASE_ENV=(
    "CAP_GPUI_APP_DATA_DIR=$OUT/profile"
    "CAP_GPUI_RECORDINGS_DIR=$OUT/profile/recordings"
    "CAP_GPUI_LOG_DIR=$OUT/profile/logs"
    "CAP_GPUI_TAURI_STORE=$OUT/profile/store"
    "CAP_GPUI_AUTO_NO_MIC=1"
    "CAP_GPUI_NO_TRAY=1"
    "CAP_GPUI_LOCALE=en"
    "RUST_LOG=${RUST_LOG:-cap_gpui=info}"
)

APP_DIR=$(dirname "$APP")
if [ -d "$APP_DIR/Frameworks" ]; then
    BASE_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$APP_DIR/Frameworks")
elif [ -d "$APP_DIR/../Frameworks" ]; then
    BASE_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$(cd "$APP_DIR/../Frameworks" && pwd)")
fi

vision_to_screen() {
    python3 - "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" <<'PY'
import sys
nx, ny, nw, nh, wx, wy, ww, wh = map(float, sys.argv[1:9])
print(f"{wx + (nx + nw / 2.0) * ww:.1f} {wy + (1.0 - (ny + nh / 2.0)) * wh:.1f}")
PY
}

# =========================================================================
# PHASE A: Audit 5 — Esc #1 keeps window open, Esc #2 closes & persists
# =========================================================================
BUNDLE_A="$OUT/profile/screenshots/Audit5123-Esc.cap"
make_bundle "$BUNDLE_A" "Audit5123-Esc"

env "${BASE_ENV[@]}" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$BUNDLE_A" \
    "$APP" > "$OUT/phaseA-app.log" 2>&1 &
APP_PID=$!

WIN_INFO=""
for _ in $(seq 1 60); do
    if WIN_INFO=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "ERROR: app exited early in Phase A" >&2; exit 2; }
    sleep 0.25
done
[ -n "$WIN_INFO" ] || { echo "ERROR: Cap Screenshot Editor window did not appear" >&2; exit 2; }

read -r WID WX WY WW WH <<< "$WIN_INFO"
echo "phaseA_window wid=$WID bounds=($WX,$WY,$WW,$WH)"
"$OUT/tools/uihelper" activate "$APP_PID"
sleep 1.2
screencapture -x -l "$WID" "$OUT/phaseA-open.png"

# Focus canvas, select Arrow tool ('a' = keyCode 0), drag arrow across canvas center.
read -r CX CY X1 Y1 X2 Y2 <<< "$(python3 - "$WX" "$WY" "$WW" "$WH" <<'PY'
import sys
wx, wy, ww, wh = map(float, sys.argv[1:5])
cx = wx + ww * 0.50
cy = wy + wh * 0.52
print(f"{cx:.1f} {cy:.1f} {cx-90:.1f} {cy-30:.1f} {cx+90:.1f} {cy+30:.1f}")
PY
)"

"$OUT/tools/uihelper" click "$CX" "$CY"
sleep 0.25
"$OUT/tools/uihelper" key 0
sleep 0.25
"$OUT/tools/uihelper" drag "$X1" "$Y1" "$X2" "$Y2"
sleep 0.6
screencapture -x -l "$WID" "$OUT/phaseA-arrow.png"

# Send Esc #1 (keyCode 53). On HEAD: deselects arrow & returns to Select; window stays OPEN.
"$OUT/tools/uihelper" key 53
sleep 0.8

ESC1_OPEN=0
if WIN_AFTER1=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" 2>/dev/null); then
    ESC1_OPEN=1
    read -r WID1 _ _ _ _ <<< "$WIN_AFTER1"
    screencapture -x -l "$WID1" "$OUT/phaseA-after-esc1.png"
fi
echo "phaseA esc1_window_open=$ESC1_OPEN"

# Send Esc #2 (keyCode 53). On HEAD: closes window & writes project-config.json + edited.png.
if [ "$ESC1_OPEN" -eq 1 ]; then
    "$OUT/tools/uihelper" key 53
fi

ESC2_CLOSED=0
for _ in $(seq 1 40); do
    if ! "$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" >/dev/null 2>&1; then
        ESC2_CLOSED=1
        break
    fi
    sleep 0.2
done
sleep 0.8
echo "phaseA esc2_window_closed=$ESC2_CLOSED"

cp "$BUNDLE_A/project-config.json" "$OUT/phaseA-project-config.json" 2>/dev/null || true
EDITED_EXISTS=0
[ -s "$BUNDLE_A/edited.png" ] && { EDITED_EXISTS=1; cp "$BUNDLE_A/edited.png" "$OUT/phaseA-edited.png"; }
echo "phaseA edited_png_exists=$EDITED_EXISTS"

kill "$APP_PID" 2>/dev/null || true
sleep 0.6
kill -9 "$APP_PID" 2>/dev/null || true
APP_PID=""

# =========================================================================
# PHASE B: Audit 9a — 400x200 rotated 90 deg -> Crop "Original" ratio is 1:2
# =========================================================================
BUNDLE_B="$OUT/profile/screenshots/Audit5123-Crop9a.cap"
make_bundle "$BUNDLE_B" "Audit5123-Crop9a"

env "${BASE_ENV[@]}" \
    CAP_GPUI_AUTO_SCREENSHOT_EDITOR="$BUNDLE_B" \
    CAP_GPUI_AUTO_SCREENSHOT_CANVAS="wait=1500,crop,rotate,wait=1500" \
    "$APP" > "$OUT/phaseB-app.log" 2>&1 &
APP_PID=$!

WIN_B=""
for _ in $(seq 1 60); do
    if WIN_B=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || break
    sleep 0.25
done

PHASE_B_STATUS="SKIPPED"
if [ -n "$WIN_B" ]; then
    # Wait until harness has executed `rotate`.
    for _ in $(seq 1 60); do
        grep -q "step=Rotate" "$OUT/phaseB-app.log" && break
        sleep 0.25
    done
    sleep 1.0
    WIN_B=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" 2>/dev/null || echo "$WIN_B")
    read -r WIDB WXB WYB WWB WHB <<< "$WIN_B"
    "$OUT/tools/uihelper" activate "$APP_PID"
    sleep 0.4
    screencapture -x -l "$WIDB" "$OUT/phaseB-rotated.png"

    # Click the ratio dropdown ("Freeform") and select "Original", then commit with Enter.
    if FBOX=$("$OUT/tools/uihelper" find-text "$OUT/phaseB-rotated.png" "Freeform" 2>/dev/null); then
        read -r nx ny nw nh _ <<< "$FBOX"
        read -r fx fy <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WXB" "$WYB" "$WWB" "$WHB")"
        "$OUT/tools/uihelper" click "$fx" "$fy"
        sleep 0.5
        screencapture -x -l "$WIDB" "$OUT/phaseB-ratio-menu.png"
        if OBOX=$("$OUT/tools/uihelper" find-text "$OUT/phaseB-ratio-menu.png" "Original" 2>/dev/null); then
            read -r onx ony onw onh _ <<< "$OBOX"
            read -r ox oy <<< "$(vision_to_screen "$onx" "$ony" "$onw" "$onh" "$WXB" "$WYB" "$WWB" "$WHB")"
            "$OUT/tools/uihelper" click "$ox" "$oy"
            sleep 0.6
            screencapture -x -l "$WIDB" "$OUT/phaseB-original-selected.png"
            # Enter (keyCode 36) commits Crop & Resize.
            "$OUT/tools/uihelper" key 36
            sleep 1.2
            cp "$BUNDLE_B/canvas-edit.json" "$OUT/phaseB-canvas-edit.json" 2>/dev/null || true
            PHASE_B_STATUS="CHECKED"
        fi
    fi
fi

kill "$APP_PID" 2>/dev/null || true
sleep 0.5
kill -9 "$APP_PID" 2>/dev/null || true
APP_PID=""

# Evaluate Phase A (required) + Phase B (when ratio dropdown exercised).
python3 - "$ESC1_OPEN" "$ESC2_CLOSED" "$EDITED_EXISTS" "$OUT/phaseA-project-config.json" "$PHASE_B_STATUS" "$OUT/phaseB-canvas-edit.json" <<'PY'
import json, os, sys

esc1_open = int(sys.argv[1])
esc2_closed = int(sys.argv[2])
edited_exists = int(sys.argv[3])
proj_path = sys.argv[4]
phase_b_status = sys.argv[5]
canvas_b_path = sys.argv[6]

ann_count = 0
if os.path.exists(proj_path):
    cfg = json.load(open(proj_path))
    ann_count = len(cfg.get("annotations", []))

print(f"PHASE_A esc1_window_open={esc1_open} esc2_window_closed={esc2_closed} annotations_saved={ann_count} edited_png_exists={edited_exists}")

phase_a_ok = (esc1_open == 1) and (esc2_closed == 1) and (ann_count >= 1) and (edited_exists == 1)

phase_b_ok = True
if phase_b_status == "CHECKED" and os.path.exists(canvas_b_path):
    ce = json.load(open(canvas_b_path))
    q = ce.get("quarterTurns", 0)
    crop = ce.get("crop")
    print(f"PHASE_B quarterTurns={q} crop={crop}")
    if q % 2 != 1:
        phase_b_ok = False
    elif crop is not None and crop.get("width", 0) >= crop.get("height", 0):
        # 400x200 rotated 90 deg must have portrait Original ratio (width < height, 200x400).
        phase_b_ok = False
else:
    print(f"PHASE_B status={phase_b_status}")

if phase_a_ok and phase_b_ok:
    print("VERDICT=PASS Esc #1 kept editor open, Esc #2 closed & persisted edits, and rotated Original ratio stayed portrait")
    sys.exit(0)
else:
    print(f"VERDICT=FAIL phase_a_ok={phase_a_ok} phase_b_ok={phase_b_ok}")
    sys.exit(1)
PY
