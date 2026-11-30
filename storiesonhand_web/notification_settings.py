"""Encrypted, write-only notification credentials and administrator-owned servers."""
from pathlib import Path
from urllib.parse import urlsplit
import base64,hashlib,json,os,re,threading,time,uuid
from cryptography.fernet import Fernet
from storiesonhand_core.notifications import CATEGORIES

# Field tuples are (key, label, secret, optional). Personal channels cannot
# introduce arbitrary HTTP destinations into the server's trusted network.
FIELDS={
 'email':[('address','Email address',False,False)],
 'discord':[('url','Discord webhook URL',True,False)],
 'slack':[('url','Slack webhook URL',True,False)],
 'telegram':[('token','Bot token',True,False),('chat_id','Chat ID',True,False)],
 'pushover':[('token','Application token',True,False),('recipient','User key',True,False)],
 'pushbullet':[('token','Access token',True,False)],
 'ntfy':[('serverId','Server',False,False),('topic','Topic',True,False),('token','Access token',True,True)],
 'gotify':[('serverId','Server',False,False),('token','Application token',True,False)],
 'webhook':[('url','HTTPS webhook URL',True,False),('token','Bearer token',True,True)],
}
LABELS={'email':'Email','discord':'Discord','slack':'Slack','telegram':'Telegram','pushover':'Pushover','pushbullet':'Pushbullet','ntfy':'ntfy','gotify':'Gotify','webhook':'Webhook'}


def https_url(value):
    if not isinstance(value,str) or not 8<=len(value)<=2000 or any(ord(c)<33 or ord(c)==127 for c in value):raise ValueError('Enter a complete HTTPS address.')
    try:
        parsed=urlsplit(value)
        if parsed.scheme!='https' or not parsed.hostname or parsed.username or parsed.password or parsed.fragment:raise ValueError()
        parsed.port
    except ValueError:raise ValueError('Use HTTPS without embedded credentials or fragments.') from None
    return value.rstrip('/')


class NotificationSettings:
    def __init__(self,config):
        self.config=config;self.path=Path(config.get('data_dir','/data'))/'notifications.enc';self.lock=threading.RLock()
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0storiesonhand-notifications-v1').encode()).digest()))
        self.value={'channels':{},'servers':{},'smtp':{}}
        if self.path.exists():self.value=json.loads(self.cipher.decrypt(self.path.read_bytes()))

    def persist(self,value):
        pending=self.path.with_suffix('.pending');encrypted=self.cipher.encrypt(json.dumps(value).encode())
        fd=os.open(pending,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
        try:
            with os.fdopen(fd,'wb') as handle:handle.write(encrypted);handle.flush();os.fsync(handle.fileno())
            os.chmod(pending,0o600);os.replace(pending,self.path)
            self.value=value
        finally:pending.unlink(missing_ok=True)

    def describe(self,principal,administration=False):
        if administration and not principal.is_admin:raise PermissionError('Only administrators manage notification servers.')
        owner=0 if administration else principal.id
        with self.lock:
            channels=[]
            for identity,value in self.value['channels'].items():
                if value['owner']!=owner:continue
                fields=[{'key':key,'label':label,'secret':secret,'optional':optional,'value':'' if secret else value.get(key,''),'configured':bool(value.get(key))}
                        for key,label,secret,optional in FIELDS[value['kind']]]
                channels.append({'id':identity,'kind':value['kind'],'name':value['name'],'enabled':value['enabled'],'events':value['events'],
                                 'verified':value.get('verified',False) if value['kind']=='email' else True,'fields':fields})
            servers=[{'id':identity,'kind':v['kind'],'name':v['name'],**({'url':v['url']} if administration else {})} for identity,v in self.value['servers'].items()]
            result={'channels':channels,'servers':[{'id':'ntfy-public','kind':'ntfy','name':'ntfy.sh'},*servers],
                    'kinds':{k:{'name':LABELS[k],'fields':[{'key':key,'label':label,'secret':secret,'optional':optional} for key,label,secret,optional in fields]} for k,fields in FIELDS.items() if k!='webhook' or principal.is_admin},
                    'categories':sorted(CATEGORIES),'emailAvailable':bool(self.value['smtp'].get('host'))}
            if administration:result['smtp']={k:('' if k=='password' else v) for k,v in self.value['smtp'].items()}|{'passwordConfigured':bool(self.value['smtp'].get('password'))}
            return result

    def save_channel(self,principal,body,administration=False):
        if administration and not principal.is_admin:raise PermissionError()
        if not isinstance(body,dict) or set(body)-{'id','kind','name','enabled','events','fields'}:raise ValueError('Check the notification channel fields.')
        owner=0 if administration else principal.id;identity=body.get('id') or uuid.uuid4().hex
        if not isinstance(identity,str) or not re.fullmatch('[a-f0-9]{32}',identity):raise ValueError('Choose a channel identifier.')
        kind=body.get('kind');fields=body.get('fields',{})
        if kind not in FIELDS or not isinstance(fields,dict) or set(fields)-{r[0] for r in FIELDS[kind]}:raise ValueError('Choose a supported notification channel.')
        if kind=='webhook' and not principal.is_admin:raise PermissionError('Custom webhooks require administrator access.')
        name=body.get('name',LABELS[kind]);enabled=body.get('enabled',False);events=body.get('events',[])
        if not isinstance(name,str) or not 1<=len(name.strip())<=80 or type(enabled) is not bool or not isinstance(events,list) or not set(events)<=CATEGORIES:raise ValueError('Choose a channel name, events and enabled state.')
        with self.lock:
            old=self.value['channels'].get(identity)
            if old and (old['owner']!=owner or old['kind']!=kind):raise PermissionError('This channel belongs to a different scope.')
            if not old and sum(c['owner']==owner for c in self.value['channels'].values())>=12:raise ValueError('Use at most twelve channels.')
            value={'owner':owner,'kind':kind,'name':name.strip(),'enabled':enabled,'events':sorted(set(events)),'revision':uuid.uuid4().hex,'created':time.time()}
            for key,label,secret,optional in FIELDS[kind]:
                text=fields.get(key,'')
                if not isinstance(text,str) or len(text)>2000 or any(c in text for c in '\r\n\0'):raise ValueError('A channel field is invalid.')
                if secret and not text and old:text=old.get(key,'')
                if not secret and key not in fields and old:text=old.get(key,'')
                if not optional and not text:raise ValueError('Complete the required channel fields.')
                value[key]=text.strip()
            if kind in ('discord','slack','webhook'):
                value['url']=https_url(value['url']);parsed=urlsplit(value['url'])
                if kind=='discord' and (parsed.hostname not in ('discord.com','discordapp.com') or parsed.port not in (None,443) or not re.fullmatch(r'/api(?:/v\d{1,2})?/webhooks/\d+/[A-Za-z0-9_.-]+',parsed.path) or parsed.query):raise ValueError('Use a Discord incoming webhook URL.')
                if kind=='slack' and (parsed.hostname!='hooks.slack.com' or parsed.port not in (None,443) or not parsed.path.startswith('/services/') or parsed.query):raise ValueError('Use a Slack incoming webhook URL.')
                if kind=='webhook' and old and old.get('url')!=value['url'] and old.get('token') and not fields.get('token'):raise ValueError('Enter the bearer token again when changing a webhook destination.')
            if kind in ('ntfy','gotify'):
                self.server(value)  # validates an approved server
                if old and old.get('serverId')!=value['serverId'] and old.get('token') and not fields.get('token'):raise ValueError('Enter the token again when changing servers.')
                if kind=='ntfy' and not re.fullmatch('[A-Za-z0-9_-]{1,128}',value['topic']):raise ValueError('Use a topic made of letters, numbers, underscores or hyphens.')
            if kind=='email':
                if not re.fullmatch(r'[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+',value['address']) or len(value['address'])>254:raise ValueError('Enter a valid email address.')
                value['verified']=bool(old and old.get('verified') and old.get('address')==value['address'])
                if enabled and not value['verified']:raise ValueError('Verify this email address before enabling delivery.')
            if kind=='telegram' and (not re.fullmatch(r'\d{5,16}:[A-Za-z0-9_-]{20,100}',value['token']) or not re.fullmatch(r'-?\d{1,20}|@[A-Za-z0-9_]{3,64}',value['chat_id'])):raise ValueError('Check the Telegram bot token and chat ID.')
            updated=json.loads(json.dumps(self.value));updated['channels'][identity]=value;self.persist(updated)
        return identity

    def server(self,channel):
        identity=channel.get('serverId')
        if identity=='ntfy-public' and channel['kind']=='ntfy':return {'kind':'ntfy','url':'https://ntfy.sh'}
        server=self.value['servers'].get(identity)
        if not server or server['kind']!=channel['kind']:raise ValueError('Choose an administrator-approved notification server.')
        return server

    def save_server(self,principal,body):
        if not principal.is_admin:raise PermissionError()
        if not isinstance(body,dict) or set(body)-{'kind','name','url'} or body.get('kind') not in ('ntfy','gotify'):raise ValueError('Choose ntfy or Gotify.')
        name=body.get('name','')
        if not isinstance(name,str) or not 1<=len(name.strip())<=80:raise ValueError('Name this notification server.')
        url=https_url(body.get('url'))
        if urlsplit(url).query:raise ValueError('Use a server address without query credentials.')
        with self.lock:
            if len(self.value['servers'])>=12:raise ValueError('Use at most twelve notification servers.')
            identity=uuid.uuid4().hex;updated=json.loads(json.dumps(self.value));updated['servers'][identity]={'name':name.strip(),'kind':body['kind'],'url':url};self.persist(updated)
        return identity

    def save_smtp(self,principal,body):
        if not principal.is_admin:raise PermissionError()
        if not isinstance(body,dict) or set(body)-{'host','port','mode','username','password','from_address'}:raise ValueError('Check the email server fields.')
        current=self.value['smtp'];value=dict(body)
        if not isinstance(value.get('host'),str) or not re.fullmatch('[A-Za-z0-9.-]{1,253}',value['host']) or type(value.get('port')) is not int or not 1<=value['port']<=65535 or value.get('mode') not in ('starttls','tls'):raise ValueError('Enter a mail host, port and encrypted connection type.')
        for key in ('username','password','from_address'):
            if not isinstance(value.get(key,''),str) or len(value.get(key,''))>2000 or any(c in value.get(key,'') for c in '\r\n\0'):raise ValueError('An email field is invalid.')
        if not re.fullmatch(r'[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+',value.get('from_address','')):raise ValueError('Enter the From email address.')
        same=all(value.get(k)==current.get(k) for k in ('host','port','mode','username'))
        if not value.get('password') and current.get('password'):
            if not same:raise ValueError('Enter the password again when changing the mail connection.')
            value['password']=current['password']
        if value.get('username') and not value.get('password'):raise ValueError('Enter the mail account password.')
        with self.lock:
            updated=json.loads(json.dumps(self.value));updated['smtp']=value;self.persist(updated)

    def delete(self,principal,identity,administration=False):
        if administration and not principal.is_admin:raise PermissionError()
        owner=0 if administration else principal.id
        with self.lock:
            value=self.value['channels'].get(identity)
            if not value or value['owner']!=owner:raise PermissionError('This channel belongs to another account.')
            updated=json.loads(json.dumps(self.value));del updated['channels'][identity];self.persist(updated)

    def delete_server(self,principal,identity):
        if not principal.is_admin:raise PermissionError()
        with self.lock:
            if identity not in self.value['servers']:raise ValueError('Choose a saved server.')
            if any(c.get('serverId')==identity for c in self.value['channels'].values()):raise ValueError('Remove the channels using this server first.')
            updated=json.loads(json.dumps(self.value));del updated['servers'][identity];self.persist(updated)
