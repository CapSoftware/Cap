import json
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlparse

PORT = int(sys.argv[1])
STATE = {"next_id": 0}


class Handler(BaseHTTPRequestHandler):
	def log_message(self, format, *args):
		return

	def send_json(self, status, payload):
		body = json.dumps(payload).encode("utf-8")
		self.send_response(status)
		self.send_header("Content-Type", "application/json")
		self.send_header("Content-Length", str(len(body)))
		self.end_headers()
		self.wfile.write(body)

	def read_body(self):
		length = int(self.headers.get("Content-Length", "0"))
		if length <= 0:
			return b""
		return self.rfile.read(length)

	def do_GET(self):
		parsed = urlparse(self.path)
		query = parse_qs(parsed.query)
		if parsed.path == "/api/desktop/video/new-id":
			STATE["next_id"] += 1
			self.send_json(200, {"id": f"r2video{STATE['next_id']:04d}"})
		elif parsed.path == "/api/desktop/video/create":
			vid = (query.get("videoId") or [None])[0]
			if not vid:
				STATE["next_id"] += 1
				vid = f"r2video{STATE['next_id']:04d}"
			self.send_json(200, {"id": vid})
		else:
			self.send_json(200, {"ok": True})

	def do_POST(self):
		parsed = urlparse(self.path)
		raw = self.read_body()
		try:
			req = json.loads(raw.decode("utf-8")) if raw else {}
		except Exception:
			req = {}
		if parsed.path == "/api/upload/multipart/initiate":
			STATE["next_id"] += 1
			self.send_json(200, {"uploadId": f"r2upload{STATE['next_id']:04d}"})
		elif parsed.path == "/api/upload/multipart/presign-part":
			uid = req.get("uploadId", "u1")
			part = req.get("partNumber", 1)
			self.send_json(
				200,
				{"presignedUrl": f"http://127.0.0.1:{PORT}/s3mp/{uid}/{part}"},
			)
		elif parsed.path == "/api/upload/multipart/complete":
			self.send_json(200, {"ok": True})
		elif parsed.path == "/api/upload/signed":
			self.send_json(
				200,
				{"presignedPutRequest": {"url": f"http://127.0.0.1:{PORT}/s3put/single", "fields": {}}},
			)
		elif parsed.path == "/api/upload/signed/batch":
			items = req.get("items") or []
			self.send_json(
				200,
				{
					"urls": [
						{"url": f"http://127.0.0.1:{PORT}/s3put/{i}", "fields": {}}
						for i in range(len(items))
					]
				},
			)
		elif parsed.path == "/api/recording/prepare":
			self.send_json(404, {"error": "not found"})
		else:
			self.send_json(200, {"ok": True})

	def do_PUT(self):
		_ = self.read_body()
		self.send_response(200)
		self.send_header("ETag", '"r2etag"')
		self.send_header("Content-Length", "0")
		self.end_headers()

	def do_DELETE(self):
		_ = self.read_body()
		self.send_json(200, {"ok": True})


if __name__ == "__main__":
	server = HTTPServer(("127.0.0.1", PORT), Handler)
	server.serve_forever()
