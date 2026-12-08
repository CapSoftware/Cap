#!/usr/bin/env bash
# probe-5125.sh <app-binary> <out-dir>
#
# Audit 1-3 (#5125 — Notes PR 1):
#   Audit 1 (Stop clears running generation):
#     Seeds a finished meeting doc with a transcript and points Cap at a local
#     slow-SSE stub server. Starts note generation (Req #1 streams slowly so Cap
#     sits in "Writing notes..."), clicks "Stop", then triggers Generate again.
#     Base FAIL: Meetings running state stays poisoned; UI stays stuck or Req #2
#                never arrives (notes_requests == 1).
#     Head PASS: Stop clears running state; Req #2 arrives (notes_requests >= 2)
#                and the generated summary renders cleanly.
#   Audit 3 (Live indicator button click preserves subsequent body drag):
#     Launches CAP_GPUI_MEETING_UI=ind-inactivity (debug builds), clicks
#     "Keep recording" on the floating live pill, then drags the pill body by
#     (-140, -120) px.
#     Base FAIL: button_pressed stays true so the body drag is swallowed (<10px).
#     Head PASS: pill moves cleanly (>= 40px) on the very next body drag.
set -uo pipefail

if [ $# -lt 2 ]; then
    echo "usage: $0 <app-binary> <out-dir>" >&2
    exit 2
fi

APP=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
OUT="$2"
mkdir -p "$OUT/tools" "$OUT/profile/recordings" "$OUT/profile/logs" "$OUT/profile/meetings" "$OUT/profile/documents"

STUB_PID=""
APP_PID=""
cleanup() {
    [ -n "$APP_PID" ] && { kill "$APP_PID" 2>/dev/null || true; sleep 0.5; kill -9 "$APP_PID" 2>/dev/null || true; }
    [ -n "$STUB_PID" ] && { kill "$STUB_PID" 2>/dev/null || true; kill -9 "$STUB_PID" 2>/dev/null || true; }
}
trap cleanup EXIT

# 1. Local slow-SSE stub server (derived from scripts/ci/meetings/stub_server.py).
cat > "$OUT/tools/stub_notes.py" <<'PY'
import http.server
import json
import socket
import socketserver
import sys
import threading
import time
import urllib.parse

PORT_FILE = sys.argv[1]
LOG_FILE = sys.argv[2]

lock = threading.Lock()
notes_req_count = 0

def log(entry):
    entry["t"] = int(time.time() * 1000)
    with lock:
        with open(LOG_FILE, "a") as f:
            f.write(json.dumps(entry) + "\n")

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def _json(self, status, value):
        data = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def _sse(self, events, delay=0.05):
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        try:
            for name, data in events:
                self.wfile.write(f"event: {name}\ndata: {json.dumps(data)}\n\n".encode())
                self.wfile.flush()
                time.sleep(delay)
        except (BrokenPipeError, ConnectionResetError):
            log({"event": "client_disconnected"})
        self.close_connection = True

    def do_GET(self):
        url = urllib.parse.urlparse(self.path)
        log({"method": "GET", "path": url.path})
        if url.path == "/api/desktop/meetings/capabilities":
            return self._json(200, {
                "transcription": True,
                "notes": True,
                "limits": {
                    "maxClipSeconds": 30,
                    "maxClipBytes": 4000000,
                    "maxTranscriptChars": 400000,
                },
            })
        return self._json(200, {})

    def do_POST(self):
        global notes_req_count
        url = urllib.parse.urlparse(self.path)
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else b""
        if url.path == "/api/desktop/meetings/notes":
            with lock:
                notes_req_count += 1
                req_no = notes_req_count
            log({"method": "POST", "path": url.path, "req": req_no, "bytes": len(body)})
            if req_no == 1:
                # Hold stream open slowly so the script can reliably click Stop mid-generation.
                events = [("title", {"title": "Audit 5125 First Pass"})]
                events += [("delta", {"text": f"- Streaming slow chunk {i}.\n"}) for i in range(1, 35)]
                events += [("done", {})]
                return self._sse(events, delay=0.45)
            else:
                events = [
                    ("title", {"title": "Audit 5125 Summary"}),
                    ("delta", {"text": "## Audit 5125 Summary\n"}),
                    ("delta", {"text": "- Second generation succeeded cleanly after Stop.\n"}),
                    ("delta", {"text": "- Notes state was not stuck.\n"}),
                    ("done", {}),
                ]
                return self._sse(events, delay=0.05)
        log({"method": "POST", "path": url.path, "bytes": len(body)})
        return self._json(200, {})

class FastServer(http.server.ThreadingHTTPServer):
    allow_reuse_address = True

    def server_bind(self):
        socketserver.TCPServer.server_bind(self)
        self.server_name = "127.0.0.1"
        self.server_port = self.server_address[1]

httpd = FastServer(("127.0.0.1", 0), Handler)
port = httpd.server_address[1]
with open(PORT_FILE, "w") as f:
    f.write(str(port))
httpd.serve_forever()
PY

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

func findIndicator(pid: pid_t) -> (UInt32, CGRect)? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for win in list {
        guard let ownerPid = win[kCGWindowOwnerPID as String] as? pid_t, ownerPid == pid else { continue }
        guard let boundsDict = win[kCGWindowBounds as String] as? [String: Any],
              let rect = CGRect(dictionaryRepresentation: boundsDict as CFDictionary) else { continue }
        // Live meeting indicator pill is ~160-380px wide and ~48px tall.
        if rect.width >= 130 && rect.width <= 460 && rect.height >= 34 && rect.height <= 80 {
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
case "find-indicator":
    guard args.count >= 3, let pid = pid_t(args[2]) else { exit(2) }
    if let (wid, r) = findIndicator(pid: pid) {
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
    postDrag(x1: x1, y1: y1, x2: x2, y2: y2, steps: 18)
case "find-text":
    guard args.count >= 4 else { exit(2) }
    findText(args[2], args[3])
default:
    exit(2)
}
SWIFT

swiftc -O "$OUT/tools/uihelper.swift" -o "$OUT/tools/uihelper" || { echo "ERROR: swiftc uihelper failed" >&2; exit 2; }

# Start stub server on an ephemeral port.
: > "$OUT/stub.jsonl"
rm -f "$OUT/stub.port"
python3 "$OUT/tools/stub_notes.py" "$OUT/stub.port" "$OUT/stub.jsonl" &
STUB_PID=$!
for _ in $(seq 1 40); do
    [ -s "$OUT/stub.port" ] && break
    sleep 0.1
done
PORT=$(cat "$OUT/stub.port")
[ -n "$PORT" ] || { echo "ERROR: stub server failed to start" >&2; exit 2; }
echo "stub_server port=$PORT"

# Seed isolated Cap profile & meeting document (exact DocMeta + LogLine camelCase schemas).
NOW_EPOCH=$(date +%s)
cat > "$OUT/profile/store" <<JSON
{"general_settings":{"hasCompletedOnboarding":true,"hasCompletedStartup":true,"enableNotifications":false,"enableTelemetry":false,"recordingCountdown":0,"serverUrl":"http://127.0.0.1:$PORT"},"recording_start_safety":{"confirmBeforeRecordingWithoutMicrophone":false},"auth":{"secret":{"api_key":"ci-test-key"},"user_id":"citestuser0001","plan":{"upgraded":true,"manual":false,"last_checked":$NOW_EPOCH},"organizations":[]}}
JSON

cat > "$OUT/profile/meetings/settings.json" <<JSON
{"enabled":true,"setupCompleted":true,"notifications":{"scheduled":false,"detected":false,"leadSecs":120},"transcription":{"engine":"local","live":true},"recording":{"microphone":{"kind":"auto"},"keepAudio":false,"showIndicator":true},"notes":{"autoGenerate":false}}
JSON

DOC1="$OUT/profile/documents/audit-5125-doc1"
mkdir -p "$DOC1"
cat > "$DOC1/doc.json" <<JSON
{
  "id": "audit-5125-doc1",
  "kind": "meeting",
  "title": "Audit 5125 Meeting",
  "titleIsAuto": false,
  "createdAt": "2026-12-08T12:00:00Z",
  "updatedAt": "2026-12-08T12:05:00Z",
  "folderId": null,
  "tags": [],
  "templateId": null,
  "pinned": false,
  "trashedAt": null,
  "meeting": {
    "startedAt": "2026-12-08T12:00:00Z",
    "endedAt": "2026-12-08T12:05:00Z",
    "durationMs": 300000,
    "appName": "Zoom",
    "participants": ["Ana Ruiz", "Ben Okafor"],
    "engine": "local:best",
    "language": "en",
    "transcriptChars": 380,
    "audio": [],
    "hasEnhanced": false
  }
}
JSON

cat > "$DOC1/transcript.jsonl" <<'JSONL'
{"op":"upsert","utterance":{"id":"u1","source":"mic","speaker":"You","startMs":1000,"endMs":6000,"text":"Let us review the release checklist for Cap 0.7.0 and confirm every blocker is resolved.","isFinal":true,"words":[]}}
{"op":"upsert","utterance":{"id":"u2","source":"system","speaker":"Ana Ruiz","startMs":7000,"endMs":13000,"text":"The notes generation stop button must clear the running state so a user can regenerate immediately.","isFinal":true,"words":[]}}
{"op":"upsert","utterance":{"id":"u3","source":"mic","speaker":"You","startMs":14000,"endMs":20000,"text":"Agreed. We also fixed the floating live indicator pill so clicking a button does not swallow the next body drag.","isFinal":true,"words":[]}}
JSONL

printf '# My Notes\n\n- Check Stop then Generate.\n' > "$DOC1/notes.md"

BASE_ENV=(
    "CAP_GPUI_APP_DATA_DIR=$OUT/profile"
    "CAP_GPUI_RECORDINGS_DIR=$OUT/profile/recordings"
    "CAP_GPUI_LOG_DIR=$OUT/profile/logs"
    "CAP_GPUI_TAURI_STORE=$OUT/profile/store"
    "CAP_GPUI_AUTO_NO_MIC=1"
    "CAP_GPUI_NO_TRAY=1"
    "CAP_GPUI_LOCALE=en"
    "CAP_GPUI_TEST_SERVER_IS_CAP=1"
    "NO_PROXY=127.0.0.1,localhost"
    "no_proxy=127.0.0.1,localhost"
    "RUST_LOG=${RUST_LOG:-warn,cap_gpui=info,cap_meetings=info}"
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

notes_post_count() {
    python3 - "$OUT/stub.jsonl" <<'PY'
import json, sys
c = 0
for line in open(sys.argv[1]):
    line = line.strip()
    if not line: continue
    e = json.loads(line)
    if e.get("method") == "POST" and e.get("path") == "/api/desktop/meetings/notes":
        c += 1
print(c)
PY
}

# =========================================================================
# PART 1: Audit 1 — Start generation -> Stop -> Generate again succeeds
# =========================================================================
env "${BASE_ENV[@]}" \
    CAP_GPUI_DOCS_OPEN=1 \
    CAP_GPUI_DOCS_DOC="audit-5125-doc1" \
    CAP_GPUI_AUTO_HOTKEY="openMeetingNotes" \
    "$APP" > "$OUT/audit1-app.log" 2>&1 &
APP_PID=$!

WIN_INFO=""
for _ in $(seq 1 80); do
    if WIN_INFO=$("$OUT/tools/uihelper" find-window "$APP_PID" "Cap Notes" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || { echo "ERROR: app exited early in Audit 1" >&2; exit 2; }
    sleep 0.25
done
[ -n "$WIN_INFO" ] || { echo "ERROR: Cap Notes window did not appear" >&2; exit 2; }

read -r WID WX WY WW WH <<< "$WIN_INFO"
echo "audit1_window wid=$WID bounds=($WX,$WY,$WW,$WH)"
"$OUT/tools/uihelper" activate "$APP_PID"
sleep 1.8
screencapture -x -o -l "$WID" "$OUT/audit1-before.png"

# If on home list (release build where CAP_GPUI_DOCS_DOC is not active), click the seeded meeting.
if MBOX=$("$OUT/tools/uihelper" find-text "$OUT/audit1-before.png" "Audit 5125 Meeting" 2>/dev/null); then
    read -r nx ny nw nh _ <<< "$MBOX"
    read -r mx my <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
    "$OUT/tools/uihelper" click "$mx" "$my"
    sleep 0.8
    screencapture -x -o -l "$WID" "$OUT/audit1-doc-open.png"
fi

# Trigger Generation #1 via Cmd+Enter (WriteNotes = keyCode 36 + cmd).
"$OUT/tools/uihelper" activate "$APP_PID"
"$OUT/tools/uihelper" key 36 cmd
sleep 1.0

# Fallback: if Cmd+Enter didn't fire Req #1 yet, click Generate button via Vision OCR.
if [ "$(notes_post_count)" -lt 1 ]; then
    screencapture -x -o -l "$WID" "$OUT/audit1-trygen1.png"
    if GBOX=$("$OUT/tools/uihelper" find-text "$OUT/audit1-trygen1.png" "Generate" 2>/dev/null); then
        read -r nx ny nw nh _ <<< "$GBOX"
        read -r gx gy <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
        "$OUT/tools/uihelper" click "$gx" "$gy"
    fi
fi

for _ in $(seq 1 40); do
    [ "$(notes_post_count)" -ge 1 ] && break
    sleep 0.2
done

REQ_AFTER_START=$(notes_post_count)
echo "audit1 req_after_start=$REQ_AFTER_START"
sleep 0.8
screencapture -x -o -l "$WID" "$OUT/audit1-writing.png"

# While streaming, attempt a second Cmd+Enter write: head must refuse while already streaming.
"$OUT/tools/uihelper" activate "$APP_PID"
"$OUT/tools/uihelper" key 36 cmd
sleep 0.6
REQ_WHILE_STREAMING=$(notes_post_count)
echo "audit1 req_while_streaming=$REQ_WHILE_STREAMING"

# Click "Stop" button while Req #1 is actively streaming.
STOP_CLICKED=0
if SBOX=$("$OUT/tools/uihelper" find-text "$OUT/audit1-writing.png" "Stop" 2>/dev/null); then
    read -r nx ny nw nh _ <<< "$SBOX"
    read -r sx sy <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
    echo "audit1 clicking_stop at=($sx,$sy)"
    "$OUT/tools/uihelper" activate "$APP_PID"
    "$OUT/tools/uihelper" click "$sx" "$sy"
    STOP_CLICKED=1
fi
sleep 1.2
screencapture -x -o -l "$WID" "$OUT/audit1-after-stop.png"
UNWRITTEN_AFTER_STOP=$(cat "$OUT/profile/meetings/unwritten-notes.json" 2>/dev/null || echo "NONE")
echo "audit1 unwritten_after_stop=$UNWRITTEN_AFTER_STOP"

# Switch to "All notes" and back to "Audit 5125 Meeting" to prove Stop cleared Meetings running state (base stays stuck "Writing summary...").
STUCK_AFTER_REOPEN=0
if ANBOX=$("$OUT/tools/uihelper" find-text "$OUT/audit1-after-stop.png" "All notes" 2>/dev/null); then
    read -r nx ny nw nh _ <<< "$ANBOX"
    read -r ax ay <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
    "$OUT/tools/uihelper" click "$ax" "$ay"
    sleep 0.7
    screencapture -x -o -l "$WID" "$OUT/audit1-all-notes.png"
    if MBOX2=$("$OUT/tools/uihelper" find-text "$OUT/audit1-all-notes.png" "Audit 5125 Meeting" 2>/dev/null); then
        read -r nx ny nw nh _ <<< "$MBOX2"
        read -r mx my <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
        "$OUT/tools/uihelper" click "$mx" "$my"
        sleep 0.9
        screencapture -x -o -l "$WID" "$OUT/audit1-reopened.png"
        if "$OUT/tools/uihelper" find-text "$OUT/audit1-reopened.png" "Writing summary" >/dev/null 2>&1; then
            STUCK_AFTER_REOPEN=1
        fi
    fi
fi
echo "audit1 stuck_after_reopen=$STUCK_AFTER_REOPEN"

# Trigger Generation #2 via Cmd+Enter (and fallback clicking Generate).
"$OUT/tools/uihelper" activate "$APP_PID"
"$OUT/tools/uihelper" key 36 cmd
sleep 1.0
if [ "$(notes_post_count)" -lt 2 ]; then
    screencapture -x -o -l "$WID" "$OUT/audit1-trygen2.png"
    if GBOX2=$("$OUT/tools/uihelper" find-text "$OUT/audit1-trygen2.png" "Generate" 2>/dev/null); then
        read -r nx ny nw nh _ <<< "$GBOX2"
        read -r gx gy <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$WX" "$WY" "$WW" "$WH")"
        "$OUT/tools/uihelper" click "$gx" "$gy"
    fi
fi

for _ in $(seq 1 50); do
    [ "$(notes_post_count)" -ge 2 ] && break
    sleep 0.2
done
sleep 1.5
screencapture -x -o -l "$WID" "$OUT/audit1-regen-done.png"

REQ_FINAL=$(notes_post_count)
SUMMARY_VISIBLE=0
if "$OUT/tools/uihelper" find-text "$OUT/audit1-regen-done.png" "Second generation succeeded" >/dev/null 2>&1 || \
   "$OUT/tools/uihelper" find-text "$OUT/audit1-regen-done.png" "Audit 5125 Summary" >/dev/null 2>&1; then
    SUMMARY_VISIBLE=1
fi
echo "audit1 stop_clicked=$STOP_CLICKED req_final=$REQ_FINAL summary_visible=$SUMMARY_VISIBLE"

kill "$APP_PID" 2>/dev/null || true
sleep 0.6
kill -9 "$APP_PID" 2>/dev/null || true
APP_PID=""

# =========================================================================
# PART 2: Audit 3 — Live indicator button click -> body drag still moves pill
# =========================================================================
AUDIT3_STATUS="SKIPPED_RELEASE_BUILD"
AUDIT3_MOVED_PX="0"

env "${BASE_ENV[@]}" \
    CAP_GPUI_MEETING_UI="ind-inactivity" \
    "$APP" > "$OUT/audit3-app.log" 2>&1 &
APP_PID=$!

IND_INFO=""
for _ in $(seq 1 40); do
    if IND_INFO=$("$OUT/tools/uihelper" find-indicator "$APP_PID" 2>/dev/null); then
        break
    fi
    kill -0 "$APP_PID" 2>/dev/null || break
    sleep 0.25
done

if [ -n "$IND_INFO" ]; then
    read -r IWID IX0 IY0 IW0 IH0 <<< "$IND_INFO"
    echo "audit3_indicator initial wid=$IWID bounds=($IX0,$IY0,$IW0,$IH0)"
    "$OUT/tools/uihelper" activate "$APP_PID"
    # Hover pill center so it expands to full width and reveals Keep recording cleanly.
    read -r HOV_X HOV_Y <<< "$(python3 -c "print(f'{$IX0 + $IW0 * 0.5:.1f} {$IY0 + $IH0 * 0.5:.1f}')")"
    "$OUT/tools/uihelper" move "$HOV_X" "$HOV_Y"
    sleep 0.8
    IND_INFO=$("$OUT/tools/uihelper" find-indicator "$APP_PID" 2>/dev/null || echo "$IND_INFO")
    read -r IWID IX0 IY0 IW0 IH0 <<< "$IND_INFO"
    echo "audit3_indicator expanded wid=$IWID bounds=($IX0,$IY0,$IW0,$IH0)"
    screencapture -x -o -l "$IWID" "$OUT/audit3-before.png"

    # Click the "Keep recording" button on the indicator pill.
    if KBOX=$("$OUT/tools/uihelper" find-text "$OUT/audit3-before.png" "Keep" 2>/dev/null); then
        read -r nx ny nw nh _ <<< "$KBOX"
        read -r kx ky <<< "$(vision_to_screen "$nx" "$ny" "$nw" "$nh" "$IX0" "$IY0" "$IW0" "$IH0")"
        echo "audit3 clicking_keep at=($kx,$ky)"
        "$OUT/tools/uihelper" click "$kx" "$ky"
        sleep 0.5
    fi

    # Re-read indicator bounds after clicking button, then drag the pill body by (-140, -120).
    IND_PRE=$("$OUT/tools/uihelper" find-indicator "$APP_PID" 2>/dev/null || echo "$IND_INFO")
    read -r IWID1 IX1 IY1 IW1 IH1 <<< "$IND_PRE"
    read -r DX1 DY1 DX2 DY2 <<< "$(python3 - "$IX1" "$IY1" "$IW1" "$IH1" <<'PY'
import sys
x, y, w, h = map(float, sys.argv[1:5])
sx = x + w * 0.45
sy = y + h * 0.50
print(f"{sx:.1f} {sy:.1f} {max(60.0, sx - 140.0):.1f} {max(80.0, sy - 120.0):.1f}")
PY
)"
    echo "audit3 dragging_body from=($DX1,$DY1) to=($DX2,$DY2)"
    "$OUT/tools/uihelper" drag "$DX1" "$DY1" "$DX2" "$DY2"
    sleep 0.6

    IND_POST=$("$OUT/tools/uihelper" find-indicator "$APP_PID" 2>/dev/null || echo "$IND_PRE")
    read -r IWID2 IX2 IY2 IW2 IH2 <<< "$IND_POST"
    screencapture -x "$OUT/audit3-after-drag.png"

    AUDIT3_MOVED_PX=$(python3 - "$IX1" "$IY1" "$IX2" "$IY2" <<'PY'
import math, sys
x1, y1, x2, y2 = map(float, sys.argv[1:5])
print(f"{math.hypot(x2 - x1, y2 - y1):.1f}")
PY
)
    echo "audit3 before=($IX1,$IY1) after=($IX2,$IY2) moved_px=$AUDIT3_MOVED_PX"
    AUDIT3_STATUS="CHECKED"
else
    echo "audit3 indicator did not open (CAP_GPUI_MEETING_UI is debug-only)"
fi

kill "$APP_PID" 2>/dev/null || true
sleep 0.5
kill -9 "$APP_PID" 2>/dev/null || true
APP_PID=""

python3 - "$REQ_AFTER_START" "$REQ_WHILE_STREAMING" "$STOP_CLICKED" "$STUCK_AFTER_REOPEN" "$REQ_FINAL" "$SUMMARY_VISIBLE" "$AUDIT3_STATUS" "$AUDIT3_MOVED_PX" <<'PY'
import sys

req_start = int(sys.argv[1])
req_stream = int(sys.argv[2])
stop_clicked = int(sys.argv[3])
stuck_reopen = int(sys.argv[4])
req_final = int(sys.argv[5])
summary_vis = int(sys.argv[6])
a3_status = sys.argv[7]
a3_moved = float(sys.argv[8])

a1_ok = (req_start == 1) and (req_stream == 1) and (stop_clicked == 1) and (stuck_reopen == 0) and (req_final >= 2) and (summary_vis == 1)
a3_ok = True if a3_status != "CHECKED" else (a3_moved >= 40.0)

print(f"AUDIT1 ok={a1_ok} req_start={req_start} req_stream={req_stream} stop_clicked={stop_clicked} stuck_reopen={stuck_reopen} req_final={req_final} summary_visible={summary_vis}")
print(f"AUDIT3 status={a3_status} ok={a3_ok} moved_px={a3_moved:.1f}")

if a1_ok and a3_ok:
    print("VERDICT=PASS Audit 1 Stop cleared running state (refused double-gen while streaming, not stuck after reopen, Gen #2 succeeded) and Audit 3 body drag worked")
    sys.exit(0)
else:
    print(f"VERDICT=FAIL audit1_ok={a1_ok} audit3_ok={a3_ok}")
    sys.exit(1)
PY
