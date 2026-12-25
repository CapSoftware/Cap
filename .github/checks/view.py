import os,subprocess,time,requests
url=os.environ['CAP_URL']
driver=subprocess.Popen(['chromedriver','--port=9515'],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
session=None
def command(path,body):
 return requests.post('http://127.0.0.1:9515'+path,json=body,timeout=30).json()['value']
try:
 time.sleep(1)
 info=command('/session',{'capabilities':{'alwaysMatch':{'browserName':'chrome','goog:chromeOptions':{'args':['--headless=new','--window-size=1560,1080','--mute-audio']}}}})
 session='/session/'+info['sessionId']
 print('RESULT browser',info['capabilities']['browserVersion'])
 def js(s):
  return command(session+'/execute/sync',{'script':s,'args':[]})
 for video in ['hidden000000001','public000000001']:
  command(session+'/url',{'url':url+'/s/'+video})
  time.sleep(4)
  print('RESULT hydrated',video,js('return [document.body.innerText.includes("This video is private"),Array.from(document.links).filter(x=>x.pathname==="/").map(x=>x.hostname),document.querySelectorAll("video").length]'))
  if video.startswith('public'):
   js('Array.from(document.querySelectorAll("button,[role=tab]")).find(x=>/^Activity|^Comments/.test(x.innerText))?.click()')
   time.sleep(2)
   print('RESULT links',js('return Array.from(document.querySelectorAll("a,button")).filter(x=>x.innerText.includes("/sample")).map(x=>[x.tagName,x.innerText.includes("127.0.0.1")?"local":"outside"])'))
except Exception as e:
 print('RESULT browser issue',type(e).__name__)
finally:
 if session:requests.delete('http://127.0.0.1:9515'+session,timeout=8)
 driver.terminate()
 driver.wait(timeout=5)
