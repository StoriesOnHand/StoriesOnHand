"""Validated private instance preferences and explicitly trusted proxy boundaries."""
import base64, hashlib, ipaddress, json, os, re, threading
from pathlib import Path
from urllib.parse import urlsplit,quote
from cryptography.fernet import Fernet
from werkzeug.middleware.proxy_fix import ProxyFix

DEFAULTS = {'name':'Stories on Hand','welcome':'Your next story starts here.',
            'metadataLanguage':'en-US','metadataRegion':'US','cacheSeconds':600,
            'connectTimeout':3,'readTimeout':8,'proxyHops':0,'trustedProxyCidrs':[],
            'outboundProxy':{'url':'','username':'','password':''}}


def transport(config):
    value=config.get('instance_settings',{});proxy=value.get('outboundProxy',{})
    proxies={}
    if proxy.get('url'):
        parsed=urlsplit(proxy['url']);authority=parsed.netloc
        if proxy.get('username'):authority=quote(proxy['username'],safe='')+':'+quote(proxy.get('password',''),safe='')+'@'+authority
        proxy_url=parsed.scheme+'://'+authority;proxies={'http':proxy_url,'https':proxy_url}
    return {'timeout':(value.get('connectTimeout',3),value.get('readTimeout',8)),'proxies':proxies}


class InstanceSettings:
    def __init__(self, config):
        self.config=config;self.lock=threading.RLock()
        self.path=Path(config.get('data_dir','/data'))/'instance.enc'
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0stories-instance-v1').encode()).digest()))
        self.value=self.validate(json.loads(self.cipher.decrypt(self.path.read_bytes()))) if self.path.exists() else dict(DEFAULTS)
        config['instance_settings']=self.value

    @staticmethod
    def validate(body):
        if not isinstance(body,dict) or set(body)-set(DEFAULTS):raise ValueError('Check the instance settings fields.')
        value=dict(DEFAULTS,**body)
        for field,limit in (('name',60),('welcome',240)):
            if not isinstance(value[field],str) or not 1<=len(value[field].strip())<=limit or any(ord(c)<32 for c in value[field]):raise ValueError('Use a short plain-text instance name and welcome message.')
            value[field]=value[field].strip()
        if not isinstance(value['metadataLanguage'],str) or not re.fullmatch(r'[a-z]{2}(?:-[A-Z]{2})?',value['metadataLanguage']):raise ValueError('Use a catalog language such as en-US.')
        if not isinstance(value['metadataRegion'],str) or not re.fullmatch(r'[A-Z]{2}',value['metadataRegion']):raise ValueError('Use a two-letter catalog region.')
        for key,low,high in (('cacheSeconds',60,86400),('connectTimeout',1,5),('readTimeout',3,20),('proxyHops',0,2)):
            if type(value[key]) is not int or not low<=value[key]<=high:raise ValueError('Choose a bounded value for '+key+'.')
        cidrs=value['trustedProxyCidrs']
        if not isinstance(cidrs,list) or len(cidrs)>12 or any(not isinstance(c,str) or len(c)>60 for c in cidrs):raise ValueError('Choose up to twelve trusted proxy networks.')
        try:value['trustedProxyCidrs']=[str(ipaddress.ip_network(c,strict=False)) for c in cidrs]
        except ValueError:raise ValueError('Use explicit IP network ranges for trusted proxies.') from None
        if any(ipaddress.ip_network(c).prefixlen==0 for c in value['trustedProxyCidrs']):raise ValueError('Do not trust the entire Internet as a proxy.')
        if value['proxyHops'] and not value['trustedProxyCidrs']:raise ValueError('List the trusted proxy networks before enabling forwarded headers.')
        proxy=value['outboundProxy']
        if not isinstance(proxy,dict) or set(proxy)-{'url','username','password'}:raise ValueError('Check the catalog proxy fields.')
        proxy={key:proxy.get(key,'') for key in ('url','username','password')}
        if any(not isinstance(v,str) or len(v)>1000 or any(ord(c)<32 or ord(c)==127 for c in v) for v in proxy.values()):raise ValueError('The catalog proxy fields are invalid.')
        if proxy['url']:
            try:
                parsed=urlsplit(proxy['url']);parsed.port
                if any(c.isspace() for c in proxy['url']) or parsed.scheme not in ('http','https') or not parsed.hostname or parsed.username or parsed.password or parsed.path not in ('','/') or parsed.query or parsed.fragment:raise ValueError()
            except ValueError:raise ValueError('Use an HTTP(S) proxy server without embedded credentials.') from None
            proxy['url']=proxy['url'].rstrip('/')
        elif proxy['username'] or proxy['password']:raise ValueError('Configure the proxy server before its credentials.')
        value['outboundProxy']=proxy
        return value

    def save(self, principal, body):
        if not principal.is_admin:raise PermissionError('Only administrators can change instance settings.')
        with self.lock:
            if isinstance(body,dict) and isinstance(body.get('outboundProxy'),dict):
                body=json.loads(json.dumps(body));proxy=body['outboundProxy'];old=self.value['outboundProxy']
                if proxy.get('url') and not proxy.get('password') and old.get('password'):
                    if proxy.get('url','').rstrip('/')!=old['url'] or proxy.get('username','')!=old['username']:raise ValueError('Enter the proxy password again when changing the server or username.')
                    proxy['password']=old['password']
            value=self.validate(body)
            pending=self.path.with_suffix('.pending');fd=os.open(pending,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
            try:
                with os.fdopen(fd,'wb') as output:output.write(self.cipher.encrypt(json.dumps(value).encode()));output.flush();os.fsync(output.fileno())
                os.chmod(pending,0o600);os.replace(pending,self.path)
            finally:pending.unlink(missing_ok=True)
            self.value=value;self.config['instance_settings']=value
        return self.describe()

    def describe(self):
        value=json.loads(json.dumps(self.value));proxy=value['outboundProxy']
        proxy['passwordConfigured']=bool(proxy['password']);proxy['password']=''
        return value

    def proxies(self):
        proxy=self.value['outboundProxy']
        if not proxy['url']:return {}
        parsed=urlsplit(proxy['url']);authority=parsed.netloc
        if proxy['username']:authority=quote(proxy['username'],safe='')+':'+quote(proxy['password'],safe='')+'@'+authority
        url=parsed.scheme+'://'+authority
        return {'http':url,'https':url}

    def public(self):return {key:self.value[key] for key in ('name','welcome')}

    def middleware(self, application):
        def dispatch(environ,start_response):
            value=self.value;trusted=False
            try:
                peer=ipaddress.ip_address(environ.get('REMOTE_ADDR',''))
                trusted=any(peer in ipaddress.ip_network(c) for c in value['trustedProxyCidrs'])
            except ValueError:pass
            if value['proxyHops'] and trusted:
                return ProxyFix(application,x_for=value['proxyHops'],x_proto=value['proxyHops'],x_host=0,x_port=0,x_prefix=0)(environ,start_response)
            return application(environ,start_response)
        return dispatch
