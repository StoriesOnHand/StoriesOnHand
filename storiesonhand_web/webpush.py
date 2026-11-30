"""Encrypted owner-bound Web Push subscriptions and bounded standards-based delivery.

Encryption and VAPID use pywebpush (RFC 8291/8292 and RFC 8188); no custom crypto.
Endpoints are capability URLs: never return them, log them or accept arbitrary hosts.
"""
import base64,hashlib,json,os,re,threading,time,uuid
from pathlib import Path
from urllib.parse import urlsplit
import requests
from cryptography.fernet import Fernet
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.hazmat.primitives.serialization import Encoding,PublicFormat
from flask import jsonify,request,send_file


def encode(value):return base64.urlsafe_b64encode(value).rstrip(b'=').decode()


def decode(value,size):
    if not isinstance(value,str) or not re.fullmatch(r'[A-Za-z0-9_-]{1,200}',value):raise ValueError('The browser supplied an invalid push key.')
    try:raw=base64.urlsafe_b64decode(value+'='*((-len(value))%4))
    except ValueError:raise ValueError('The browser supplied an invalid push key.') from None
    if len(raw)!=size:raise ValueError('The browser supplied an invalid push key.')
    return raw


def subscription(body):
    if not isinstance(body,dict) or set(body)-{'endpoint','expirationTime','keys'}:raise ValueError('Use the subscription created by your browser.')
    endpoint=body.get('endpoint')
    if not isinstance(endpoint,str) or not 20<=len(endpoint)<=4096 or any(ord(c)<33 or ord(c)==127 for c in endpoint):raise ValueError('The push endpoint is invalid.')
    try:
        parsed=urlsplit(endpoint);host=parsed.hostname or ''
        allowed=(host in ('fcm.googleapis.com','updates.push.services.mozilla.com','web.push.apple.com')
                 or host.endswith('.push.services.mozilla.com') or host.endswith('.notify.windows.com') or host.endswith('.wns.windows.com'))
        if not allowed or parsed.scheme!='https' or parsed.port not in (None,443) or parsed.username or parsed.password or parsed.fragment or not parsed.path.startswith('/'):raise ValueError()
    except ValueError:raise ValueError('Use a supported browser push service over HTTPS.') from None
    keys=body.get('keys')
    if not isinstance(keys,dict) or set(keys)!={'p256dh','auth'}:raise ValueError('The browser subscription is missing its encryption keys.')
    public=decode(keys['p256dh'],65);decode(keys['auth'],16)
    try:ec.EllipticCurvePublicKey.from_encoded_point(ec.SECP256R1(),public)
    except ValueError:raise ValueError('The browser supplied an invalid public key.') from None
    return {'endpoint':endpoint,'keys':dict(keys)}


class NoRedirectSession(requests.Session):
    def request(self,*args,**kwargs):
        kwargs['allow_redirects']=False
        return super().request(*args,**kwargs)


class BrowserPush:
    def __init__(self,config):
        self.config=config;self.lock=threading.RLock();self.path=Path(config.get('data_dir','/data'))/'browser-push.enc'
        self.cursor=0
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0stories-webpush-v1').encode()).digest()))
        self.value=json.loads(self.cipher.decrypt(self.path.read_bytes())) if self.path.exists() else {'subscriptions':{}}

    def persist(self,value):
        pending=self.path.with_suffix('.pending');fd=os.open(pending,os.O_WRONLY|os.O_CREAT|os.O_TRUNC,0o600)
        try:
            with os.fdopen(fd,'wb') as output:output.write(self.cipher.encrypt(json.dumps(value).encode()));output.flush();os.fsync(output.fileno())
            os.chmod(pending,0o600);os.replace(pending,self.path)
            self.value=value
        finally:pending.unlink(missing_ok=True)

    def public_key(self):
        with self.lock:
            if 'privateKey' not in self.value:
                key=ec.generate_private_key(ec.SECP256R1());value=json.loads(json.dumps(self.value))
                value['privateKey']=encode(key.private_numbers().private_value.to_bytes(32,'big'))
                value['publicKey']=encode(key.public_key().public_bytes(Encoding.X962,PublicFormat.UncompressedPoint))
                self.persist(value)
            return self.value['publicKey']

    def describe(self,principal):
        with self.lock:
            return {'publicKey':self.public_key(),'subscriptions':[{'id':identity,'name':row['name'],'enabled':row['enabled']}
                for identity,row in self.value['subscriptions'].items() if row['owner']==principal.id],
                'privateTitles':False,'message':'Browser notifications contain a generic update. Open the signed-in inbox for private details.'}

    def save(self,principal,body):
        if not isinstance(body,dict) or set(body)-{'subscription','name'}:raise ValueError('Check the browser notification fields.')
        verified=subscription(body.get('subscription'));name=body.get('name','This browser')
        if not isinstance(name,str) or not 1<=len(name.strip())<=80 or any(ord(c)<32 for c in name):raise ValueError('Use a short name for this browser.')
        self.public_key()
        with self.lock:
            rows=self.value['subscriptions'];existing=next(((identity,row) for identity,row in rows.items() if row['subscription']['endpoint']==verified['endpoint']),None)
            if existing and existing[1]['owner']!=principal.id:raise PermissionError('This browser is linked to another account. Disable its subscription before linking another account.')
            if not existing and (sum(row['owner']==principal.id for row in rows.values())>=5 or len(rows)>=2000):raise ValueError('Remove an old browser before adding another.')
            identity=existing[0] if existing else uuid.uuid4().hex
            value=json.loads(json.dumps(self.value));value['subscriptions'][identity]={'owner':principal.id,'name':name.strip(),'subscription':verified,'enabled':True,'created':time.time(),'revision':uuid.uuid4().hex}
            self.persist(value)
        return identity

    def remove(self,principal,identity=None,endpoint=None):
        with self.lock:
            row=self.value['subscriptions'].get(identity) if identity else next((r for r in self.value['subscriptions'].values() if r['subscription']['endpoint']==endpoint),None)
            if not row:return
            if row['owner']!=principal.id:raise PermissionError('This browser subscription belongs to another account.')
            value=json.loads(json.dumps(self.value))
            value['subscriptions']={k:v for k,v in value['subscriptions'].items() if not (k==identity or endpoint and v['subscription']['endpoint']==endpoint)}
            self.persist(value)

    def enabled(self):return any(row['enabled'] for row in self.value['subscriptions'].values())

    def deliver(self,row):
        from pywebpush import webpush
        # Revalidate encrypted persisted endpoints at send time, too.
        verified=subscription(row['subscription'])
        public=self.config.get('public_url','')
        contact=public if public.startswith('https://') else 'https://localhost.invalid'
        host=urlsplit(verified['endpoint']).hostname or ''
        headers={'X-WNS-Type':'wns/raw','Content-Type':'application/octet-stream'} if host.endswith(('.notify.windows.com','.wns.windows.com')) else {}
        with NoRedirectSession() as client:
            client.trust_env=False
            response=webpush(verified,data=json.dumps({'title':'Stories on Hand','body':'You have a new private update.','url':'/notifications'}),
                vapid_private_key=self.value['privateKey'],vapid_claims={'sub':contact},timeout=8,ttl=300,
                content_encoding='aes128gcm',requests_session=client,headers=headers,verbose=False)
            if response.status_code not in (200,201,202,204):raise ValueError('Push delivery was not accepted.')

    def tick(self,db,permitted):
        with self.lock:rows=json.loads(json.dumps(self.value['subscriptions']))
        sent=0;keys=list(rows)
        if not keys:return
        offset=self.cursor%len(keys);selected=(keys[offset:]+keys[:offset])[:16];self.cursor+=len(selected)
        for identity in selected:
            row=rows[identity]
            if sent>=2:break
            if not row['enabled']:continue
            channel='webpush:'+identity
            events=db.execute('''SELECT e.*,coalesce(d.attempts,0) AS attempts FROM notification_event e
                LEFT JOIN notification_delivery d ON d.event_id=e.id AND d.channel_id=?
                WHERE e.owner_id=? AND e.created>=? AND (d.event_id IS NULL OR
                  (d.state='retry' AND d.next_attempt<=? AND d.revision=?))
                ORDER BY e.id LIMIT 2''',(channel,row['owner'],row['created'],time.time(),row['revision'])).fetchall()
            for encoded in events:
                if sent>=2:break
                event=dict(encoded)
                with self.lock:
                    current=self.value['subscriptions'].get(identity)
                    if not current or not current['enabled'] or current['revision']!=row['revision']:continue
                if not permitted(db,row['owner'],event):continue
                with db:
                    db.execute("INSERT OR IGNORE INTO notification_delivery(event_id,channel_id,revision) VALUES(?,?,?)",(event['id'],channel,row['revision']))
                    claimed=db.execute("UPDATE notification_delivery SET state='sending',attempts=attempts+1 WHERE event_id=? AND channel_id=? AND revision=? AND state IN ('queued','retry') AND next_attempt<=?",
                        (event['id'],channel,row['revision'],time.time())).rowcount
                if not claimed:continue
                state='sent';sent+=1;delay=0
                try:self.deliver(row)
                except Exception as error:
                    status=getattr(error,'status_code',None)
                    if status is None and getattr(error,'response',None) is not None:status=error.response.status_code
                    state='failed' if status else 'uncertain'
                    if (status==429 or type(status) is int and 500<=status<=599) and event['attempts']<2:
                        state='retry';delay=30*2**event['attempts']
                    if status in (404,410):
                        with self.lock:
                            value=json.loads(json.dumps(self.value))
                            if identity in value['subscriptions'] and value['subscriptions'][identity]['revision']==row['revision']:
                                value['subscriptions'][identity]['enabled']=False;self.persist(value)
                with db:db.execute('UPDATE notification_delivery SET state=?,next_attempt=? WHERE event_id=? AND channel_id=?',(state,time.time()+delay,event['id'],channel))


def register(app,db,account,authenticated,notifications):
    push=notifications.browser_push
    @app.get('/service-worker.js')
    def service_worker():
        response=send_file(Path(__file__).parent/'static'/'service-worker.js',mimetype='text/javascript')
        response.headers['Service-Worker-Allowed']='/'
        return response
    @app.get('/api/webpush')
    @authenticated
    def browser_notifications():return jsonify(push.describe(account()))
    @app.post('/api/webpush')
    @authenticated
    def save_browser_notifications():
        identity=push.save(account(),request.get_json(silent=True));notifications.start()
        return jsonify(id=identity,message='Browser notifications enabled. Private details stay in your signed-in inbox.')
    @app.delete('/api/webpush/<identity>')
    @authenticated
    def delete_browser_notifications(identity):
        push.remove(account(),identity=identity);return jsonify(ok=True)
    @app.post('/api/webpush/remove')
    @authenticated
    def remove_this_browser():
        body=request.get_json(silent=True) or {}
        if set(body)!={'endpoint'} or not isinstance(body['endpoint'],str):raise ValueError('Choose this browser subscription.')
        push.remove(account(),endpoint=body['endpoint']);return jsonify(ok=True)
    @app.post('/api/webpush/test')
    @authenticated
    def test_browser_notifications():
        body=request.get_json(silent=True) or {};identity=body.get('id');principal=account()
        with push.lock:row=push.value['subscriptions'].get(identity)
        if not row or row['owner']!=principal.id:raise PermissionError('Choose your own browser subscription.')
        with db():
            previous=db().execute('SELECT last_test FROM notification_test_rate WHERE owner_id=?',(principal.id,)).fetchone()
            if previous and previous[0]>time.time()-60:raise ValueError('Wait one minute between test messages.')
            db().execute('INSERT INTO notification_test_rate VALUES(?,?) ON CONFLICT(owner_id) DO UPDATE SET last_test=excluded.last_test',(principal.id,time.time()))
        try:push.deliver(row)
        except Exception:raise ValueError('Browser delivery was not confirmed. Check browser permissions before trying again.') from None
        return jsonify(ok=True,message='Browser test notification sent.')
