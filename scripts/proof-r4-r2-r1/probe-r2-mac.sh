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

mkdir -p "$OUT_DIR" "$OUT_DIR/.tools" "$OUT_DIR/logs"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"

PROBE="$OUT_DIR/.tools/cap_probe"
PROBE_SRC="$OUT_DIR/.tools/cap_probe.swift"

cat <<'SWIFT' > "$PROBE_SRC"
import AppKit
import ApplicationServices
import CoreGraphics
import Foundation

let args = Array(CommandLine.arguments.dropFirst())
let source = CGEventSource(stateID: .hidSystemState)
let tap = CGEventTapLocation.cghidEventTap

func pauseMs(_ ms: Double) { usleep(UInt32(max(0.0, ms) * 1000.0)) }

func postKey(_ code: CGKeyCode, down: Bool, flags: CGEventFlags = []) {
    guard let ev = CGEvent(keyboardEventSource: source, virtualKey: code, keyDown: down) else { return }
    ev.flags = flags
    ev.post(tap: tap)
}

func postClick(_ x: Double, _ y: Double) {
    let pt = CGPoint(x: x, y: y)
    CGEvent(mouseEventSource: source, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: tap)
    pauseMs(50)
    CGEvent(mouseEventSource: source, mouseType: .leftMouseDown, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: tap)
    pauseMs(40)
    CGEvent(mouseEventSource: source, mouseType: .leftMouseUp, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: tap)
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
    switch kind {
    case "onboarding":
        return w.w >= 820 && w.h >= 640 && w.layer == 0
    case "controls":
        return w.name.isEmpty && w.w >= 330 && w.w <= 420 && w.h >= 48 && w.h <= 170 && w.layer >= 0 && w.layer < 25
    default:
        return false
    }
}

guard let cmd = args.first else { exit(64) }

switch cmd {
case "wait-win":
    let pid = Int32(args[1])!
    let kind = args[2]
    let timeoutMs = Double(args[3]) ?? 15000.0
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
    NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])

case "click":
    postClick(Double(args[1])!, Double(args[2])!)

case "key":
    let code = CGKeyCode(UInt16(args[1]) ?? 0)
    var flags: CGEventFlags = []
    for tok in args.dropFirst(2) {
        if tok == "cmd" { flags.insert(.maskCommand) }
    }
    postKey(code, down: true, flags: flags)
    pauseMs(50)
    postKey(code, down: false, flags: flags)

default:
    exit(64)
}
SWIFT

swiftc -O "$PROBE_SRC" -o "$PROBE" -framework AppKit -framework ApplicationServices -framework CoreGraphics

TCC_DB="/Library/Application Support/com.apple.TCC/TCC.db"
USER_TCC_DB="$HOME/Library/Application Support/com.apple.TCC/TCC.db"
NOW_TS="$(date +%s)"
for svc in kTCCServiceScreenCapture kTCCServiceAccessibility; do
	sudo sqlite3 "$TCC_DB" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,indirect_object_identifier,flags,last_modified) VALUES ('$svc','$PROBE',1,2,4,1,'UNUSED',0,$NOW_TS);" 2>/dev/null || true
	if [ -f "$USER_TCC_DB" ]; then
		sqlite3 "$USER_TCC_DB" "INSERT OR REPLACE INTO access (service,client,client_type,auth_value,auth_reason,auth_version,csreq,policy_id,indirect_object_identifier_type,indirect_object_identifier,indirect_object_code_identity,flags,last_modified) VALUES ('$svc','$PROBE',1,2,4,1,NULL,NULL,0,'UNUSED',NULL,0,$NOW_TS);" 2>/dev/null || true
	fi
done

MOCK_PORT=18942
python3 "$SCRIPTS_DIR/mock-cap-server.py" "$MOCK_PORT" > "$OUT_DIR/logs/mock-server.log" 2>&1 &
MOCK_PID=$!

ACTIVE_PIDS=("$MOCK_PID")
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
	local bin="$1" profile="$2" logfile="$3"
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
		CAP_GPUI_NO_TRAY=1 \
		CAP_GPUI_LOCALE=en \
		RUST_LOG=cap_gpui=info \
		"$@" \
		"$bin" > "$logfile" 2>&1 < /dev/null &
	local pid=$!
	ACTIVE_PIDS+=("$pid")
	echo "$pid"
}

MANIFEST="$OUT_DIR/.tools/measure-manifest.txt"
: > "$MANIFEST"

for entry in "base|$BASE_BIN" "head|$HEAD_BIN"; do
	build="${entry%%|*}"
	bin="${entry##*|}"
	for mode in studio instant; do
		for theme in light dark; do
			prof="$(mktemp -d "$OUT_DIR/prof-demo-${build}-${mode}-${theme}-XXXXXX")"
			mkdir -p "$prof/data"
			cat <<JSON > "$prof/data/store"
{"general_settings":{"hasCompletedStartup":true,"hasCompletedOnboarding":false,"theme":"$theme","uiLanguage":"en"}}
JSON
			out_png="$OUT_DIR/r2-demo-${build}-${mode}-${theme}.png"
			pid="$(start_cap "$bin" "$prof" "$OUT_DIR/logs/r2-demo-${build}-${mode}-${theme}.log" "CAP_GPUI_ONBOARDING_STEP=$mode")"
			win_line="$("$PROBE" wait-win "$pid" onboarding 15000 || true)"
			if [[ "$win_line" != OK* ]]; then
				echo "ERROR: onboarding window failed for $out_png" >&2
				stop_cap "$pid"
				rm -rf "$prof"
				exit 1
			fi
			read -r _ wid ox oy ow oh <<< "$win_line"
			"$PROBE" activate "$pid"
			osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is '"$pid"') to true' >/dev/null 2>&1 || true
			"$PROBE" click "$((ox + ow / 2))" "$((oy + 14))"
			sleep 3.8
			/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
			echo "demo|$out_png|$ow" >> "$MANIFEST"
			stop_cap "$pid"
			rm -rf "$prof"
		done
	done
done

for mode in studio instant; do
	for theme in light dark; do
		prof="$(mktemp -d "$OUT_DIR/prof-real-${mode}-${theme}-XXXXXX")"
		mkdir -p "$prof/data"
		cat <<JSON > "$prof/data/store"
{"general_settings":{"serverUrl":"http://127.0.0.1:${MOCK_PORT}","hasCompletedStartup":true,"hasCompletedOnboarding":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"$theme","uiLanguage":"en"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"auth":{"secret":{"api_key":"r2-test-key"},"user_id":"r2-test-user","plan":{"upgraded":true,"manual":true},"organizations":[]}}
JSON
		out_png="$OUT_DIR/r2-real-${mode}-${theme}.png"
		pid="$(start_cap "$HEAD_BIN" "$prof" "$OUT_DIR/logs/r2-real-${mode}-${theme}.log" "CAP_GPUI_AUTO_RECORD=${mode}:12")"
		win_line="$("$PROBE" wait-win "$pid" controls 18000 || true)"
		if [[ "$win_line" == OK* ]]; then
			read -r _ wid cx cy cw ch <<< "$win_line"
			sleep 1.2
			/usr/sbin/screencapture -x -o -l "$wid" "$out_png"
			echo "real|$out_png|$cw" >> "$MANIFEST"
		else
			echo "WARN: real ControlsWindow did not appear for ${mode}/${theme}" >&2
		fi
		stop_cap "$pid"
		rm -rf "$prof"
	done
done

"${PYTHON_BIN:-python3}" "$SCRIPTS_DIR/measure-r2-bars.py" "$MANIFEST" "$OUT_DIR/r2-bar-widths.txt"
