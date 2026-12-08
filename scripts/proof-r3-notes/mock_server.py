"""Local stand-in for Cap's server on 127.0.0.1:9 (the store's serverUrl).

Answers the few desktop calls Notes Ask makes. Ask answers stream as SSE
after HOLD_MS so the thinking state is visible. Logs each request to stdout.
Usage: python3 mock_server.py <port> <hold_ms> <answer_file>
"""
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = int(sys.argv[1])
HOLD_MS = int(sys.argv[2])
ANSWER = open(sys.argv[3], encoding="utf-8").read()
HOLD_FILE = sys.argv[4] if len(sys.argv) > 4 else None


def hold_ms():
    if HOLD_FILE:
        try:
            return int(open(HOLD_FILE).read().strip())
        except Exception:
            pass
    return HOLD_MS


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, fmt, *args):
        sys.stdout.write("%.3f %s\n" % (time.time(), fmt % args))
        sys.stdout.flush()

    def _json(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        p = self.path.split("?")[0]
        if p == "/api/desktop/meetings/capabilities":
            return self._json({"transcription": True, "notes": True, "limits": {}})
        if p == "/api/desktop/plan":
            return self._json({"upgraded": True})
        if p == "/api/desktop/organizations":
            return self._json([])
        return self._json({})

    def do_POST(self):
        n = int(self.headers.get("Content-Length") or 0)
        if n:
            self.rfile.read(n)
        p = self.path.split("?")[0]
        if p != "/api/desktop/meetings/ask":
            return self._json({})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.flush()
        sys.stdout.write("%.3f ASK-HOLD %d\n" % (time.time(), hold_ms()))
        sys.stdout.flush()
        time.sleep(hold_ms() / 1000.0)
        words = ANSWER.split(" ")
        for i in range(0, len(words), 4):
            chunk = " ".join(words[i:i + 4])
            if i + 4 < len(words):
                chunk += " "
            self.wfile.write(("event: delta\ndata: %s\n\n" % json.dumps({"text": chunk})).encode())
            self.wfile.flush()
            time.sleep(0.03)
        self.wfile.write(b"event: done\ndata: {}\n\n")
        self.wfile.flush()
        sys.stdout.write("%.3f ASK-DONE\n" % time.time())
        sys.stdout.flush()
        self.close_connection = True


ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
