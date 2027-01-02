"""Bounded, anonymous release checks; never install updates or access Docker."""
from datetime import date,datetime,timezone
from pathlib import Path
import json,os,re,threading,time
import requests
from flask import jsonify,request

FEED='https://storiesonhand.com/updates.json'
MAXIMUM=128*1024
SEVERITIES={'normal':1,'important':2,'security':3}

def version_key(value):
    match=re.fullmatch(r'(\d{1,6})\.(\d{1,6})\.(\d{1,6})(?:-(alpha|beta|rc)\.(\d{1,6}))?',str(value))
    if not match:return None
    major,minor,patch,stage,number=match.groups()
    return (int(major),int(minor),int(patch),0 if stage else 1,{'alpha':0,'beta':1,'rc':2}.get(stage,0),int(number or 0))

def release_stage(value):
    key=version_key(value)
    if not key:return 'development'
    if not key[3]:return str(value).split('-')[1].split('.')[0]
    return 'stable' if key[0]>=1 else 'beta'

def validate_manifest(value,*,max_entries=60):
    if not isinstance(value,dict) or value.get('channel')!='latest':raise ValueError('Invalid update channel')
    rows=value.get('releases')
    if not isinstance(rows,list) or not 1<=len(rows)<=max_entries:raise ValueError('Invalid release history')
    cleaned=[];seen=set()
    for row in rows:
        if not isinstance(row,dict) or version_key(row.get('version')) is None or row['version'] in seen or row.get('severity') not in SEVERITIES:raise ValueError('Invalid release')
        date.fromisoformat(row['date']);changes=row.get('changes')
        if not isinstance(changes,list) or not 1<=len(changes)<=20 or any(not isinstance(text,str) or not 1<=len(text)<=500 for text in changes):raise ValueError('Invalid release notes')
        seen.add(row['version']);cleaned.append({key:row[key] for key in ('version','date','severity','changes')})
        if 'title' in row:
            if not isinstance(row['title'],str) or not 1<=len(row['title'].strip())<=100:raise ValueError('Invalid update title')
            cleaned[-1]['title']=row['title'].strip()
    cleaned.sort(key=lambda row:version_key(row['version']),reverse=True)
    return {'channel':'latest','releases':cleaned}

def bundled_manifest():
    return validate_manifest(json.loads(Path(__file__).with_name('release_notes.json').read_text(encoding='utf-8')),max_entries=1000)

class ReleaseUpdates:
    def __init__(self,config,*,clock=time.monotonic):
        self.config=config;self.clock=clock;self.lock=threading.Lock();self.busy=False
        self.installed=os.environ.get('STORIESONHAND_VERSION','development')
        self.local=bundled_manifest();self.manifest=None;self.error=False;self.checked_at=None;self.last_attempt=None;self.last_success=None

    def fetch(self):
        with requests.Session() as client:
            client.trust_env=False
            with client.get(FEED,headers={'Accept':'application/json','Accept-Encoding':'identity','User-Agent':'Stories on Hand update check'},timeout=(3,5),allow_redirects=False,stream=True) as response:
                if response.status_code!=200:raise ValueError('Update information unavailable')
                if response.headers.get('Content-Encoding','identity').strip().lower() not in ('','identity'):raise ValueError('Unexpected update encoding')
                parts=[];size=0;deadline=time.monotonic()+10
                while True:
                    if time.monotonic()>deadline:raise TimeoutError('Update check took too long')
                    # One underlying read per iteration lets the deadline stop a
                    # peer that continuously trickles bytes below the read timeout.
                    part=response.raw.read1(8192,decode_content=False)
                    if not part:break
                    size+=len(part)
                    if size>MAXIMUM:raise ValueError('Update information too large')
                    parts.append(part)
                return validate_manifest(json.loads(b''.join(parts)))

    def check(self):
        try:
            manifest=self.fetch()
            with self.lock:self.manifest=manifest;self.error=False;self.last_success=self.clock();self.checked_at=datetime.now(timezone.utc).isoformat()
        except Exception:
            # Never return network exceptions, proxy details or response bodies.
            with self.lock:self.error=True
        finally:
            with self.lock:self.busy=False

    def snapshot(self):
        with self.lock:
            manifest=self.manifest;busy=self.busy;error=self.error;checked=self.checked_at
        installed=version_key(self.installed);rows=(manifest or self.local)['releases']
        known=[row for row in self.local['releases'] if version_key(row['version'])<=installed] if installed else []
        result={'installed':self.installed if installed else 'development','channel':'latest','status':'checking' if busy else 'unknown','severity':None,'latest':None,'checkedAt':checked,'checking':busy,'checkFailed':error,'changes':[],'history':known}
        if manifest and installed:
            latest=rows[0];key=version_key(latest['version']);changes=[row for row in rows if version_key(row['version'])>installed]
            result.update(latest=latest['version'],changes=changes,status='update' if key>installed else 'current' if key==installed else 'ahead')
            if changes:result['severity']=max((row['severity'] for row in changes),key=SEVERITIES.get)
            elif error:result['status']='unknown'
        return result

    def status(self,*,refresh=False):
        now=self.clock()
        with self.lock:
            due=self.last_success is None or now-self.last_success>=21600
            cooled=self.last_attempt is None or now-self.last_attempt>=(10 if refresh else 60)
            enabled=refresh or not (self.config.get('disable_background') or self.config.get('testing'))
            if enabled and version_key(self.installed) and not self.busy and cooled and (due or refresh):
                self.busy=True;self.last_attempt=now
                threading.Thread(target=self.check,name='storiesonhand-update-check',daemon=True).start()
        return self.snapshot()

def register(app,config,authenticated):
    manager=ReleaseUpdates(config);app.extensions['updates']=manager
    @app.get('/api/updates')
    @authenticated
    def updates():return jsonify(manager.status(refresh=request.args.get('refresh')=='1'))
