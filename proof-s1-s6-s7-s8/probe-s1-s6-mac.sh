#!/usr/bin/env bash
set -uo pipefail

if [ $# -lt 3 ]; then
	echo "usage: $0 <base-bin> <head-bin> <out-dir>" >&2
	exit 2
fi

BASE_BIN=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
HEAD_BIN=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
OUT="$3"
SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$OUT/tools"

ORIG_DARK=$(osascript -e 'tell app "System Events" to tell appearance preferences to get dark mode' 2>/dev/null || echo "false")
APP_PID=""

cleanup() {
	if [ -n "$APP_PID" ]; then
		kill "$APP_PID" 2>/dev/null || true
		sleep 0.5
		kill -9 "$APP_PID" 2>/dev/null || true
		APP_PID=""
	fi
	osascript -e "tell app \"System Events\" to tell appearance preferences to set dark mode to $ORIG_DARK" >/dev/null 2>&1 || true
}
trap cleanup EXIT

set_dark_mode() {
	osascript -e "tell app \"System Events\" to tell appearance preferences to set dark mode to $1" >/dev/null 2>&1 || true
	sleep 0.6
}

cat > "$OUT/tools/uihelper.swift" <<'SWIFT'
import AppKit
import CoreGraphics
import Foundation
import Vision

func findMainWindow(pid: pid_t) -> (UInt32, CGRect)? {
	guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
		return nil
	}
	var best: (UInt32, CGRect)? = nil
	for win in list {
		guard let ownerPid = win[kCGWindowOwnerPID as String] as? pid_t, ownerPid == pid else { continue }
		guard let boundsDict = win[kCGWindowBounds as String] as? [String: Any],
			  let rect = CGRect(dictionaryRepresentation: boundsDict as CFDictionary) else { continue }
		if rect.width < 300 || rect.height < 350 || rect.width > 500 { continue }
		if let wid = win[kCGWindowNumber as String] as? UInt32 {
			if best == nil || (rect.width * rect.height) > (best!.1.width * best!.1.height) {
				best = (wid, rect)
			}
		}
	}
	return best
}

func postMove(_ x: Double, _ y: Double) {
	let pt = CGPoint(x: x, y: y)
	CGEvent(mouseEventSource: nil, mouseType: .mouseMoved, mouseCursorPosition: pt, mouseButton: .left)?.post(tap: .cghidEventTap)
}

func postClick(_ x: Double, _ y: Double, right: Bool) {
	let pt = CGPoint(x: x, y: y)
	postMove(x, y)
	usleep(90_000)
	let downType: CGEventType = right ? .rightMouseDown : .leftMouseDown
	let upType: CGEventType = right ? .rightMouseUp : .leftMouseUp
	let btn: CGMouseButton = right ? .right : .left
	CGEvent(mouseEventSource: nil, mouseType: downType, mouseCursorPosition: pt, mouseButton: btn)?.post(tap: .cghidEventTap)
	usleep(60_000)
	CGEvent(mouseEventSource: nil, mouseType: upType, mouseCursorPosition: pt, mouseButton: btn)?.post(tap: .cghidEventTap)
}

func postKey(_ keyCode: UInt16) {
	CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(keyCode), keyDown: true)?.post(tap: .cghidEventTap)
	usleep(50_000)
	CGEvent(keyboardEventSource: nil, virtualKey: CGKeyCode(keyCode), keyDown: false)?.post(tap: .cghidEventTap)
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

func ocrObservations(_ cg: CGImage) -> [VNRecognizedTextObservation] {
	let req = VNRecognizeTextRequest()
	req.recognitionLevel = .accurate
	req.usesLanguageCorrection = false
	req.minimumTextHeight = 0.004
	try! VNImageRequestHandler(cgImage: cg, options: [:]).perform([req])
	return req.results ?? []
}

func findText(_ path: String, _ needle: String) {
	let cg = loadCGImage(path)
	func scan(_ img: CGImage, yOff: Double, yScale: Double) -> Bool {
		for obs in ocrObservations(img) {
			guard let cand = obs.topCandidates(1).first else { continue }
			let s = cand.string
			if let range = s.range(of: needle, options: .caseInsensitive) {
				let b = (try? cand.boundingBox(for: range)?.boundingBox) ?? obs.boundingBox
				let gy = yOff + b.origin.y * yScale
				let gh = b.size.height * yScale
				print(String(format: "%.6f %.6f %.6f %.6f %@", b.origin.x, gy, b.size.width, gh, s))
				return true
			}
		}
		return false
	}
	if scan(cg, yOff: 0.0, yScale: 1.0) { return }
	let bh = Int(Double(cg.height) * 0.45)
	let by = cg.height - bh
	if let bottomCg = cg.cropping(to: CGRect(x: 0, y: by, width: cg.width, height: bh)) {
		if scan(bottomCg, yOff: 0.0, yScale: Double(bh) / Double(cg.height)) { return }
	}
	exit(1)
}

func dumpOcr(_ path: String) {
	let cg = loadCGImage(path)
	for obs in ocrObservations(cg) {
		if let cand = obs.topCandidates(1).first {
			print(cand.string)
		}
	}
}

let args = CommandLine.arguments
if args.count < 2 { exit(2) }
switch args[1] {
case "find-window":
	guard let pid = pid_t(args[2]), let (wid, r) = findMainWindow(pid: pid) else { exit(1) }
	print(String(format: "%u %.1f %.1f %.1f %.1f", wid, r.origin.x, r.origin.y, r.size.width, r.size.height))
case "activate":
	guard let pid = pid_t(args[2]) else { exit(2) }
	NSRunningApplication(processIdentifier: pid)?.activate(options: [.activateAllWindows, .activateIgnoringOtherApps])
	usleep(180_000)
case "move":
	postMove(Double(args[2])!, Double(args[3])!)
case "click":
	postClick(Double(args[2])!, Double(args[3])!, right: false)
case "right-click":
	postClick(Double(args[2])!, Double(args[3])!, right: true)
case "key":
	postKey(UInt16(args[2])!)
case "find-text":
	findText(args[2], args[3])
case "ocr-dump":
	dumpOcr(args[2])
default:
	exit(2)
}
SWIFT

swiftc -O "$OUT/tools/uihelper.swift" -o "$OUT/tools/uihelper"
HELPER="$OUT/tools/uihelper"

vision_to_screen() {
	python3 -c "
nx, ny, nw, nh, wx, wy, ww, wh = map(float, '$1 $2 $3 $4 $5 $6 $7 $8'.split())
cx = wx + (nx + nw * 0.5) * ww
cy = wy + (1.0 - (ny + nh * 0.5)) * wh
print(f'{cx:.1f} {cy:.1f}')
"
}

write_store() {
	local prof="$1" theme="$2"
	mkdir -p "$prof/recordings" "$prof/logs"
	printf '{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"didAskAboutUrlSchemeApi":true,"allowUrlSchemeApi":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"theme":"%s"},"recording_settings":{"mode":"instant","systemAudio":false},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false}}\n' "$theme" > "$prof/store"
}

read_store_val() {
	python3 -c "
import json, sys
d = json.loads(open(sys.argv[1]).read())
print(str(d.get('recording_settings', {}).get(sys.argv[2], '')).lower())
" "$1/store" "$2" 2>/dev/null || echo ""
}

has_rec_options() {
	"$HELPER" ocr-dump "$1" 2>/dev/null | grep -Eqi "Countdown|Auto-zoom|Studio Sound|Capture keyboard|More recording" && echo 1 || echo 0
}

has_recovery_toast() {
	"$HELPER" ocr-dump "$1" 2>/dev/null | grep -Eqi "Incomplete recording|Recover|Discard" && echo 1 || echo 0
}

has_device_panel() {
	"$HELPER" ocr-dump "$1" 2>/dev/null | grep -Eqi "Search cameras|Search microphones|No cameras found|No microphones found|Back" && echo 1 || echo 0
}

kill_app() {
	if [ -n "$APP_PID" ]; then
		kill "$APP_PID" 2>/dev/null || true
		sleep 0.5
		kill -9 "$APP_PID" 2>/dev/null || true
		APP_PID=""
	fi
	sleep 0.3
}

launch_cap() {
	local bin="$1" prof="$2" log="$3"
	kill_app
	CAP_GPUI_APP_DATA_DIR="$prof" \
	CAP_GPUI_RECORDINGS_DIR="$prof/recordings" \
	CAP_GPUI_LOG_DIR="$prof/logs" \
	CAP_GPUI_TAURI_STORE="$prof/store" \
	CAP_GPUI_AUTO_NO_MIC=1 \
	CAP_GPUI_NO_TRAY=1 \
	CAP_GPUI_LOCALE=en \
	RUST_LOG=cap_gpui=info \
		"$bin" > "$log" 2>&1 &
	APP_PID=$!
	WID=""; WX=""; WY=""; WW=""; WH=""
	for _ in $(seq 1 40); do
		if info=$("$HELPER" find-window "$APP_PID" 2>/dev/null); then
			read -r WID WX WY WW WH <<< "$info"
			break
		fi
		sleep 0.3
	done
	if [ -z "$WID" ]; then
		echo "ERROR: MainWindow not found for $bin (log=$log)" >&2
		tail -n 30 "$log" >&2 || true
		return 1
	fi
	"$HELPER" activate "$APP_PID"
	sleep 0.4
	return 0
}

wait_for_toast() {
	local wid="$1" out_png="$2"
	for _ in $(seq 1 24); do
		"$HELPER" activate "$APP_PID"
		screencapture -x -o -l "$wid" "$out_png"
		if "$HELPER" find-text "$out_png" "Discard" >/dev/null 2>&1; then
			return 0
		fi
		sleep 0.5
	done
	return 1
}

TABLE="$OUT/s1-s6-mac-table.txt"
{
	echo "| check | build | metrics |"
	echo "|---|---|---|"
} > "$TABLE"

record_row() {
	printf '| %s | %s | %s |\n' "$1" "$2" "$3" | tee -a "$TABLE"
}

for PAIR in "base:$BASE_BIN" "head:$HEAD_BIN"; do
	BUILD="${PAIR%%:*}"
	BIN="${PAIR#*:}"
	echo "================ MAC $BUILD ================"

	# --- S1a(1) Discard + S1a(4) Post-dismiss ---
	set_dark_mode false
	PROF="$OUT/prof-${BUILD}-s1a-discard"
	rm -rf "$PROF"
	write_store "$PROF" "light"
	python3 "$SCRIPT_DIR/seed_incomplete.py" "$PROF/recordings" >/dev/null
	if launch_cap "$BIN" "$PROF" "$OUT/s1a-mac-${BUILD}-discard.log"; then
		if wait_for_toast "$WID" "$OUT/s1a-mac-${BUILD}-before-discard.png"; then
			DBOX=$("$HELPER" find-text "$OUT/s1a-mac-${BUILD}-before-discard.png" "Discard")
			read -r dnx dny dnw dnh _ <<< "$DBOX"
			read -r DX DY <<< "$(vision_to_screen "$dnx" "$dny" "$dnw" "$dnh" "$WX" "$WY" "$WW" "$WH")"
			"$HELPER" activate "$APP_PID"
			"$HELPER" click "$DX" "$DY"
			sleep 1.1
			"$HELPER" activate "$APP_PID"
			"$HELPER" key 36
			sleep 1.5
			if [ "$(find "$PROF/recordings" -maxdepth 1 -name '*.cap' | wc -l | tr -d ' ')" -gt 0 ]; then
				"$HELPER" activate "$APP_PID"
				"$HELPER" key 36
				sleep 1.5
			fi
			"$HELPER" activate "$APP_PID"
			sleep 0.6
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-after-discard.png"
			REM=$(find "$PROF/recordings" -maxdepth 1 -name '*.cap' | wc -l | tr -d ' ')
			REC_OPT=$(has_rec_options "$OUT/s1a-mac-${BUILD}-after-discard.png")
			SYS_AUD=$(read_store_val "$PROF" "systemAudio")
			TOAST_PRES=$(has_recovery_toast "$OUT/s1a-mac-${BUILD}-after-discard.png")
			record_row "S1a(1) Discard" "$BUILD" "click=($DX,$DY) remaining_caps=$REM rec_options_opened=$REC_OPT sys_audio=$SYS_AUD toast_present=$TOAST_PRES"

			# S1a(4) Post-dismiss
			PRE_POP="$REC_OPT"
			if [ "$PRE_POP" -eq 1 ]; then
				"$HELPER" activate "$APP_PID"
				"$HELPER" key 53
				sleep 0.6
			fi
			GEAR_X=$(python3 -c "print(f'{$WX + $WW - 34.0:.1f}')")
			GEAR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
			"$HELPER" activate "$APP_PID"
			"$HELPER" click "$GEAR_X" "$GEAR_Y"
			sleep 0.8
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-postdismiss-gear.png"
			GEAR_OPEN=$(has_rec_options "$OUT/s1a-mac-${BUILD}-postdismiss-gear.png")
			"$HELPER" key 53
			sleep 0.6
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-postdismiss-esc.png"
			ESC_STILL=$(has_rec_options "$OUT/s1a-mac-${BUILD}-postdismiss-esc.png")
			SYS_BEFORE=$(read_store_val "$PROF" "systemAudio")
			SYSR_X=$(python3 -c "print(f'{$WX + 140.0:.1f}')")
			SYSR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
			"$HELPER" click "$SYSR_X" "$SYSR_Y"
			sleep 0.7
			SYS_AFTER=$(read_store_val "$PROF" "systemAudio")
			ROW_FLIPPED=$( [ "$SYS_BEFORE" != "$SYS_AFTER" ] && echo 1 || echo 0 )
			MIC_X=$(python3 -c "print(f'{$WX + 140.0:.1f}')")
			MIC_Y=$(python3 -c "print(f'{$WY + $WH - 83.0:.1f}')")
			"$HELPER" click "$MIC_X" "$MIC_Y"
			sleep 0.8
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-postdismiss-mic.png"
			MIC_PANEL=$(has_device_panel "$OUT/s1a-mac-${BUILD}-postdismiss-mic.png")
			record_row "S1a(4) Post-dismiss" "$BUILD" "preexisting_popover=$PRE_POP gear_first_click_opens=$GEAR_OPEN esc_closed=$((1 - ESC_STILL)) sys_audio_first_click=$ROW_FLIPPED mic_row_first_click=$MIC_PANEL"
		else
			record_row "S1a(1) Discard" "$BUILD" "ERROR=toast_timeout"
		fi
		kill_app
	fi

	# --- S1a(2) Recover ---
	PROF="$OUT/prof-${BUILD}-s1a-recover"
	rm -rf "$PROF"
	write_store "$PROF" "light"
	python3 "$SCRIPT_DIR/seed_incomplete.py" "$PROF/recordings" >/dev/null
	if launch_cap "$BIN" "$PROF" "$OUT/s1a-mac-${BUILD}-recover.log"; then
		if wait_for_toast "$WID" "$OUT/s1a-mac-${BUILD}-before-recover.png"; then
			RBOX=$("$HELPER" find-text "$OUT/s1a-mac-${BUILD}-before-recover.png" "Recover")
			read -r rnx rny rnw rnh _ <<< "$RBOX"
			read -r RX RY <<< "$(vision_to_screen "$rnx" "$rny" "$rnw" "$rnh" "$WX" "$WY" "$WW" "$WH")"
			"$HELPER" activate "$APP_PID"
			"$HELPER" click "$RX" "$RY"
			for _ in $(seq 1 20); do
				if [ -s "$PROF/recordings/incomplete-demo.cap/content/output.mp4" ]; then
					break
				fi
				sleep 0.5
			done
			sleep 1.0
			"$HELPER" activate "$APP_PID"
			sleep 0.5
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-after-recover.png"
			MP4_OK=$( [ -s "$PROF/recordings/incomplete-demo.cap/content/output.mp4" ] && echo 1 || echo 0 )
			META_COMPLETE=$(grep -q '"fps"' "$PROF/recordings/incomplete-demo.cap/recording-meta.json" 2>/dev/null && echo 1 || echo 0)
			REC_OPT=$(has_rec_options "$OUT/s1a-mac-${BUILD}-after-recover.png")
			SYS_AUD=$(read_store_val "$PROF" "systemAudio")
			TOAST_PRES=$(has_recovery_toast "$OUT/s1a-mac-${BUILD}-after-recover.png")
			SPURIOUS=$(grep -ci "starting recording" "$OUT/s1a-mac-${BUILD}-recover.log" || true)
			record_row "S1a(2) Recover" "$BUILD" "click=($RX,$RY) output_mp4=$MP4_OK meta_complete=$META_COMPLETE rec_options_opened=$REC_OPT sys_audio=$SYS_AUD toast_present=$TOAST_PRES spurious_start=$SPURIOUS"
		else
			record_row "S1a(2) Recover" "$BUILD" "ERROR=toast_timeout"
		fi
		kill_app
	fi

	# --- S1a(3) Empty toast area (left + right click) ---
	PROF="$OUT/prof-${BUILD}-s1a-empty"
	rm -rf "$PROF"
	write_store "$PROF" "light"
	python3 "$SCRIPT_DIR/seed_incomplete.py" "$PROF/recordings" >/dev/null
	if launch_cap "$BIN" "$PROF" "$OUT/s1a-mac-${BUILD}-empty.log"; then
		if wait_for_toast "$WID" "$OUT/s1a-mac-${BUILD}-before-empty.png"; then
			DBOX=$("$HELPER" find-text "$OUT/s1a-mac-${BUILD}-before-empty.png" "Discard" || echo "0 0 0 0")
			read -r dnx dny dnw dnh _ <<< "$DBOX"
			read -r DX DY <<< "$(vision_to_screen "$dnx" "$dny" "$dnw" "$dnh" "$WX" "$WY" "$WW" "$WH")"
			GEAR_X=$(python3 -c "print(f'{$WX + $WW - 34.0:.1f}')")
			GEAR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
			read -r EX EY TARGET_KIND <<< "$(python3 -c "
gx, gy, dx, dy, wx, wy, ww, wh = $GEAR_X, $GEAR_Y, $DX, $DY, $WX, $WY, $WW, $WH
if abs(gx - dx) < 42 and abs(gy - dy) < 26:
	print(f'{wx + 110.0:.1f} {wy + wh - 33.0:.1f} over_sys_audio')
else:
	print(f'{gx:.1f} {gy:.1f} over_gear')
")"
			"$HELPER" activate "$APP_PID"
			"$HELPER" click "$EX" "$EY"
			sleep 0.9
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-after-empty-lclick.png"
			L_REC=$(has_rec_options "$OUT/s1a-mac-${BUILD}-after-empty-lclick.png")
			L_SYS=$(read_store_val "$PROF" "systemAudio")
			L_PANEL=$(has_device_panel "$OUT/s1a-mac-${BUILD}-after-empty-lclick.png")
			L_TOAST=$(has_recovery_toast "$OUT/s1a-mac-${BUILD}-after-empty-lclick.png")

			"$HELPER" activate "$APP_PID"
			"$HELPER" right-click "$EX" "$EY"
			sleep 0.9
			screencapture -x -o -l "$WID" "$OUT/s1a-mac-${BUILD}-after-empty-rclick.png"
			R_REC=$(has_rec_options "$OUT/s1a-mac-${BUILD}-after-empty-rclick.png")
			R_SYS=$(read_store_val "$PROF" "systemAudio")
			R_PANEL=$(has_device_panel "$OUT/s1a-mac-${BUILD}-after-empty-rclick.png")
			R_TOAST=$(has_recovery_toast "$OUT/s1a-mac-${BUILD}-after-empty-rclick.png")

			record_row "S1a(3) Empty toast" "$BUILD" "target=$TARGET_KIND($EX,$EY) lclick(rec_opt=$L_REC,sys_audio=$L_SYS,panel=$L_PANEL,toast=$L_TOAST) rclick(rec_opt=$R_REC,sys_audio=$R_SYS,panel=$R_PANEL,toast=$R_TOAST)"
		else
			record_row "S1a(3) Empty toast" "$BUILD" "ERROR=toast_timeout"
		fi
		kill_app
	fi

	# --- S1b Light & Dark stills ---
	for THEME_PAIR in "light:false" "dark:true"; do
		TH="${THEME_PAIR%%:*}"
		DM="${THEME_PAIR#*:}"
		set_dark_mode "$DM"
		PROF="$OUT/prof-${BUILD}-s1b-${TH}"
		rm -rf "$PROF"
		write_store "$PROF" "$TH"
		python3 "$SCRIPT_DIR/seed_incomplete.py" "$PROF/recordings" >/dev/null
		if launch_cap "$BIN" "$PROF" "$OUT/s1b-mac-${BUILD}-${TH}.log"; then
			if wait_for_toast "$WID" "$OUT/s1b-mac-${BUILD}-${TH}.png"; then
				record_row "S1b still ($TH)" "$BUILD" "file=s1b-mac-${BUILD}-${TH}.png toast_present=1"
			else
				record_row "S1b still ($TH)" "$BUILD" "ERROR=toast_timeout"
			fi
			kill_app
		fi
	done

	# --- S6 Light & Dark stills + click-through scrim + Escape ---
	set_dark_mode false
	PROF="$OUT/prof-${BUILD}-s6-light"
	rm -rf "$PROF"
	write_store "$PROF" "light"
	if launch_cap "$BIN" "$PROF" "$OUT/s6-mac-${BUILD}-light.log"; then
		sleep 2.0
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-before-open.png"
		MBOX=$("$HELPER" find-text "$OUT/s6-mac-${BUILD}-before-open.png" "Instant mode" || echo "")
		GEAR_X=$(python3 -c "print(f'{$WX + $WW - 34.0:.1f}')")
		GEAR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
		"$HELPER" activate "$APP_PID"
		"$HELPER" click "$GEAR_X" "$GEAR_Y"
		sleep 0.9
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-light.png"
		S6_OPEN=$(has_rec_options "$OUT/s6-mac-${BUILD}-light.png")

		# Click behind scrim on System Audio row (below upward popover)
		SYSR_X=$(python3 -c "print(f'{$WX + 140.0:.1f}')")
		SYSR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
		"$HELPER" click "$SYSR_X" "$SYSR_Y"
		sleep 0.8
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-after-scrim-sysaudio.png"
		POP_STILL_1=$(has_rec_options "$OUT/s6-mac-${BUILD}-after-scrim-sysaudio.png")
		CT_SYS=$( [ "$(read_store_val "$PROF" "systemAudio")" = "true" ] && echo 1 || echo 0 )

		# Reopen popover and click behind scrim on Studio mode button (above popover)
		"$HELPER" click "$GEAR_X" "$GEAR_Y"
		sleep 0.8
		if [ -n "$MBOX" ]; then
			read -r mnx mny mnw mnh _ <<< "$MBOX"
			read -r STUDIO_X STUDIO_Y <<< "$(python3 -c "
nx, ny, nw, nh, wx, wy, ww, wh = $mnx, $mny, $mnw, $mnh, $WX, $WY, $WW, $WH
cx = wx + (nx + nw * 0.5) * ww
top_y = wy + (1.0 - (ny + nh)) * wh
print(f'{cx:.1f} {top_y - 22.0:.1f}')
")"
		else
			STUDIO_X=$(python3 -c "print(f'{$WX + 292.0:.1f}')")
			STUDIO_Y=$(python3 -c "print(f'{$WY + 72.0:.1f}')")
		fi
		"$HELPER" click "$STUDIO_X" "$STUDIO_Y"
		sleep 0.8
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-after-scrim-mode.png"
		POP_STILL_2=$(has_rec_options "$OUT/s6-mac-${BUILD}-after-scrim-mode.png")
		CT_MODE=$( [ "$(read_store_val "$PROF" "mode")" = "studio" ] && echo 1 || echo 0 )
		CT_ANY=$( [ "$CT_SYS" -eq 1 ] || [ "$CT_MODE" -eq 1 ] && echo 1 || echo 0 )

		# Reopen popover and test Escape
		"$HELPER" click "$GEAR_X" "$GEAR_Y"
		sleep 0.8
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-before-escape.png"
		BEFORE_ESC=$(has_rec_options "$OUT/s6-mac-${BUILD}-before-escape.png")
		"$HELPER" key 53
		sleep 0.8
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-after-escape.png"
		AFTER_ESC=$(has_rec_options "$OUT/s6-mac-${BUILD}-after-escape.png")

		record_row "S6 Scrim + Escape" "$BUILD" "popover_opened=$S6_OPEN scrim_closed_sys=$((1 - POP_STILL_1)) ct_sys_audio=$CT_SYS scrim_closed_mode=$((1 - POP_STILL_2)) ct_mode=$CT_MODE click_through_opened=$CT_ANY esc_before=$BEFORE_ESC esc_closed=$((1 - AFTER_ESC))"
		kill_app
	fi

	set_dark_mode true
	PROF="$OUT/prof-${BUILD}-s6-dark"
	rm -rf "$PROF"
	write_store "$PROF" "dark"
	if launch_cap "$BIN" "$PROF" "$OUT/s6-mac-${BUILD}-dark.log"; then
		sleep 2.0
		GEAR_X=$(python3 -c "print(f'{$WX + $WW - 34.0:.1f}')")
		GEAR_Y=$(python3 -c "print(f'{$WY + $WH - 33.0:.1f}')")
		"$HELPER" activate "$APP_PID"
		"$HELPER" click "$GEAR_X" "$GEAR_Y"
		sleep 0.9
		screencapture -x -o -l "$WID" "$OUT/s6-mac-${BUILD}-dark.png"
		S6_DARK_OPEN=$(has_rec_options "$OUT/s6-mac-${BUILD}-dark.png")
		record_row "S6 Dark still" "$BUILD" "file=s6-mac-${BUILD}-dark.png popover_opened=$S6_DARK_OPEN"
		kill_app
	fi
done

echo "================ SUMMARY TABLE ================"
cat "$TABLE"
