"""Small, curated problem reports. Never collect raw messages, URLs or log text."""
from contextlib import closing, nullcontext
from datetime import datetime, timezone
from pathlib import Path
import hashlib,json,logging,re,secrets,sqlite3,time,traceback

COMPONENTS={'subtitles':'Subtitles','opensubtitles':'OpenSubtitles','subdl':'SubDL','app':'Application','engine':'Requests & downloads','catalog':'Catalog search','reading':'Chapter downloads','free':'Free books & films','inventory':'Library matching','readers':'Reader accounts','notifications':'Notifications','backups':'Backups','lists':'Import lists',
            'direct':'Direct indexers','prowlarr':'Prowlarr','sabnzbd':'SABnzbd','qbittorrent':'qBittorrent','plex':'Plex','emby':'Emby','jellyfin':'Jellyfin','tmdb':'TMDB','hardcover':'Hardcover','kavita':'Kavita','grimmory':'Grimmory','audiobookshelf':'Audiobookshelf','suwayomi':'Suwayomi'}
ACTIONS={'audiobookshelf':'Sync or rescan audiobook libraries','subtitles':'Find or save subtitles','request':'Use the application','save_connection':'Save a connection','test_connection':'Test a connection','search':'Search for a title','discover':'Load recommendations','import':'Import a completed download','reader':'Prepare a reader account','inventory':'Match the library','backup':'Create a scheduled backup','list':'Sync an import list','notification':'Send a notification'}
ACTIONS.update(create_folder='Add a library folder',update_folder='Change a library folder',setup_apply='Prepare library folders',setup_preview='Preview library folders',storage_save='Change library storage',setup_status='Inspect library folders')
# level, area, plain-language explanation, effect, next step
PROBLEMS={
 'metadata.sidecar_failed':('warning','engine','The optional video metadata file could not be saved.','The video can still finish importing.','Check the writable destination and folder permissions. The app preserves existing NFO files.'),
 'recycle.failed':('warning','engine','Recycle-bin cleanup needs attention.','Some retained files were kept instead of being permanently deleted.','Open Settings → Recycle bin. Check the retained item, approved writable folders and current administrator access before retrying. Do not delete the recycle-bin folder manually.'),
 'catalog.tmdb_missing':('warning','tmdb','The movie/show catalog is not connected.','Movie, TV and anime discovery/search are unavailable; reading catalogs and existing files are unaffected.','Open Settings → Connections → TMDB and add your API key or API Read Access Token. Library scanning and write access are separate settings.'),
 'catalog.tmdb_rejected':('warning','tmdb','TMDB rejected its saved credential.','Movie, TV and anime catalog requests cannot finish.','Test the TMDB connection under Settings → Connections. Both v3 API keys and API Read Access Tokens are supported; keep credentials out of reports.'),
 'catalog.tmdb_busy':('warning','tmdb','TMDB is limiting requests.','Some movie/show results may be delayed.','Wait before retrying. Existing media is unchanged.'),
 'catalog.tmdb_unreachable':('warning','tmdb','The server could not reach TMDB.','Movie/show metadata could not be refreshed.','Test TMDB in Settings → Connections and check the server’s outbound network, DNS and proxy settings.'),
 'audiobook.failed':('warning','audiobookshelf','Audiobook library work could not finish.','Existing audio files and listening accounts were kept.','Open Settings → Audiobooks, check its status and selected libraries, then retry.'),
 'subtitle.failed':('warning','subtitles','Subtitle work could not finish.','The video and existing subtitles were kept.','Open Settings → Subtitles, check the job message and provider connection, then retry.'),
 'engine.paused':('info','engine','Automatic downloads were paused.','New downloads will wait; existing files are kept.','Resume acquisition in Connections when you are ready.'),
 'engine.resumed':('info','engine','Automatic downloads were resumed.','Eligible pending requests can be searched and downloaded.','Follow their progress in Activity.'),
 'service.saved':('info','app','A connection was saved and verified.','The saved connection is available to the app.','No action needed.'),
 'app.failed':('error','app','An action could not finish.','The app could not confirm that this action completed.','Refresh the page and check its current status before trying again. If this repeats, copy the error reference and report it.'),
 'app.invalid_type':('error','app','A screen sent information the app could not process.','This action was interrupted.','Refresh and try once more. If it repeats, report the error reference and the button you used.'),
 'service.failed':('warning','engine','A connected service did not complete a check.','The affected action is waiting for a working connection.','Open Connections, check that the service is running, then use Test connection. Check its address and saved API key or sign-in.'),
 'app.check_failed':('warning','app','An action did not pass its checks.','The app could not confirm that this action completed.','Review the message shown when it failed and the related settings. Check the current status before trying again. Use the error reference if you need help.'),
 'catalog.failed':('warning','catalog','A catalog did not respond.','Some titles or details may be missing temporarily.','Try again later. If it continues, test the catalog connection and check the provider’s availability.'),
 'feed.direct':('warning','direct','A direct indexer feed did not respond correctly.','New releases from this source may be delayed. Other sources can continue.','Check the latest feed status under System → Release rules. Test the affected indexer and verify its endpoint and credentials.'),
 'feed.failed':('warning','prowlarr','New-release checking is temporarily unavailable.','New feed entries may be delayed; scheduled title searches can still continue.','Test Prowlarr and review its indexer status. The app will check the feed again later.'),
 'engine.failed':('error','engine','A request stopped unexpectedly.','This request needs an administrator to review it.','Open Activity, find the job number in Details and review its status. Check Connections before retrying. Report the reference if it repeats.'),
 'engine.waiting':('warning','engine','A request could not contact a required service.','The request is waiting and will retry automatically.','Check Connections and make sure Prowlarr and the selected download client are running.'),
 'import.failed':('error','engine','A completed download could not be imported.','The download may be ready, but the library copy is not confirmed.','Check Activity for the job. Review its download path mapping, library write access and free space before retrying.'),
 'import.rejected':('warning','engine','A downloaded copy did not pass validation.','This copy was not accepted as a ready library item.','Review the job in Activity. Its identity, language, quality or file may not match the request; choose another version if needed.'),
 'storage.full':('error','engine','There is not enough free space for this work.','The operation is waiting rather than filling the disk.','Check free space on both app storage and the library. Free space or review the configured free-space reserve before retrying.'),
 'storage.permission':('error','engine','The app could not access a required file or folder.','The file operation could not finish.','Review the mounted folders, their permissions and approved library write roots. Do not change or delete your original download.'),
 'reading.failed':('warning','reading','A chapter could not be downloaded or checked.','The chapter is not ready and may be retried later.','Check the reading source in a browser. A removed chapter, login requirement or source restriction needs review; access restrictions are not bypassed.'),
 'public.failed':('warning','free','A free edition could not be downloaded or checked.','This edition is not confirmed as ready in the library.','Open the publisher page and check the offered file, language and rights statement. If they still match, review storage and the connection before retrying.'),
 'inventory.reading_partial':('warning','inventory','Some reading folders could not be read.','Accessible reading folders were refreshed. The last known entries for restricted paths were kept.','Check the app user’s read and traverse access on the mounted reading folders, then refresh library matching.'),
 'inventory.failed':('warning','inventory','A library refresh did not finish.','The last successful library snapshot is kept.','Check the media-server connection and folder mappings, then refresh library matching. Very large or invalid files may need review.'),
 'reader.failed':('warning','readers','A reading account could not be prepared.','The person may not have access in the connected reader yet.','Test the reader connection and review default library access. Existing reader accounts and passwords are kept.'),
 'notification.failed':('warning','notifications','A notification could not be sent.','The recipient may not have received this notice.','Review notification settings and test the configured destination. Check its mail or chat service before trying again.'),
 'backup.failed':('error','backups','A scheduled backup did not finish.','This run did not confirm a usable new backup.','Check app-storage free space and permissions. Keep your previous verified backups and private key configuration.'),
 'list.failed':('warning','lists','An import list could not be refreshed.','New entries from this list may be delayed.','Check that the list is still public and available, then review its saved provider settings.'),
}
# Stable public identifiers. Never reuse or renumber published codes.
CODES = {
    'metadata.sidecar_failed': 'SOH-METADATA-SIDECAR-FAILED',
    'recycle.failed': 'SOH-RECYCLE-FAILED',
    'catalog.tmdb_missing': 'SOH-CATALOG-TMDB-MISSING',
    'catalog.tmdb_rejected': 'SOH-CATALOG-TMDB-REJECTED',
    'catalog.tmdb_busy': 'SOH-CATALOG-TMDB-BUSY',
    'catalog.tmdb_unreachable': 'SOH-CATALOG-TMDB-UNREACHABLE',
    'audiobook.failed': 'SOH-AUDIOBOOK-FAILED',
    'subtitle.failed': 'SOH-SUBTITLE-FAILED',
    'engine.paused': 'SOH-ENGINE-PAUSED',
    'engine.resumed': 'SOH-ENGINE-RESUMED',
    'service.saved': 'SOH-SERVICE-SAVED',
    'app.failed': 'SOH-APP-FAILED',
    'app.invalid_type': 'SOH-APP-INVALID-TYPE',
    'service.failed': 'SOH-SERVICE-FAILED',
    'app.check_failed': 'SOH-APP-CHECK-FAILED',
    'catalog.failed': 'SOH-CATALOG-FAILED',
    'feed.direct': 'SOH-FEED-DIRECT',
    'feed.failed': 'SOH-FEED-FAILED',
    'engine.failed': 'SOH-ENGINE-FAILED',
    'engine.waiting': 'SOH-ENGINE-WAITING',
    'import.failed': 'SOH-IMPORT-FAILED',
    'import.rejected': 'SOH-IMPORT-REJECTED',
    'storage.full': 'SOH-STORAGE-FULL',
    'storage.permission': 'SOH-STORAGE-PERMISSION',
    'reading.failed': 'SOH-READING-FAILED',
    'public.failed': 'SOH-PUBLIC-FAILED',
    'inventory.reading_partial': 'SOH-INVENTORY-READING-PARTIAL',
    'inventory.failed': 'SOH-INVENTORY-FAILED',
    'reader.failed': 'SOH-READER-FAILED',
    'notification.failed': 'SOH-NOTIFICATION-FAILED',
    'backup.failed': 'SOH-BACKUP-FAILED',
    'list.failed': 'SOH-LIST-FAILED',
}
SCHEMA='''CREATE TABLE IF NOT EXISTS diagnostic_problem(id TEXT PRIMARY KEY,fingerprint TEXT UNIQUE NOT NULL,code TEXT NOT NULL,component TEXT NOT NULL,action TEXT NOT NULL,job_id INTEGER,error_type TEXT NOT NULL,frames TEXT NOT NULL,first_at REAL NOT NULL,last_at REAL NOT NULL,occurrences INTEGER NOT NULL,reviewed INTEGER NOT NULL DEFAULT 0)'''
LIMIT=2000
ROOT=Path(__file__).resolve().parent.parent
ERROR_NAMES={'ServiceError','SubmissionUncertain','InvalidDownload','ValueError','TypeError','KeyError','AttributeError','RuntimeError','OSError','PermissionError','FileNotFoundError','FileExistsError','TimeoutError','Timeout','ConnectTimeout','ReadTimeout','ConnectionError','HTTPError','SSLError','OperationalError','IntegrityError','BadZipFile','ParseError','CatalogUnavailable'}
LOGGER=logging.getLogger('storiesonhand.problems');LOGGER.setLevel(logging.INFO)
if not LOGGER.handlers:
    handler=logging.StreamHandler();handler.setFormatter(logging.Formatter('%(asctime)s %(levelname)s Stories on Hand | %(message)s'));LOGGER.addHandler(handler)
LOGGER.propagate=False

def details(error):
    if error is None:return '',[]
    kind=type(error).__name__;kind=kind if kind in ERROR_NAMES else 'UnexpectedError';frames=[]
    for frame in traceback.extract_tb(error.__traceback__,limit=12) if error.__traceback__ else []:
        try:path=Path(frame.filename).resolve().relative_to(ROOT)
        except ValueError:continue
        if path.parts[0] not in ('storiesonhand_web','storiesonhand_core'):continue
        name=frame.name if re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]{0,79}',frame.name) else 'operation'
        frames.append({'file':path.as_posix(),'line':frame.lineno,'function':name})
    return kind,frames[-5:]

def choose(code,error):
    if isinstance(error,OSError) and getattr(error,'errno',None)==28:return 'storage.full'
    if isinstance(error,PermissionError) and code.startswith(('engine.','import.','reading.')):return 'storage.permission'
    # Match a known authored reason, but never store the exception's text.
    if code in ('engine.waiting','import.failed','app.check_failed','service.failed') and 'not enough free space for' in str(error).casefold():return 'storage.full'
    return code

class Diagnostics:
    def __init__(self,database):self.database=Path(database);self.last_fallback=None
    @staticmethod
    def initialize(db):
        db.execute(SCHEMA);db.execute('CREATE INDEX IF NOT EXISTS diagnostic_recent ON diagnostic_problem(last_at)')
    def prune(self):
        try:
            with closing(sqlite3.connect(self.database,timeout=.15)) as db,db:
                self.initialize(db);db.execute('DELETE FROM diagnostic_problem WHERE last_at<?',(time.time()-30*86400,))
        except Exception:pass # A busy/full database must not interrupt application work.
    def record(self,code,error=None,*,component=None,action='request',job_id=None,db=None):
        """Best-effort telemetry must not commit or interrupt the caller's work."""
        try:
            code=choose(code,error)
            if code not in PROBLEMS:return None
            component=component if component in COMPONENTS else PROBLEMS[code][1];action=action if action in ACTIONS else 'request'
            job_id=job_id if type(job_id) is int and job_id>0 else None;kind,frames=details(error)
            fingerprint=hashlib.sha256(json.dumps([code,component,action,job_id,kind,frames],sort_keys=True).encode()).hexdigest();now=time.time()
            own=db is None
            with closing(sqlite3.connect(self.database,timeout=.15)) if own else nullcontext(db) as connection:
                with connection if own else nullcontext():
                    self.initialize(connection)
                    connection.execute('DELETE FROM diagnostic_problem WHERE last_at<?',(now-30*86400,))
                    row=connection.execute('''INSERT INTO diagnostic_problem VALUES(?,?,?,?,?,?,?,?,?,?,1,0)
                      ON CONFLICT(fingerprint) DO UPDATE SET last_at=excluded.last_at,occurrences=diagnostic_problem.occurrences+1,reviewed=0
                      RETURNING id,occurrences''',(secrets.token_hex(8),fingerprint,code,component,action,job_id,kind,json.dumps(frames),now,now)).fetchone()
                    connection.execute('DELETE FROM diagnostic_problem WHERE id NOT IN (SELECT id FROM diagnostic_problem ORDER BY last_at DESC,id LIMIT ?)',(LIMIT,))
            if row[1] in (1,2,5,10) or row[1]%100==0:
                LOGGER.log({'error':logging.ERROR,'warning':logging.WARNING,'info':logging.INFO}[PROBLEMS[code][0]],
                    '[SOH-%s] %s | %s | %s | %s | occurrences=%s',row[0],CODES[code],COMPONENTS[component],PROBLEMS[code][2],kind or ('Confirmed' if PROBLEMS[code][0]=='info' else 'Check needed'),row[1])
            return 'SOH-'+row[0]
        except Exception:
            stamp=time.monotonic()
            if self.last_fallback is None or stamp-self.last_fallback>60:
                self.last_fallback=stamp;LOGGER.error('Recent problem history could not be saved. Check app-storage space and permissions; private error values were omitted.')
            return None
    def listing(self,db,*,page=1,status='open',level='all',component='all',query=''):
        if type(page) is not int or not 1<=page<=100 or status not in ('open','reviewed','all') or level not in ('error','warning','info','all') or component not in ('all',*COMPONENTS) or not isinstance(query,str) or len(query)>100:raise ValueError('Choose valid problem filters.')
        if not db.in_transaction:self.prune()
        self.initialize(db);rows=db.execute('SELECT * FROM diagnostic_problem WHERE last_at>=? ORDER BY last_at DESC,id DESC',(time.time()-30*86400,));items=[];query=query.casefold().strip()
        for row in rows:
            value=dict(row);definition=PROBLEMS.get(value['code'])
            if not definition:continue
            severity,area,title,impact,next_step=definition
            item={'code':CODES[value['code']],'reference':'SOH-'+value['id'],'severity':severity,'component':value['component'],'area':COMPONENTS[value['component']],'action':ACTIONS[value['action']],
                  'title':title,'impact':impact,'nextStep':next_step,'firstAt':datetime.fromtimestamp(value['first_at'],timezone.utc).isoformat(),'lastAt':datetime.fromtimestamp(value['last_at'],timezone.utc).isoformat(),
                  'occurrences':value['occurrences'],'reviewed':bool(value['reviewed']),'details':{'errorType':value['error_type'],'locations':json.loads(value['frames']),'jobId':value['job_id']}}
            if status=='open' and severity=='info' or status!='all' and item['reviewed']!=(status=='reviewed') or level!='all' and severity!=level or component!='all' and value['component']!=component:continue
            if query and query not in json.dumps(item).casefold():continue
            items.append(item)
        total_pages=max(1,(len(items)+19)//20);page=min(page,total_pages);start=(page-1)*20;totals={0:0,1:0}
        for reviewed,code,count in db.execute('SELECT reviewed,code,count(*) FROM diagnostic_problem WHERE last_at>=? GROUP BY reviewed,code',(time.time()-30*86400,)):
            if code in PROBLEMS and PROBLEMS[code][0]!='info':totals[reviewed]+=count
        tables={r[0] for r in db.execute("SELECT name FROM sqlite_master WHERE type='table'")}
        for item in items[start:start+20]:
            job=item['details']['jobId']
            if job and 'acquisition_job' in tables:
                current=db.execute('SELECT state,detached FROM acquisition_job WHERE id=?',(job,)).fetchone()
                if current and current[1]:item['current']='Job detached'
                elif current and current[0] in ('available','waiting','searching','downloading','monitoring','failed','queued','retrying','importing'):
                    item['current']='Current job status · '+current[0]
            if item['code']==CODES['inventory.failed'] and 'inventory_status' in tables:
                source=item['component']
                if source in ('plex','emby','jellyfin'):
                    row=db.execute("SELECT ok,julianday(checked_at)>julianday(?) FROM inventory_status WHERE source=?",(item['lastAt'],source)).fetchone()
                    if row and all(row):
                        item['current']=source.capitalize()+' refreshed successfully after this alert.'
                    continue
                checks=db.execute("SELECT ok,julianday(checked_at)>julianday(?) FROM inventory_status",(item['lastAt'],)).fetchall()
                if checks and all(ok and later for ok,later in checks):
                    item['current']='All listed library sources refreshed successfully after this alert.'
        return {'items':items[start:start+20],'total':len(items),'page':page,'totalPages':total_pages,'perPage':20,'open':totals.get(0,0),'reviewed':totals.get(1,0),'components':COMPONENTS,'retentionDays':30,'limit':LIMIT,'redacted':True}
    def review(self,db,reference):
        if not isinstance(reference,str) or not re.fullmatch(r'SOH-[0-9a-f]{16}',reference):raise ValueError('Choose a recorded problem.')
        self.initialize(db)
        if not db.execute('UPDATE diagnostic_problem SET reviewed=1 WHERE id=?',(reference[4:],)).rowcount:raise ValueError('This problem is no longer in the recent history.')

def register(app,db,account,administrator,events):
    from flask import jsonify,request
    from .library_setup import LibrarySetup
    @app.get('/api/admin/problems')
    @administrator
    def recent_problems():
        database=db();LibrarySetup.admin(database,account())
        page=request.args.get('page','1')
        if not re.fullmatch(r'[1-9][0-9]{0,2}',page):raise ValueError('Choose a problem page.')
        from .updates import bundled_manifest
        result=events.listing(database,page=int(page),status=request.args.get('status','open'),level=request.args.get('level','all'),component=request.args.get('component','all'),query=request.args.get('q',''))
        result['appVersion']=bundled_manifest()['releases'][0]['version']
        LibrarySetup.admin(database,account());return jsonify(result)
    @app.post('/api/admin/problems/<reference>/review')
    @administrator
    def review_problem(reference):
        body=request.get_json(silent=True)
        if body!={'confirm':True} or type(body.get('confirm')) is not bool:raise ValueError('Confirm that you reviewed this problem.')
        database=db()
        with database:
            database.execute('BEGIN IMMEDIATE');LibrarySetup.admin(database,account());events.review(database,reference)
        return jsonify(ok=True,message='Marked reviewed. This does not retry or change the job. A new occurrence will appear again.')
