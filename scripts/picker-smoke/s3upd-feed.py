#!/usr/bin/env python3
"""Scratch-only LOCAL update feed for the S3 update-dialog rows (never the real servers). HTTPS on 127.0.0.1:8443.
Usage: s3upd-feed.py <dir> <cert.pem> <key.pem> <mode: none|available> <log>
none: /update/cap/cap/<platform>/<current> answers 204. available: version 0.7.1 whose package is
<dir>/s3-test-package.bin, signed with a throwaway TEST key (the matching public key is the only key the test
build trusts). Logs every request."""
import base64, http.server, json, os, ssl, sys
root, cert, key, mode, log = sys.argv[1:6]
signature = base64.b64encode(open(os.path.join(root, "s3-test-package.bin.minisig"), "rb").read()).decode()
def note(line):
    with open(log, "a") as f:
        f.write(line + "\n")
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass
    def do_GET(self):
        path = self.path.split("?")[0]
        if path.startswith("/update/cap/cap/"):
            if mode == "available":
                body = json.dumps({"version": "0.7.1", "notes": "S3 local test feed", "pub_date": "2026-12-08T20:00:00Z",
                                   "url": "https://127.0.0.1:8443/pkg/s3-test-package.bin", "signature": signature}).encode()
                self.send_response(200); self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
                note(f"feed {mode} GET {self.path} 200"); return
            self.send_response(204); self.end_headers(); note(f"feed {mode} GET {self.path} 204"); return
        if path == "/pkg/s3-test-package.bin":
            body = open(os.path.join(root, "s3-test-package.bin"), "rb").read()
            self.send_response(200); self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
            note(f"feed {mode} GET {self.path} 200 package"); return
        self.send_response(404); self.end_headers(); note(f"feed {mode} GET {self.path} 404")
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); ctx.load_cert_chain(cert, key)
s = http.server.ThreadingHTTPServer(("127.0.0.1", 8443), H)
s.socket = ctx.wrap_socket(s.socket, server_side=True)
note(f"feed up {mode}"); s.serve_forever()
