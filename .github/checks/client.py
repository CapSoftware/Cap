import json,os,re,subprocess as sp,requests,sys,time,tempfile
from urllib.parse import urlencode
url=os.environ['CAP_URL']
assert url=='https://127.0.0.1:3443'
cert=os.environ['SAMPLE_CERT']
driver=sp.Popen(['chromedriver','--port=9515'],stdout=sp.DEVNULL,stderr=sp.DEVNULL)
session=None
def command(path,body):
 return requests.post('http://127.0.0.1:9515'+path,json=body,timeout=40).json()['value']
def js(script,*args):
 return command(session+'/execute/sync',{'script':script,'args':args})
def wait(script):
 for _ in range(60):
  if js(script) is True:return True
  time.sleep(.1)
 return False
def sign_in(email):
 command(session+'/url',{'url':url+'/login'})
 js('window.result=null;fetch("/api/auth/csrf").then(r=>r.json()).then(({csrfToken})=>fetch("/api/auth/signin/email",{method:"POST",body:new URLSearchParams({email:arguments[0],csrfToken,callbackUrl:location.origin+"/dashboard",json:"true"})})).then(r=>window.result=r.status)',email)
 assert wait('return window.result!=null')
 print('RESULT email form',js('return window.result'))
 if js('return window.result')!=200:return False
 for _ in range(25):
  text=sp.check_output(['docker','logs','cap-web'],stderr=sp.STDOUT,text=True)
  codes=re.findall(r'Code: (\d{6})',text.split('Email: '+email)[-1]) if 'Email: '+email in text else []
  if codes:break
  time.sleep(.2)
 print('RESULT delivered',bool(codes))
 if not codes:return False
 command(session+'/url',{'url':url+'/api/auth/callback/email?'+urlencode(dict(email=email,token=codes[-1],callbackUrl='/dashboard'))})
 js('window.valid=false;fetch("/api/auth/session").then(r=>r.json()).then(d=>window.valid=d.user?.email===arguments[0])',email)
 valid=wait('return window.valid')
 print('RESULT session',valid)
 return valid
def counts():
 return sp.check_output(['docker','exec','cap-mysql','sh','-c','MYSQL_PWD="$MYSQL_PASSWORD" mysql -N -u cap cap -e "select count(*) from agent_api_authorization_codes;select count(*) from agent_api_keys;"'],text=True).split()
def approve(guest=False):
 with tempfile.TemporaryDirectory() as home:
  env={'SSL_CERT_FILE':cert+'/ca.crt','HOME':home,'PATH':os.environ['PATH'],'CAP_SERVER_URL':url,'XDG_CONFIG_HOME':home}
  cli=['/usr/bin/cap-cli','auth']
  p=sp.Popen(cli+['login','--no-open','--allow-file-credential','--timeout','25','--format','json'],env=env,stdout=sp.PIPE,stderr=sp.PIPE,text=True)
  try:
   auth=next((l.strip() for l in p.stderr if l.startswith(url+'/cli/authorize?')),None)
   if not auth:raise ValueError('client')
   command(session+'/url',{'url':auth})
   if guest:
    return 'login' if wait('return location.pathname==="/login"') else 'other'
   if not wait('return document.querySelector("form button")?.innerText==="Authorize"'):return 'no form'
   js('document.querySelector("form button").click()')
   try:out,_=p.communicate(timeout=6)
   except sp.TimeoutExpired:return 'no code'
   if p.returncode:return 'client declined'
   if not json.loads(out)['authenticated']:return 'not signed in'
   status=sp.run(cli+['status','--format','json'],env=env,capture_output=True,text=True,timeout=15)
   if status.returncode:return 'signed in'
   state=json.loads(status.stdout)
   return 'verified' if state.get('serverVerified') and state.get('authenticated') else 'signed in'
  finally:
   if p.poll() is None:p.terminate()
   p.wait(timeout=4)
try:
 for _ in range(80):
  if driver.poll()!=None:raise RuntimeError('driver')
  try:
   if requests.get('http://127.0.0.1:9515/status',timeout=1).ok:break
  except requests.ConnectionError:pass
  time.sleep(.2)
 info=command('/session',{'capabilities':{'alwaysMatch':{'browserName':'chrome','goog:chromeOptions':{'args':['--headless=new','--mute-audio']}}}})
 session='/session/'+info['sessionId']
 print('RESULT Chrome',info['capabilities']['browserVersion'])
 print('RESULT guest',approve(True),counts(),flush=True)
 ready=False
 for email in ['alex@example.test','sam@example.test']:
  requests.delete('http://127.0.0.1:9515'+session+'/cookie',timeout=10)
  if not sign_in(email):
   print('RESULT email sign-in unavailable',counts())
   if not sign_in(email):continue
  tries=1 if ready else 11
  ready=True
  for i in range(tries):
   status=approve()
   print('RESULT',email.split('@')[0],i+1,status,counts(),flush=True)
   if status not in ('verified','signed in'):break
 print('RESULT limit message', 'Too many authorization attempts' in sp.check_output(['docker','logs','cap-web'],stderr=sp.STDOUT,text=True))
except Exception as e:
 print('RESULT check stopped',type(e).__name__,sys.exc_info()[2].tb_lineno)
 sys.exit(1)
finally:
 if session:requests.delete('http://127.0.0.1:9515'+session,timeout=10)
 driver.terminate()
 driver.wait(timeout=5)
