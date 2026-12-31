"""Explicit, owner-scoped Plex watchlist sync. No household-wide token is used."""
from contextlib import closing
from pathlib import Path
import base64,hashlib,json,re,sqlite3,threading,time
from cryptography.fernet import Fernet
from .catalog import CatalogUnavailable
from flask import Blueprint,jsonify,request
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.community import Community
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.request_policy import allowed

SCHEMA='''CREATE TABLE IF NOT EXISTS plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,
 next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced');
 CREATE TABLE IF NOT EXISTS plex_watchlist_seen(owner_id INTEGER NOT NULL,remote_key TEXT NOT NULL,catalog_id INTEGER NOT NULL,requested INTEGER NOT NULL DEFAULT 0,PRIMARY KEY(owner_id,remote_key));'''


class PlexWatchlist:
    def __init__(self,config,catalog,media,engine):
        self.config=config;self.catalog=catalog;self.media=media;self.engine=engine
        self.path=Path(config.get('data_dir','/data'))/'gather.sqlite3';self.lock=threading.RLock();self.thread=None
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0stories-plex-watchlist-v1').encode()).digest()))
        with closing(self.connection()) as db:db.executescript(SCHEMA)

    def connection(self):
        db=sqlite3.connect(self.path,timeout=10);db.row_factory=sqlite3.Row;return db

    def start(self):
        if self.config.get('disable_background'):return
        with closing(self.connection()) as db:
            if not db.execute("SELECT 1 FROM plex_watchlist_sync WHERE mode<>'off'").fetchone():return
        if self.thread and self.thread.is_alive():return
        self.thread=threading.Thread(target=self.run,name='storiesonhand-watchlist',daemon=True);self.thread.start()

    def run(self):
        import fcntl
        with (self.path.parent/'plex-watchlist.lock').open('a') as guard:
            try:fcntl.flock(guard,fcntl.LOCK_EX|fcntl.LOCK_NB)
            except BlockingIOError:return
            while True:
                try:
                    with closing(self.connection()) as db:row=db.execute("SELECT owner_id FROM plex_watchlist_sync WHERE mode<>'off' AND next_check<=? ORDER BY next_check LIMIT 1",(time.time(),)).fetchone()
                    if row:self.sync(row[0])
                except Exception:pass # Tokens and remote diagnostics never enter logs.
                time.sleep(15)

    def status(self,owner):
        with closing(self.connection()) as db:row=db.execute('SELECT mode,checked,message FROM plex_watchlist_sync WHERE owner_id=?',(owner,)).fetchone()
        return dict(row) if row else {'mode':'off','checked':None,'message':'Not connected'}

    def configure(self,principal,mode,identity):
        if mode not in ('off','save','request'):raise ValueError('Choose Off, Save titles or Request titles.')
        if mode!='off' and (not identity or identity.get('provider')!='plex'):raise ValueError('Sign in through your own Plex account to connect its watchlist.')
        if mode=='request' and not (principal.can_request or principal.is_admin):raise PermissionError()
        with self.lock,closing(self.connection()) as db,db:
            payload=self.cipher.encrypt(json.dumps(identity).encode()) if mode!='off' else None
            db.execute('''INSERT INTO plex_watchlist_sync(owner_id,mode,payload) VALUES(?,?,?) ON CONFLICT(owner_id)
                DO UPDATE SET mode=excluded.mode,payload=excluded.payload,next_check=0,offset=0,message='Settings saved' ''',(principal.id,mode,payload))
        self.start()

    def fetch(self,identity,offset):
        data=self.media.call('https://discover.provider.plex.tv/library/sections/watchlist/all',headers=self.media.plex_headers(identity['token']),
                             params={'X-Plex-Container-Start':offset,'X-Plex-Container-Size':20})
        container=data.get('MediaContainer')
        if not isinstance(container,dict):raise ValueError('Missing Plex watchlist.')
        rows=container.get('Metadata',[])
        if not isinstance(rows,list) or len(rows)>20:raise ValueError('Plex returned an unsupported watchlist page.')
        items=[]
        unavailable=0
        for row in rows:
            if not isinstance(row,dict):continue
            key=str(row.get('ratingKey',''));kind=row.get('type')
            if not re.fullmatch('[A-Za-z0-9_-]{1,100}',key) or kind not in ('movie','show'):continue
            metadata=row
            if not row.get('Guid'):
                detail=self.media.call('https://discover.provider.plex.tv/library/metadata/'+key,headers=self.media.plex_headers(identity['token']))
                matches=detail.get('MediaContainer',{}).get('Metadata',[])
                if not isinstance(matches,list) or len(matches)!=1 or not isinstance(matches[0],dict):continue
                metadata=matches[0]
                if str(metadata.get('ratingKey'))!=key or metadata.get('type')!=kind:continue
            ids={str(g.get('id','')) for g in metadata.get('Guid',[]) if isinstance(g,dict)}
            tmdb=[g[7:] for g in ids if re.fullmatch(r'tmdb://\d{1,8}',g)]
            if len(tmdb)!=1:continue # Never fall back to an ambiguous title-only match.
            source='movie' if kind=='movie' else 'tv';provider=tmdb[0]
            try:
                record=self.catalog.tmdb(source+'/'+provider)
                field='title' if source=='movie' else 'name'
                if (not isinstance(record,dict) or type(record.get('id')) is not int
                        or str(record['id'])!=provider or record.get('media_type',source)!=source
                        or not isinstance(record.get(field),str) or not record[field].strip()):
                    unavailable+=1
                    continue
                item=self.catalog.video(record,source)
                if not item:continue
                details=self.catalog.details(item)
            except CatalogUnavailable:
                unavailable+=1
                continue
            if (not isinstance(details,dict) or details.get('provider')!='tmdb'
                    or details.get('providerId')!=provider or details.get('ref')!=item.get('ref')
                    or details.get('kind')!=item.get('kind')):
                unavailable+=1
                continue
            items.append((key,details))
        total=container.get('totalSize');has_more=type(total) is int and offset+len(rows)<total or total is None and len(rows)==20
        return items,offset+len(rows) if has_more and offset+len(rows)<10000 else 0,unavailable

    def sync(self,owner):
        with closing(self.connection()) as db:
            row=db.execute('SELECT * FROM plex_watchlist_sync WHERE owner_id=?',(owner,)).fetchone()
            if not row or row['mode']=='off':return
            if row['next_check']>time.time():return
            guard=(owner,row['mode'],row['payload'])
            where=' WHERE owner_id=? AND mode=? AND payload=?'
            with db:
                claimed=db.execute('UPDATE plex_watchlist_sync SET next_check=?'+where+' AND next_check=?',
                                   (time.time()+900,*guard,row['next_check']))
                if not claimed.rowcount:return
            try:
                user=Accounts(db,self.config['owner']).get(owner)
                if not user or user['disabled']:raise PermissionError()
                identity=json.loads(self.cipher.decrypt(row['payload']))
                if identity.get('server_id')!=self.config.get('media_providers',{}).get('plex',{}).get('server_id') or not self.media.validate(identity):raise PermissionError()
                items,offset,unavailable=self.fetch(identity,row['offset'])
                self.apply(owner,row,items,offset,unavailable)
            except PermissionError:
                with db:db.execute("UPDATE plex_watchlist_sync SET message='Sync waits for account permissions or a valid Plex connection.'"+where,guard)
            except Exception:
                with db:db.execute("UPDATE plex_watchlist_sync SET message='Some titles could not be synced. Current request limits and content settings still apply; retrying in fifteen minutes.'"+where,guard)

    def apply(self,owner,row,items,offset,unavailable):
        with self.lock,closing(self.connection()) as db:
                current=db.execute('SELECT mode,payload FROM plex_watchlist_sync WHERE owner_id=?',(owner,)).fetchone()
                if not current or current['mode']!=row['mode'] or current['payload']!=row['payload']:return
                user=Accounts(db,self.config['owner']).get(owner)
                if not user or user['disabled']:raise PermissionError()
                policies=ContentPolicies(db);policy=policies.get(owner);blocked=Community(db).blocks();saved=0;requested=0
                library=Library(db);principal=Principal(owner,bool(user['can_request']),bool(user['is_admin']))
                for key,item in items:
                    if not policies.permits(policy,item) or item['ref'] in blocked:continue
                    seen=db.execute('SELECT requested FROM plex_watchlist_seen WHERE owner_id=? AND remote_key=?',(owner,key)).fetchone()
                    if seen and (seen[0] or row['mode']=='save'):continue
                    catalog_id=library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
                    if row['mode']=='request':
                        if not (principal.can_request or principal.is_admin):raise PermissionError()
                        # Library.request enforces current transactional quotas and approval.
                        request_id=library.request(principal,catalog_id);requested+=1
                        if Jobs(db).enabled() and allowed(db,request_id):self.engine.enqueue(request_id,dict(item,catalogId=catalog_id))
                    Community(db).watch(owner,catalog_id,True);saved+=1
                    with db:db.execute('INSERT INTO plex_watchlist_seen VALUES(?,?,?,?) ON CONFLICT(owner_id,remote_key) DO UPDATE SET requested=excluded.requested',(owner,key,catalog_id,int(row['mode']=='request')))
                message=f'{saved} new titles saved'+(f'; {requested} requested.' if row['mode']=='request' else '.')
                if unavailable:message+=f' {unavailable} unverified. Sync will check again on the next cycle.'
                if offset:message+=' More titles will be checked on the next pass.'
                with db:db.execute('UPDATE plex_watchlist_sync SET offset=?,checked=?,message=? WHERE owner_id=?',(offset,time.time(),message,owner))



def register(app,worker,account,authenticated,identity):
    routes=Blueprint('plex_watchlist',__name__)
    @routes.get('/api/plex-watchlist')
    @authenticated
    def status():return jsonify(**worker.status(account().id),canConnect=bool((identity() or {}).get('provider')=='plex'))
    @routes.post('/api/plex-watchlist')
    @authenticated
    def configure():
        try:worker.configure(account(),request.get_json().get('mode'),identity())
        except ValueError as error:return jsonify(message=str(error)),400
        return jsonify(message='Plex watchlist settings saved. Sync checks twenty entries at a time every fifteen minutes. Existing files and requests are kept.')
    app.register_blueprint(routes)
