#!/usr/bin/env bash
# probe-5126.sh <app-binary> <out-dir>
#
# Audit 4 (#5126 — Canvas Undo on #5120):
#   Interleaved edits on a 400x200 screenshot .cap bundle:
#     Edit 1: Arrow annotation (CGEvent 'a' + drag)
#     Edit 2: Crop/Expand (CAP_GPUI_AUTO_SCREENSHOT_CANVAS crop,expand,commit)
#     Edit 3: Rotate 90 deg (CAP_GPUI_AUTO_SCREENSHOT_CANVAS crop,rotate,commit)
#     Edit 4: Rectangle annotation (CGEvent 'r' + drag)
#   Followed by Cmd+Z x4 (Undo all 4) and Cmd+Shift+Z x4 (Redo all 4),
#   recording canvas-edit.json, project-config.json, and window stills at every step.
#
#   Base FAIL: Undo #2/#3 fail to revert rotate/crop in canvas-edit.json (hash collision
#              in ProjectHistory drops canvas geometry steps).
#   Head PASS: All 4 undos and all 4 redos restore exact annotation counts + canvas
#              geometry (crop + quarterTurns) in order.
set -uo pipefail

if [ $# -lt 2 ]; then
    echo "usage: $0 <app-binary> <out-dir>" >&2
    exit 2
fi

APP=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT="$2"
mkdir -p "$OUT/tools" "$OUT/steps" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/screenshots"

APP_PID=""
cleanup() {
    if [ -n "$APP_PID" ]; then
        kill "$APP_PID" 2>/dev/null || true
        sleep 0.5
        kill -9 "$APP_PID" 2>/dev/null || true
    fi
}
trap cleanup EXIT

cat > "$OUT/tools/fixture400x200.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

guard CommandLine.arguments.count >= 2 else { exit(2) }
let w = 400, h = 200
let cs = CGColorSpace(name: CGColorSpace.sRGB)!
let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
ctx.setFillColor(CGColor(red: 0.96, green: 0.96, blue: 0.98, alpha: 1))
ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
ctx.setFillColor(CGColor(red: 0.2, green: 0.6, blue: 0.4, alpha: 1))
ctx.fill(CGRect(x: 0, y: 0, width: w / 2, height: h / 2))
ctx.setFillColor(CGColor(red: 0.85, green: 0.55, blue: 0.15, alpha: 1))
ctx.fill(CGRect(x: w / 2, y: h / 2, width: w / 2, height: h / 2))
ctx.translateBy(x: 0, y: CGFloat(h))
ctx.scaleBy(x: 1, y: -1)
NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: true)
let attrs: [NSAttributedString.Key: Any] = [
    .font: NSFont.boldSystemFont(ofSize: 42),
    .foregroundColor: NSColor.black
]
("UNDO-5126" as NSString).draw(at: NSPoint(x: 82, y: 74), withAttributes: attrs)
let img = ctx.makeImage()!
let rep = NSBitmapImageRep(cgImage: img)
try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: CommandLine.arguments[1]))
SWIFT

cat > "$OUT/tools/uihelper.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation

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
    usleep(50_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(40_000)
    CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
}

func postDrag(x1: Double, y1: Double, x2: Double, y2: Double, steps: Int) {
    let p1 = CGPoint(x: x1, y: y1)
    let p2 = CGPoint(x: x2, y: y2)
    CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: p1, mouseButton: .left)?.post(tap: .cghidEventTap)
    usleep(50_000)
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
default:
    exit(2)
}
SWIFT

swiftc -O "$OUT/tools/fixture400x200.swift" -o "$OUT/tools/fixture400x200" || { echo "ERROR: swiftc fixture failed" >&2; exit 2; }
swiftc -O "$OUT/tools/uihelper.swift" -o "$OUT/tools/uihelper" || { echo "ERROR: swiftc uihelper failed" >&2; exit 2; }

"$OUT/tools/fixture400x200" "$OUT/fixture-400x200.png"

BUNDLE="$OUT/profile/screenshots/Audit5126-Undo.cap"
rm -rf "$BUNDLE"
mkdir -p "$BUNDLE"
cp "$OUT/fixture-400x200.png" "$BUNDLE/original.png"
cat > "$BUNDLE/recording-meta.json" <<JSON
{
  "platform": "MacOS",
  "pretty_name": "Audit5126-Undo",
  "sharing": null,
  "display": {
    "path": "original.png",
    "fps": 0,
    "start_time": 0.0
  }
}
JSON
cat > "$BUNDLE/project-config.json" <<JSON
{ "annotations": [] }
JSON

cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}
JSON

LAUNCH_ENV=(
    "CAP_GPUI_APP_DATA_DIR=$OUT/profile"
    "CAP_GPUI_RECORDINGS_DIR=$OUT/profile/recordings"
    "CAP_GPUI_LOG_DIR=$OUT/profile/logs"
    "CAP_GPUI_TAURI_STORE=$OUT/profile/store"
    "CAP_GPUI_AUTO_NO_MIC=1"
    "CAP_GPUI_NO_TRAY=1"
    "CAP_GPUI_LOCALE=en"
    "CAP_GPUI_AUTO_SCREENSHOT_EDITOR=$BUNDLE"
    "CAP_GPUI_AUTO_SCREENSHOT_CANVAS=wait=6500,crop,expand,commit,wait=3000,crop,rotate,commit,wait=1500"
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

WIN_INFO=""
for _ in $(seq 1 60); do
    if WIN_INFO=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Screenshot Editor" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "ERROR: cap-gpui exited early" >&2; exit 2; }
    sleep 0.25
done
[ -n "$WIN_INFO" ] || { echo "ERROR: Cap Screenshot Editor did not appear" >&2; exit 2; }

read -r WID WX WY WW WH <<< "$WIN_INFO"
echo "editor_window wid=$WID bounds=($WX,$WY,$WW,$WH)"
"$OUT/tools/uihelper" activate "$APP_PID"
sleep 0.8

snapshot_step() {
    local name="$1"
    screencapture -x -l "$WID" "$OUT/steps/${name}.png"
    if [ -f "$BUNDLE/project-config.json" ]; then
        cp "$BUNDLE/project-config.json" "$OUT/steps/${name}.project.json"
    else
        echo '{"annotations":[]}' > "$OUT/steps/${name}.project.json"
    fi
    if [ -f "$BUNDLE/canvas-edit.json" ]; then
        cp "$BUNDLE/canvas-edit.json" "$OUT/steps/${name}.canvas.json"
    else
        echo '{"quarterTurns":0,"crop":null}' > "$OUT/steps/${name}.canvas.json"
    fi
    python3 - "$name" "$OUT/steps/${name}.project.json" "$OUT/steps/${name}.canvas.json" <<'PY'
import json, sys
name, ppath, cpath = sys.argv[1:4]
p = json.load(open(ppath))
c = json.load(open(cpath))
print(f"STEP {name}: annotations={len(p.get('annotations', []))} quarterTurns={c.get('quarterTurns', 0)} hasCrop={c.get('crop') is not None}")
PY
}

wait_commit_count() {
    local target="$1"
    for _ in $(seq 1 120); do
        local count
        count=$(grep -c "step.*Commit" "$OUT/app.log" 2>/dev/null || true)
        if [ "${count:-0}" -ge "$target" ]; then
            return 0
        fi
        kill -0 "$APP_PID" 2>/dev/null || return 1
        sleep 0.25
    done
    return 1
}

read -r CX CY A1X1 A1Y1 A1X2 A1Y2 A2X1 A2Y1 A2X2 A2Y2 <<< "$(python3 - "$WX" "$WY" "$WW" "$WH" <<'PY'
import sys
wx, wy, ww, wh = map(float, sys.argv[1:5])
cx = wx + ww * 0.50
cy = wy + wh * 0.52
print(f"{cx:.1f} {cy:.1f} {cx-95:.1f} {cy-45:.1f} {cx+85:.1f} {cy-15:.1f} {cx-60:.1f} {cy+10:.1f} {cx+70:.1f} {cy+55:.1f}")
PY
)"

# Step 0: Initial clean state
snapshot_step "00-initial"

# Edit 1: Arrow annotation (key 'a' = 0 + drag) before the 6.5s harness wait ends.
"$OUT/tools/uihelper" click "$CX" "$CY"
sleep 0.2
"$OUT/tools/uihelper" key 0
sleep 0.2
"$OUT/tools/uihelper" drag "$A1X1" "$A1Y1" "$A1X2" "$A1Y2"
sleep 1.4
snapshot_step "01-annot1"

# Edit 2: Harness crop + expand + commit (Commit #1)
wait_commit_count 1 || { echo "ERROR: harness Commit #1 (crop/expand) timed out" >&2; exit 2; }
sleep 1.8
snapshot_step "02-crop"

# Edit 3: Harness crop + rotate + commit (Commit #2)
wait_commit_count 2 || { echo "ERROR: harness Commit #2 (rotate) timed out" >&2; exit 2; }
sleep 1.8
snapshot_step "03-rotate"

# Edit 4: Rectangle annotation (key 'r' = 15 + drag)
"$OUT/tools/uihelper" activate "$APP_PID"
sleep 0.2
"$OUT/tools/uihelper" key 15
sleep 0.2
"$OUT/tools/uihelper" drag "$A2X1" "$A2Y1" "$A2X2" "$A2Y2"
sleep 1.4
snapshot_step "04-annot2"

# Deselect any active text/tool state without adding history (click neutral or press 'v' = 9)
"$OUT/tools/uihelper" key 9
sleep 0.3

# Undo x4 (Cmd+Z -> keyCode 6, flags=cmd)
for i in 1 2 3 4; do
    "$OUT/tools/uihelper" activate "$APP_PID"
    "$OUT/tools/uihelper" key 6 cmd
    sleep 1.8
    snapshot_step "0$((4 + i))-undo${i}"
done

# Redo x4 (Cmd+Shift+Z -> keyCode 6, flags=cmd+shift)
for i in 1 2 3 4; do
    "$OUT/tools/uihelper" activate "$APP_PID"
    "$OUT/tools/uihelper" key 6 cmd+shift
    sleep 1.8
    snapshot_step "$(printf '%02d' $((8 + i)))-redo${i}"
done

# Verify complete interleaved Undo x4 + Redo x4 state machine.
python3 - "$OUT/steps" <<'PY'
import json, os, sys

steps_dir = sys.argv[1]

def state(prefix):
    p = json.load(open(os.path.join(steps_dir, f"{prefix}.project.json")))
    c = json.load(open(os.path.join(steps_dir, f"{prefix}.canvas.json")))
    return {
        "ann": len(p.get("annotations", [])),
        "crop": c.get("crop") is not None,
        "turns": c.get("quarterTurns", 0) % 4,
    }

s = {k: state(k) for k in [
    "00-initial", "01-annot1", "02-crop", "03-rotate", "04-annot2",
    "05-undo1", "06-undo2", "07-undo3", "08-undo4",
    "09-redo1", "10-redo2", "11-redo3", "12-redo4",
]}

checks = [
    ("edit1_annot1",   s["01-annot1"]["ann"] == 1 and not s["01-annot1"]["crop"] and s["01-annot1"]["turns"] == 0),
    ("edit2_crop",     s["02-crop"]["ann"] == 1 and s["02-crop"]["crop"] and s["02-crop"]["turns"] == 0),
    ("edit3_rotate",   s["03-rotate"]["ann"] == 1 and s["03-rotate"]["crop"] and s["03-rotate"]["turns"] != 0),
    ("edit4_annot2",   s["04-annot2"]["ann"] == 2 and s["04-annot2"]["crop"] and s["04-annot2"]["turns"] != 0),
    ("undo1_annot2",   s["05-undo1"] == s["03-rotate"]),
    ("undo2_rotate",   s["06-undo2"] == s["02-crop"]),
    ("undo3_crop",     s["07-undo3"] == s["01-annot1"]),
    ("undo4_annot1",   s["08-undo4"] == s["00-initial"]),
    ("redo1_annot1",   s["09-redo1"] == s["01-annot1"]),
    ("redo2_crop",     s["10-redo2"] == s["02-crop"]),
    ("redo3_rotate",   s["11-redo3"] == s["03-rotate"]),
    ("redo4_annot2",   s["12-redo4"] == s["04-annot2"]),
]

failed = []
for name, ok in checks:
    print(f"CHECK {name}={'PASS' if ok else 'FAIL'}")
    if not ok:
        failed.append(name)

if not failed:
    print("VERDICT=PASS all 4 interleaved Undo and 4 Redo steps restored exact annotations + canvas geometry")
    sys.exit(0)
else:
    print(f"VERDICT=FAIL failed checks: {', '.join(failed)}")
    sys.exit(1)
PY
