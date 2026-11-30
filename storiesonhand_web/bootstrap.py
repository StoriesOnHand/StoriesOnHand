"""Interactive first-install initialization; never prints credentials or overwrites."""
from pathlib import Path
from urllib.parse import urlsplit
import getpass,json,os,secrets,sys
from werkzeug.security import generate_password_hash

def settings(username,password,public_url):
 try:url=urlsplit(public_url);url.port
 except ValueError:raise ValueError('Use a valid application URL.') from None
 if not username.strip() or len(username)>80:raise ValueError('Choose a username.')
 if not 12<=len(password)<=256:raise ValueError('Choose a password of 12–256 characters.')
 if url.username or url.password or url.query or url.fragment or not url.hostname:raise ValueError('Use a plain application URL.')
 if url.scheme!='https' and not (url.scheme=='http' and url.hostname in ('localhost','127.0.0.1')):raise ValueError('Use HTTPS, or HTTP on localhost only.')
 return {'public_url':public_url.rstrip('/'),'data_dir':'/data','session_secret':secrets.token_urlsafe(48),
  'owner':{'username':username.strip(),'password_hash':generate_password_hash(password)},
  'media_providers':{},'user_directory':{},'services':{},'download_clients':{},'planned_folders':[],
  'engine':{'configured':True,'test_library':'/testing','existing_root':'/library','downloads_root':'/downloads','library_root':'/library','import_mode':'isolated'},
  'library_inventory':{'enabled':True,'path_mappings':{},'reading_roots':[],'interval_seconds':600}}

def main():
 if '--prepare' in sys.argv:
  # This initializer has only private mounts. Never mount media here.
  path=Path(os.environ.get('STORIESONHAND_CONFIG','/config/settings.json'))
  if path.exists() or (Path('/data')/'settings.json').exists():return
  for name in ('/config','/data','/testing'):
   directory=Path(name);directory.mkdir(parents=True,exist_ok=True)
   if not any(directory.iterdir()):
    os.chmod(directory,0o700)
    if hasattr(os,'chown') and os.geteuid()==0:os.chown(directory,1000,1000)
  print('Private folders prepared. Open Stories on Hand to complete guided setup.');return
 path=Path(os.environ.get('STORIESONHAND_CONFIG','/config/settings.json'))
 if path.exists():raise SystemExit('Configuration already exists. Nothing was overwritten.')
 url=input('Application URL [http://localhost:18187]: ').strip() or 'http://localhost:18187'
 username=input('Administrator username: ').strip();password=getpass.getpass('Administrator password: ')
 if password!=getpass.getpass('Confirm password: '):raise SystemExit('Passwords did not match. Nothing was saved.')
 try:config=settings(username,password,url)
 except ValueError as error:raise SystemExit(str(error))
 path.parent.mkdir(parents=True,exist_ok=True,mode=0o700)
 os.chmod(path.parent,0o700)
 with path.open('x',encoding='utf-8') as file:os.chmod(path,0o600);json.dump(config,file,indent=2);file.write('\n')
 if hasattr(os,'chown') and os.geteuid()==0:
  os.chown(path.parent,1000,1000)
  os.chown(path,1000,1000)
  for name in ('/data','/testing'):
   p=Path(name);p.mkdir(parents=True,exist_ok=True);os.chown(p,1000,1000)
   if name in ('/data','/testing'):os.chmod(p,0o700)
 print('Initialized. Start Stories on Hand, then connect services in Settings. Downloads remain paused.')

if __name__=='__main__':main()
