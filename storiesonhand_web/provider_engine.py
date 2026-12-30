"""Local indexer engine. Only typed admin operations are exposed through Flask."""
import atexit
import hashlib
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import threading
import time
from xml.etree import ElementTree
import requests
from flask import jsonify, request

ROOT='http://127.0.0.1:18696'
BIN='/opt/indexer/Prowlarr'

def code(row):
    return hashlib.sha256(repr((row['implementation'],row['definitionName'],row['name'])).encode()).hexdigest()[:24]

class ProviderError(ValueError):
    pass


def provider_failure(response):
    # Provider errors can include URLs, credentials or raw HTML. Only send
    # fixed messages, never the upstream body or the request, to the UI.
    status = response.status_code
    detail = response.content[:16384].lower()
    def mentions(*terms):
        return any(term in detail for term in terms)
    if status == 429 or mentions(b'rate limit', b'too many requests', b'query limit'):
        return 'Provider request limit reached. Wait for the limit to reset before testing again.'
    if mentions(b'captcha', b'cloudflare', b'challenge', b'two-factor', b'2fa'):
        return 'Sign in on the provider site and complete its security check. Update any required session fields here, then test again.'
    if status in (401,403) or mentions(b'credentials', b'unauthorized', b'invalid api', b'login failed', b'authentication failed', b'cookie'):
        return 'Access denied. Verify your provider login and permissions, then update the required credentials and test again.'
    if status in (408,504) or mentions(b'timed out', b'timeout'):
        return 'Provider timed out. Check its address and availability before testing again.'
    if status in (400,422):
        return 'Check the provider address, required fields and advanced options, then test again.'
    return 'Provider unavailable. Check the catalog and provider address before retrying.'


class Engine:
    def __init__(self,config):
        self.config=config
        self.path=Path(config['data_dir'])/'indexer-engine'
        self.lock=threading.RLock()
        self.proc=None
        self.schemas={}
        self.secret=None
        self.refreshed=0
        self.loading=False
        self.error=False
        atexit.register(self.stop)
        if self.path.is_dir():self.start()

    def stop(self):
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:self.proc.wait(8)
            except subprocess.TimeoutExpired:self.proc.kill()

    def start(self):
        with self.lock:
            if self.loading or (self.proc and self.proc.poll() is None and self.schemas and not self.error):return
            self.loading=True
            self.error=False
            threading.Thread(target=self.boot,daemon=True).start()

    def boot(self):
        try:
            self.path.mkdir(mode=0o700,exist_ok=True)
            if self.path.is_symlink():raise ValueError()
            xml=self.path/'config.xml'
            if not xml.exists():
                key=secrets.token_hex(16)
                with xml.open('x') as stream:
                    os.fchmod(stream.fileno(),0o600)
                    stream.write(f'<Config><BindAddress>127.0.0.1</BindAddress><Port>18696</Port><ApiKey>{key}</ApiKey><AuthenticationMethod>Basic</AuthenticationMethod><AuthenticationRequired>Enabled</AuthenticationRequired><AnalyticsEnabled>False</AnalyticsEnabled><LaunchBrowser>False</LaunchBrowser><UpdateAutomatically>False</UpdateAutomatically></Config>')
            root=ElementTree.parse(xml)
            if root.findtext('BindAddress')!='127.0.0.1' or root.findtext('Port')!='18696':raise ValueError()
            self.secret=root.findtext('ApiKey')
            if not self.secret:raise ValueError()
            local=Path('/legacy/prowlarr/Definitions')
            target=self.path/'Definitions'
            if not target.exists() and local.is_dir():
                target.mkdir(mode=0o700)
                for f in local.glob('*.yml'):
                    if not f.is_symlink() and f.is_file() and f.stat().st_size<2000000:shutil.copyfile(f,target/f.name)
            if not self.proc or self.proc.poll() is not None:
                self.proc=subprocess.Popen([BIN,'-nobrowser','-data='+str(self.path)],cwd='/opt/indexer',
                    stdout=subprocess.DEVNULL,stderr=subprocess.STDOUT,umask=0o077,
                    env={'HOME':'/tmp','PATH':'/usr/local/bin:/usr/bin:/bin','LANG':'C.UTF-8','DOTNET_PROCESSOR_COUNT':'2'})
            for _ in range(35):
                if self.proc.poll()!=None:break
                try:
                    self.refresh()
                    return
                except ValueError:time.sleep(1)
            self.error=True
        except Exception:self.error=True
        finally:self.loading=False

    def call(self,path,method='GET',body=None):
        if not self.secret or not self.proc or self.proc.poll() is not None:raise ValueError('Start the provider catalog first.')
        try:
            with requests.Session() as session:
                session.trust_env=False
                r=session.request(method,ROOT+'/api/v1/indexer'+path,json=body,headers={'X-Api-Key':self.secret},
                                  timeout=(2,30),allow_redirects=False)
                if not 200<=r.status_code<300:
                    raise ProviderError(provider_failure(r))
                return r.json() if r.content else {}
        except ProviderError:
            raise
        except requests.Timeout:
            raise ProviderError('Catalog timed out. Check saved indexers before retrying a change.') from None
        except (requests.RequestException, ValueError):
            raise ProviderError('Catalog unavailable. Reload saved indexers before retrying a change.') from None

    def configured(self):
        items=self.call('')
        self.config['_builtin']={'url':ROOT,'api_key':self.secret} if any(i.get('enable') for i in items) else None
        return [dict(id=i['id'],name=i['name'],protocol=i['protocol'],enabled=i['enable']) for i in items]

    def refresh(self):
        schemas=self.call('/schema')
        if not schemas:raise ValueError()
        self.configured()
        self.schemas={code(r):r for r in schemas}
        self.refreshed=time.monotonic()

    def schema(self,key):
        if key.startswith('saved-') and key[6:].isdigit():return self.call('/'+str(int(key[6:])))
        if key not in self.schemas:raise ValueError('Choose an indexer from the catalog.')
        return self.schemas[key]

def migration_options(engine,connector):
    from .release_feed import bounded_get
    import copy
    records=bounded_get(connector,'/api/v1/indexer',json_body=True)
    if not isinstance(records,list):raise ProviderError('Invalid provider list.')
    existing={item['name'].strip().casefold() for item in engine.configured()}
    result={}
    for entry in records[:500]:
        if not isinstance(entry,dict) or type(entry.get('id')) is not int:continue
        name=entry.get('name')
        if not isinstance(name,str) or not 1<=len(name.strip())<=100:continue
        fields={f['name']:f.get('value') for f in (entry.get('fields') or []) if isinstance(f,dict) and isinstance(f.get('name'),str)}
        matches=[s for s in engine.schemas.values() if s['implementation']==entry.get('implementation')
                 and s.get('definitionName')==entry.get('definitionName') and s.get('protocol')==entry.get('protocol')
                 and next((f.get('value') for f in s['fields'] if f['name']=='definitionFile'),None)==fields.get('definitionFile')]
        reason=''
        row=None
        if name.strip().casefold() in existing:reason='Already in the catalog'
        elif len(matches)!=1:reason='Choose a matching provider manually'
        else:
            row=copy.deepcopy(matches[0])
            priority=entry.get('priority')
            row.update(name=name.strip(),enable=False,appProfileId=1,priority=priority if type(priority) is int and 1<=priority<=50 else 25)
            for field in row['fields']:
                key=field['name']
                if key=='definitionFile' or field.get('type')=='info':continue
                value=fields.get(key)
                if isinstance(value,str) and value and set(value.strip())<=set('*•●'):reason='Re-enter hidden credentials in the catalog'
                if value is not None:field['value']=value
        result[entry['id']]=(name,reason,row)
    return result


def register(app,config,admin):
    engine=Engine(config)

    @app.errorhandler(ProviderError)
    def provider_error(error):
        return jsonify(message=str(error)), 422

    @app.get('/api/admin/provider-catalog')
    @admin
    def catalog():
        if not engine.error:engine.start()
        if engine.loading or engine.error:
            return jsonify(loading=engine.loading,failed=engine.error,providers=[],configured=[])
        if time.monotonic()-engine.refreshed>3600:engine.refresh()
        return jsonify(loading=False,failed=False,providers=[dict(key=k,name=r['name'],language=r.get('language'),protocol=r['protocol'],privacy=r.get('privacy'))
            for k,r in engine.schemas.items()],configured=engine.configured())

    @app.get('/api/admin/provider-catalog/<key>')
    @admin
    def form(key):
        row=engine.schema(key)
        fields=[]
        for f in row['fields']:
            name=f['name']
            if name=='definitionFile' or f['type']=='info' or f.get('hidden')=='hidden':continue
            secret=f['type']=='cardigannCaptcha' or f.get('privacy','normal')!='normal' or f['type']=='password' or any(x in name.lower() for x in ('password','cookie','token','passkey','apikey','secret','username','email','captcha','totp','2fa'))
            options=[dict(value=x['value'],label=x.get('name',str(x['value']))) for x in f.get('selectOptions') or []]
            if name=='baseUrl' and row.get('indexerUrls'):options=[dict(value=x,label=x) for x in row['indexerUrls']]
            fields.append(dict(name=name,label=f.get('label') or name,advanced=bool(f.get('advanced')),kind='password' if secret else f['type'],
              challenge='captcha' in (name+f['type']).lower(),options=[] if secret else options,value=None if secret or key.startswith('saved-') and name!='baseUrl' and f['type']=='textbox' else f.get('value')))
        return jsonify(name=row['name'],enabled=row.get('enable') if row.get('id') else True,priority=row.get('priority',25),fields=fields)

    @app.post('/api/admin/provider-catalog/<key>/<action>')
    @admin
    def update(key,action):
        import copy
        with engine.lock:
            row=copy.deepcopy(engine.schema(key))
            saved=key.startswith('saved-')
            path='/'+str(row['id']) if saved else ''
            if action=='remove' and saved:
                engine.call(path,'DELETE')
            else:
                body=request.json
                if action not in ('save','test') or not isinstance(body,dict) or not isinstance(body.get('values'),dict):raise ValueError('Invalid provider settings.')
                if type(body.get('priority'))!=int or not 1<=body['priority']<=50:raise ValueError('Priority must be between 1 and 50.')
                if not isinstance(body.get('name'),str) or not 1<=len(body['name'].strip())<=100:raise ValueError('Choose a name.')
                if not saved:row['appProfileId']=1
                row.update(name=body['name'].strip(),enable=body.get('enabled') is True,priority=body['priority'])
                for f in row['fields']:
                    k=f['name']
                    if k=='definitionFile' or k not in body['values']:continue
                    v=body['values'][k]
                    if saved and v=='':continue
                    if not isinstance(v,(str,int,float,bool,list)):raise ValueError('Check provider fields.')
                    f['value']=v
                if action=='test' or row['enable']:engine.call('/test','POST',row)
                if action=='save':engine.call(path,'PUT' if saved else 'POST',row)
            if action != 'test':
                try:
                    engine.configured()
                except ProviderError:
                    return jsonify(ok=True,message='Change saved. Reload the catalog to verify the new list.')
            return jsonify(ok=True,message={'test':'Indexer test passed.','save':'Indexer saved.','remove':'Indexer removed.'}[action])

    @app.post('/api/admin/provider-migration')
    @admin
    def migrate():
        from .services import ServiceError
        connector=config.get('indexer_connector')
        if not connector:raise ProviderError('No saved Prowlarr connection.')
        if not engine.schemas:raise ProviderError('Wait for the built-in catalog to load.')
        body=request.get_json()
        if not isinstance(body,dict):raise ProviderError('Choose a provider to import.')
        with engine.lock:
            try:options=migration_options(engine,connector)
            except ServiceError:raise ProviderError('Check the saved Prowlarr connection.') from None
            if not body:
                return jsonify(items=[dict(id=k,name=n,reason=r) for k,(n,r,_) in options.items()],message='Review providers below.')
            ident=body.get('id')
            if type(ident) is not int or ident not in options:raise ProviderError('Refresh the provider list.')
            name,reason,row=options[ident]
            if reason or name!=body.get('name'):raise ProviderError(reason or 'Provider changed. Refresh the list.')
            engine.call('','POST',row)
            return jsonify(ok=True,message='Imported disabled. Review credentials, restrictions and feed settings before enabling.')

    @app.post('/api/admin/provider-retry')
    @admin
    def retry():
        engine.start()
        return jsonify(ok=True)
