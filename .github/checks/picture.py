from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from threading import Thread
from urllib.parse import urljoin,urlparse
import requests
class Relay(BaseHTTPRequestHandler):
 def do_GET(self):
  if not self.path.startswith('/api/video/'):
   self.send_error(404)
   return
  response=requests.get('http://127.0.0.1:3000'+self.path,headers={'Host':'127.0.0.1:3100','X-Forwarded-Host':'127.0.0.1:3100','X-Forwarded-Proto':'http'},allow_redirects=False,timeout=50)
  self.send_response(response.status_code)
  for key in ['Location','Content-Type','Cache-Control']:
   if key in response.headers:self.send_header(key,response.headers[key])
  self.end_headers()
  self.wfile.write(response.content)
 def log_message(self,*args):
  pass
with ThreadingHTTPServer(('127.0.0.1',3100),Relay) as server:
 thread=Thread(target=server.serve_forever,daemon=True)
 thread.start()
 try:
  origin='http://127.0.0.1:3100'
  for fixture in ['public000000001','hidden000000001','absent000000001']:
   for mode in ['og','none']:
    first=requests.get(origin+'/api/video/preview',params={'fallback':mode,'videoId':fixture},allow_redirects=False,timeout=55)
    path=first.headers.get('location','')
    url=urljoin(first.url,path)
    expected=origin+'/api/video/og?videoId='+fixture
    print('RESULT preview',fixture,mode,first.status_code,'same',url==expected,'relative',path.startswith('/'),'host',urlparse(url).hostname,'cache',first.headers.get('cache-control'))
    if mode=='og':
     image=requests.get(expected,allow_redirects=False,timeout=55)
     print('RESULT image','via redirect' if url==expected else 'direct control',image.status_code,image.headers.get('content-type'),image.content.startswith(bytes.fromhex('89504e470d0a1a0a')),len(image.content))
 finally:
  server.shutdown()
  thread.join()
