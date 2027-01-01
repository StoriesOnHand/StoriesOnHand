"""Bounded notification delivery, private inboxes and verified email recipients."""
from contextlib import closing
from pathlib import Path
import hashlib,hmac,json,os,secrets,sqlite3,threading,time
from storiesonhand_core.content_policy import ContentPolicies
from .notification_delivery import send,email,DeliveryRejected,DeliveryUncertain


class Notifications:
    def __init__(self,config,settings):
        self.config=config;self.settings=settings;self.path=Path(config.get('data_dir','/data'))/'gather.sqlite3'
        self.thread=None;self.stop=threading.Event();self.tick_lock=threading.Lock();self.cursor=0
        from .webpush import BrowserPush
        self.browser_push=BrowserPush(config)

    def connection(self):
        db=sqlite3.connect(self.path,timeout=10);db.row_factory=sqlite3.Row;db.execute('PRAGMA foreign_keys=ON');return db

    def start(self):
        if self.config.get('disable_background') or not (self.browser_push.enabled() or any(c['enabled'] for c in self.settings.value['channels'].values())):return
        if self.thread and self.thread.is_alive():return
        self.thread=threading.Thread(target=self.run,name='storiesonhand-notifications',daemon=True);self.thread.start()

    def run(self):
        import fcntl
        guard=(self.path.parent/'notification-worker.lock').open('a')
        try:fcntl.flock(guard,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError:guard.close();return
        with closing(self.connection()) as db,db:db.execute("UPDATE notification_delivery SET state='uncertain' WHERE state='sending'")
        try:
            while not self.stop.is_set():
                try:self.tick()
                except Exception as error:
                    from .diagnostics import Diagnostics
                    Diagnostics(self.path).record('notification.failed',error,component='notifications',action='notification')
                self.stop.wait(15)
        finally:guard.close()

    @staticmethod
    def permitted(db,owner,event):
        if owner!=0:
            user=db.execute('SELECT disabled,merged_into FROM gather_user WHERE id=?',(owner,)).fetchone()
            if not user or user['disabled'] or user['merged_into']:return False
        if event.get('catalog_id'):
            row=db.execute('SELECT metadata FROM catalog WHERE id=?',(event['catalog_id'],)).fetchone()
            if not row:return False
            item=json.loads(row[0])
            if os.getenv('STORIESONHAND_VIDEO_ONLY')=='1' and item.get('kind') not in ('movie','tv','anime'):return False
            if owner!=0:
                policies=ContentPolicies(db)
                if not policies.permits(policies.get(owner),item):return False
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(item.get('ref'),)).fetchone():return False
        return True

    def tick(self):
        if not self.tick_lock.acquire(blocking=False):return
        try:
            with closing(self.connection()) as push_db:self.browser_push.tick(push_db,self.permitted)
            with self.settings.lock:keys=list(self.settings.value['channels'])
            if not keys:return
            offset=self.cursor%len(keys);self.cursor+=1;keys=keys[offset:]+keys[:offset];delivered=0
            with closing(self.connection()) as db:
                for identity in keys:
                    if delivered>=4:break
                    # Another member can edit a destination while an earlier send is in flight.
                    with self.settings.lock:
                        channel=self.settings.value['channels'].get(identity)
                        if not channel or not channel['enabled'] or not channel['events']:continue
                        channel=json.loads(json.dumps(channel))
                    placeholders=','.join('?' for _ in channel['events'])
                    rows=db.execute('''SELECT e.* FROM notification_event e WHERE e.owner_id=? AND e.created>=?
                        AND e.category IN ('''+placeholders+''') AND NOT EXISTS(SELECT 1 FROM notification_delivery d
                        WHERE d.event_id=e.id AND d.channel_id=?) ORDER BY e.id LIMIT 4''',
                        (channel['owner'],channel['created'],*channel['events'],identity)).fetchall()
                    # Never claim events created after a concurrent channel edit.
                    with self.settings.lock:
                        current=self.settings.value['channels'].get(identity)
                        if not current or current['revision']!=channel['revision']:continue
                    with db:
                        for event in rows:db.execute('INSERT OR IGNORE INTO notification_delivery(event_id,channel_id,revision) VALUES(?,?,?)',(event['id'],identity,channel['revision']))
                    pending=db.execute('''SELECT e.*,d.attempts,d.revision FROM notification_delivery d JOIN notification_event e ON e.id=d.event_id
                        WHERE d.channel_id=? AND d.state IN ('queued','retry') AND d.next_attempt<=? ORDER BY e.id LIMIT 4''',(identity,time.time())).fetchall()
                    for encoded in pending:
                        if delivered>=4:break
                        event=dict(encoded)
                        with self.settings.lock:current=self.settings.value['channels'].get(identity)
                        if (not current or not current['enabled']
                                or current['revision']!=channel['revision'] or channel['revision']!=event['revision']
                                or current['owner']!=event['owner_id'] or channel['owner']!=event['owner_id']
                                or event['category'] not in current['events'] or event['created']<current['created']
                                or not self.permitted(db,event['owner_id'],event)):
                            with db:db.execute("UPDATE notification_delivery SET state='canceled' WHERE event_id=? AND channel_id=?",(event['id'],identity))
                            continue
                        with db:
                            db.execute('BEGIN IMMEDIATE')
                            claimed=db.execute("UPDATE notification_delivery SET state='sending',attempts=attempts+1 WHERE event_id=? AND channel_id=? AND state IN ('queued','retry')",(event['id'],identity)).rowcount
                        if not claimed:continue
                        state='sent';delay=0;delivered+=1
                        try:send(self.settings,channel,event,self.config['public_url'])
                        except DeliveryUncertain:state='uncertain'
                        except DeliveryRejected as error:
                            state='retry' if error.retry and event['attempts']<4 else 'failed';delay=min(900,30*2**event['attempts'])
                        except Exception:state='failed'
                        with db:
                            db.execute('UPDATE notification_delivery SET state=?,next_attempt=? WHERE event_id=? AND channel_id=?',(state,time.time()+delay,event['id'],identity))
                            if state in ('retry','failed','uncertain'):
                                from .diagnostics import Diagnostics
                                Diagnostics(self.path).record('notification.failed',component='notifications',action='notification',db=db)
        finally:self.tick_lock.release()

    def email_proof(self,owner,address,code):
        return hmac.new(self.config['session_secret'].encode(),(str(owner)+'\0'+address+'\0'+code).encode(),hashlib.sha256).hexdigest()

    def test(self,principal,identity,administration=False):
        if administration and not principal.is_admin:raise PermissionError()
        owner=0 if administration else principal.id
        with self.settings.lock:channel=self.settings.value['channels'].get(identity)
        if not channel or channel['owner']!=owner:raise PermissionError()
        with closing(self.connection()) as db,db:
            db.execute('BEGIN IMMEDIATE')
            old=db.execute('SELECT last_test FROM notification_test_rate WHERE owner_id=?',(principal.id,)).fetchone()
            if old and time.time()-old[0]<60:raise ValueError('Wait one minute between test messages.')
            db.execute('INSERT INTO notification_test_rate VALUES(?,?) ON CONFLICT(owner_id) DO UPDATE SET last_test=excluded.last_test',(principal.id,time.time()))
        try:send(self.settings,channel,{'id':0,'category':'test','title':'Notifications connected','message':'Your Stories on Hand test message.'},self.config['public_url'])
        except DeliveryUncertain:return 'Delivery was not confirmed. Check your notification app before trying again.'
        except Exception:raise ValueError('Delivery failed. Check this channel and its connection settings.') from None
        return 'Test message sent.'

    def send_email_code(self,principal,identity,administration=False):
        owner=0 if administration else principal.id
        if administration and not principal.is_admin:raise PermissionError()
        with self.settings.lock:channel=self.settings.value['channels'].get(identity)
        if not channel or channel['owner']!=owner or channel['kind']!='email':raise PermissionError('Choose your own email channel.')
        code=str(secrets.randbelow(1_000_000)).zfill(6);stamp=time.time();address=channel['address']
        with closing(self.connection()) as db,db:
            db.execute('BEGIN IMMEDIATE')
            old=db.execute('SELECT created FROM notification_email_challenge WHERE owner_id=?',(principal.id,)).fetchone()
            if old and stamp-old[0]<60:raise ValueError('Wait one minute before requesting another email code.')
            db.execute('''INSERT INTO notification_email_challenge(owner_id,address,proof,expires,created,attempts) VALUES(?,?,?,?,?,0)
                ON CONFLICT(owner_id) DO UPDATE SET address=excluded.address,proof=excluded.proof,expires=excluded.expires,created=excluded.created,attempts=0''',
                (principal.id,address,self.email_proof(principal.id,address,code),stamp+600,stamp))
        try:email(self.settings,address,'Verify Stories on Hand notifications','Your verification code is '+code+'. It expires in ten minutes. Only enter it in your signed-in Stories on Hand settings.')
        except DeliveryUncertain:return 'Delivery was not confirmed. Check your inbox before requesting another code.'
        except Exception:raise ValueError('Email could not be delivered. Check the configured email server.') from None
        return 'Verification email sent. Enter its six-digit code.'

    def verify_email(self,principal,identity,code,administration=False):
        if not isinstance(code,str) or len(code)!=6 or not code.isdecimal():raise ValueError('Enter the six-digit email code.')
        owner=0 if administration else principal.id
        if administration and not principal.is_admin:raise PermissionError()
        with self.settings.lock:
            channel=self.settings.value['channels'].get(identity)
            if not channel or channel['owner']!=owner or channel['kind']!='email':raise PermissionError()
            with closing(self.connection()) as db:
                db.execute('BEGIN IMMEDIATE')
                row=db.execute('SELECT * FROM notification_email_challenge WHERE owner_id=?',(principal.id,)).fetchone()
                if not row or row['expires']<time.time() or row['attempts']>=5 or row['address']!=channel['address']:raise ValueError('Request a new verification email.')
                with db:db.execute('UPDATE notification_email_challenge SET attempts=attempts+1 WHERE owner_id=?',(principal.id,))
                if not hmac.compare_digest(row['proof'],self.email_proof(principal.id,channel['address'],code)):raise ValueError('The verification code did not match.')
                updated=json.loads(json.dumps(self.settings.value));updated['channels'][identity]['verified']=True;self.settings.persist(updated)
                with db:db.execute('DELETE FROM notification_email_challenge WHERE owner_id=?',(principal.id,))
