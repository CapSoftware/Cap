#!/usr/bin/env bash
# probe-5121.sh <app-binary> <out-dir> [optional-bundle-or-wav]
#
# Audit 8 (#5121) — Editor transcript captions offer "Not now" button hover contrast.
# Base FAIL: Ghost button hover in Light mode renders light/white text on a light
#            background (WCAG contrast collapses near 1:1).
# Head PASS: Gray button variant stays clearly legible on hover (>200ms) in both
#            Light and Dark appearance modes (WCAG contrast >= 3.0, lum delta >= 0.25).
set -uo pipefail

if [ $# -lt 2 ]; then
    echo "usage: $0 <app-binary> <out-dir> [optional-bundle-or-wav]" >&2
    exit 2
fi

APP=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT="$2"
INPUT_MEDIA="${3:-}"
mkdir -p "$OUT/tools" "$OUT/profile/recordings" "$OUT/profile/logs"

ORIG_DARK=$(osascript -e 'tell app "System Events" to tell appearance preferences to get dark mode' 2>/dev/null || echo "false")
APP_PID=""

cleanup() {
    if [ -n "$APP_PID" ]; then
        kill "$APP_PID" 2>/dev/null || true
        sleep 1
        kill -9 "$APP_PID" 2>/dev/null || true
    fi
    osascript -e "tell app \"System Events\" to tell appearance preferences to set dark mode to $ORIG_DARK" >/dev/null 2>&1 || true
}
trap cleanup EXIT

set_dark_mode() {
    osascript -e "tell app \"System Events\" to tell appearance preferences to set dark mode to $1" >/dev/null 2>&1 || true
}

cat > "$OUT/tools/uihelper.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation
import Vision

func usage() -> Never {
    fputs("usage: uihelper <find-window|activate|move|click|find-text|crop-contrast> ...\n", stderr)
    exit(2)
}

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

func postMove(_ x: Double, _ y: Double) {
    let pt = CGPoint(x: x, y: y)
    let ev = CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)
    ev?.post(tap: .cghidEventTap)
}

func postClick(_ x: Double, _ y: Double) {
    let pt = CGPoint(x: x, y: y)
    postMove(x, y)
    usleep(80_000)
    let down = CGEvent(mouseEventSource: nil, mouseType: .leftMouseDown, mouseCursorPosition: pt, mouseButton: .left)
    let up = CGEvent(mouseEventSource: nil, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left)
    down?.post(tap: .cghidEventTap)
    usleep(50_000)
    up?.post(tap: .cghidEventTap)
}

func loadCGImage(_ path: String) -> CGImage {
    let url = URL(fileURLWithPath: path)
    guard let img = NSImage(contentsOf: url) else {
        fputs("failed to load image: \(path)\n", stderr)
        exit(2)
    }
    var r = CGRect(origin: .zero, size: img.size)
    guard let cg = img.cgImage(forProposedRect: &r, context: nil, hints: nil) else {
        fputs("failed to decode cgImage: \(path)\n", stderr)
        exit(2)
    }
    return cg
}

func findText(_ path: String, _ needle: String) {
    let cg = loadCGImage(path)
    func scan(_ img: CGImage, xOff: Double, xScale: Double) -> Bool {
        let req = VNRecognizeTextRequest()
        req.recognitionLevel = .accurate
        req.usesLanguageCorrection = false
        req.minimumTextHeight = 0.004
        try! VNImageRequestHandler(cgImage: img, options: [:]).perform([req])
        for obs in req.results ?? [] {
            guard let cand = obs.topCandidates(1).first else { continue }
            let s = cand.string
            if let range = s.range(of: needle, options: .caseInsensitive) {
                let b = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
                let gx = xOff + b.origin.x * xScale
                let gw = b.size.width * xScale
                print(String(format: "%.6f %.6f %.6f %.6f %@", gx, b.origin.y, gw, b.size.height, s))
                return true
            }
        }
        return false
    }
    // Check right 30% sidebar first (higher effective resolution for Transcript panel), then full window.
    let rx = Int(Double(cg.width) * 0.70)
    if let rightCg = cg.cropping(to: CGRect(x: rx, y: 0, width: cg.width - rx, height: cg.height)) {
        if scan(rightCg, xOff: Double(rx) / Double(cg.width), xScale: Double(cg.width - rx) / Double(cg.width)) {
            return
        }
    }
    if scan(cg, xOff: 0.0, xScale: 1.0) { return }
    exit(1)
}

func linearize(_ c: Double) -> Double {
    return c <= 0.04045 ? (c / 12.92) : pow((c + 0.055) / 1.055, 2.4)
}

func cropAndContrast(_ path: String, _ nx: Double, _ ny: Double, _ nw: Double, _ nh: Double, _ outPath: String, _ scaleFactor: Int) {
    let cg = loadCGImage(path)
    let iw = Double(cg.width)
    let ih = Double(cg.height)

    // Expand Vision normalized rect (origin bottom-left) slightly to include full button pill.
    let padX = max(nw * 0.35, 14.0 / iw)
    let padY = max(nh * 0.65, 10.0 / ih)
    let cropX = max(0, Int(((nx - padX) * iw).rounded(.down)))
    let cropTopY = max(0, Int(((1.0 - (ny + nh + padY)) * ih).rounded(.down)))
    let cropRightX = min(cg.width, Int(((nx + nw + padX) * iw).rounded(.up)))
    let cropBotY = min(cg.height, Int(((1.0 - (ny - padY)) * ih).rounded(.up)))
    let cw = max(1, cropRightX - cropX)
    let ch = max(1, cropBotY - cropTopY)

    guard let cropped = cg.cropping(to: CGRect(x: cropX, y: cropTopY, width: cw, height: ch)) else {
        fputs("crop failed\n", stderr)
        exit(2)
    }

    // Save zoomed-in close-up using nearest-neighbor scaling so individual glyphs are crisp.
    let zw = cw * scaleFactor
    let zh = ch * scaleFactor
    let cs = CGColorSpace(name: CGColorSpace.sRGB)!
    let zctx = CGContext(data: nil, width: zw, height: zh, bitsPerComponent: 8, bytesPerRow: 0, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    zctx.interpolationQuality = .none
    zctx.draw(cropped, in: CGRect(x: 0, y: 0, width: zw, height: zh))
    if let zoomed = zctx.makeImage() {
        let rep = NSBitmapImageRep(cgImage: zoomed)
        try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: outPath))
    }

    // Measure luminance strictly inside the text glyph box (tight box, small 2px pad).
    let tx0 = max(0, Int((nx * iw).rounded(.down)) - 2)
    let ty0 = max(0, Int(((1.0 - (ny + nh)) * ih).rounded(.down)) - 2)
    let tx1 = min(cg.width, Int(((nx + nw) * iw).rounded(.up)) + 2)
    let ty1 = min(cg.height, Int(((1.0 - ny) * ih).rounded(.up)) + 2)
    let tw = max(1, tx1 - tx0)
    let th = max(1, ty1 - ty0)
    guard let textCrop = cg.cropping(to: CGRect(x: tx0, y: ty0, width: tw, height: th)) else {
        fputs("text crop failed\n", stderr)
        exit(2)
    }

    var rgba = [UInt8](repeating: 0, count: tw * th * 4)
    let mctx = CGContext(data: &rgba, width: tw, height: th, bitsPerComponent: 8, bytesPerRow: tw * 4, space: cs, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
    mctx.draw(textCrop, in: CGRect(x: 0, y: 0, width: tw, height: th))

    var lums = [Double]()
    lums.reserveCapacity(tw * th)
    for i in stride(from: 0, to: rgba.count, by: 4) {
        let r = linearize(Double(rgba[i]) / 255.0)
        let g = linearize(Double(rgba[i + 1]) / 255.0)
        let b = linearize(Double(rgba[i + 2]) / 255.0)
        let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b
        lums.append(lum)
    }
    lums.sort()
    let n = lums.count
    let lo = lums[max(0, Int(Double(n) * 0.02))]
    let hi = lums[min(n - 1, Int(Double(n) * 0.98))]
    let med = lums[n / 2]
    let delta = hi - lo
    let wcag = (hi + 0.05) / (lo + 0.05)
    // Pick fg vs bg based on which tail is farther from median (background dominates glyph box).
    let bgLum = med
    let fgLum = (abs(lo - med) >= abs(hi - med)) ? lo : hi
    let fgBgDelta = abs(fgLum - bgLum)
    let fgBgWcag = (max(fgLum, bgLum) + 0.05) / (min(fgLum, bgLum) + 0.05)
    print(String(format: "lo=%.4f med=%.4f hi=%.4f delta=%.4f wcag=%.2f fg_bg_delta=%.4f fg_bg_wcag=%.2f",
                 lo, med, hi, delta, wcag, fgBgDelta, fgBgWcag))
}

let args = CommandLine.arguments
if args.count < 2 { usage() }
switch args[1] {
case "find-window":
    guard args.count >= 4, let pid = pid_t(args[2]) else { usage() }
    if let (wid, r) = findWindow(pid: pid, titleSubstr: args[3]) {
        print(String(format: "%u %.2f %.2f %.2f %.2f", wid, r.origin.x, r.origin.y, r.size.width, r.size.height))
        exit(0)
    }
    exit(1)
case "activate":
    guard args.count >= 3, let pid = pid_t(args[2]) else { usage() }
    if let app = NSRunningApplication(processIdentifier: pid) {
        app.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
    }
case "move":
    guard args.count >= 4, let x = Double(args[2]), let y = Double(args[3]) else { usage() }
    postMove(x, y)
case "click":
    guard args.count >= 4, let x = Double(args[2]), let y = Double(args[3]) else { usage() }
    postClick(x, y)
case "find-text":
    guard args.count >= 4 else { usage() }
    findText(args[2], args[3])
case "crop-contrast":
    guard args.count >= 9,
          let nx = Double(args[3]), let ny = Double(args[4]),
          let nw = Double(args[5]), let nh = Double(args[6]),
          let scale = Int(args[8]) else { usage() }
    cropAndContrast(args[2], nx, ny, nw, nh, args[7], scale)
default:
    usage()
}
SWIFT

swiftc -O "$OUT/tools/uihelper.swift" -o "$OUT/tools/uihelper" || {
    echo "ERROR: failed to compile uihelper.swift" >&2
    exit 2
}

# Link cached transcription models if CAP_MEETINGS_MODELS is provided.
MODELS_DIR="$HOME/Library/Application Support/so.cap.desktop/transcription_models"
if [ -n "${CAP_MEETINGS_MODELS:-}" ] && [ -d "$CAP_MEETINGS_MODELS" ]; then
    mkdir -p "$MODELS_DIR"
    for f in "$CAP_MEETINGS_MODELS"/*; do
        [ -e "$f" ] || continue
        base=$(basename "$f")
        [ -e "$MODELS_DIR/$base" ] || ln -s "$f" "$MODELS_DIR/$base"
    done
fi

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
    "CAP_GPUI_AUTO_PANEL=transcript"
    "CAP_GPUI_AUTO_SIDEBAR=transcript"
    "RUST_LOG=${RUST_LOG:-cap_gpui=info}"
)

APP_DIR=$(dirname "$APP")
if [ -d "$APP_DIR/Frameworks" ]; then
    LAUNCH_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$APP_DIR/Frameworks")
elif [ -d "$APP_DIR/../Frameworks" ]; then
    LAUNCH_ENV+=("DYLD_FALLBACK_FRAMEWORK_PATH=$(cd "$APP_DIR/../Frameworks" && pwd)")
fi

if [ -n "$INPUT_MEDIA" ] && [ -d "$INPUT_MEDIA" ]; then
    LAUNCH_ENV+=("CAP_GPUI_AUTO_EDITOR=$INPUT_MEDIA")
else
    WAV_PATH="$INPUT_MEDIA"
    if [ -z "$WAV_PATH" ]; then
        WAV_PATH="$OUT/speech.wav"
        say -o "$OUT/speech.aiff" "Hello everyone. Welcome to the Cap desktop editor captions test. This short spoken clip triggers the captions banner."
        afconvert -f WAVE -d LEI16@16000 "$OUT/speech.aiff" "$WAV_PATH"
    fi
    LAUNCH_ENV+=("CAP_GPUI_AUTO_IMPORT_AUDIO=$WAV_PATH")
fi

# Start in Light mode first.
set_dark_mode false
sleep 0.5

env "${LAUNCH_ENV[@]}" "$APP" > "$OUT/app.log" 2>&1 &
APP_PID=$!

WIN_INFO=""
for _ in $(seq 1 80); do
    if WIN_INFO=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Editor" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "ERROR: cap-gpui exited early"; exit 2; }
    sleep 0.5
done

if [ -z "$WIN_INFO" ]; then
    echo "ERROR: Cap Editor window did not appear" >&2
    exit 2
fi

read -r WID WX WY WW WH <<< "$WIN_INFO"
echo "editor_window wid=$WID bounds=($WX,$WY,$WW,$WH)"
"$OUT/tools/uihelper" activate "$APP_PID"
sleep 1.2

vision_to_screen() {
    # Args: nx ny nw nh wx wy ww wh -> prints center screen X Y
    python3 - "$1" "$2" "$3" "$4" "$5" "$6" "$7" "$8" <<'PY'
import sys
nx, ny, nw, nh, wx, wy, ww, wh = map(float, sys.argv[1:9])
cx = wx + (nx + nw / 2.0) * ww
cy = wy + (1.0 - (ny + nh / 2.0)) * wh
print(f"{cx:.1f} {cy:.1f}")
PY
}

# Ensure Transcript tab is open and trigger Transcribe if captions offer isn't shown yet.
NOT_NOW_BOX=""
CLICKED_DOWNLOAD=0
CLICKED_TRANSCRIBE=0
for attempt in $(seq 1 120); do
    WIN_INFO=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Editor" 2>/dev/null) || { echo "ERROR: editor closed"; exit 2; }
    read -r WID WX WY WW WH <<< "$WIN_INFO"
    screencapture -x -o -l "$WID" "$OUT/poll.png"

    if NOT_NOW_BOX=$("$OUT/tools/uihelper" find-text "$OUT/poll.png" "Not now" 2>/dev/null); then
        echo "found_not_now attempt=$attempt box=$NOT_NOW_BOX"
        break
    fi

    if [ "$CLICKED_DOWNLOAD" -eq 0 ]; then
        if DBOX=$("$OUT/tools/uihelper" find-text "$OUT/poll.png" "Download" 2>/dev/null); then
            read -r nx ny nw nh _ <<< "$DBOX"
            read -r tx ty <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
            echo "clicking_download_model_ocr at=($tx,$ty)"
            "$OUT/tools/uihelper" activate "$APP_PID"
            "$OUT/tools/uihelper" click "$tx" "$ty"
            CLICKED_DOWNLOAD=1
            sleep 3
            continue
        elif [ "$attempt" -eq 2 ]; then
            read -r tx ty <<< "$(python3 -c "print(f'{$WX + $WW * 0.866:.1f} {$WY + $WH * 0.455:.1f}')")"
            echo "clicking_download_model_fallback at=($tx,$ty)"
            "$OUT/tools/uihelper" activate "$APP_PID"
            "$OUT/tools/uihelper" click "$tx" "$ty"
            CLICKED_DOWNLOAD=1
            sleep 3
            continue
        fi
    fi

    if [ "$CLICKED_TRANSCRIBE" -eq 0 ]; then
        if TBOX=$("$OUT/tools/uihelper" find-text "$OUT/poll.png" "Transcribe recording" 2>/dev/null); then
            read -r nx ny nw nh _ <<< "$TBOX"
            read -r tx ty <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
            echo "clicking_transcribe at=($tx,$ty)"
            "$OUT/tools/uihelper" activate "$APP_PID"
            "$OUT/tools/uihelper" click "$tx" "$ty"
            CLICKED_TRANSCRIBE=1
        fi
    fi
    sleep 1.5
done

if [ -z "$NOT_NOW_BOX" ]; then
    cp "$OUT/poll.png" "$OUT/timeout-screen.png" 2>/dev/null || true
    echo "ERROR: 'Not now' captions offer button did not appear within timeout (check transcription model availability)" >&2
    exit 2
fi

read -r NX NY NW NH _ <<< "$NOT_NOW_BOX"
read -r BTN_X BTN_Y <<< "$(vision_to_screen "$NX" "$NY" "$NW" "$NH" "$WX" "$WY" "$WW" "$WH")"
REST_X=$(python3 -c "print(f'{$WX + 24.0:.1f}')")
REST_Y=$(python3 -c "print(f'{$WY + 24.0:.1f}')")
echo "not_now_button screen=($BTN_X,$BTN_Y) rest=($REST_X,$REST_Y)"

capture_state() {
    local label="$1"
    local mode="$2" # rest | hover
    "$OUT/tools/uihelper" activate "$APP_PID"
    if [ "$mode" = "rest" ]; then
        "$OUT/tools/uihelper" move "$REST_X" "$REST_Y"
        sleep 0.35
    else
        "$OUT/tools/uihelper" move "$BTN_X" "$BTN_Y"
        sleep 0.08
        "$OUT/tools/uihelper" move "$(python3 -c "print(f'{$BTN_X + 1.0:.1f}')")" "$BTN_Y"
        sleep 0.35
    fi
    screencapture -x -o -l "$WID" "$OUT/${label}.png"
    local metrics
    metrics=$("$OUT/tools/uihelper" crop-contrast "$OUT/${label}.png" "$NX" "$NY" "$NW" "$NH" "$OUT/${label}-crop.png" 4)
    echo "METRICS ${label}: ${metrics}" | tee -a "$OUT/contrast.txt"
}

: > "$OUT/contrast.txt"

# 1. Light mode: rest & >200ms hover
set_dark_mode false
sleep 0.6
capture_state "light-rest" "rest"
capture_state "light-hover" "hover"

# 2. Dark mode: rest & >200ms hover
set_dark_mode true
sleep 0.9
capture_state "dark-rest" "rest"
capture_state "dark-hover" "hover"

# Assert base-FAIL vs head-PASS from measured contrast metrics.
python3 - "$OUT/contrast.txt" <<'PY'
import re, sys

lines = open(sys.argv[1]).read().splitlines()
data = {}
for line in lines:
    m = re.match(r"METRICS (\S+): .*delta=([0-9.]+) wcag=([0-9.]+) fg_bg_delta=([0-9.]+) fg_bg_wcag=([0-9.]+)", line)
    if m:
        data[m.group(1)] = {
            "delta": float(m.group(2)),
            "wcag": float(m.group(3)),
            "fg_bg_delta": float(m.group(4)),
            "fg_bg_wcag": float(m.group(5)),
        }

for k in ("light-rest", "light-hover", "dark-rest", "dark-hover"):
    if k not in data:
        print(f"VERDICT=ERROR missing metrics for {k}")
        sys.exit(2)

lh = data["light-hover"]
dh = data["dark-hover"]
print(f"SUMMARY light-hover={lh} dark-hover={dh}")

ok_light = lh["wcag"] >= 3.0 and lh["delta"] >= 0.25
ok_dark = dh["wcag"] >= 3.0 and dh["delta"] >= 0.25
if ok_light and ok_dark:
    print("VERDICT=PASS light-hover and dark-hover 'Not now' button both legible (WCAG >= 3.0, delta >= 0.25)")
    sys.exit(0)
else:
    print(f"VERDICT=FAIL illegible 'Not now' hover (light_ok={ok_light} wcag={lh['wcag']:.2f} delta={lh['delta']:.4f}, dark_ok={ok_dark} wcag={dh['wcag']:.2f} delta={dh['delta']:.4f})")
    sys.exit(1)
PY
