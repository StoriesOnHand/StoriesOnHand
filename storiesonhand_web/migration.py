"""Administrator-only, read-only Seerr connector and resumable history import."""
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import closing
from pathlib import Path
from urllib.parse import urlsplit
import base64,hashlib,json,secrets,sqlite3,threading,time
import requests
import ipaddress
from cryptography.fernet import Fernet

from storiesonhand_core.history import SCHEMA,import_record,match_account
from storiesonhand_core.library import Library
from storiesonhand_core.reading_history import SCHEMA as READING_SCHEMA
from .catalog import CatalogUnavailable
from .connections import valid_url
from .services import ServiceError


class SeerrSource:
    def __init__(self,url,key):
        if isinstance(url,str):
            url=url.strip()
            bare='://' not in url
            if bare:url='http://'+url
            parsed=urlsplit(url)
            try:ipaddress.ip_address(parsed.hostname)
            except ValueError:pass
            else:
                if bare and parsed.port is None and parsed.path in ('','/'):url=url.rstrip('/')+':5055'
        self.url=valid_url(url)
        if urlsplit(self.url).query:raise ValueError('Use only the old Seerr address, without a query.')
        if not isinstance(key,str) or not 12<=len(key)<=4096 or any(c in key for c in '\r\n\0'):raise ValueError('Enter the Seerr API key from Settings → General.')
        self.key=key

    def get(self,path,**params):
        try:
            response=requests.get(self.url+'/api/v1/'+path,params=params,headers={'X-Api-Key':self.key,'Accept':'application/json'},allow_redirects=False,timeout=(3,15))
            if response.status_code!=200 or len(response.content)>8_000_000:raise ServiceError()
            return response.json()
        except (requests.RequestException,ValueError,ServiceError):raise ServiceError('Could not read old Seerr. Check its address, administrator API key and network access.') from None

    def pages(self,path):
        for attempt in range(2):
            rows={};offset=0
            while offset<20000:
                data=self.get(path,take=100,skip=offset,sort='created' if path=='user' else 'added',sortDirection='asc')
                if not isinstance(data,dict) or not isinstance(data.get('results'),list):raise ServiceError('The old server returned an unsupported Seerr response.')
                page=data['results'];total=int(data.get('pageInfo',{}).get('results',len(page)))
                for row in page:
                    if type(row.get('id')) is not int:raise ServiceError('Old Seerr returned an invalid record identity.')
                    rows[row['id']]=row
                offset+=len(page)
                if offset>=total or not page:break
            if len(rows)==total:return list(rows.values())
        raise ServiceError('Seerr changed while reading its history. Preview again; no data was imported.')

    def snapshot(self):
        self.get('status');actor=self.get('auth/me')
        if not int(actor.get('permissions',0))&2:raise ServiceError('Use an administrator API key so all request owners are included.')
        servers={}
        for provider,key in (('plex','machineId'),('jellyfin','serverId')):
            try:setting=self.get('settings/'+provider)
            except ServiceError:continue
            if setting.get(key):servers[provider]=str(setting[key])
        users=[]
        for row in self.pages('user'):
            identities=[]
            for provider,field in (('plex','plexId'),('jellyfin','jellyfinUserId')):
                if row.get(field) and provider in servers:
                    identities.append({'provider':provider,'server_id':servers[provider],'remote_id':str(row[field])})
            users.append({'id':row['id'],'name':str(row.get('displayName') or row.get('username') or row.get('plexUsername') or row.get('jellyfinUsername') or 'Seerr member')[:150],'identities':identities})
        rows=[]
        for row in self.pages('request'):
            media=row.get('media') or {};owner=row.get('requestedBy') or {}
            rows.append({'id':row['id'],'userId':owner.get('id'),'type':row.get('type'),'tmdbId':str(media.get('tmdbId') or ''),
                'status':row.get('status',0),'mediaStatus':media.get('status4k' if row.get('is4k') else 'status',1),'createdAt':row.get('createdAt') or '','updatedAt':row.get('updatedAt') or row.get('createdAt') or '',
                'is4k':bool(row.get('is4k')),'seasons':[{k:s[k] for k in ('seasonNumber','status') if k in s} for s in row.get('seasons',[])]})
        # No password, media token, API key, session or source settings survive.
        # A one-way instance fingerprint survives using a different hostname
        # for the same server. The API credential itself is never persisted.
        return {'source':'seerr:'+hashlib.sha256(self.key.encode()).hexdigest(),'users':users,'rows':sorted(rows,key=lambda row:(row['createdAt'],row['id']))}


class HistoryMigration:
    def __init__(self,config,catalog):
        self.config=config;self.catalog=catalog;self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3';self.lock=threading.Lock()
        self.cipher=Fernet(base64.urlsafe_b64encode(hashlib.sha256((config['session_secret']+'\0history-preview-v1').encode()).digest()))
        with closing(self.connect()) as db:
            db.executescript(SCHEMA+READING_SCHEMA+'''CREATE TABLE IF NOT EXISTS history_plan(id TEXT PRIMARY KEY,actor INTEGER NOT NULL,payload BLOB NOT NULL,
                status TEXT NOT NULL,expires REAL NOT NULL,progress INTEGER NOT NULL DEFAULT 0,total INTEGER NOT NULL DEFAULT 0,result TEXT NOT NULL DEFAULT '{}');''')
            with db:db.execute("UPDATE history_plan SET status='interrupted' WHERE status='running'")

    def connect(self):
        db=sqlite3.connect(self.database,timeout=20);db.row_factory=sqlite3.Row;return db

    def preview(self,actor,url,key):
        data=SeerrSource(url,key).snapshot();plan=secrets.token_urlsafe(24);users=[];matched=0
        with closing(self.connect()) as db:
            for source_user in data['users']:
                target=match_account(db,source_user['identities']);count=sum(r['userId']==source_user['id'] for r in data['rows'])
                if not count:continue
                name=db.execute('SELECT display_name FROM gather_user WHERE id=?',(target,)).fetchone() if target else None
                users.append({'sourceName':source_user['name'],'matched':bool(target),'targetName':name[0] if name else None,'requests':count})
                if target:matched+=count
            with db:
                db.execute("DELETE FROM history_plan WHERE status<>'running' AND expires<?",(time.time(),))
                db.execute('INSERT INTO history_plan(id,actor,payload,status,expires,total) VALUES(?,?,?,?,?,?)',
                    (plan,actor,self.cipher.encrypt(json.dumps(data).encode()),'ready',time.time()+1800,len(data['rows'])))
        return {'planId':plan,'requests':len(data['rows']),'matchedRequests':matched,'unmatchedRequests':len(data['rows'])-matched,'accounts':users,
                'message':'History only. Existing requests are kept; no downloads or account permissions will change.'}

    def status(self,actor,plan):
        with closing(self.connect()) as db:row=db.execute('SELECT * FROM history_plan WHERE id=? AND actor=?',(plan,actor)).fetchone()
        if not row:raise ValueError('This import preview is not available for your account.')
        return {'status':row['status'],'progress':row['progress'],'total':row['total'],'result':json.loads(row['result'])}

    def start(self,actor,plan):
        if not self.config.get('tmdb_key'):raise ValueError('Connect TMDB in Settings → Connections before importing titles.')
        with closing(self.connect()) as db:
            db.execute('BEGIN IMMEDIATE')
            row=db.execute('SELECT * FROM history_plan WHERE id=? AND actor=?',(plan,actor)).fetchone()
            if not row or row['expires']<time.time():raise ValueError('The preview expired. Connect to Seerr again.')
            if row['status']=='running':return self.status(actor,plan)
            if row['status']=='completed':return self.status(actor,plan)
            if db.execute("SELECT 1 FROM history_plan WHERE status='running'").fetchone():raise ValueError('Another history import is running. Wait for it to finish.')
            with db:db.execute("UPDATE history_plan SET status='running',progress=0 WHERE id=?",(plan,))
        threading.Thread(target=self.run,args=(plan,),daemon=True,name='seerr-history-import').start()
        return self.status(actor,plan)

    def metadata(self,entry):
        kind,identity=entry
        data=self.catalog.tmdb(kind+'/'+identity,append_to_response='release_dates,content_ratings')
        if str(data.get('id'))!=identity:raise CatalogUnavailable()
        item=self.catalog.video(dict(data,genre_ids=[g['id'] for g in data.get('genres',[])]),kind)
        if not item:raise CatalogUnavailable()
        self.catalog.cached(('details',item['ref']),lambda:data)
        item=self.catalog.details(item)
        if kind=='tv':item['seasonCounts']={str(s['season_number']):s['episode_count'] for s in data.get('seasons',[]) if type(s.get('episode_count')) is int and type(s.get('season_number')) is int}
        return item

    def run(self,plan):
        result={'importedRecords':0,'newRequests':0,'alreadyImported':0,'unmatchedRecords':0,'metadataUnavailable':0,'invalidRecords':0,'downloadsStarted':0}
        try:
            with closing(self.connect()) as db:
                encoded=db.execute('SELECT payload FROM history_plan WHERE id=?',(plan,)).fetchone()[0]
                data=json.loads(self.cipher.decrypt(encoded));owners={u['id']:match_account(db,u['identities']) for u in data['users']}
                rows=[r for r in data['rows'] if owners.get(r['userId'])];result['unmatchedRecords']=len(data['rows'])-len(rows)
                valid=[r for r in rows if r.get('type') in ('movie','tv') and str(r.get('tmdbId','')).isdigit() and r.get('status') in (1,2,3,4,5)]
                result['invalidRecords']=len(rows)-len(valid);rows=valid
                imported={row[0] for row in db.execute('SELECT source_request_id FROM history_import WHERE source=?',(data['source'],))}
                pending=[r for r in rows if str(r['id']) not in imported];result['alreadyImported']=len(rows)-len(pending)
                keys=list(dict.fromkeys((r['type'],r['tmdbId']) for r in pending));metadata={};done=0
                with ThreadPoolExecutor(max_workers=3) as pool:
                    futures={pool.submit(self.metadata,key):key for key in keys}
                    for future in as_completed(futures):
                        try:metadata[futures[future]]=future.result()
                        except Exception:pass
                        done+=1
                        with db:db.execute('UPDATE history_plan SET progress=? WHERE id=?',(int(done/max(1,len(keys))*70),plan))
                library=Library(db)
                for number,row in enumerate(pending):
                    item=metadata.get((row['type'],row['tmdbId']))
                    if not item:result['metadataUnavailable']+=1;continue
                    # Recheck the verified account identity at the time of writing.
                    identity=next(u for u in data['users'] if u['id']==row['userId'])
                    owner=match_account(db,identity['identities'])
                    if owner is None:result['unmatchedRecords']+=1;continue
                    try:
                        with db:imported_row=import_record(library,data['source'],row,item,owner)
                    except (ValueError,TypeError,KeyError):result['invalidRecords']+=1;continue
                    result['importedRecords']+=int(imported_row['imported']);result['newRequests']+=int(imported_row['newRequest'])
                    with db:db.execute('UPDATE history_plan SET progress=?,result=? WHERE id=?',(70+int((number+1)/max(1,len(pending))*30),json.dumps(result),plan))
                with db:db.execute("UPDATE history_plan SET status='completed',progress=100,result=?,payload=? WHERE id=?",(json.dumps(result),self.cipher.encrypt(b'{}'),plan))
        except Exception:
            with closing(self.connect()) as db,db:db.execute("UPDATE history_plan SET status='interrupted',result=? WHERE id=?",(json.dumps(dict(result,message='Import stopped safely. Retry this preview; completed records will be skipped.')),plan))
