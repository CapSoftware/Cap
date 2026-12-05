# mock.py <port> <log>: a localhost stand-in for the Cap API, only so the head app's Instant mode
# (which refuses to start signed out) can record. Every byte stays on this runner; uploads are
# accepted and discarded. Each request is logged.
import hashlib
import json
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

PORT = int(sys.argv[1])
LOG = open(sys.argv[2], "a", buffering=1)
BASE = f"http://127.0.0.1:{PORT}"
state = {"n": 0}


class H(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def parse_request(self):
        ok = super().parse_request()
        LOG.write(f"{time.time():.3f} recv {self.command} {self.path}\n")
        return ok

    def _body(self):
        n = int(self.headers.get("Content-Length") or 0)
        return self.rfile.read(n) if n else b""

    def _send(self, code, obj=None, headers=None):
        data = json.dumps(obj if obj is not None else {}).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        self.wfile.write(data)

    def _log(self, body, code):
        LOG.write(f"{time.time():.3f} {self.command} {self.path} {len(body)}B -> {code}\n")

    def _id(self):
        state["n"] += 1
        return f"probevideo{state['n']:04d}"

    def do_GET(self):
        u = urlparse(self.path); q = {k: v[0] for k, v in parse_qs(u.query).items()}
        if u.path == "/api/desktop/video/new-id":
            r = (200, {"id": self._id()})
        elif u.path == "/api/desktop/video/create":
            r = (200, {"id": q.get("videoId") or self._id()})
        else:
            r = (404, {"error": "not found"})
        self._log(b"", r[0]); self._send(*r)

    def do_DELETE(self):
        self._log(b"", 200); self._send(200, {"success": True})

    def do_PUT(self):
        b = self._body()
        self._log(b, 200)
        self._send(200, {}, {"ETag": '"' + hashlib.md5(b).hexdigest() + '"'})

    def do_POST(self):
        b = self._body(); p = urlparse(self.path).path
        try:
            req = json.loads(b or b"{}")
        except Exception:
            req = {}
        vid = req.get("videoId", "probe")
        if p == "/api/upload/multipart/initiate":
            r = (200, {"uploadId": "up" + self._id()})
        elif p == "/api/upload/multipart/presign-part":
            r = (200, {"presignedUrl": f"{BASE}/s3mp/{req.get('uploadId')}/{req.get('partNumber')}"})
        elif p == "/api/upload/multipart/complete":
            r = (200, {"success": True, "objectIdentity": '"probe-1"'})
        elif p == "/api/upload/multipart/abort":
            r = (200, {"success": True})
        elif p == "/api/upload/signed":
            r = (200, {"presignedPutData": {"url": f"{BASE}/s3/{vid}/{req.get('subpath')}", "headers": {}}})
        elif p == "/api/upload/signed/batch":
            r = (200, {"urls": {s: f"{BASE}/s3/{vid}/{s}" for s in req.get("subpaths", [])}})
        elif p == "/api/upload/recording-complete":
            r = (200, {"success": True})
        else:
            r = (404, {"error": "not found"})
        self._log(b, r[0]); self._send(*r)


class S(ThreadingHTTPServer):
    # HTTPServer.server_bind calls socket.getfqdn, a name lookup that raised macOS's local network
    # prompt and stalled the bind on the runner. Bind the loopback socket directly instead.
    def server_bind(self):
        import socketserver
        socketserver.TCPServer.server_bind(self)
        self.server_name, self.server_port = "127.0.0.1", PORT


LOG.write(f"{time.time():.3f} listening on {BASE}\n")
S(("127.0.0.1", PORT), H).serve_forever()
