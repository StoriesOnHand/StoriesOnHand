"""Native Stories on Hand application with owner-authorized, isolated test acquisition."""
from collections import defaultdict, deque
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from datetime import datetime,timedelta,timezone
from functools import wraps
from io import BytesIO
import hmac
import hashlib
import json
import os
from pathlib import Path
import re
from .static_cache import cache_bundle, install_bundles
import secrets
import sqlite3
import threading
import time
from urllib.parse import urlsplit

from flask import Flask, Response, g, jsonify, request, session, send_file, redirect
from werkzeug.exceptions import HTTPException, NotFound
import traceback
from werkzeug.security import check_password_hash

from storiesonhand_core.library import Library, Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.naming import Naming, TOKENS as NAMING_TOKENS
from storiesonhand_core.accounts import Accounts,AuthSessions
from .catalog import ALL_KINDS, Catalog, CatalogUnavailable, plain
from .media_auth import MediaAuth,MediaAuthError
from .engine import Engine
from .services import ServiceError
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.languages import LanguagePreferences,LANGUAGES,MODES
from .availability import Availability
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.reading_access import ReadingAccess
from storiesonhand_core.schema import apply as apply_schema
from storiesonhand_core.media_types import MediaTypes,type_visible
from .directory import UserDirectory
from .connections import ConnectionSettings
from .collections import Collections
from .browse import Browse
from .inventory import LibraryInventory
from .search import ProgressiveSearch
from .library_delivery import LibraryDelivery
from .library_removal import LibraryRemoval,SCHEMA as REMOVAL_SCHEMA,retired
from .migration import HistoryMigration
from storiesonhand_core.history import imported_summary
from storiesonhand_core.reading_history import summary as reading_history_summary
from storiesonhand_core import chapter_scope
from storiesonhand_core.seasons import SeasonRequests,whole_season,includes as season_included
from storiesonhand_core.community import Community,SCHEMA as COMMUNITY_SCHEMA,ISSUE_TYPES
from .readers import public_readers,reading_targets
from . import book_reader, comic_reader, opds, pdf_reader
from .reader_accounts import ReaderAccounts,ReaderWorker,PROVIDERS as READER_PROVIDERS,SCHEMA as READER_ACCOUNT_SCHEMA
from .addresses import valid_url
from storiesonhand_core.privileges import initialize as initialize_privileges,allows as privilege,capabilities
from .instance_settings import InstanceSettings

ROOT = Path(__file__).resolve().parent
OWNER_SESSION_SECONDS = 7 * 24 * 3600


def owner_token_hash(token):
    return hashlib.sha256(('storiesonhand-owner-session\0'+token).encode()).hexdigest()


def create_app(configuration=None, *, catalog=None, media_auth=None):
    video_only=os.getenv('STORIESONHAND_VIDEO_ONLY')=='1'
    if configuration is None:
        path=Path(os.environ.get('STORIESONHAND_CONFIG','/config/settings.json'))
        data=Path(os.environ.get('STORIESONHAND_DATA_DIR','/data'))
        from .state_bridge import routing, require
        routing(path,data)
        if not path.is_file():path=data/'settings.json'
        if not path.is_file():
            from .first_run import FirstRun
            return FirstRun(data,lambda config:create_app(config,catalog=catalog,media_auth=media_auth))
        configuration=json.loads(path.read_text(encoding='utf-8'))
        require(Path(configuration.get('data_dir','/data')) == data)
    config=configuration
    config['_shared_catalog']=bool(video_only and not config.get('disable_background') and
        os.getenv('STORIESONHAND_SHARED_METADATA','1')=='1')
    data = Path(config.get('data_dir', '/data'))
    from .state_bridge import preflight
    preflight(data,config)
    data.mkdir(parents=True, exist_ok=True)
    connection_settings=ConnectionSettings(config,data)
    if video_only:
        if 'engine' in config:
            engine_cfg=config['engine']
            if 'library_write_roots' in engine_cfg:
                engine_cfg['library_write_roots']=[x for x in engine_cfg['library_write_roots'] if x!='/library/reading']
        config['_video_only']=True
        # Preserve existing connector credentials for upgrades. Never send them to the browser.
        config['illustrated_sources']={}
        config['native_reading_sources']=[]
        config['hardcover_key']=''
        config['services']={k:v for k,v in config.get('services',{}).items() if k not in ('audiobookshelf','grimmory','kavita','suwayomi','hardcover')}
    instance_settings=InstanceSettings(config)
    app = Flask(__name__, static_folder=str(ROOT / 'static'), static_url_path='/assets')
    install_bundles(app)
    public_origins = {value.rstrip('/') for value in [config['public_url'], *config.get('public_url_aliases', [])]}
    public_hosts = {urlsplit(value).hostname for value in public_origins}
    public_https = urlsplit(config['public_url']).scheme == 'https'
    alias_hosts = {urlsplit(value).hostname for value in config.get('public_url_aliases', [])} - {urlsplit(config['public_url']).hostname}
    app.config.update(SECRET_KEY=config['session_secret'], SESSION_COOKIE_NAME='gather_session',
                      SESSION_COOKIE_HTTPONLY=True, SESSION_COOKIE_SECURE=not (urlsplit(config['public_url']).scheme=='http' and urlsplit(config['public_url']).hostname in ('localhost','127.0.0.1')),
                      SESSION_COOKIE_SAMESITE='Lax', PERMANENT_SESSION_LIFETIME=timedelta(days=7),
                      MAX_CONTENT_LENGTH=65536, TRUSTED_HOSTS=[*public_hosts,'localhost', '127.0.0.1', *config.get('trusted_hosts',[])])
    owner = config['owner']
    catalogs = catalog or Catalog(config)
    searches = ProgressiveSearch(catalogs) if isinstance(catalogs,Catalog) else None
    browsing=Browse(config,catalogs)
    collection_catalog=Collections(config,catalogs)
    media=media_auth or MediaAuth(config)
    pending_pins={}
    attempts, attempt_lock = defaultdict(deque), threading.Lock()
    database = data / 'gather.sqlite3'
    fresh_video = video_only and not database.exists()
    with closing(sqlite3.connect(database)) as connection:
        Library(connection)
        Accounts(connection,owner)
        from storiesonhand_core.local_accounts import SCHEMA as LOCAL_ACCOUNTS_SCHEMA
        connection.executescript(LOCAL_ACCOUNTS_SCHEMA)
        initialize_privileges(connection)
        Jobs(connection)
        Profiles(connection)
        from storiesonhand_core import job_history
        job_history.install(connection)
        connection.executescript(COMMUNITY_SCHEMA)
        connection.executescript(REMOVAL_SCHEMA)
        connection.executescript(READER_ACCOUNT_SCHEMA)
        ContentPolicies(connection)
        apply_schema(connection)
        if fresh_video:
            connection.execute("INSERT OR IGNORE INTO engine_setting VALUES('video-startup-v1','fresh')")
        # Changing the owner password in settings signs out every owner session.
        fingerprint=hashlib.sha256(('storiesonhand-owner-password\0'+str(owner.get('password_hash',''))).encode()).hexdigest()
        stored=connection.execute("SELECT value FROM engine_setting WHERE key='owner-password-fingerprint'").fetchone()
        if not stored or stored[0]!=fingerprint:
            connection.execute('DELETE FROM owner_session')
            connection.execute("INSERT INTO engine_setting(key,value) VALUES('owner-password-fingerprint',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(fingerprint,))
        connection.execute('DELETE FROM owner_session WHERE created<?',(time.time()-OWNER_SESSION_SECONDS,))
        connection.commit()  # journal_mode cannot change inside an open transaction
        connection.execute('PRAGMA journal_mode=WAL')
        connection.commit()
        if not video_only:
            native_sources=connection.execute("SELECT value FROM engine_setting WHERE key='native-reading-sources'").fetchone()
            if native_sources:
                selected=json.loads(native_sources[0]);config['native_reading_sources']=[v for v in selected if v in ('webtoon','toonily','mangadex')]
            saver=connection.execute("SELECT value FROM engine_setting WHERE key='mangadex-data-saver'").fetchone()
            if saver:config['mangadex_data_saver']=saver[0]=='true'
    from .library_setup import LibrarySetup,register as register_library_setup
    library_setup=LibrarySetup(config)
    inventory=LibraryInventory(config)
    inventory.start()
    engine=Engine(config,catalogs,inventory)
    library_setup.engine=engine
    config['_managed_seeds']=False
    config['_seed_minutes']=None
    with closing(sqlite3.connect(database)) as settings_db:
        seed=settings_db.execute("SELECT value FROM engine_setting WHERE key='video-seed-minutes'").fetchone()
        if seed:config['_seed_minutes']=json.loads(seed[0])
        config['_managed_seeds']=bool(settings_db.execute(
            "SELECT 1 FROM engine_setting WHERE key='video-managed-seeds' AND value='true'").fetchone())
        hold=settings_db.execute("SELECT value FROM engine_setting WHERE key='torrent-hold-minutes'").fetchone()
        config['_torrent_hold']=int(hold[0]) if hold else 0
    with closing(sqlite3.connect(database)) as check:
        if config.get('disable_background') and Jobs(check).enabled() and check.execute("SELECT 1 FROM engine_setting WHERE key='new-video-only'").fetchone():
            config['_video_worker']=True
    if config.get('_video_worker'):inventory.start()
    directory=UserDirectory(config)
    directory.start()
    if not video_only:
        reader_worker=ReaderWorker(config)
        reader_worker.start()
    migration=HistoryMigration(config,catalogs)

    def downloads_enabled():return bool(config.get('engine',{}).get('configured') and Jobs(db()).enabled())

    def owned_request(identity,*,manage=False):
        principal=account()
        row=db().execute('SELECT * FROM request WHERE id=?',(identity,)).fetchone()
        if row is None:return None
        if row['owner_id']!=principal.id and not (principal.is_admin or manage and privilege(db(),principal,'requests.manage')):
            raise MediaAuthError('This request belongs to another account.',403)
        item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
        if not filter_content([item]):raise PermissionError('Content is unavailable for this account')
        return row

    def db():
        if 'db' not in g:
            g.db = sqlite3.connect(database, timeout=10)
            g.library = Library(g.db)
            g.accounts = Accounts(g.db,owner)
            g.auth_sessions = AuthSessions(g.db,config['session_secret'])
            g.content_policies=ContentPolicies(g.db)
            apply_schema(g.db)
        return g.db

    def job_service():
        if not hasattr(g,'jobs'):g.jobs=Jobs(db())
        return g.jobs

    def reader_accounts():return ReaderAccounts(config,db())

    def service_links():
        result=[]
        for key,value in config.get('services',{}).items():
            try:url=valid_url(value.get('public_url'))
            except ValueError:continue
            result.append({'name':value.get('name',key.replace('_',' ').title()),'url':url})
        return result

    def saved_movie_present(identity,item):
        # Generic inventory does not prove a specific cut or a 4K request.
        if not video_only or item.get('kind')!='movie' or not item.get('ref'):
            return False
        row=db().execute("""SELECT catalog_id FROM request
            WHERE id=? AND variant='standard' AND edition='any'""",(identity,)).fetchone()
        return bool(row and viewer_availability().get(item,row[0])['inLibrary'])

    def series_library_counts(identity,item):
        if not video_only or item.get('kind') not in ('tv','anime') or not item.get('seasonList'):
            return None
        row=db().execute("SELECT catalog_id FROM request WHERE id=? AND variant='standard' AND edition='any'",(identity,)).fetchone()
        if not row:return None
        policy=SeasonRequests(db()).get(identity)
        counts={s['number']:s['episodeCount'] for s in item['seasonList']
                if type(s.get('number')) is int and type(s.get('episodeCount')) is int and 0<s['episodeCount']<=10000}
        if policy and any(n not in counts for n in policy.get('seasons',[])):return None
        available=viewer_availability().video_units(item,row[0])
        requested={(n,e) for n,count in counts.items() for e in range(1,count+1) if season_included(policy,n,e)}
        for season,numbers in (policy or {}).get('episodes',{}).items():
            requested.update((int(season),n) for n in numbers if season_included(policy,int(season),n))
        if not requested:return None
        return sum(f's{n:02}e{e:02}' in available for n,e in requested),len(requested)

    def request_summary(identity,item):
        from storiesonhand_core.request_policy import state as approval_state
        approval=approval_state(db(),identity)
        if approval!='approved':return {'state':approval,'approval':approval,'progress':0,'message':'Waiting for administrator approval.' if approval=='pending' else 'An administrator declined this request.','total':0,'ready':0}
        jobs=job_service()
        verify=viewer_availability().video_import_present if item['kind'] in ('movie','tv','anime') else None
        summary=jobs.summary(identity,import_present=verify)
        if summary['state'] in ('downloading','partial'):
            summary['transfers']=jobs.transfers(request_id=identity,include_job_id=True)
        summary['retryImport']=bool(engine.import_retry_jobs(db(),identity))
        if item['kind'] in ('tv','anime','movie') and summary['state'] in ('waiting','partial','monitoring','importing','downloading','blocked','failed'):
            from .video_guard import retry_details
            details=retry_details(db(),identity)
            if details:summary['retryDetails']=details
        if summary['state']=='partial':
            counts=series_library_counts(identity,item)
            if counts:
                ready,total=counts
                message=re.sub(r'^\d+ of \d+ episodes ready',f'{ready} of {total} episodes in your library',summary['message'])
                summary.update(ready=ready,total=total,progress=round(100*ready/total,1),message=message)
        if summary['state']=='saved':
            historical=imported_summary(db(),identity,item,inventory)
            if historical is None:historical=reading_history_summary(db(),identity,item,inventory)
            if historical is not None:return historical
            counts=series_library_counts(identity,item)
            if counts:
                ready,total=counts
                if ready==total:
                    return dict(state='available',progress=100,ready=ready,total=total,
                                retryImport=False,message=f'{ready} of {total} episodes in your library.')
                summary.update(ready=ready,total=total,progress=round(100*ready/total,1),
                               message=f'{ready} of {total} episodes in your library. Remaining episodes are saved.')
            if saved_movie_present(identity,item):
                return dict(state='available',progress=100,ready=1,total=1,
                            retryImport=False,message='Already in your library.')
        return summary

    def history_paths(row):
        if not db().execute('SELECT 1 FROM history_import WHERE request_id=? UNION ALL SELECT 1 FROM reading_history_import WHERE request_id=?',(row['id'],row['id'])).fetchone():return []
        item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
        roots=[Path(config.get('engine',{}).get(key,default)).resolve() for key,default in (('existing_root','/existing'),('library_root','/library'))]
        paths=[]
        for value in inventory.matches(item):
            path=Path(value).resolve()
            if path.is_file() and any(path.is_relative_to(root) for root in roots):paths.append(path)
        return sorted(set(paths),key=str)

    def request_dates(identity,created):
        dates=[created]
        dates.extend(row[0] for row in db().execute('SELECT created_at FROM history_import WHERE request_id=? UNION ALL SELECT created_at FROM reading_history_import WHERE request_id=?',(identity,identity)))
        return {'requested_at':min(dates),'last_requested_at':max(dates)}

    def filter_request_status(rows, metadata, status):
        # Filter authorized titles before pagination. A series can have episodes
        # in different stages at the same time, including an active season pack.
        states = {
            'pending': {'pending'}, 'saved': {'saved'}, 'waiting': {'waiting'}, 'searching': {'searching'},
            'downloading': {'downloading'}, 'importing': {'importing'},
            'attention': {'failed','blocked','manual','uncertain','missing'},
            'ready': {'available'},
        }
        if status not in states:
            raise ValueError('Choose a valid request status.')
        approvals = dict(db().execute("SELECT request_id,state FROM request_approval WHERE state!='approved'"))
        stages = {}
        for identity, state in db().execute('''SELECT DISTINCT s.request_id,j.state
                FROM job_subscription s JOIN acquisition_job j ON j.id=s.job_id
                WHERE j.detached=0 AND j.state!='expanded' '''):
            stages.setdefault(identity, set()).add(state)
        historical = {r[0] for r in db().execute('SELECT request_id FROM history_import UNION SELECT request_id FROM reading_history_import')}
        transfers = dict(db().execute("SELECT id,state FROM acquisition_job WHERE detached=0 AND state IN ('downloading','importing')"))
        def matches(identity):
            if identity in approvals:
                return approvals[identity] in states[status]
            active = stages.get(identity, set())
            if status=='searching':
                return 'searching' in active and request_summary(identity,metadata[identity]).get('searchingCount',0)>0
            if status in ('downloading','importing'):
                return bool(active and transfers) and any(
                    transfers.get(job_id) == status for job_id in job_service()._visible_active_ids(identity))
            if status in ('ready','saved') and not active and identity not in historical:
                counts=series_library_counts(identity,metadata[identity])
                present=counts[0]==counts[1] if counts else saved_movie_present(identity,metadata[identity])
                return present if status=='ready' else not present
            if status == 'ready':
                if 'available' not in active and identity not in historical:
                    return False
                return request_summary(identity, metadata[identity])['state'] == 'available'
            if status == 'saved':return False
            if status == 'attention' and 'available' in active:
                if request_summary(identity, metadata[identity])['state'] == 'missing':
                    return True
            return bool(active & states[status])
        return [row for row in rows if matches(row['id'])]

    def delivery_labels():
        # Reuse naming settings for this response only. File checks still run per item.
        if 'delivery_labels' not in g:
            g.delivery_labels = LibraryDelivery(config)
        return g.delivery_labels

    def page_requests(rows,principal,kind,owner_filter=None):
        if 'page' not in request.args:return rows,{},None
        page=int(request.args.get('page',1));size=int(request.args.get('per_page',40))
        if not 1<=page<=10000 or not 1<=size<=100:raise ValueError('Choose a valid request page.')
        status = request.args.get('status', 'all')
        if rows and status=='pending':
            pending={r[0] for r in db().execute("SELECT request_id FROM request_approval WHERE state='pending'")}
            rows=[r for r in rows if r['id'] in pending]
        elif status in ('downloading','importing'):
            # Narrow before decoding catalog JSON. Include indirect episode subscribers
            # for season packs, then apply the normal policy and selected-job checks.
            candidates={r[0] for r in db().execute('''
                SELECT s.request_id FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
                WHERE j.detached=0 AND j.state=?1
                UNION SELECT r.id FROM acquisition_job j JOIN request r ON r.catalog_id=j.catalog_id
                WHERE j.detached=0 AND j.state=?1 AND j.unit_key LIKE 'season-pack:%'
            ''',(status,))}
            rows=[r for r in rows if r['id'] in candidates]
        metadata={}
        for start in range(0,len(rows),900):
            ids=[row['id'] for row in rows[start:start+900]]
            for row in db().execute('SELECT r.id,c.metadata FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id IN ('+','.join('?' for _ in ids)+')',ids):metadata[row['id']]=json.loads(row['metadata'])
        allowed_refs={item['ref'] for item in filter_content(list(metadata.values()))}
        rows=[row for row in rows if row['id'] in metadata and metadata[row['id']]['ref'] in allowed_refs]
        if status != 'all':
            rows = filter_request_status(rows, metadata, status)
        by_id={row['id']:row for row in rows};grouped=set();units=[]
        all_scope=(request.args.get('scope')=='all' or owner_filter is not None) and privilege(db(),principal,'requests.view')
        for group in db().execute('''SELECT g.id,g.owner_id,c.metadata FROM collection_request g JOIN catalog c ON c.id=g.root_catalog_id
                WHERE (? OR g.owner_id=?)''',(all_scope,principal.id)):
            if owner_filter and group['owner_id']!=owner_filter:continue
            root=json.loads(group['metadata'])
            if kind and kind not in root.get('categories',[root['kind']]):continue
            if not filter_content([root]):continue
            members={r[0] for r in db().execute('SELECT request_id FROM collection_request_member WHERE group_id=?',(group['id'],))}&set(by_id)
            if members:
                grouped.update(members);units.append((max(by_id[i]['created_at'] for i in members),group['id'],members,True))
        units.extend((row['created_at'],row['id'],{row['id']},False) for row in rows if row['id'] not in grouped)
        units.sort(key=lambda unit:(unit[0],unit[1]),reverse=True)
        pages=max(1,(len(units)+size-1)//size);page=min(page,pages);offset=(page-1)*size
        selected=units[offset:offset+size];chosen=set().union(*(unit[2] for unit in selected))
        selected_groups={unit[1] for unit in selected if len(unit)>3 and unit[3]}
        return [row for row in rows if row['id'] in chosen],{'page':page,'perPage':size,'hasMore':offset+size<len(units),'total':len(units),'totalPages':pages},selected_groups

    def filter_content(items, principal=None):
        principal=principal or account()
        db();policy=g.content_policies.get(principal.id)
        def blocked_titles(rows):
            # Single-title library checks use the primary key. Recheck after enrichment.
            if isinstance(rows,(list,tuple)) and len(rows)==1:
                ref=rows[0].get('ref') if rows[0] is not None else None
                return {ref} if db().execute('SELECT 1 FROM blocked_title WHERE ref=?',(ref,)).fetchone() else set()
            return Community(db()).blocks()
        blocked=blocked_titles(items)
        candidates=[item for item in items if (not video_only or item.get('kind') in ('movie','tv','anime')) and item.get('ref') not in blocked and g.content_policies.categories_allowed(policy,item)]
        if policy['age'] is None and not policy['movieRating'] and not policy['tvRating']:
            return [item for item in candidates if g.content_policies.permits(policy,item)]
        # Fetch only public rating metadata in worker threads; all account and
        # SQLite policy decisions stay in the request thread.
        cutoff=time.time()-3600
        stale=[i for i,item in enumerate(candidates)
               if g.content_policies.needs_rating(policy,item)
               and (not item.get('usRatingChecked') or item.get('usRatingCheckedAt',0)<cutoff)]
        enriched=list(candidates)
        if stale:
            def rated(i):
                try:return catalogs.details(candidates[i])
                except CatalogUnavailable:return None
            with ThreadPoolExecutor(max_workers=min(8,len(stale))) as pool:
                for i,item in zip(stale,pool.map(rated,stale)):
                    enriched[i]=item
        from storiesonhand_core.privileges import active
        if not active(db(),principal):raise PermissionError()
        policy=g.content_policies.get(principal.id);blocked=blocked_titles(enriched)
        return [item for item in enriched if item is not None and item.get('ref') not in blocked and g.content_policies.permits(policy,item)]

    def mature_allowed():
        # Per-account grant that lets a family-only reading source (Toonily)
        # return mature titles for this user only.
        db();return bool(g.content_policies.get(account().id)['matureSources'])

    def catalog_item(identity):
        row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('Choose an existing title.')
        item=json.loads(row[0])
        if not filter_content([item]):raise PermissionError()
        return item

    def viewer_availability():
        if not hasattr(g,'availability'):
            g.availability=Availability(config,db(),inventory)
            g.viewer_requests={row[0] for row in db().execute('SELECT DISTINCT catalog_id FROM request WHERE owner_id=?',(account().id,))}
        return g.availability

    def remember(items):
        timing_policy = movie_availability.policy(db())
        evidence = viewer_availability()
        result = []
        with db():
            for item in items:
                item={key:value for key,value in item.items() if key not in ('inLibrary','availability','requestedGlobally','requestedByYou')}
                identity = g.library.catalog(kind=item['kind'], provider=item['provider'],
                                             provider_id=item['providerId'], title=item['title'], metadata=item,commit=False)
                stored=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])
                if stored.get('nativeMigration'):
                    from .native_cutover import check_access
                    try:check_access(db(),account().id,stored,identity)
                    except PermissionError:continue
                if stored.get('provider')=='suwayomi' and not stored.get('nativeMigration'):stored['cover']=f'/api/catalog/{identity}/cover'
                card = dict(stored, catalogId=identity, requestedByYou=identity in g.viewer_requests,
                            **evidence.get(stored, identity))
                timing = movie_availability.card_timing(stored, timing_policy)
                if timing:
                    card['release'] = timing
                result.append(card)
        return result

    def account():
        user=load_user()
        if not user:raise MediaAuthError('Please sign in to Stories on Hand.',401)
        return Principal(user['id'],can_request=bool(user['can_request']),is_admin=bool(user['is_admin']))

    def local_accounts():
        from storiesonhand_core.local_accounts import LocalAccounts
        return LocalAccounts(db(),owner['username'],OWNER_SESSION_SECONDS)

    def complete_local(identity, token):
        session.clear()
        session.update(user_id=identity,local_session=token,csrf=secrets.token_urlsafe(24))
        session.permanent=True
        return jsonify(ok=True,csrf=session['csrf'])

    def load_user():
        if hasattr(g,'current_user'):return g.current_user
        identity=session.get('user_id')
        if type(identity) is not int:return None
        db()
        user=g.accounts.get(identity)
        if not user or user['disabled']:
            session.clear();return None
        proof=session.get('media_session')
        if proof:
            record=g.auth_sessions.get(proof,identity)
            if not record:
                session.clear();return None
            if time.time()-record['checked']>=300:
                try:
                    if not media.validate(record['identity']):raise MediaAuthError()
                except MediaAuthError as error:
                    if error.status in (401,403):
                        g.auth_sessions.delete(proof);session.clear();return None
                    raise
                g.auth_sessions.checked(proof)
        elif session.get('local_session'):
            if not local_accounts().session_valid(session['local_session'],identity):
                session.clear();return None
        elif identity!=1:
            session.clear();return None
        else:
            token=session.get('owner_session')
            row=db().execute('SELECT created,seen FROM owner_session WHERE token_hash=?',(owner_token_hash(token),)).fetchone() if isinstance(token,str) else None
            now=time.time()
            if not row or row[0]<now-OWNER_SESSION_SECONDS:
                session.clear();return None
            if now-row[1]>=300:
                with db():db().execute('UPDATE owner_session SET seen=? WHERE token_hash=?',(now,owner_token_hash(token)))
        g.current_user=user
        LanguagePreferences(db()).detect(identity,request.headers.get('Accept-Language'))
        return user

    def complete_media(identity):
        db()
        user=g.accounts.external(identity['provider'],identity['server_id'],identity['remote_id'],identity['name'],
                                 owner_bindings=config.get('owner_bindings',[]))
        proof=g.auth_sessions.create(user['id'],identity)
        session.clear();session['user_id']=user['id'];session['media_session']=proof
        session['csrf']=secrets.token_urlsafe(24);session.permanent=True
        return jsonify(ok=True,csrf=session['csrf'])

    def authenticated(view):
        @wraps(view)
        def wrapper(*args, **kwargs):
            if not load_user():
                return jsonify(message='Please sign in to Stories on Hand.'), 401
            return view(*args, **kwargs)
        return wrapper

    def administrator(view):
        @wraps(view)
        @authenticated
        def wrapper(*args, **kwargs):
            live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(account().id,)).fetchone()
            if not live or not live['is_admin'] or live['disabled'] or live['merged_into'] is not None:
                return jsonify(message='Administrator access is required.'), 403
            return view(*args, **kwargs)
        return wrapper

    def delegated(capability):
        def decorate(view):
            @wraps(view)
            @authenticated
            def wrapper(*args,**kwargs):
                if not privilege(db(),account(),capability):raise PermissionError('This delegated permission is required.')
                return view(*args,**kwargs)
            return wrapper
        return decorate

    @app.before_request
    def video_surface():
        if not video_only:return None
        parts=set(request.path.lower().strip('/').split('/'))
        if parts.intersection({'reading','reader','readers','audiobooks','offline-audiobooks','shelfmark','readarr','opds','chapters','comic','book','pdf','mihon','reading-devices','reading-edition','reading-access','native-reading','reading-transfer','audiobookshelf','grimmory','kavita','suwayomi','hardcover'}):
            return jsonify(message='Not found'),404
        if request.endpoint=='static':
            name=request.view_args['filename']
            if '..' in name.split('/') or not (name.startswith('hub/') or name in ('providers/plex.svg','providers/emby.svg','providers/jellyfin.svg') or name in ('stories-icon.png','stories-mark.png','stories-wordmark.png','video-login.html','video-login.css','video-login.js')):
                return jsonify(message='Not found'),404
        if request.args.get('kind','').casefold() in {'book','audiobook','manga','manhwa','comic','webtoon'}:
            return jsonify(message='Not found'),404

    @app.before_request
    def protect_changes():
        if (request.method in ('GET', 'HEAD') and request.host.split(':')[0] in alias_hosts
                and not request.path.startswith('/api/') and request.path != '/health'):
            path = request.full_path if request.query_string else request.path
            return redirect(config['public_url'].rstrip('/') + path, code=308)
        if request.method not in ('GET', 'HEAD', 'OPTIONS'):
            origin = request.headers.get('Origin')
            if origin and origin.rstrip('/') not in public_origins:
                return jsonify(message='This request did not come from Stories on Hand.'), 403
            expected = session.get('csrf', '')
            provided = request.headers.get('X-CSRF-Token', '')
            if not expected or not hmac.compare_digest(expected, provided):
                return jsonify(message='Please refresh Stories on Hand and try again.'), 403
            if not request.is_json:
                return jsonify(message='A JSON request is required.'), 415
            if not video_only:
                if request.endpoint in ('reading_bundle.transfer','reading_bundle.transfer_batch','reading_bundle.transfer_match'):
                    from .reading_bundle import MAX_BYTES,BATCH_BYTES
                    maximum=MAX_BYTES if request.endpoint=='reading_bundle.transfer' else BATCH_BYTES
                    request.max_content_length=maximum
                    if request.content_length is not None and request.content_length>maximum:
                        return jsonify(message=f'Keep this reading import under {maximum//1024} KB.'),413
                if request.endpoint=='cbl':
                    from .cbl_shelf import MAX_BATCH_BYTES
                    request.max_content_length=MAX_BATCH_BYTES
                    if request.content_length is not None and request.content_length>MAX_BATCH_BYTES:
                        return jsonify(message='Keep the combined reading lists under 256 KB.'),413
            if not isinstance(request.get_json(silent=True),dict):
                return jsonify(message='A JSON object is required.'),400

    @app.after_request
    def headers(response):
        if video_only and request.path=='/api/session' and response.status_code==200:
            payload=response.get_json()
            policy=payload.get('contentPolicy')
            payload.pop('readingLibraries',None)
            payload.pop('nativeReadingSources',None)
            response.set_data(app.json.dumps(payload))
            if policy:
                for key in ('allowedKinds','visibleKinds'):
                    policy[key]=[v for v in policy.get(key,[]) if v in ('movie','tv','anime')]
                policy.pop('matureSources',None)
                response.set_data(app.json.dumps(payload))
        response.headers['X-Content-Type-Options'] = 'nosniff'
        response.headers['X-Frame-Options'] = 'DENY'
        response.headers['Referrer-Policy'] = 'no-referrer'
        response.headers['Permissions-Policy'] = 'camera=(), microphone=(), geolocation=()'
        if public_https:
            response.headers['Strict-Transport-Security'] = 'max-age=31536000'
        response.headers['Content-Security-Policy'] = "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' https: data:; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
        if request.endpoint=='offline_audiobooks':
            response.headers['Content-Security-Policy']+="; media-src 'self' blob:"
        cover_response=bool(re.fullmatch(r'/api/catalog/\d+/cover',request.path) and response.status_code in (200,304))
        response.headers['Cache-Control'] = 'private, no-cache' if cover_response else 'private, no-store' if request.path.startswith('/api/') or response.cache_control.no_store else 'no-cache'
        if cover_response:response.vary.add('Cookie')
        return cache_bundle(response)

    @app.teardown_appcontext
    def close_database(error):
        connection = g.pop('db', None)
        if connection is not None:
            connection.close()

    @app.errorhandler(Exception)
    def safe_error(error):
        from .diagnostics import ACTIONS
        action=request.endpoint if request.endpoint in ACTIONS else 'request'
        component=(request.view_args or {}).get('key')
        if isinstance(error,ServiceError):
            code='storage.permission' if action in ('create_folder','update_folder','setup_apply','setup_preview','storage_save','setup_status') else 'service.failed' if action in ('save_connection','test_connection') else 'app.check_failed'
            reference=engine.events.record(code,error,component=component,action=action)
            return jsonify(message=str(error) or 'The connection is unavailable.',reference=reference),422
        if isinstance(error,PermissionError):return jsonify(message='You do not have permission for this action.'),403
        if isinstance(error,MediaAuthError):return jsonify(message=error.message),error.status
        if isinstance(error, HTTPException):
            if (error.code==404 and request.method in ('GET','HEAD')
                    and not request.path.startswith(('/api','/assets'))
                    and 'text/html' in request.headers.get('Accept','')):
                # Saved links from the previous application are browser
                # navigation, not JSON API calls. Never follow a supplied URL.
                return redirect('/',code=302)
            return jsonify(message='The requested page or operation is unavailable.'), error.code
        if isinstance(error, (ValueError, TypeError)):
            if isinstance(error, TypeError):
                # Usually a programming error rather than bad input: record where
                # it happened (never the values) so it is not silently hidden.
                frame = traceback.extract_tb(error.__traceback__)[-1] if error.__traceback__ else None
                app.logger.warning('Rejected request after TypeError at %s:%s in %s', Path(frame.filename).name if frame else '?', frame.lineno if frame else '?', frame.name if frame else '?')
                reference=engine.events.record('app.invalid_type',error,action=action)
                return jsonify(message='The app could not process this action. Refresh and try again; report the reference if it repeats.',reference=reference),400
            return jsonify(message='Please check your selection and try again.'), 400
        if isinstance(error, CatalogUnavailable):
            reason=getattr(error,'reason',None)
            messages={'tmdb_missing':'Movies, TV and anime need a TMDB connection. An administrator can add a TMDB API key or API Read Access Token in Settings → Connections → TMDB.',
                      'tmdb_rejected':'TMDB rejected its saved credential. An administrator should test or update the TMDB connection in Settings → Connections.',
                      'tmdb_busy':'TMDB is limiting requests. Please wait a moment and try again; existing files are unchanged.',
                      'tmdb_unreachable':'The server could not reach TMDB. Check the TMDB connection and outbound network access in Settings → Connections.'}
            reference=engine.events.record('catalog.'+reason if reason in messages else 'catalog.failed',error,component='tmdb' if reason in messages else 'catalog',action=action)
            return jsonify(message=messages.get(reason,'This catalog is temporarily unavailable. Please try again.'),reference=reference,catalog='tmdb' if reason in messages else None), 503
        app.logger.error('Stories on Hand operation failed (%s); private diagnostic values suppressed', type(error).__name__)
        reference=engine.events.record('app.failed',error,action=action)
        return jsonify(message='Stories on Hand could not complete that operation. Refresh and check its status before trying again.',reference=reference), 500

    @app.get('/')
    @app.get('/login')
    @app.get('/login/')
    @app.get('/login/<path:legacy>')
    @app.get('/discover')
    @app.get('/discover/')
    @app.get('/discover/<path:legacy>')
    @app.get('/search')
    @app.get('/free')
    @app.get('/charts')
    @app.get('/explore')
    @app.get('/requests')
    @app.get('/library')
    @app.get('/watchlist')
    @app.get('/notifications')
    @app.get('/issues')
    @app.get('/settings/account')
    @app.get('/settings/backups')
    @app.get('/settings/lists')
    @app.get('/settings')
    @app.get('/settings/updates')
    @app.get('/settings/profiles')
    @app.get('/settings/server')
    @app.get('/settings/policies')
    @app.get('/settings/notification-settings')
    @app.get('/settings/notifications-admin')
    @app.get('/settings/setup')
    @app.get('/setup')
    @app.get('/settings/libraries')
    @app.get('/settings/recycle-bin')
    @app.get('/settings/subtitles')
    @app.get('/settings/audiobooks')
    @app.get('/settings/users')
    @app.get('/settings/migration')
    @app.get('/settings/arr-migration')
    @app.get('/settings/activity')
    @app.get('/settings/blocklist')
    @app.get('/settings/instance')
    @app.get('/calendar')
    @app.get('/dashboard')
    @app.get('/wanted')
    @app.get('/releases')
    @app.get('/backups')
    @app.get('/lists')
    @app.get('/library-tools')
    def index(legacy=None):
        if video_only:
            path=request.path.rstrip('/')
            if not load_user():
                response=app.send_static_file('video-login.html')
            elif path=='/notifications':
                return redirect('/settings?tab=general&inbox=1')
            elif path in ('/setup','/settings/setup'):
                return redirect('/settings?tab=general&setup=1')
            elif path.startswith('/settings/'):
                section=path.split('/')[-1]
                if section=='migration':return redirect('/settings?tab=system&panel=seerr')
                if section=='arr-migration':return redirect('/settings?tab=system&panel=migration')
                if section in ('subtitles','lists','instance','blocklist','backups','notifications-admin','notification-settings','server'):
                    return redirect('/settings?tab=system&panel='+section)
                tab={'updates':'updates','libraries':'libraries','profiles':'quality','users':'household','setup':'connections'}.get(section,'general')
                return redirect('/settings?tab='+tab)
            else:
                try:response=app.send_static_file('hub/index.html')
                except NotFound:response=app.response_class('Video UI unavailable. Run npm run build in ui/ before starting the server.',status=503,mimetype='text/plain')
            response.headers['Cache-Control']='private, no-store'
            return response
        if request.path.rstrip('/') in ('', '/login', '/search', '/discover', '/library', '/watchlist', '/requests',
                                        '/calendar', '/dashboard', '/wanted', '/releases', '/issues', '/settings') and load_user():
            try:
                response = app.send_static_file('hub/index.html')
            except NotFound:
                # The legacy bookmark handler redirects HTML 404s back here.
                response = app.response_class(
                    'Video UI unavailable. Run npm run build in ui/ before starting the server.',
                    status=503, mimetype='text/plain')
            response.headers['Cache-Control'] = 'private, no-store'
            return response
        return app.send_static_file('index.html')

    if not video_only:
        @app.get('/offline-audiobooks/')
        def offline_audiobooks():
            return app.send_static_file('offline-audio.html')

        offline_assets=('offline-audio-worker.js','offline-audio.html','offline-audio-store.js',
                        'offline-audio-player.js','offline-audio.css')
        offline_revision=hashlib.sha256()
        for name in offline_assets:
            offline_revision.update((ROOT/'static'/name).read_bytes())
        offline_worker=(ROOT/'static'/'offline-audio-worker.js').read_text(encoding='utf-8').replace(
            'ASSET_REVISION',offline_revision.hexdigest()[:16])

        @app.get('/offline-audiobooks/worker.js')
        def offline_audiobooks_worker():
            return app.response_class(offline_worker,mimetype='text/javascript',headers={'Cache-Control':'no-cache'})

    @app.get('/health')
    def health():
        return jsonify(ok=True, mode='shared-library-test' if config.get('engine',{}).get('import_mode')=='shared-library' else 'isolated-test')

    @app.get('/license')
    def license_text():
        from .branding import legal_page
        return legal_page('license')

    @app.get('/api/source')
    @authenticated
    def source_offer():
        path=ROOT.parent/'source-offer.tar.gz'
        if not path.is_file():return jsonify(message='This development build has no packaged source. Ask its operator for the matching source.'),404
        return send_file(path,mimetype='application/gzip',as_attachment=True,download_name='storiesonhand-source.tar.gz')

    @app.get('/disclaimer')
    @app.get('/ai-disclosure')
    def disclaimer_text():
        from .branding import legal_page
        return legal_page(request.path.lstrip('/'))

    @app.get('/api/session')
    def get_session():
        user=load_user()
        if 'csrf' not in session:
            session['csrf'] = secrets.token_urlsafe(24)
        # Combine initial reads only for a signed-in browser booting the hub.
        extra={'preferences':preference_payload()} if user and request.args.get('include')=='preferences' else {}
        return jsonify(**extra,user={'id':user['id'],'name':user['display_name'],'username':user['username'],'admin':bool(user['is_admin']),
                            'canRequest':bool(user['can_request']), 'capabilities':capabilities(db(),account())}
                       if user else None, providers=media.enabled(),csrf=session['csrf'],testing=False,downloadsEnabled=downloads_enabled(),
                       setupRequired=bool(user and user['is_admin'] and onboarding_required(db(),config)),sharedLibrary=config.get('engine',{}).get('import_mode')=='shared-library',readingLibraries=public_readers(config) if user else [],nativeReadingSources=config.get('native_reading_sources',[]) if user else [],contentPolicy=g.content_policies.get(user['id']) if user else None,visibleMediaKinds=MediaTypes(db()).get() if user else None,instance=instance_settings.public())

    @app.post('/api/login')
    def login():
        body = request.get_json(silent=True)
        if not isinstance(body,dict):return jsonify(message='Enter a username and password.'),400
        # Rate-limit by client address (the real client when trusted_proxy_hops
        # is configured) and by username, so one noisy client cannot lock out
        # every other visitor arriving through the same reverse proxy.
        address = request.remote_addr or 'unknown'
        name = body.get('username') if isinstance(body.get('username'), str) else ''
        keys = ('login:'+address+':'+name.casefold()[:256], 'login-client:'+address)
        now = time.monotonic()
        with attempt_lock:
            if len(attempts) > 1000:
                for key in list(attempts):
                    if not attempts[key] or attempts[key][-1] < now - 900:
                        attempts.pop(key)
            for key, limit in zip(keys, (10, 30)):
                history = attempts[key]
                while history and history[0] < now - 900:
                    history.popleft()
                if len(history) >= limit:
                    return jsonify(message='Too many sign-in attempts. Please try again in 15 minutes.'), 429
            for key in keys:attempts[key].append(now)
        password = body.get('password')
        if not isinstance(password, str) or len(password) > 256:
            return jsonify(message='The username or password was not recognized.'), 401
        if not name or len(name)>256:
            return jsonify(message='The username or password was not recognized.'),401
        if name.casefold()!=owner['username'].casefold():
            local=local_accounts().login(name,password,owner.get('password_hash',''))
            if not local:return jsonify(message='The username or password was not recognized.'),401
            with attempt_lock:attempts.pop(keys[0],None)
            return complete_local(*local)
        if not check_password_hash(owner.get('password_hash',''),password):
            return jsonify(message='The username or password was not recognized.'),401
        with attempt_lock:attempts.pop(keys[0],None)
        token = secrets.token_urlsafe(32)
        with db():
            db().execute('DELETE FROM owner_session WHERE created<?', (time.time()-OWNER_SESSION_SECONDS,))
            db().execute('INSERT INTO owner_session VALUES(?,?,?)', (owner_token_hash(token), time.time(), time.time()))
        session.clear()
        session['user_id'] = 1
        session['owner_session'] = token
        session['csrf'] = secrets.token_urlsafe(24)
        session.permanent = True
        return jsonify(ok=True, csrf=session['csrf'])

    @app.post('/api/logout')
    @authenticated
    def logout():
        if session.get('local_session'):local_accounts().logout(session['local_session'])
        if session.get('media_session'):
            db();g.auth_sessions.delete(session['media_session'])
        if isinstance(session.get('owner_session'),str):
            with db():db().execute('DELETE FROM owner_session WHERE token_hash=?',(owner_token_hash(session['owner_session']),))
        session.clear()
        return jsonify(ok=True)

    def media_rate_limit(scope='media',username=None):
        address=request.remote_addr or 'unknown'
        # Media sign-in is keyed by client and username so one client's typos
        # cannot lock every other visitor out; other scopes keep one key.
        keys=[(scope+'-client:'+address,30),(scope+':'+address+':'+username.strip().casefold()[:128],10)] if isinstance(username,str) else [(scope+':'+address,10)]
        now=time.monotonic()
        with attempt_lock:
            for key,limit in keys:
                history=attempts[key]
                while history and history[0]<now-900:history.popleft()
                if len(history)>=limit:raise MediaAuthError('Too many sign-in attempts. Please try again in 15 minutes.',429)
            for key,_ in keys:attempts[key].append(now)

    @app.post('/api/admin/local-invitations')
    @administrator
    def invite_local_member():
        result=local_accounts().invite(account(),request.get_json(silent=True))
        response=jsonify(result)
        response.headers['Cache-Control']='no-store'
        return response,201

    @app.get('/api/admin/local-invitations')
    @administrator
    def list_local_invitations():
        manager=local_accounts();actor=account()
        response=jsonify(items=manager.pending(actor),resetAccounts=manager.reset_accounts(actor))
        response.headers['Cache-Control']='no-store'
        return response

    @app.post('/api/admin/local-invitations/revoke')
    @administrator
    def revoke_local_invitation():
        return jsonify(local_accounts().revoke(account(),request.get_json(silent=True)))

    @app.post('/api/auth/local-invitation')
    def accept_local_invitation():
        if load_user():return jsonify(message='Sign out before accepting an invitation.'),409
        media_rate_limit(scope='local-invitation')
        return complete_local(*local_accounts().accept(request.get_json(silent=True)))

    @app.post('/api/auth/media/<provider>')
    def media_login(provider):
        if session.get('user_id'):return jsonify(message='Sign out before switching accounts.'),409
        body=request.get_json(silent=True) or {}
        media_rate_limit(username=body.get('username'))
        return complete_media(media.authenticate(provider,body.get('username'),body.get('password')))

    @app.post('/api/auth/plex/start')
    def plex_start():
        if session.get('user_id'):return jsonify(message='Sign out before switching accounts.'),409
        media_rate_limit()
        now=time.monotonic()
        for identity,value in list(pending_pins.items()):
            if value['expires']<now:pending_pins.pop(identity,None)
        if len(pending_pins)>=500:raise MediaAuthError('Please try signing in again shortly.',429)
        proof=secrets.token_urlsafe(24)
        pin=media.start_plex()
        pending_pins[proof]={'pin_id':pin['pin_id'],'expires':now+300}
        session['plex_flow']=proof
        return jsonify(authorizationUrl=pin['authorization_url'])

    @app.post('/api/auth/plex/complete')
    def plex_complete():
        flow=session.get('plex_flow')
        record=pending_pins.get(flow)
        if not record or record['expires']<time.monotonic():
            raise MediaAuthError('Plex sign-in expired. Please try again.',401)
        identity=media.finish_plex(record['pin_id'])
        if identity is None:return jsonify(pending=True)
        pending_pins.pop(flow,None)
        return complete_media(identity)

    @app.get('/api/free-sources')
    @authenticated
    def free_sources():
        from storiesonhand_core.free_sources import catalog as free_catalog,response
        rows=free_catalog(request.args.get('q','').strip(),request.args.get('kind','all'))
        db();policy=g.content_policies.get(account().id);blocked=Community(db()).blocks()
        return jsonify(response([row for row in rows if row['ref'] not in blocked and g.content_policies.permits(policy,row)]))

    @app.get('/api/free-catalog')
    @authenticated
    def free_catalog_search():
        from .free_catalog import FreeCatalog
        data=FreeCatalog(catalogs).browse(request.args.get('source','standard'),request.args.get('q','').strip(),
            int(request.args.get('page','1')),LanguagePreferences(db()).policy(account().id)['language'])
        policy=g.content_policies.get(account().id);blocked=Community(db()).blocks()
        data['items']=[row for row in data['items'] if row['ref'] not in blocked and g.content_policies.permits(policy,row)]
        status=Availability(config,db(),inventory)
        for item in data['items']:
            stored=db().execute('SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?',(item['kind'],'free-source',item['providerId'])).fetchone()
            if stored:item.update(status.get(item,stored[0]))
        return jsonify(data)

    @app.post('/api/free-catalog/request')
    @authenticated
    def request_free_edition():
        from .free_catalog import FreeCatalog
        from .catalog import destination
        from storiesonhand_core.request_policy import allowed,state as approval_state
        body=request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'id','rightsConfirmed'} or body.get('rightsConfirmed') is not True:
            raise ValueError('Review the source’s rights and confirm permission for your country before downloading.')
        item,_=FreeCatalog(catalogs).resolve(body.get('id'))
        if not filter_content([item]):raise PermissionError('This edition is unavailable under your content settings.')
        item['destination']=destination(item)
        identity=g.library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
        with engine.lock:
            request_id=g.library.request(account(),identity)
            with db():db().execute('''INSERT INTO free_request_rights VALUES(?,?,?,?) ON CONFLICT(request_id)
                DO UPDATE SET source_id=excluded.source_id,rights_url=excluded.rights_url,confirmed_at=excluded.confirmed_at''',
                (request_id,item['providerId'],item['rightsUrl'],time.time()))
            with db():db().execute("INSERT INTO request_state VALUES(?,'saved','gather-test') ON CONFLICT DO NOTHING",(request_id,))
            enabled=downloads_enabled();approved=allowed(db(),request_id)
            if enabled and approved:engine.enqueue(request_id,dict(item,catalogId=identity))
        return jsonify(id=request_id,status='queued' if enabled and approved else 'saved' if approved else approval_state(db(),request_id),
                       message='Free edition queued from its publisher.' if enabled and approved else 'Free edition saved. Acquisition is paused.' if approved else 'Free edition is waiting for administrator approval.'),201

    @app.get('/api/search')
    @authenticated
    def search():
        query = request.args.get('q', '').strip()
        if not 2 <= len(query) <= 150:
            return jsonify(message='Enter at least two characters to search.'), 400
        visible=MediaTypes(db()).get()
        if video_only:visible=[k for k in visible if k in ('movie','tv','anime')]
        options={'enabled_kinds':visible} if set(visible)!=ALL_KINDS else {}
        if request.args.get('progressive')=='1' and searches is not None:
            flow=request.args.get('flow','')
            if not re.fullmatch(r'[A-Za-z0-9-]{0,64}',flow):raise ValueError('Refresh search and try again.')
            result=searches.snapshot(account().id,query,request.args.get('kind','all'),allow_mature=mature_allowed(),since=request.args.get('since'),flow=flow,**options)
        else:
            result = catalogs.search(query, request.args.get('kind', 'all'), allow_mature=mature_allowed(),**options)
        current=MediaTypes(db()).get()
        if current!=visible and request.args.get('progressive')=='1':result.update(unchanged=False,pending=True,retryAfterMs=350)
        result['items'] = remember(filter_content([item for item in result['items'] if type_visible(item,current)])) if result['items'] else []
        return jsonify(result)

    @app.get('/api/discover/spotlight')
    @authenticated
    def discover_spotlight():
        from .spotlight import ranked,display_genres
        kind=request.args.get('kind','all')
        allowed=set(MediaTypes(db()).get()).intersection(('movie','tv','anime'))
        if kind!='all':allowed.intersection_update([kind])
        if not allowed or not isinstance(catalogs,Catalog):return jsonify(items=[])
        chart=request.args.get('chart','trending')
        pool,source=ranked(catalogs,chart,allowed)
        visible=filter_content([item for item in pool if item['kind'] in allowed])
        return jsonify(items=display_genres(remember(visible[:50 if chart=='top' else 20])),source=source)

    @app.get('/api/discover')
    @authenticated
    def discover():
        kind = request.args.get('kind', 'movie')
        if kind not in ALL_KINDS:
            return jsonify(message='Choose a media type.'), 400
        if kind not in MediaTypes(db()).get():return jsonify(items=[],personalized=False,hidden=True,hasMore=False,total=0,page=1,message='This media type is hidden by the administrator.')
        principal=account();connection=db()
        if video_only and kind in ('movie','tv','anime') and isinstance(catalogs,Catalog) and (request.args.get('quick')=='1' or not (catalogs.tmdb_key or catalogs.shared_catalog)):
            from .keyless import SHELVES,discover as fast_discover
            shelf=request.args.get('shelf','')
            if shelf and shelf not in SHELVES:raise ValueError('Unknown category.')
            page=int(request.args.get('page',1));size=int(request.args.get('per_page',24))
            if not 1<=page<=20 or not 12<=size<=60:raise ValueError('Choose a valid page.')
            remote_page=page if (catalogs.tmdb_key or catalogs.shared_catalog) else 1
            pool=catalogs.cached(('quick',kind,shelf,bool((catalogs.tmdb_key or catalogs.shared_catalog)),remote_page),lambda:fast_discover(catalogs,kind,shelf,remote_page),ttl=1800)
            visible=filter_content(pool)
            if (catalogs.tmdb_key or catalogs.shared_catalog):
                return jsonify(items=remember(visible),personalized=False,hasMore=bool(pool) and page<20,page=page,total=len(visible))
            offset=(page-1)*size
            return jsonify(items=remember(visible[offset:offset+size]),personalized=False,hasMore=offset+size<len(visible),page=page,total=len(visible))
        history=[json.loads(row[0]) for row in connection.execute('''SELECT c.metadata FROM catalog c JOIN request r
                  ON r.catalog_id=c.id WHERE r.owner_id=? ORDER BY r.id''',(principal.id,))]
        # Legacy histories are linked only by verified provider/server/account IDs.
        # The local owner may use its explicitly staged owner bindings too.
        linked={tuple(row) for row in connection.execute('SELECT provider,server_id,remote_id FROM media_identity WHERE user_id=?',(principal.id,))}
        if principal.id==1:
            linked.update((entry['provider'],entry['server_id'],entry['remote_id']) for entry in config.get('owner_bindings',[]))
        imported_reading_refs={json.loads(row[0]).get('sourceRef') for row in connection.execute('SELECT h.details FROM reading_history_import h JOIN request r ON r.id=h.request_id WHERE r.owner_id=?',(principal.id,))}
        for legacy in config.get('legacy_histories',[]):
            if (legacy['provider'],legacy['server_id'],legacy['remote_id']) in linked:
                history.extend(entry for entry in legacy.get('items',[]) if entry.get('ref') not in imported_reading_refs)
        unique_history=[];seen_history=set()
        for entry in history:
            key=(entry.get('provider'),'tv' if entry.get('kind')=='anime' else entry.get('kind'),entry.get('providerId')) if entry.get('providerId') else entry.get('ref')
            if key not in seen_history:seen_history.add(key);unique_history.append(entry)
        history=unique_history
        for row in connection.execute('SELECT c.metadata,f.value FROM taste_feedback f JOIN catalog c ON c.id=f.catalog_id WHERE f.user_id=?',(principal.id,)):
            history=[item for item in history if item.get('ref')!=json.loads(row[0]).get('ref')]
            history.append(dict(json.loads(row[0]),feedback=row[1]))
        preferences=g.accounts.preferences(principal.id)
        personalized=False
        if history and preferences.get('recommendationsEnabled',True) and hasattr(catalogs,'recommend'):
            items,personalized=catalogs.recommend(principal.id,history,kind,hide_requested=preferences.get('hideRequested',True),allow_mature=mature_allowed())
        else:
            items=catalogs.cached(('discover-api',kind,mature_allowed()),lambda:catalogs.discover(kind,allow_mature=mature_allowed()),ttl=1800)
        if kind not in MediaTypes(db()).get():return jsonify(items=[],personalized=False,hidden=True,hasMore=False,total=0,page=1,message='This media type is hidden by the administrator.')
        label={'movie':'movies','tv':'shows','anime':'anime','book':'books','audiobook':'audiobooks','manga':'manga','manhwa':'manhwa','comic':'comics','webtoon':'webtoons'}[kind]
        def matches(saved):
            # Explanations are per member and per response; they are never
            # written into the shared catalog metadata.
            if not personalized:return {}
            from storiesonhand_core.taste import explain,identity as taste_identity
            reasons=explain(saved,history)
            return {str(item['catalogId']):reasons[taste_identity(item)] for item in saved if taste_identity(item) in reasons}
        if 'page' in request.args:
            page=int(request.args.get('page',1));size=int(request.args.get('per_page',48))
            if not 1<=page<=20 or not 12<=size<=60:raise ValueError('Choose a valid catalog page.')
            pool=browsing.expanded(kind,history if preferences.get('recommendationsEnabled',True) else [],principal.id,items,
                hide_requested=preferences.get('hideRequested',True),allow_mature=mature_allowed())
            if kind not in MediaTypes(db()).get():return jsonify(items=[],personalized=False,hidden=True,hasMore=False,total=0,page=page,message='This media type is hidden by the administrator.')
            allowed=filter_content(pool);offset=(page-1)*size;saved=remember(allowed[offset:offset+size])
            return jsonify(items=saved,matches=matches(saved),personalized=personalized,page=page,
                hasMore=offset+size<len(allowed),total=len(allowed),title='Picked for you' if personalized else 'Popular '+label)
        saved=remember(filter_content(items))
        return jsonify(items=saved,matches=matches(saved),personalized=personalized,
                       title='Picked for you · '+label if personalized else 'Popular '+label,
                       description='Based on your own requests and feedback.' if personalized else 'Explore the catalog.')

    @app.get('/api/charts/regions')
    @authenticated
    def chart_regions():
        return jsonify(items=browsing.regions())

    @app.get('/api/charts')
    @authenticated
    def charts():
        kind=request.args.get('kind','movie');region=request.args.get('region','world')
        if kind not in ALL_KINDS:raise ValueError('Choose a media type.')
        if kind not in MediaTypes(db()).get():return jsonify(items=[],hidden=True,limit=50,message='This media type is hidden by the administrator.')
        data=browsing.chart(kind,region)
        if kind not in MediaTypes(db()).get():return jsonify(items=[],hidden=True,limit=50,message='This media type is hidden by the administrator.')
        ranked=filter_content([dict(item,chartRank=index+1) for index,item in enumerate(data['items'][:50])])
        # Rankings belong to this chart response, never shared catalog metadata.
        saved=remember([{key:value for key,value in item.items() if key!='chartRank'} for item in ranked])
        for item,ranking in zip(saved,ranked):item['chartRank']=ranking['chartRank']
        return jsonify(**{key:value for key,value in data.items() if key!='items'},items=saved,limit=50)

    @app.post('/api/feedback')
    @authenticated
    def taste_feedback():
        body=request.get_json(silent=True) or {}
        identity,value=body.get('catalogId'),body.get('value')
        if type(identity) is not int or type(value) is not int or value not in (-1,1):
            return jsonify(message='Choose a title and a preference.'),400
        connection=db()
        if not connection.execute('SELECT 1 FROM catalog WHERE id=?',(identity,)).fetchone():
            return jsonify(message='Search for this title again.'),404
        metadata=json.loads(connection.execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])
        if not filter_content([metadata]):raise PermissionError()
        with connection:
            connection.execute('INSERT INTO taste_feedback VALUES(?,?,?) ON CONFLICT(user_id,catalog_id) DO UPDATE SET value=excluded.value',
                               (account().id,identity,value))
        return jsonify(ok=True,message='Your recommendation preferences have been updated.')

    @app.get('/api/catalog/<int:identity>')
    @authenticated
    def details(identity):
        row = db().execute('SELECT metadata FROM catalog WHERE id=?', (identity,)).fetchone()
        if row is None:
            return jsonify(message='Search for this title again.'), 404
        stored=json.loads(row[0]);metadata_unavailable=False
        if not filter_content([stored]):raise PermissionError()
        try:item=catalogs.details(stored,allow_mature=mature_allowed()) if isinstance(catalogs,Catalog) else catalogs.details(stored)
        except CatalogUnavailable:item=stored;metadata_unavailable=True
        if not filter_content([item]):raise PermissionError()
        visible=remember([item])
        if not visible:raise PermissionError()
        item=visible[0]
        if item['kind'] in ('movie','tv','anime') and config.get('engine',{}).get('import_mode')=='shared-library':
            from storiesonhand_core.profiles import has_routing_rules,library_folder
            if has_routing_rules(db(),item['kind']):
                folder=library_folder(db(),item) if item.get('routingMetadataVerified') else None
                item['automaticFolder']=folder['name'] if folder else None
        variant=request.args.get('variant','standard')
        if variant not in ('standard','4k'):raise ValueError('Choose HD or 4K.')
        existing = db().execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? ORDER BY (edition=?) DESC,id LIMIT 1', (account().id,identity,variant,'any')).fetchone()
        return jsonify(item=item, audience=g.content_policies.rating_details(item), acquisitionPaused=retired(db(),item['ref']), readers=[] if video_only else reading_targets(config,inventory,item), nativeBook=False if video_only else bool(book_reader.candidates(config,inventory,db(),identity,item,account()) or comic_reader.candidates(config,inventory,db(),identity,item,account()) or pdf_reader.candidates(config,inventory,db(),identity,item,account()) or audio_player.choices(config,inventory,db(),identity,item,account(),limit=1)), metadataUnavailable=metadata_unavailable, watchlisted=db().execute('SELECT 1 FROM watchlist WHERE user_id=? AND catalog_id=?',(account().id,identity)).fetchone() is not None, requested=existing is not None,requestId=existing['id'] if existing else None,requestSummary=request_summary(existing['id'],item) if existing else None,
                       requestLanguage=LanguagePreferences(db()).policy(account().id),languageNames=LANGUAGES,
                       seasonSelection=SeasonRequests(db()).get(existing['id']) if existing and item['kind'] in ('tv','anime') else None,
                       collectionAvailable=bool(item.get('movieCollection')) if item['kind']=='movie' else item['kind'] in ('book','audiobook') and bool(config.get('hardcover_key')))

    if not video_only:
        @app.get('/api/catalog/<int:identity>/readers')
        @authenticated
        def catalog_readers(identity):
            item=catalog_item(identity)
            choices=book_reader.candidates(config,inventory,db(),identity,item,account())
            result={'items':reading_targets(config,inventory,item),'libraries':public_readers(config)}
            if item['kind']=='audiobook':
                return jsonify(**result,title=item['title'],audio=audio_player.parts(config,inventory,db(),identity,item,account()))
            comics = comic_reader.candidates(config, inventory, db(), identity, item, account())
            if comics:
                result['comics'] = [{'edition': edition, 'label': path.stem[:180]}
                                    for edition, (_, path) in comics.items()]
                result['title'] = item['title']
            pdfs = pdf_reader.candidates(config, inventory, db(), identity, item, account())
            if pdfs:
                result['pdfs'] = [{'edition': edition, 'label': path.stem[:180]}
                                  for edition, (_, path) in pdfs.items()]
                result['title'] = item['title']
            if not choices:
                return jsonify(result)
            # Multiple files may represent different editions. Don't merge their progress.
            progress={row['edition']:row for row in db().execute(
                'SELECT edition,chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=?',
                (account().id,identity))}
            books=[{'edition':edition,'label':location[1].stem[:180],
                    'chapter':progress[edition]['chapter'] if edition in progress else 0,
                    'offset':progress[edition]['offset'] if edition in progress else 0}
                   for edition,location in choices.items()]
            result.update(books=books, title=item['title'])
            return jsonify(result)

        @app.route('/api/catalog/<int:identity>/book/<edition>/<int:chapter>', methods=['GET','POST'])
        @authenticated
        def catalog_book(identity,edition,chapter):
            item=catalog_item(identity)
            if not re.fullmatch(r'[0-9a-f]{64}',edition) or chapter>=book_reader.MAX_SPINE:
                return jsonify(message='Book or chapter not found.'),404
            location=book_reader.candidates(config,inventory,db(),identity,item,account()).get(edition)
            if location is None:
                return jsonify(message='Book or chapter not found.'),404
            if request.method=='POST':
                offset=request.json.get('offset')
                if set(request.json)!={'offset'} or type(offset) is not int or not 0<=offset<=10000:
                    raise ValueError('Choose a valid reading position.')
                with db():
                    db().execute("""INSERT INTO book_position VALUES(?,?,?,?,?)
                            ON CONFLICT(owner_id,catalog_id,edition) DO UPDATE SET
                            chapter=excluded.chapter,offset=excluded.offset""",
                            (account().id,identity,edition,chapter,offset))
                return jsonify(ok=True)
            try:
                return jsonify(title=item['title'],**book_reader.read_chapter(location,edition,chapter))
            except book_reader.READ_ERRORS:
                return jsonify(message='This edition or chapter could not be opened. It may be protected, damaged, or use an unsupported format.'),422

        @app.get('/api/catalog/<int:identity>/book/<edition>/image/<asset>')
        @authenticated
        def catalog_book_image(identity, edition, asset):
            item = catalog_item(identity)
            if not all(re.fullmatch(r'[0-9a-f]{64}', value) for value in (edition, asset)):
                return jsonify(message='Book image not found.'), 404
            location = book_reader.candidates(config, inventory, db(), identity, item, account()).get(edition)
            if location is None:
                return jsonify(message='Book image not found.'), 404
            try:
                image = book_reader.read_image(location, edition, asset)
            except book_reader.READ_ERRORS:
                return jsonify(message='Book image not found.'), 404
            return app.response_class(image, mimetype='image/png', headers={
                'Cache-Control': 'private, no-store', 'X-Content-Type-Options': 'nosniff',
                'Content-Security-Policy': "default-src 'none'; sandbox",
            })

        @app.get('/api/catalog/<int:identity>/comic/<edition>')
        @app.get('/api/catalog/<int:identity>/comic/<edition>/page/<int:number>')
        @authenticated
        def catalog_comic(identity, edition, number=None):
            item = catalog_item(identity)
            if not re.fullmatch(r'[0-9a-f]{64}', edition):
                return jsonify(message='Comic not found.'), 404
            location = comic_reader.candidates(config, inventory, db(), identity, item, account()).get(edition)
            if location is None:
                return jsonify(message='Comic not found.'), 404
            try:
                if number is None:
                    return jsonify(title=item['title'], pages=comic_reader.page_count(location, edition))
                encoded = comic_reader.page(location, edition, number)
            except KeyError:
                return jsonify(message='Comic page not found.'), 404
            except book_reader.READ_ERRORS:
                return jsonify(message='This comic could not be opened. The file may be damaged or unsupported.'), 422
            return app.response_class(encoded, mimetype='image/jpeg', headers={
                'Cache-Control': 'private, no-store', 'X-Content-Type-Options': 'nosniff',
                'Content-Security-Policy': "default-src 'none'; sandbox",
            })

        @app.get('/api/catalog/<int:identity>/pdf/<edition>')
        @authenticated
        def catalog_pdf(identity, edition):
            item = catalog_item(identity)
            if not re.fullmatch(r'[0-9a-f]{64}', edition):
                return jsonify(message='PDF not found.'), 404
            location = pdf_reader.candidates(config, inventory, db(), identity, item, account()).get(edition)
            if location is None:
                return jsonify(message='PDF not found.'), 404
            handle = pdf_reader.open_pdf(location, edition)
            try:
                stream, size = handle.__enter__()
            except book_reader.READ_ERRORS:
                return jsonify(message='This PDF is unsupported or exceeds the preview limit.'), 422
            try:
                response = send_file(stream, mimetype='application/pdf', as_attachment=True,
                                     download_name='document.pdf', conditional=False)
                response.content_length = size
                response.make_conditional(request, accept_ranges=True, complete_length=size)
            except BaseException:
                handle.__exit__(None, None, None)
                raise
            response.headers['Accept-Ranges'] = 'bytes'
            response.direct_passthrough = False
            response.call_on_close(lambda: handle.__exit__(None, None, None))
            return response

        from .reader_annotations import register as register_reader_annotations
        register_reader_annotations(app, config, inventory, db, account, authenticated, catalog_item)
        from .reading_transfer import register as register_reading_transfer
        register_reading_transfer(app,config,inventory,db,account,authenticated,catalog_item)
        from .reading_bundle import register as register_reading_bundle
        register_reading_bundle(app,config,inventory,db,account,authenticated,catalog_item)
        from . import audio_player
        audio_player.register(app,config,inventory,db,account,authenticated,catalog_item,catalogs)

        def reader_https():
            # The app port belongs behind the trusted HTTPS reverse proxy.
            return public_https and (request.is_secure or request.headers.get('X-Forwarded-Proto')=='https')

        @app.route('/api/account/reading-devices',methods=['GET','POST','DELETE'])
        @authenticated
        def reading_devices():
            connection=db()
            user=account().id
            now=int(time.time())
            if request.method=='GET':
                devices=connection.execute('SELECT id,label,expires FROM reader_device WHERE owner_id=? AND expires>? ORDER BY expires DESC',
                                           (user,now)).fetchall()
                return jsonify(enabled=reader_https(),url=config['public_url'].rstrip('/')+'/api/opds',items=[dict(row) for row in devices])
            if request.method=='DELETE':
                device=request.json.get('id')
                if set(request.json)!={'id'} or not isinstance(device,str) or not opds.DEVICE.fullmatch(device):
                    raise ValueError('Choose one of your reading devices.')
                with connection:
                    connection.execute('DELETE FROM reader_device WHERE owner_id=? AND id=?',(user,device))
                return jsonify(ok=True)
            if not reader_https():
                return jsonify(message='Use your HTTPS address to connect a reading app.'),400
            label=request.json.get('label')
            if set(request.json)!={'label'} or not isinstance(label,str) or not 1<=len(label.strip())<=64 or any(ord(c)<32 for c in label):
                raise ValueError('Enter a device name of up to 64 characters.')
            username,code=opds.credential()
            expires=now+90*86400
            with connection:
                connection.execute('BEGIN IMMEDIATE')
                connection.execute('DELETE FROM reader_device WHERE owner_id=? AND expires<=?',(user,now))
                if connection.execute('SELECT count(*) FROM reader_device WHERE owner_id=?',(user,)).fetchone()[0]>=12:
                    return jsonify(message='Remove a reading device before adding another.'),409
                connection.execute('INSERT INTO reader_device VALUES(?,?,?,?,?)',(username,user,label.strip(),opds.digest(code),expires))
            return jsonify(username=username,password=code,url=config['public_url'].rstrip('/')+'/api/opds',expires=expires),201

        def reader_principal():
            if not reader_https():
                return None
            auth=request.authorization
            if not auth or auth.type!='basic' or not opds.DEVICE.fullmatch(auth.username or '') or not opds.TOKEN.fullmatch(auth.password or ''):
                return None
            connection=db()
            device=connection.execute('SELECT owner_id,digest FROM reader_device WHERE id=? AND expires>?',
                                      (auth.username,int(time.time()))).fetchone()
            if not device or not hmac.compare_digest(device['digest'],opds.digest(auth.password)):
                return None
            user=g.accounts.get(device['owner_id'])
            if not user or user['disabled']:
                return None
            return Principal(user['id'],can_request=False,is_admin=bool(user['is_admin']))

        def reader_denied():
            if not reader_https():
                return Response('Use the HTTPS catalog address.',status=403)
            return Response('Enter your Stories on Hand device username and password.',status=401,
                            headers={'WWW-Authenticate':'Basic realm="Stories on Hand books", charset="UTF-8"'})

        @app.get('/api/opds')
        def reading_feed():
            principal=reader_principal()
            if principal is None:
                return reader_denied()
            after=request.args.get('after',default=0,type=int)
            if not 0<=after<2**63:
                raise ValueError('Choose a valid catalog page.')
            query=request.args.get('q','')[:100].strip()
            connection=db()
            placeholders=','.join('?' for _ in opds.KINDS)
            rows=connection.execute(f"""SELECT id,metadata FROM catalog WHERE kind IN ({placeholders}) AND id>?
                     AND (instr(lower(title),lower(?))>0 OR instr(lower(COALESCE(json_extract(metadata,'$.authors'),'')),lower(?))>0)
                     ORDER BY id LIMIT 121""",(*sorted(opds.KINDS),after,query,query)).fetchall()
            catalog_rows=[(row['id'],json.loads(row['metadata'])) for row in rows[:120]]
            visible={item['ref'] for item in filter_content([item for _,item in catalog_rows],principal)}
            results=[]
            next_id=None
            for index,(identity,item) in enumerate(catalog_rows):
                if item.get('ref') in visible:
                    choices=opds.editions(config,inventory,connection,identity,item,principal)
                    if choices:
                        results.append((identity,item,choices))
                if len(results)>=30 or index==119:
                    next_id=identity if len(rows)>index+1 else None
                    break
            url=config['public_url'].rstrip('/')+'/api/opds'
            return Response(opds.atom(url,after,next_id,query,results),content_type=opds.FEED)

        @app.get('/api/opds/<int:identity>/<edition>.<extension>')
        def reading_download(identity,edition,extension):
            principal=reader_principal()
            if principal is None:
                return reader_denied()
            row=db().execute('SELECT kind,metadata FROM catalog WHERE id=?',(identity,)).fetchone()
            if not row or row['kind'] not in opds.KINDS or extension not in opds.FORMATS or not re.fullmatch(r'[0-9a-f]{64}',edition):
                return jsonify(message='Reading file not found.'),404
            item=json.loads(row['metadata'])
            if not filter_content([item],principal):
                return jsonify(message='Reading file not found.'),404
            location=opds.editions(config,inventory,db(),identity,item,principal,extension).get(edition)
            if location is None:
                return jsonify(message='Reading file not found.'),404
            file=opds.open_edition(location,edition,extension)
            try:
                stream,size=file.__enter__()
            except book_reader.READ_ERRORS:
                return jsonify(message='Reading file not found.'),404
            try:
                title=re.sub(r'[^\w -]', '',item['title'])[:100].strip() or 'Reading file'
                response=send_file(stream,mimetype=opds.FORMATS[extension],as_attachment=True,
                                   download_name=title+'.'+extension,conditional=False)
                response.content_length=size
            except BaseException:
                file.__exit__(None,None,None)
                raise
            # Direct-passthrough send_file would skip Flask's close callbacks.
            response.direct_passthrough=False
            response.call_on_close(lambda:file.__exit__(None,None,None))
            return response

    @app.get('/api/catalog/<int:identity>/seasons')
    @authenticated
    def season_preview(identity):
        item=catalog_item(identity)
        if item['kind'] not in ('tv','anime'):raise ValueError('Choose a TV show or anime.')
        if request.args.get('inventory')!='1' or not item.get('seasonList'):
            item=catalogs.details(item)
            if not filter_content([item]):raise PermissionError()
            remember([item])
        own=db().execute("SELECT id,created_at FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(account().id,identity)).fetchone()
        scopes=SeasonRequests(db());own_scope=scopes.get(own[0]) if own else None
        saved=None
        if own and own_scope is None and not db().execute('SELECT 1 FROM job_subscription WHERE request_id=? LIMIT 1',(own[0],)).fetchone():
            from storiesonhand_core.request_policy import allowed
            if allowed(db(),own[0]):saved={'id':own[0],'createdAt':own[1]}
        requested=[scopes.get(r[0]) for r in db().execute('SELECT id FROM request WHERE catalog_id=?',(identity,))]
        rows=[]
        units=Availability(config,db(),inventory).video_units(item,identity)
        listings=item.get('seasonList',[])
        groups=None
        if item.get('provider')=='cinemeta':
            from .keyless import browse_seasons
            groups=browse_seasons(catalogs,item['providerId'])
            numbers=set(groups)
            numbers.update(int(k[1:].split('e')[0]) for k in units if re.fullmatch(r's[0-9]{2,4}e[0-9]+',k))
            listings=[dict(number=n,episodeCount=None) for n in sorted(numbers) if n<=1000]
        for season in listings:
            n=season['number']
            available={key for key in units if key.startswith(f's{n:02}e')}
            numbers=sorted(int(k.split('e')[1]) for k in available if re.fullmatch(r's[0-9]+e[0-9]+',k))
            rows.append(dict(season,available=numbers,availableEpisodes=len(available),requested=any(season_included(scope,n) for scope in requested),requestedByYou=bool(own and season_included(own_scope,n))))
            if groups is not None:rows[-1]['missingCount']=len(set(groups.get(n,{})).difference(numbers))
            excluded=set((own_scope or {}).get('excludedEpisodes',{}).get(str(n),[]))
            rows[-1]['coveredByYou']=bool(own and not saved and whole_season(own_scope,n) and not excluded.difference(numbers))
        return jsonify(items=rows,savedSeries=saved,canAddMissing=item.get('provider') in ('tmdb','cinemeta') and bool(account().can_request or account().is_admin),selection=own_scope,requestId=own[0] if own else None,ongoing=item.get('status') not in ('Ended','Canceled'))

    @app.post('/api/catalog/<int:identity>/episodes/unmonitor')
    @authenticated
    def unmonitor_episode(identity):
        item=catalog_item(identity)
        body=request.get_json()
        if item['kind'] not in ('tv','anime') or not isinstance(body,dict) or set(body)!={'season','episode','page'}:
            raise ValueError('Choose an episode from the show.')
        season,number=body['season'],body['episode']
        if type(season) is not int or not 0<=season<=1000 or type(number) is not int or not 1<=number<=10000:
            raise ValueError('Choose a valid episode.')
        from .video_tools import VideoTools
        item=catalogs.details(item)
        if not filter_content([item]):raise PermissionError()
        SeasonRequests.validate({'seasons':[],'episodeSelection':{'season':season,'page':body['page'],'numbers':[number]}},item,
            episode_page=lambda season,page:VideoTools(catalogs).episodes(item,season,page))
        with engine.lock:
            with db():
                db().execute('BEGIN IMMEDIATE')
                actor=g.library._request_actor(account())
                if not (actor.can_request or actor.is_admin):raise PermissionError()
                from storiesonhand_core.request_policy import check_actor_content
                check_actor_content(db(),actor,[identity])
                own=db().execute("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(actor.id,identity)).fetchone()
                if not own:raise ValueError('This show is not in your requests.')
                row=db().execute('SELECT 1 FROM job_subscription WHERE request_id=? LIMIT 1',(own[0],)).fetchone()
                SeasonRequests(db()).unmonitor(own[0],season,number)
            if row:
                from storiesonhand_core.request_policy import allowed
                if allowed(db(),own[0]):engine.enqueue(own[0],dict(item,catalogId=identity))
        return jsonify(message='Episode monitoring stopped for your request. Existing files are kept.')

    if not video_only:
        @app.get('/api/catalog/<int:identity>/chapters')
        @authenticated
        def chapter_preview(identity):
            item=catalog_item(identity)
            if item['kind'] not in ('manga','manhwa','webtoon'):raise ValueError('Choose an illustrated series.')
            page=int(request.args.get('page','1'))
            if page<1:raise ValueError('Choose a valid chapter page.')
            if item.get('nativeSource'):
                from .native_reading import NativeReading,SOURCES
                result=catalogs.cached(('native-chapter-preview',identity,page,mature_allowed()),lambda:NativeReading(config).chapters(item,page,mature_allowed()),ttl=300)
                own=db().execute("SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'",(account().id,identity)).fetchone()
                selection=chapter_scope.get(db(),own[0]) if own else None
                return jsonify(protectedThrough=(item.get('nativeMigration') or {}).get('after'),chapterRanges=selection['ranges'] if selection else [],wholeSeries=bool(own and not selection),
                               items=[{'number':row['number'],'name':row['name']} for row in result['items']],total=None,page=page,hasNext=result['hasMore'],source=SOURCES[item['nativeSource']['source']]['name'],completeCatalog=False,message='Public chapters are checked page by page. New chapters stay monitored; restricted episodes are never bypassed.')
            from .services import ReadingTitleNotFound
            def connector_chapters():
                try:return engine.services.illustrated_chapters(item,allow_mature=mature_allowed())
                except ReadingTitleNotFound:return None
            chapters=catalogs.cached(('chapter-preview',identity,mature_allowed()),connector_chapters,ttl=300,negative_ttl=60)
            if chapters is None:
                return jsonify(items=[],total=0,page=page,hasNext=False,source='Reading sources',completeCatalog=False,
                               noSourceMatch=True,message='No matching title was found in the enabled reading sources. Try searching for another title spelling or open the source catalog.')
            source=next((row['name'] for row in item.get('sourceBindings',[]) if chapters and row['mangaId']==chapters[0].get('_mangaId')),'Reading source')
            return jsonify(items=[{'number':row['chapterNumber'],'name':row['name']} for row in chapters[(page-1)*50:page*50]],
                           total=len(chapters),page=page,hasNext=page*50<len(chapters),source=source,
                           completeCatalog=False,message='All listed chapters are included when you add the series. New chapters stay monitored.')

    @app.get('/api/catalog/<int:identity>/cover')
    @authenticated
    def reading_cover(identity):
        item=catalog_item(identity)
        from storiesonhand_core.privileges import active
        def current_artwork():
            if not active(db(),account()):raise PermissionError()
            fresh=catalog_item(identity)
            return fresh['provider']==item['provider'] and fresh['providerId']==item['providerId']
        if item.get('kind') in ('book','audiobook'):
            from .artwork import book_cover,COVER_HOSTS
            def artwork():
                return book_cover(item,collection_catalog,catalogs,authorize=current_artwork)
            cover=catalogs.cached(('book-artwork',item['ref'],item['title'],tuple(item.get('authors',[])),tuple(item.get('isbn',[]))),artwork,ttl=3600,negative_ttl=60)
            from .public_imports import allowed_url
            if not current_artwork():return '',404
            if not isinstance(cover,str) or not allowed_url(cover,COVER_HOSTS):return '',404
            result=redirect(cover);result.headers['Cache-Control']='private, no-store';return result
        if item.get('nativeMigration') or item.get('provider')!='suwayomi' or not str(item.get('providerId','')).isdigit():return '',404
        base=config.get('services',{}).get('suwayomi',{}).get('url','').rstrip('/')
        if not base:return '',404
        response=engine.services.call('GET',base+'/api/v1/manga/'+item['providerId']+'/thumbnail',stream=True)
        try:
            mime=response.headers.get('Content-Type','').split(';')[0].strip().lower()
            if mime=='image/jpg':mime='image/jpeg'
            if mime not in ('image/jpeg','image/png','image/webp','image/gif'):return '',404
            chunks=[];size=0
            for chunk in response.iter_content(65536):
                size+=len(chunk)
                if size>3_000_000:return '',413
                chunks.append(chunk)
            content=b''.join(chunks)
            if not current_artwork():return '',404
            result=send_file(BytesIO(content),mimetype=mime)
            result.set_etag(hashlib.sha256(content).hexdigest())
            return result.make_conditional(request)
        finally:response.close()

    @app.get('/api/catalog/<int:identity>/collections')
    @authenticated
    def collection_options(identity):
        item=catalog_item(identity)
        return jsonify(items=collection_catalog.options(item))

    @app.get('/api/catalog/<int:identity>/collections/preview')
    @authenticated
    def collection_preview(identity):
        item=catalog_item(identity);plan=collection_catalog.resolve(item,request.args.get('ref',''),preferred_language=LanguagePreferences(db()).policy(account().id)['language'])
        visible=filter_content(plan['members'])
        return jsonify(**{key:plan[key] for key in ('ref','title','type','complete','expectedCount','reason')},
                       missingPositions=plan.get('missingPositions',[]),conflictingPositions=plan.get('conflictingPositions',[]),
                       bibliographySource=plan.get('bibliographySource'),
                       confirmationSource=plan.get('confirmationSource'),
                       reconciliation=plan.get('reconciliation',{}),
                       diagnostics=plan.get('diagnostics',[]),sourceEvidence=plan.get('sourceEvidence'),unresolvedVolumes=plan.get('unresolvedVolumes',[]),
                       description=plan.get('description',''),items=remember(visible),restricted=len(visible)!=len(plan['members']),knownCount=len(plan['members']))

    @app.post('/api/catalog/<int:identity>/collections/request')
    @authenticated
    def collection_request(identity):
        item=catalog_item(identity);key=request.json.get('ref')
        if not isinstance(key,str):raise ValueError('Choose a collection.')
        partial=request.json.get('knownOnly',False)
        if type(partial) is not bool:raise ValueError('Confirm the collection scope.')
        plan=collection_catalog.resolve(item,key,preferred_language=LanguagePreferences(db()).policy(account().id)['language'])
        visible=filter_content(plan['members'])
        selection=request.json.get('catalogIds')
        subset='catalogIds' in request.json
        if subset and (not isinstance(selection,list) or not 1<=len(selection)<=1000 or
                       any(type(i) is not int or not 0<i<2**63 for i in selection) or len(set(selection))!=len(selection)):
            raise ValueError('Choose the individual titles to request.')
        if not subset and len(visible)!=len(plan['members']):raise PermissionError()
        members=remember(visible)
        eligible=list(dict.fromkeys(member['catalogId'] for member in members))
        chosen=set(selection) if subset else set()
        if subset and not chosen<=set(eligible):raise ValueError('A selected title is no longer available in this collection.')
        selected=[i for i in eligible if i in chosen] if subset else eligible
        group,request_ids=g.library.request_group(account(),root_catalog_id=identity,source_ref=('selection:'+key+':selected') if subset else key,
            title=plan['title']+(' · Selected titles' if subset else ''),members=selected,
            expected_count=len(selected) if subset else plan['expectedCount'],source_complete=True if subset else plan['complete'],
            allow_partial=partial)
        engine.wake.set()
        count=len(selected) if subset else len(request_ids)
        return jsonify(id=group,requests=count,completeCatalog=plan['complete'] and not subset,message=f"{count} {'title' if count==1 else 'titles'} requested."),201

    @app.delete('/api/collection-requests/<int:identity>')
    @authenticated
    def delete_collection_request(identity):
        Jobs(db())
        if not g.library.delete_group(account(),identity):return jsonify(message='Collection request not found.'),404
        return jsonify(ok=True,message='Collection removed. Existing individual requests, files and client downloads were kept.')

    @app.post('/api/collection-requests/<int:identity>/monitor')
    @authenticated
    def monitor_collection(identity):
        group=db().execute('SELECT owner_id FROM collection_request WHERE id=?',(identity,)).fetchone()
        if not group or (group['owner_id']!=account().id and not account().is_admin):raise PermissionError()
        enabled=(request.get_json(silent=True) or {}).get('enabled')
        if type(enabled) is not bool:raise ValueError('Choose whether to monitor this collection.')
        if not db().execute('SELECT 1 FROM reading_collection_monitor WHERE group_id=?',(identity,)).fetchone():raise ValueError('This is not a monitored reading collection.')
        with db():db().execute('UPDATE reading_collection_monitor SET enabled=?,next_check=0 WHERE group_id=?',(int(enabled),identity))
        engine.wake.set()
        return jsonify(ok=True,message='Collection monitoring '+('enabled.' if enabled else 'paused. Existing requests are kept.'))

    @app.get('/api/admin/request-members')
    @administrator
    def request_members():
        search=request.args.get('q','')[:100]
        rows=db().execute("""SELECT id, display_name FROM gather_user
            WHERE disabled=0 AND merged_into IS NULL AND (can_request=1 OR is_admin=1)
            AND EXISTS(SELECT 1 FROM gather_user actor WHERE actor.id=? AND actor.is_admin=1 AND actor.disabled=0 AND actor.merged_into IS NULL)
            AND id<>? AND instr(lower(display_name),lower(?))>0
            ORDER BY display_name COLLATE NOCASE,id LIMIT 51""",(account().id,account().id,search)).fetchall()
        return jsonify(items=[{'id':r[0],'name':r[1]} for r in rows[:50]],more=len(rows)>50)

    @app.post('/api/admin/catalog/<int:identity>/request-for')
    @administrator
    def request_for_member(identity):
        body=request.get_json()
        if not isinstance(body,dict) or set(body)!={'memberId'} or type(body['memberId']) is not int:
            raise ValueError('Choose one member.')
        item=catalog_item(identity)
        if item.get('provider')=='free-source':
            raise ValueError('The member must confirm the publisher terms for this edition.')
        # Library.request rechecks both identities inside the same write transaction.
        recipient=Principal(body['memberId'],can_request=True)
        from storiesonhand_core.request_policy import fresh_rating
        checked=item
        if g.content_policies.needs_rating(g.content_policies.get(recipient.id),item) and not fresh_rating(item):
            try:checked=catalogs.details(dict(item))
            except CatalogUnavailable:raise ValueError('A current US rating is required for this request. Try again when the catalog is available.') from None
        request_id=g.library.request(recipient,identity,requested_by=account(),checked_ratings=checked)
        engine.wake.set()
        from storiesonhand_core.request_policy import state as approval_state
        status=approval_state(db(),request_id)
        return jsonify(id=request_id,status=status,
                       message='Request saved for this member.' if status=='approved' else 'Request is '+status+'.'),201

    @app.post('/api/requests')
    @authenticated
    def save_request():
        body = request.get_json(silent=True) or {}
        identity = body.get('catalogId')
        manual=body.get('manual',False)
        if type(manual) is not bool:raise ValueError('Choose a request mode.')
        if manual and not account().is_admin:raise PermissionError()
        if type(identity) is not int:
            return jsonify(message='Choose a title from the catalog.'), 400
        row = db().execute('SELECT id FROM catalog WHERE id=?', (identity,)).fetchone()
        if row is None:
            return jsonify(message='Search for this title again.'), 404
        metadata=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])
        if (video_only and metadata.get('kind') not in ('movie','tv','anime')) or not filter_content([metadata]):raise PermissionError()
        variant=body.get('variant','standard')
        if variant not in ('standard','4k'):raise ValueError('Choose HD or 4K.')
        edition='any'
        if 'options' in body:
            from storiesonhand_core.request_options import RequestOptions
            # Validate choices before creating or charging the request.
            choices=RequestOptions(db()).choices(identity)
            options=body['options']
            if not isinstance(options,dict) or set(options)-{'profileId','folderId','edition','useProfileQuality'} or type(options.get('useProfileQuality',False)) is not bool:raise ValueError('Choose approved request options.')
            if 'edition' in options and options['edition'] not in [row['id'] for row in choices['editions']]:raise ValueError('Choose a listed movie edition.')
            edition=options.get('edition','any')
            if options:
                live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(account().id,)).fetchone()
                if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only administrators can override request profiles or destinations.')
            for key,collection in (('profileId','profiles'),('folderId','folders')):
                if options.get(key) is not None and (type(options[key]) is not int or options[key] not in [row['id'] for row in choices[collection]]):raise ValueError('Choose an approved profile or folder.')
        if 'chapterSelection' in body:
            binding=metadata.get('nativeSource') or {}
            if body['chapterSelection'] is None or binding.get('source') not in config.get('native_reading_sources',[]):
                raise ValueError('Choose a chapter range from an enabled built-in reading source.')
        selection=body.get('seasonSelection');policy=None
        missing=body.get('missingOnly',False)
        if type(missing) is not bool or missing and (not selection or variant!='standard' or edition!='any' or metadata.get('provider') not in ('tmdb','cinemeta')):
            raise ValueError('Choose listed seasons of a show to request missing episodes.')
        if selection is not None:
            try:metadata=catalogs.details(metadata)
            except CatalogUnavailable:raise ValueError('Season information is unavailable. Try again before requesting.') from None
            if not filter_content([metadata]):raise PermissionError()
            from .video_tools import VideoTools
            try:policy=SeasonRequests.validate(selection,metadata,episode_page=lambda season,page:VideoTools(catalogs).episodes(metadata,season,page))
            except CatalogUnavailable:raise ValueError('The episode list is unavailable. Open this season again before requesting.') from None
        with engine.lock:
            if missing:
                if set(selection)!={'seasons'} or any(n<1 for n in policy['seasons']):
                    raise ValueError('Choose regular seasons only.')
                units=Availability(config,db(),inventory).video_units(metadata,identity)
                excluded={}
                for key in units:
                    match=re.fullmatch(r's([0-9]+)e([0-9]+)',key)
                    if match and int(match[1]) in policy['seasons']:
                        excluded.setdefault(str(int(match[1])),[]).append(int(match[2]))
                if excluded:policy['excludedEpisodes']={k:sorted(set(v)) for k,v in excluded.items()}
            if body.get('options'):
                live=db().execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(account().id,)).fetchone()
                if not live or not live[0] or live[1] or live[2] is not None:raise PermissionError('Only administrators can override request profiles or destinations.')
            previous=db().execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?',(account().id,identity,variant,edition)).fetchone()
            request_id = g.library.request(account(),identity,variant=variant,edition=edition,video_options=body.get('options'),
                                           chapter_selection=body.get('chapterSelection'),season_policy=policy,
                                           saved_series=body.get('savedSeries') if missing else None)
            if previous is None:engine.remember_start_mode(db(),request_id,manual)
            with db():
                db().execute("INSERT INTO request_state VALUES(?,'saved','gather-test') ON CONFLICT DO NOTHING", (request_id,))
            enabled=downloads_enabled()
            from storiesonhand_core.request_policy import allowed
            approved=allowed(db(),request_id)
            # Existing subscriptions need their new scope immediately, even when
            # the acquisition worker is paused. Enqueue only records subscriptions.
            revise=bool(previous and (body.get('chapterSelection') is not None or policy) and
                        db().execute('SELECT 1 FROM job_subscription WHERE request_id=? LIMIT 1',(request_id,)).fetchone())
            if approved and (enabled or revise):engine.enqueue(request_id,dict(metadata,catalogId=identity),manual=manual)
        if not approved:
            from storiesonhand_core.request_policy import state as approval_state
            status=approval_state(db(),request_id)
            return jsonify(id=request_id,status=status,downloadsEnabled=enabled,message='Waiting for administrator approval.' if status=='pending' else 'This request was declined by an administrator.'),201
        if enabled and manual and previous is None:
            return jsonify(id=request_id,status='manual',downloadsEnabled=True,
                           message='Request saved. Use Choose release to select a copy.'),201
        return jsonify(id=request_id, status='queued' if enabled else 'saved', downloadsEnabled=enabled,
                       message='Request queued. Stories on Hand will search your providers and choose a matching copy.' if enabled else 'Saved to Stories on Hand. Requests are currently paused.'), 201

    @app.get('/api/requests/transfers')
    @authenticated
    def live_transfers():
        # Only read the worker's samples. Browser tabs never contact a client
        # or trigger a metadata lookup, dispatch or file verification.
        from .operations import visible as permitted
        from storiesonhand_core.request_policy import allowed as approved
        conn=db()
        principal=account()
        if not conn.execute("SELECT 1 FROM acquisition_job WHERE detached=0 AND state='downloading' LIMIT 1").fetchone():
            return jsonify(items=[])
        household=request.args.get('scope')=='all' and privilege(conn,principal,'requests.view')
        enabled=MediaTypes(conn).get()
        clients={row[0]:('qBittorrent' if row[1].startswith(('qbittorrent:','qbittorrent-shared:'))
                         else 'SABnzbd' if row[1].startswith('sabnzbd:') else 'Download client')
                 for row in conn.execute("SELECT id,coalesce(client_id,'') FROM acquisition_job WHERE detached=0 AND state='downloading'")}
        jobs=job_service()
        candidates=conn.execute("""SELECT r.id,c.metadata,c.id AS catalog_id,c.kind,c.title
            FROM request r JOIN catalog c ON c.id=r.catalog_id
            WHERE (? OR r.owner_id=?) AND r.catalog_id IN
            (SELECT catalog_id FROM acquisition_job WHERE detached=0 AND state='downloading')
            ORDER BY r.id DESC""",(household,principal.id))
        result=[]
        for row in candidates:
            if row['kind'] not in ('movie','tv','anime') or row['kind'] not in enabled:
                continue
            if not permitted(conn,principal,row['metadata']) or not approved(conn,row['id']):
                continue
            transfers=jobs.transfers(request_id=row['id'],include_job_id=True)
            if transfers:
                for sample in transfers:
                    sample['client']=clients.get(sample['jobId'],'Download client')
                result.append(dict(id=row['id'],catalogId=row['catalog_id'],kind=row['kind'],
                                   title=row['title'],state='downloading',transfers=transfers))
        return jsonify(items=result)

    @app.get('/api/requests')
    @authenticated
    def list_requests():
        kind = request.args.get('kind') or None
        db();principal=account();owner_filter=request.args.get('owner')
        if owner_filter is not None:
            if not principal.is_admin:raise PermissionError('Only administrators can filter other users.')
            if not owner_filter.isdigit() or int(owner_filter)<1:raise ValueError('Choose a valid request owner.')
            owner_filter=int(owner_filter)
        if (request.args.get('scope')=='all' or owner_filter) and privilege(db(),principal,'requests.view'):
            if kind and kind not in ALL_KINDS:raise ValueError('Choose a media type.')
            # Approval badges need no full household scan. Only append a fixed SQL
            # clause, and keep the same per-account visibility checks in page_requests.
            approval_clause = (
                "r.id IN (SELECT request_id FROM request_approval WHERE state='pending') AND "
                if 'page' in request.args and request.args.get('status')=='pending' else ''
            )
            rows=[dict(row) for row in db().execute('''SELECT r.id,r.owner_id,r.created_at,r.variant,r.edition,c.kind,c.title,c.provider,c.provider_id,
                u.display_name AS owner FROM request r JOIN catalog c ON c.id=r.catalog_id LEFT JOIN gather_user u ON u.id=r.owner_id
                WHERE '''+approval_clause+'''(? IS NULL OR c.kind=? OR EXISTS(SELECT 1 FROM json_each(c.metadata,'$.categories') WHERE value=?)) ORDER BY r.created_at DESC,r.id DESC''',(kind,kind,kind))]
        else:rows = g.library.requests(account(), kind=kind)
        if owner_filter:rows=[row for row in rows if row['owner_id']==owner_filter]
        query = request.args.get('q', '').strip()
        if len(query) > 150:
            raise ValueError('Search titles with at most 150 characters.')
        if query:
            def title_key(value):
                return re.sub("['‘’ʼ＇]", "", value.casefold())
            needle = title_key(query)
            rows = [row for row in rows if needle and needle in title_key(row['title'])]
        rows,page_info,selected_groups=page_requests(rows,principal,kind,owner_filter)
        visible=[]
        for row in rows:
            metadata = db().execute('SELECT c.metadata,c.id FROM catalog c JOIN request r ON r.catalog_id=c.id WHERE r.id=? AND r.owner_id=? AND c.kind=? AND c.provider=? AND c.provider_id=?',
                                    (row['id'],row['owner_id'],row['kind'],row['provider'],row['provider_id'])).fetchone()
            # A removal or reassignment can race the page lookup.
            if metadata is None:continue
            item = json.loads(metadata[0])
            if not filter_content([item]):continue
            lazy_artwork=item.get('provider')=='suwayomi' or item.get('kind') in ('book','audiobook') and not item.get('cover')
            row.update(cover=f'/api/catalog/{metadata[1]}/cover' if lazy_artwork else item.get('cover'), destination=delivery_labels().request_library(db(),row['id'],item),authors=item.get('authors', []),**request_summary(row['id'],item))
            if row.get('edition','any')!='any':
                from storiesonhand_core.video_editions import EDITIONS
                row['editionName']=EDITIONS.get(row['edition'])
            row.update(request_dates(row['id'],row['created_at']))
            if item['kind'] in ('tv','anime'):row['seasonSelection']=SeasonRequests(db()).get(row['id'])
            elif item['kind'] in ('manga','manhwa','webtoon'):
                chapter_policy=chapter_scope.get(db(),row['id'])
                if chapter_policy:row['chapterRanges']=chapter_policy['ranges']
            own=row.get('owner_id')==principal.id
            if not principal.is_admin:
                row.pop('owner',None);row.pop('owner_id',None)
            row['canManage']=principal.is_admin or privilege(db(),principal,'requests.manage') or own
            if video_only and row.get('state')=='saved':
                row['canStart']=row['canManage'] and downloads_enabled() and not row.get('retryImport')
                if not row['canStart']:
                    row['message']='Downloads are paused. An administrator can enable them in System.' if not downloads_enabled() else 'Waiting for the requester or an administrator.'
            row['canOpenFiles']=principal.is_admin or own
            row['mine']=own
            row['canDelete']=principal.is_admin or own
            row['catalogId']=metadata[1]
            visible.append(row)
        by_id={row['id']:row for row in visible};groups=[];grouped=set()
        all_scope=(request.args.get('scope')=='all' or owner_filter is not None) and privilege(db(),principal,'requests.view')
        for group in db().execute('''SELECT g.*,c.title,c.expected_count,c.source_complete,u.display_name AS owner
                FROM collection_request g JOIN collection c ON c.id=g.collection_id
                LEFT JOIN gather_user u ON u.id=g.owner_id WHERE (? OR g.owner_id=?) ORDER BY g.id DESC''',(all_scope,account().id)).fetchall():
            if selected_groups is not None and group['id'] not in selected_groups:continue
            if owner_filter and group['owner_id']!=owner_filter:continue
            root=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(group['root_catalog_id'],)).fetchone()[0])
            if kind and kind not in root.get('categories',[root['kind']]):continue
            if not filter_content([root]):continue
            identities=[row[0] for row in db().execute('''SELECT m.request_id FROM collection_request_member m JOIN request r ON r.id=m.request_id
                JOIN collection_member c ON c.catalog_id=r.catalog_id WHERE m.group_id=? AND c.collection_id=? ORDER BY c.position''',(group['id'],group['collection_id']))]
            members=[by_id[identity] for identity in identities if identity in by_id]
            if not members:continue
            grouped.update(member['id'] for member in members)
            ready=sum(member['state']=='available' for member in members);total=group['expected_count'] or len(identities)
            complete=bool(group['source_complete']) and ready==total and len(members)==total
            message=f"{ready} of {total} {'titles' if group['source_complete'] else 'known titles'} ready"
            pending=sum(member['state']=='pending' for member in members)
            if pending:message+=f' · {pending} awaiting approval'
            if not group['source_complete']:message+=' · complete catalog not verified'
            if len(members)!=len(identities):message+=' · some titles hidden by content settings'
            groups.append({'id':group['id'],'title':group['title'],'created_at':min(member['requested_at'] for member in members),**({'owner':group['owner']} if principal.is_admin else {}),'kind':root['kind'],'cover':root.get('cover'),
                           'monitor':dict(db().execute('SELECT enabled,checked_at,message FROM reading_collection_monitor WHERE group_id=?',(group['id'],)).fetchone() or {}),
                           'sourceComplete':bool(group['source_complete']),'ready':ready,'total':total,'message':message,
                           'state':'available' if complete else 'partial' if ready else 'pending' if pending else 'queued','items':members,'canDelete':principal.is_admin or group['owner_id']==principal.id,'canManage':principal.is_admin or group['owner_id']==principal.id})
        return jsonify(items=[row for row in visible if row['id'] not in grouped],collections=groups, downloadsEnabled=downloads_enabled(),**page_info,
                       **({'requesters':[dict(row) for row in db().execute('SELECT DISTINCT u.id,u.display_name AS name FROM gather_user u JOIN request r ON r.owner_id=u.id ORDER BY u.display_name COLLATE NOCASE')]} if principal.is_admin else {}))

    @app.get('/api/requests/shared')
    @authenticated
    def shared_requests():
        principal=account();kind=request.args.get('kind');items=[]
        if kind and kind not in ALL_KINDS:raise ValueError('Choose a media type.')
        rows=db().execute('SELECT c.id,c.metadata,max(r.created_at) AS created_at FROM catalog c JOIN request r ON r.catalog_id=c.id GROUP BY c.id ORDER BY max(r.created_at) DESC,c.id DESC').fetchall()
        page_info={}
        if 'page' in request.args:
            page=int(request.args.get('page',1));size=int(request.args.get('per_page',40))
            if not 1<=page<=10000 or not 1<=size<=100:raise ValueError('Choose a valid request page.')
            if kind:rows=[row for row in rows if kind in json.loads(row['metadata']).get('categories',[json.loads(row['metadata'])['kind']])]
            allowed_refs={item['ref'] for item in filter_content([json.loads(row['metadata']) for row in rows])}
            rows=[row for row in rows if json.loads(row['metadata'])['ref'] in allowed_refs]
            pages=max(1,(len(rows)+size-1)//size);page=min(page,pages)
            offset=(page-1)*size;page_info={'page':page,'perPage':size,'hasMore':offset+size<len(rows),'total':len(rows),'totalPages':pages};rows=rows[offset:offset+size]
        for row in rows:
            item=json.loads(row['metadata'])
            if kind and kind not in item.get('categories',[item['kind']]):continue
            if not filter_content([item]):continue
            visible=remember([item])
            if not visible:raise PermissionError()
            displayed=visible[0]
            own=db().execute('SELECT id FROM request WHERE owner_id=? AND catalog_id=?',(principal.id,row['id'])).fetchone()
            states={v[0] for v in db().execute('SELECT state FROM acquisition_job WHERE catalog_id=? AND detached=0',(row['id'],))}
            public_state='available' if displayed['availability']=='available' else 'partial' if displayed['inLibrary'] else next((s for s in ('downloading','importing','searching','queued') if s in states),'requested')
            public_message={'available':'In your library','partial':'Partly in your library','downloading':'A copy is downloading','importing':'Files are being checked','searching':'Finding a matching copy','queued':'Queued','requested':'Requested'}[public_state]
            summary=request_summary(own['id'],item) if own else {'state':public_state,'message':public_message,'progress':0}
            if not own and 'downloading' in states:
                summary['transfers']=job_service().transfers(catalog_id=row['id'])
            actual_request=own['id'] if own else db().execute('SELECT id FROM request WHERE catalog_id=? ORDER BY id DESC LIMIT 1',(row['id'],)).fetchone()[0]
            items.append({'id':own['id'] if own else None,'catalogId':row['id'],'kind':item['kind'],'title':item['title'],'destination':delivery_labels().request_library(db(),actual_request,item),
                          'cover':displayed.get('cover'),'created_at':row['created_at'],'canManage':bool(own),'requestedGlobally':True,**(request_dates(own['id'],row['created_at']) if own else {}),**summary})
        return jsonify(items=items,collections=[],downloadsEnabled=downloads_enabled(),**page_info)

    @app.get('/api/admin/library/inventory')
    @administrator
    def inventory_status():
        return jsonify(items=[dict(zip(('source','ok','checkedAt','files'),row)) for row in db().execute('SELECT source,ok,checked_at,count FROM inventory_status ORDER BY source')],refreshing=inventory.lock.locked())

    @app.post('/api/admin/library/inventory/refresh')
    @administrator
    def refresh_inventory():
        if not config.get('library_inventory',{}).get('enabled'):raise ValueError('Library matching is not enabled in this deployment.')
        inventory.trigger.set()
        return jsonify(ok=True,message='Library matching refresh scheduled.'),202

    @app.get('/api/library')
    @authenticated
    def owned_library():
        if request.args.get('view')=='available':
            return available_library()
        return request_library()

    def available_library():
        # Filter household inventory before pagination. Never return source paths,
        # other members' requests or private migration records.
        kind=request.args.get('kind')
        page=int(request.args.get('page',1))
        size=int(request.args.get('per_page',48))
        query=request.args.get('q','').strip()
        if not 1<=page<=10000 or not 1<=size<=100 or len(query)>150:
            raise ValueError('Choose a valid library page and search term.')
        def key(text):
            return re.sub("['‘’ʼ＇]", "", text.casefold())
        needle=key(query)
        evidence=viewer_availability()
        kinds=set(MediaTypes(db()).get()).intersection(('movie','tv','anime'))
        if kind:kinds.intersection_update([kind])
        items=[]
        skip=(page-1)*size
        from itsdangerous import BadSignature,URLSafeSerializer
        signer=URLSafeSerializer(config['session_secret'],salt='soh-library-page-v1')
        scope=[account().id,kind,query,size]
        cursor=request.args.get('cursor')
        start=''
        params=()
        if cursor:
            try:
                if len(cursor)>4096:raise BadSignature('Oversized cursor')
                previous,expected,anchor=signer.loads(cursor)
                if previous!=scope or expected!=page:raise BadSignature('Wrong view')
            except (BadSignature,ValueError,TypeError):
                raise ValueError('Refresh the library to continue browsing.') from None
            row=db().execute('SELECT title FROM catalog WHERE id=?',(anchor,)).fetchone()
            if row:
                start=' AND (title COLLATE NOCASE,id) > (?,?)'
                params=(row[0],anchor)
                skip=0
        allowed=('kind','provider','providerId','ref','title','year','cover','description','backdrop',
                 'genres','rating','runtime','network','studio','language','seasonList','categories')
        if kinds:
            for identity,encoded in db().execute("""SELECT id,metadata FROM catalog
                    WHERE kind IN ('movie','tv','anime')"""+start+' ORDER BY title COLLATE NOCASE,id',params):
                item=json.loads(encoded)
                if item.get('kind') not in kinds or item.get('nativeMigration') or not item.get('ref'):continue
                ref=item['ref']
                if (ref not in evidence.inventory and ref not in evidence.live_index
                        and ref not in evidence.live_episodes and identity not in evidence.job_ids):continue
                if needle and needle not in key(item.get('title','')):continue
                if not filter_content([item]):continue
                status=evidence.get(item,identity)
                if not status['inLibrary']:continue
                if skip:
                    skip-=1
                    continue
                card={k:item[k] for k in allowed if k in item}
                items.append(dict(card,**status,catalogId=identity,requestedByYou=identity in g.viewer_requests))
                if len(items)>size:break
        next_cursor=signer.dumps([scope,page+1,items[size-1]['catalogId']]) if len(items)>size else None
        return jsonify(items=items[:size],page=page,perPage=size,hasMore=len(items)>size,nextCursor=next_cursor)

    def request_library():
        data=list_requests().get_json();items=[]
        evidence=viewer_availability()
        for row in data['items']:
            record=db().execute('SELECT c.id,c.metadata FROM catalog c JOIN request r ON r.catalog_id=c.id WHERE r.id=?',(row['id'],)).fetchone()
            item=json.loads(record['metadata']);item.update(catalogId=record['id'],requestId=row['id'],state=row['state'],ready=row['ready'],total=row['total'],message=row['message'],cover=row['cover'])
            if item['kind'] in ('movie','tv','anime'):
                item.update(evidence.get(item,record['id']),requestedByYou=record['id'] in g.viewer_requests)
                if not item['inLibrary']:
                    item['ready']=0
                items.append(item)
                continue
            ready=bool(row['ready'])
            current_ready=ready and (row['state']=='available' or row['total']>0 and row['ready']>=row['total'])
            item.update(inLibrary=ready,availability='available' if current_ready else 'partial' if ready else 'missing',requestedGlobally=True)
            items.append(item)
        return jsonify(items=items,collections=data['collections'],downloadsEnabled=data['downloadsEnabled'],**{k:data[k] for k in ('page','perPage','hasMore','total','totalPages') if k in data})

    @app.delete('/api/requests/<int:identity>')
    @authenticated
    def delete_request(identity):
        row=owned_request(identity)
        if row is None:return jsonify(message='Request not found.'),404
        body=request.get_json(silent=True)
        if isinstance(body,dict) and 'mineCreatedAt' in body and (
                row['owner_id']!=account().id or row['created_at']!=body['mineCreatedAt']):
            return jsonify(message='Request changed. Refresh before removing it.'),409
        # SQLite may reuse the last deleted id. Bind detachment and deletion
        # to the same request snapshot, without touching files or clients.
        jobs=Jobs(db())
        with db():
            db().execute('BEGIN IMMEDIATE')
            if not db().execute('SELECT 1 FROM request WHERE id=? AND owner_id=? AND created_at=? AND catalog_id=?',
                                (identity,row['owner_id'],row['created_at'],row['catalog_id'])).fetchone():
                return jsonify(message='Request changed. Refresh before removing it.'),409
            jobs.detach_in_transaction(identity)
            db().execute('DELETE FROM request_state WHERE request_id=?',(identity,))
            db().execute('DELETE FROM request WHERE id=?',(identity,))
        return jsonify(ok=True,message='Request removed from Stories on Hand. Library files and active downloads were kept.')

    @app.post('/api/requests/<int:identity>/retry-import')
    @authenticated
    def retry_request_import(identity):
        row=owned_request(identity)
        if row is None or row['owner_id']!=account().id:return jsonify(message='Request not found.'),404
        if not downloads_enabled():return jsonify(message='Requests are paused. Ask an administrator to resume them.'),400
        body=request.get_json(silent=True)
        if isinstance(body,dict) and 'mineCreatedAt' in body and body['mineCreatedAt']!=row['created_at']:
            return jsonify(message='Request changed. Refresh before retrying import.'),409
        count=engine.retry_import(db(),identity,actor_id=account().id,expected_created=row['created_at'])
        if not count:return jsonify(message='No import to retry. Refresh your requests.'),400
        return jsonify(ok=True,message=f'{count} completed download(s) queued for validation. No new download was started.')

    @app.post('/api/requests/<int:identity>/start')
    @authenticated
    def start_request(identity):
        row=owned_request(identity,manage=True)
        if row is None:return jsonify(message='Request not found.'),404
        if not downloads_enabled():raise ValueError('Requests are paused. Ask an administrator to resume them.')
        if video_only:
            from storiesonhand_core.request_policy import state as approval_state
            if approval_state(db(),identity)!='approved':
                raise PermissionError('Only approved requests can start.')
            body=request.get_json(silent=True) or {}
            if not isinstance(body,dict):raise ValueError('Invalid request mode.')
            if 'savedAt' in body and (body['savedAt']!=row['created_at'] or body.get('catalogId')!=row['catalog_id']
                    or request_summary(identity,json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0]))['state']!='saved'):
                return jsonify(message='This request changed. Refresh before starting it.'),409
        if engine.import_retry_jobs(db(),identity):
            count=engine.retry_import(db(),identity,actor_id=account().id)
            return jsonify(ok=True,message=f'{count} completed download(s) queued for validation and import. No new download was started.')
        item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
        if video_only and body.get('manual') is True:
            if not account().is_admin:raise PermissionError()
            if 'savedAt' not in body:raise ValueError('Refresh the saved request first.')
            engine.remember_start_mode(db(),identity,True,pending=False)
            engine.enqueue(identity,dict(item,catalogId=row['catalog_id']),manual=True)
            return jsonify(ok=True,message='Manual search enabled. Choose a release to start.')
        engine.remember_start_mode(db(),identity,False,pending=False)
        engine.enqueue(identity,dict(item,catalogId=row['catalog_id']),manual=False)
        with db():
            for job in db().execute("SELECT j.id,j.unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.state IN ('waiting','blocked','failed','paused','manual') AND j.detached=0",(identity,)).fetchall():
                unit=json.loads(job['unit']);unit.pop('_pickedManually',None);unit.pop('_submissionReviewHold',None);unit['manual']=False
                db().execute("UPDATE acquisition_job SET state='queued',unit=? WHERE id=?",(json.dumps(unit),job['id']))
        engine.wake.set()
        return jsonify(ok=True,message='Request queued for a fresh search.')

    @app.get('/api/requests/<int:identity>/releases')
    @delegated('requests.manage')
    def request_releases(identity):
        owned=owned_request(identity,manage=True)
        if owned is None:return jsonify(message='Request not found.'),404
        jobs=Jobs(db())
        from storiesonhand_core.activity import _unit_label
        rows=[dict(row) for row in db().execute("""SELECT j.id,j.unit_key,j.state,j.message,j.selected_release,
            (SELECT release_id FROM release_selection WHERE job_id=j.id) AS pendingRelease,
            json_extract(CASE WHEN json_valid(j.unit) THEN j.unit ELSE '{}' END,'$.number') AS chapter
            FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
            WHERE s.request_id=? AND j.detached=0 AND j.state NOT IN ('expanded','removed') ORDER BY j.id""",(identity,))]
        for row in rows:row['label']=_unit_label(row['unit_key'],row.pop('chapter'))
        kind=db().execute('SELECT kind FROM catalog WHERE id=?',(owned['catalog_id'],)).fetchone()[0]
        if kind in ('tv','anime'):rows=[row for row in rows if row['unit_key']!='title']
        selected=request.args.get('jobId',type=int) or (rows[0]['id'] if rows else None)
        if selected is not None and selected not in [r['id'] for r in rows]:return jsonify(message='Unknown episode or request.'),404
        from storiesonhand_core.reading_identity import EditionRequests
        return jsonify(jobs=rows,selectedJob=selected,searchConfigured=search_sources()['configured'] if video_only else bool(config.get('indexer_connector')),
                       acquisitionEnabled=downloads_enabled(),protocols=engine.services.download_protocols(),
                       items=jobs.choices(selected) if selected else [],preparing=not rows and kind in ('tv','anime'),downloadPreference=jobs.preference(),kind=kind)
    if not video_only:
        @app.post('/api/requests/<int:identity>/reading-edition')
        @administrator
        def request_reading_edition(identity):
            from storiesonhand_core.reading_identity import EditionRequests
            row=owned_request(identity,manage=True)
            if not row:return jsonify(message='Request not found.'),404
            item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
            if item['kind'] not in ('book','audiobook'):raise ValueError('Choose a book or audiobook request.')
            Jobs(db());editions=EditionRequests(db());db().execute('BEGIN IMMEDIATE')
            try:
                lease=db().execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
                if lease and float(lease[0])>time.time():raise ValueError('The download worker is busy. Try saving the edition again in a moment.')
                states=[r[0] for r in db().execute('SELECT j.state FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0',(identity,))]
                if any(state in ('submitting','uncertain','downloading','importing','available') for state in states):raise ValueError('Edition preferences can change before downloading. Existing or active copies are kept.')
                definition=editions.save(identity,request.get_json(silent=True) or {},commit=False)
                db().execute('DELETE FROM job_subscription WHERE request_id=?',(identity,))
                db().execute('UPDATE acquisition_job SET detached=1 WHERE NOT EXISTS(SELECT 1 FROM job_subscription WHERE job_id=acquisition_job.id)')
                db().commit()
            except Exception:db().rollback();raise
            engine.remember_start_mode(db(),identity,True)
            if downloads_enabled():engine.enqueue(identity,dict(item,catalogId=row['catalog_id']),manual=True)
            return jsonify(ok=True,readingEdition=definition,message='Edition preference saved for this request. Search versions to compare matching copies.')

    @app.post('/api/admin/jobs/<int:identity>/search')
    @delegated('requests.manage')
    def search_releases(identity):
        job=db().execute('SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if not job:raise ValueError('Choose an active request job.')
        catalog_item(job['catalog_id'])
        body=request.get_json(silent=True) or {}
        if not isinstance(body,dict):raise ValueError('Invalid search mode.')
        force = body.get('force', False)
        if type(force) is not bool:raise ValueError('Invalid search mode.')
        if force and (not video_only or not account().is_admin):raise PermissionError()
        result=engine.search(identity,actor=account().id) if force else engine.search(identity)
        # Provider I/O may outlive a permission change or request cancellation.
        if not privilege(db(),account(),'requests.manage'):raise PermissionError()
        current=db().execute('SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if not current or current['catalog_id']!=job['catalog_id']:raise ValueError('Request is no longer active.')
        catalog_item(current['catalog_id'])
        # Rating enrichment above can also wait on a public catalog.
        if not privilege(db(),account(),'requests.manage'):raise PermissionError()
        if not db().execute('SELECT 1 FROM acquisition_job WHERE id=? AND detached=0 AND catalog_id=?',(identity,job['catalog_id'])).fetchone():raise ValueError('Request is no longer active.')
        return jsonify(result)

    @app.post('/api/admin/jobs/<int:identity>/select')
    @delegated('requests.manage')
    def select_release(identity):
        job=db().execute('SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if not job:raise ValueError('Choose an active request job.')
        catalog_item(job['catalog_id'])
        release=request.json.get('releaseId')
        if type(release) is not int:raise ValueError('Choose a release from these search results.')
        replace=request.json.get('replace',False)
        if type(replace) is not bool:raise ValueError('Confirm whether to replace the active download.')
        force=request.json.get('force',False)
        if type(force) is not bool:raise ValueError('Invalid selection mode.')
        if force and (not video_only or not account().is_admin):raise PermissionError()
        review=request.json.get('yearReview')
        if review is not None and (not force or not isinstance(review,str) or len(review)!=64):
            raise ValueError('Review the movie year before forcing a selection.')
        try:
            if force:engine.select(identity,release,replace=replace,actor=account().id,**({'year_review':review} if review else {}))
            else:engine.select(identity,release,replace=replace)
        except ValueError as error:
            if str(error).startswith('Confirm that you want'):
                return jsonify(message='A download is already running. Confirm the switch before continuing.',needsConfirmation=True),409
            raise
        return jsonify(ok=True,message='Release selection saved. Check the request for its download status.')

    @app.post('/api/admin/jobs/<int:identity>/recover')
    @delegated('requests.manage')
    def recover_submission(identity):
        job=db().execute('SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if not job:raise ValueError('Choose an active request job.')
        catalog_item(job['catalog_id'])
        body=request.get_json(silent=True) or {};confirmed=body.get('confirmAbsent',False)
        if type(confirmed) is not bool:raise ValueError('Confirm whether the download is absent.')
        if confirmed and config.get('_video_only') and type(body.get('releaseId')) is not int:
            raise ValueError('Refresh the selected release before clearing this submission.')
        try:return jsonify(engine.recover_submission(identity,confirmed,release_id=body.get('releaseId')))
        except ServiceError:raise ValueError('The client could not be checked reliably. Nothing was cleared or submitted.') from None

    @app.get('/api/requests/<int:identity>/files')
    @authenticated
    def request_files(identity):
        owned=owned_request(identity)
        if owned is None:return jsonify(message='Request not found.'),404
        files=[]
        for row in db().execute("SELECT j.id,j.imported,j.unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.state='available' AND j.detached=0 ORDER BY j.id",(identity,)):
            data=json.loads(row['imported'] or '{}')
            for index,path in enumerate(data.get('files',[])):
                unit=json.loads(row['unit']);number=unit.get('number')
                name=f'Chapter {number:g}' if isinstance(number,(int,float)) and 'chapterId' in unit else Path(path).name
                files.append({'name':name,'existing':bool(data.get('existing')),'url':f"/api/requests/{identity}/files/{row['id']}/{index}"})
        if not files:
            files=[{'name':path.name,'existing':True,'url':f'/api/requests/{identity}/history-files/'+hashlib.sha256(str(path).encode()).hexdigest()} for path in history_paths(owned)]
        return jsonify(items=files)

    @app.get('/api/requests/<int:identity>/history-files/<fingerprint>')
    @authenticated
    def download_history_file(identity,fingerprint):
        row=owned_request(identity)
        if row is None:return jsonify(message='Request not found.'),404
        item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
        for path in history_paths(row):
            if hmac.compare_digest(hashlib.sha256(str(path).encode()).hexdigest(),fingerprint):
                if not ReadingAccess(db()).can_read(account(),item,row['catalog_id'],path=path,request_owner=True):
                    return jsonify(message='File unavailable.'),404
                return send_file(path,as_attachment=True,conditional=True,download_name=path.name)
        return jsonify(message='File unavailable.'),404

    @app.get('/api/requests/<int:identity>/files/<int:job_id>/<int:position>')
    @authenticated
    def download_file(identity,job_id,position):
        owned=owned_request(identity)
        if owned is None:return jsonify(message='Request not found.'),404
        row=db().execute("SELECT j.imported FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.id=? AND j.state='available' AND j.detached=0",(identity,job_id)).fetchone()
        if not row:return jsonify(message='File not ready.'),404
        data=json.loads(row[0] or '{}');files=data.get('files',[])
        if position>=len(files):return jsonify(message='File not found.'),404
        root=Path(config['engine']['existing_root'] if data.get('existing') else config['engine']['library_root'] if data.get('root')=='library' else config['engine']['test_library']).resolve()
        path=(root/files[position]).resolve()
        if not path.is_relative_to(root) or not path.is_file():return jsonify(message='File unavailable.'),404
        item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(owned['catalog_id'],)).fetchone()[0])
        if not ReadingAccess(db()).can_read(account(),item,owned['catalog_id'],path=path,request_owner=True):
            return jsonify(message='File unavailable.'),404
        return send_file(path,as_attachment=True,conditional=True,download_name=path.name)

    def search_sources():
        builtin=bool(config.get('_builtin'))
        legacy=bool(config.get('indexer_connector'))
        direct=any(x.get('enabled') for x in config.get('_direct',[]))
        return dict(configured=builtin or legacy or direct,builtin=builtin,legacy=legacy,direct=direct,
                    feedSupported=builtin or legacy or any(r.get('enabled') and r.get('type') in ('newznab','torznab') for r in config.get('_direct',[])),
                    name='Built-in indexers' if builtin else 'Saved Prowlarr' if legacy else 'Direct indexers' if direct else 'Indexers')

    @app.get('/api/admin/effective-settings')
    @administrator
    def effective_settings():
        shared=config.get('engine',{}).get('import_mode')=='shared-library'
        response=jsonify(initial_setup_required=onboarding_required(db(),config),
                         engine={'import_mode':'shared-library' if shared else 'isolated'})
        response.headers['Content-Disposition']='attachment; filename="effective-settings.json"'
        response.headers['Cache-Control']='private, no-store'
        return response

    @app.get('/api/admin/settings')
    @administrator
    def settings():
        shared=config.get('engine',{}).get('import_mode')=='shared-library'
        feed=json.loads((db().execute("SELECT value FROM engine_setting WHERE key='release-feed-status'").fetchone() or ['{}'])[0])
        failed=feed.pop('failedDirectIds',[])
        names={r['id']:r['name'] for r in config.get('_direct',[]) if r.get('enabled') and r.get('name')}
        for check in feed.pop('sourceChecks',[]):
            label=names.get(check['direct']) if 'direct' in check else 'Prowlarr #'+str(check['id'])
            if label:
                feed.setdefault('checks',[]).append(dict(label=label,state=check['state'],checked=check['checked']))
        if failed:
            feed['affectedIndexers']=[r['name'] for r in config.get('_direct',[])
                                      if r.get('enabled') and r.get('name') and r.get('id') in failed]
        return jsonify(testing=False, sharedLibrary=shared,downloadsEnabled=downloads_enabled(),engineConfigured=bool(config.get('engine',{}).get('configured')),
                       testDestination='Connected libraries' if shared else 'Stories on Hand test library',maxDownloads=2,existingMedia='Preserved; new files only' if shared else 'Read-only',
                       serviceLinks=service_links(),
                       catalogs={'movies': True, 'tv': True, 'anime': True} if video_only else {'movies': bool(config.get('tmdb_key')), 'books': True, 'illustrated': True},
                       searchConnector=search_sources() if video_only else {'name':'Prowlarr','configured':bool(config.get('indexer_connector'))},
                       setupRequired=onboarding_required(db(),config),
                       futureOnly=bool(db().execute("SELECT 1 FROM engine_setting WHERE key='new-video-only' AND value='true'").fetchone()),
                       instanceCountry=instance_settings.value['metadataRegion'],releaseCountrySet=bool(db().execute("SELECT 1 FROM engine_setting WHERE key='movie-window'").fetchone()),
                       movieWindow=movie_availability.policy(db()), releaseDelays=release_timing.read(db()),
                       downloadPreference=Jobs(db()).preference(),
                       releaseFeedEnabled=Jobs(db()).feed_enabled(),
                       releaseFeedStatus=feed,
                       profiles=config.get('profile_preferences', {}))

    @app.post('/api/admin/migration/seerr/preview')
    @administrator
    def preview_history():
        if (not isinstance(request.json,dict) or set(request.json)-{'url','apiKey','notifications'}
                or type(request.json.get('notifications',False)) is not bool):
            raise ValueError('Check the old Seerr connection fields.')
        return jsonify(migration.preview(account().id,request.json.get('url'),request.json.get('apiKey'),
                                         request.json.get('notifications',False)))

    @app.get('/api/admin/migration/seerr')
    @administrator
    def history_plans():
        return jsonify(items=[{'planId':row['id'],**migration.status(account().id,row['id'])} for row in db().execute('SELECT id FROM history_plan WHERE actor=? AND expires>? ORDER BY rowid DESC LIMIT 5',(account().id,time.time()))])

    @app.post('/api/admin/migration/seerr/<plan>/helper')
    @administrator
    def save_history_helper(plan):
        updates=migration.save_helper(db(),account(),plan,request.get_json(silent=True))
        return jsonify(members=[{'id':identity,'capabilities':value} for identity,value in updates.items()])

    @app.post('/api/admin/migration/seerr/<plan>/start')
    @administrator
    def import_history(plan):return jsonify(migration.start(account().id,plan,request.get_json(silent=True))),202

    @app.get('/api/admin/migration/seerr/<plan>')
    @administrator
    def history_status(plan):return jsonify(migration.status(account().id,plan))

    @app.post('/api/admin/migration/arr/transfers')
    @administrator
    def arr_transfers():
        from .arr_transfers import transfer
        return jsonify(transfer(db(),config,engine.services,request.get_json(silent=True)))

    @app.get('/api/admin/migration/arr')
    @administrator
    def arr_migration_history():
        from . import arr_migration
        return jsonify(items=arr_migration.history(db(),account().id))

    @app.post('/api/admin/migration/arr/preview')
    @administrator
    def arr_migration_preview():
        from . import arr_migration
        return jsonify(arr_migration.preview(db(),account().id,request.get_json(silent=True)))

    @app.post('/api/admin/migration/arr/<plan>/<any(apply,undo):action>')
    @administrator
    def arr_migration_transition(plan,action):
        from . import arr_migration
        return jsonify(arr_migration.transition(db(),account().id,plan,request.get_json(silent=True),action))

    from storiesonhand_core import release_timing, movie_availability

    @app.post('/api/admin/movie-window')
    @administrator
    def movie_window():
        settings = movie_availability.validate(request.get_json())
        if video_only and settings['window']!='home':
            raise ValueError('Movies require a confirmed home release.')
        with db():
            db().execute('BEGIN IMMEDIATE')
            if settings != movie_availability.policy(db()):
                db().execute("INSERT INTO engine_setting VALUES('movie-window',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                             (json.dumps(settings),))
                release_timing.wake_waiters(db(),reason='window')
        engine.wake.set()
        return jsonify(message='Movie release window saved.')

    @app.post('/api/admin/release-delays')
    @administrator
    def release_delays():
        release_timing.save(db(), request.get_json())
        engine.wake.set()
        return jsonify(message='Release waiting periods saved.')

    @app.post('/api/admin/download-preference')
    @administrator
    def download_preference():
        jobs=Jobs(db());jobs.set_preference(request.json.get('preference'))
        engine.wake.set()
        return jsonify(ok=True,downloadPreference=jobs.preference(),message='Download preference saved. Existing downloads keep running.')

    @app.get('/api/admin/connections')
    @administrator
    def connections():return jsonify(items=catalogs.cached('connection-health',engine.services.health,ttl=20))

    @app.post('/api/admin/release-feed')
    @administrator
    def release_feed_control():
        if set(request.json)-{'enabled'}:raise ValueError('Check the release monitoring setting.')
        if video_only and request.json.get('enabled') is True and not search_sources()['feedSupported']:
            return jsonify(message='Enable a catalog indexer, Newznab or Torznab source, or a saved connector to monitor new releases.'),400
        Jobs(db()).set_feed_enabled(request.json.get('enabled'))
        engine.release_feed.due.set()
        return jsonify(ok=True,enabled=Jobs(db()).feed_enabled(),message='New-release monitoring enabled.' if Jobs(db()).feed_enabled() else 'New-release monitoring paused. Scheduled searches continue.')

    @app.get('/api/admin/connections/configuration')
    @administrator
    def connection_configuration():
        items=connection_settings.describe();library_setup.admin(db(),account());return jsonify(items=items)

    @app.post('/api/admin/connections/<key>/test')
    @administrator
    def test_connection(key):
        try:connection_settings.test(key,request.json)
        except ValueError as error:return jsonify(message=str(error)),400
        library_setup.admin(db(),account())
        return jsonify(ok=True,message='Connection verified. No settings changed.')

    @app.post('/api/admin/connections/<key>')
    @administrator
    def save_connection(key):
        nonlocal media
        principal=account()
        def authorize():library_setup.admin(db(),principal)
        @contextmanager
        def authorization_guard():
            with db():
                db().execute('BEGIN IMMEDIATE');authorize();yield
        try:connection_settings.save(key,request.json,authorize=authorize,authorization_guard=authorization_guard)
        except ValueError as error:return jsonify(message=str(error)),400
        media=MediaAuth(config)
        if isinstance(catalogs,Catalog):
            catalogs.tmdb_key=config.get('tmdb_key','')
            catalogs.clear_cache()
            searches.clear()
        directory.sources=config.get('user_directory',{});directory.start();directory.refresh()
        if not video_only:
            reader_worker.start();reader_worker.trigger.set()
        inventory.reload();inventory.trigger.set()
        engine.wake.set()
        items=connection_settings.describe();authorize()
        engine.events.record('service.saved',component=key,action='save_connection')
        return jsonify(ok=True,message='Connection saved and verified.',items=items)

    @app.post('/api/admin/engine')
    @administrator
    def engine_control():
        enabled=request.json.get('enabled')
        if type(enabled) is not bool:raise ValueError('Choose pause or resume.')
        if enabled and not config.get('engine',{}).get('configured'):raise ValueError('Connections must be configured first.')
        if video_only and enabled and config.get('disable_background') and not config.get('_video_worker'):
            if request.json.get('futureOnly') is not True:
                raise ValueError('Confirm activation for new requests only.')
            if db().execute("SELECT 1 FROM acquisition_job WHERE detached=0 LIMIT 1").fetchone():
                raise ValueError('Review existing jobs before activating downloads.')
            with db():
                db().execute('BEGIN IMMEDIATE')
                db().execute("INSERT OR IGNORE INTO engine_setting(key,value) VALUES('new-video-only','true')")
                db().execute("INSERT OR IGNORE INTO engine_setting(key,value) VALUES('video-first-id',?)",(str(db().execute("SELECT COALESCE(MAX(id),0)+1 FROM request").fetchone()[0]),))
            config['_video_worker']=True
            inventory.start()
            engine.start()
        Jobs(db()).set_enabled(enabled)
        engine.events.record('engine.resumed' if enabled else 'engine.paused')
        if enabled:
            with db():db().execute("UPDATE acquisition_job SET state='queued' WHERE state='paused' AND detached=0")
        engine.wake.set()
        message='New searches and downloads resumed. Saved requests are scheduled in background batches.' if enabled else 'New searches and downloads paused. Existing client downloads are kept.'
        return jsonify(ok=True,downloadsEnabled=enabled,started=0,backfillPending=enabled,message=message)

    @app.get('/api/admin/users')
    @administrator
    def all_users():
        db();users=g.accounts.directory();matches={}
        for user in users:
            user['contentPolicy']=g.content_policies.get(user['id'])
            for identity in user['accounts']:
                email=(identity.get('email') or '').strip().casefold()
                if email:matches.setdefault(email,{})[user['id']]=user['display_name']
        suggestions=[{'users':[{'id':identity,'name':name} for identity,name in group.items()],
                      'reason':'Matching account email. Confirm these belong to the same person.'}
                     for group in matches.values() if len(group)>1]
        return jsonify(items=users,suggestions=suggestions,
                       sources=[dict(row) for row in db().execute('SELECT * FROM directory_status ORDER BY provider')],
                       syncAvailable=bool(config.get('user_directory')),syncRunning=directory.lock.locked())

    @app.post('/api/admin/users/<int:identity>/content-policy')
    @administrator
    def content_policy(identity):
        db()
        if not g.accounts.get(identity):return jsonify(message='User not found.'),404
        body=dict(request.json);reader_libraries=body.pop('readerLibraries',None)
        try:policy=reader_accounts().update_policy(account(),identity,body,reader_libraries)
        except ValueError as error:return jsonify(message=str(error)),400
        with db():g.accounts.audit(account().id,'content-policy-updated',{'userId':identity})
        Jobs(db())
        with db():db().execute("UPDATE acquisition_job SET state='queued' WHERE state='blocked' AND message LIKE 'Content restrictions%' AND id IN (SELECT s.job_id FROM job_subscription s JOIN request r ON r.id=s.request_id WHERE r.owner_id=?)",(identity,))
        engine.wake.set()
        return jsonify(ok=True,contentPolicy=policy,message='Content settings saved. They apply to discovery, requests and files.')

    if not video_only:
        @app.get('/api/account/readers')
        @authenticated
        def own_readers():return jsonify(items=reader_accounts().own(account()))

        @app.post('/api/account/readers/<provider>/credentials')
        @authenticated
        def reader_credentials(provider):
            if set(request.json)-{'accountId'}:raise ValueError('Choose one of your reader accounts.')
            return jsonify(**reader_accounts().credentials(account(),provider,request.json.get('accountId')))

        @app.post('/api/account/readers/<provider>/link')
        @authenticated
        def link_reader(provider):
            if provider not in READER_PROVIDERS:raise ValueError('Choose a supported reader.')
            media_rate_limit('reader:'+str(account().id)+':'+provider)
            body=request.json
            if set(body)-{'username','password','accountId'} or not {'username','password'}.issubset(body):raise ValueError('Enter only your reader username and password.')
            item=reader_accounts().link(account(),provider,body['username'],body['password'],body.get('accountId'))
            return jsonify(item=item,message='Reader account linked. Its password was kept.')

        @app.post('/api/account/readers/<provider>/create')
        @authenticated
        def create_reader(provider):
            return jsonify(item=reader_accounts().provision(account().id,provider),message='Your reader account is ready.')

        @app.get('/api/admin/readers')
        @administrator
        def reader_configuration():return jsonify(items=reader_accounts().configuration(account()))

        @app.post('/api/admin/readers/<provider>/defaults')
        @administrator
        def reader_defaults(provider):
            body=request.json
            if set(body)!={'libraries'}:raise ValueError('Choose the default reader libraries.')
            if body['libraries']==[]:reader_accounts().disable_default(account(),provider)
            else:reader_accounts().default(account(),provider,body['libraries'])
            reader_worker.trigger.set()
            return jsonify(ok=True,message='Default libraries saved. Existing reader permissions were kept.')

        @app.get('/api/admin/users/<int:identity>/readers')
        @administrator
        def user_reader_access(identity):
            accounts=reader_accounts();accounts.active(identity)
            return jsonify(items=accounts.summaries(identity),userIsAdmin=bool(g.accounts.get(identity)['is_admin']))

        @app.post('/api/admin/users/<int:identity>/readers/<provider>')
        @administrator
        def user_reader_grant(identity,provider):
            body=request.json
            if set(body)!={'libraries'}:raise ValueError('Choose the reader libraries.')
            reader_accounts().grant(account(),identity,provider,body['libraries'])
            reader_worker.trigger.set()
            return jsonify(ok=True,message='Reader libraries approved for this account.')

    @app.route('/api/admin/catalog/<int:identity>/audience',methods=['GET','POST'])
    @administrator
    def title_audience(identity):
        row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:return jsonify(message='Title not found.'),404
        item=json.loads(row[0])
        if request.method=='GET':
            from .inventory import COMIC_AGE_RATINGS
            hints=sorted({entry['comicAgeRating'] for entry in inventory.entries(item)
                          if entry.get('comicAgeRating') in COMIC_AGE_RATINGS}) if item['kind'] in ('comic','manga','manhwa','webtoon') else []
            return jsonify(**g.content_policies.rating_details(item),
                           titleMinimumAge=g.content_policies.reviewed_age(item,inherit=False),
                           comicInfoRatings=hints,
                           plexConnected=bool(config.get('media_providers',{}).get('plex',{}).get('server_id')
                                              and config.get('user_directory',{}).get('plex',{}).get('token')))
        if set(request.json)-{'minimumAge','scope'} or 'minimumAge' not in request.json or request.json.get('scope','title') not in ('title','series'):
            raise ValueError('Choose a title or verified book series and a minimum age.')
        reference=item['ref']
        if request.json.get('scope')=='series':
            reference=item.get('seriesRef')
            if item['kind'] not in ('book','audiobook') or not reference or not any(option['ref']==reference and option['type']=='book_series' for option in collection_catalog.options(item)):
                raise ValueError('This title has no verified book series.')
        try:g.content_policies.audience(reference,request.json.get('minimumAge'))
        except ValueError as error:return jsonify(message=str(error)),400
        with db():g.accounts.audit(account().id,'title-audience-reviewed',{'catalogId':identity})
        return jsonify(ok=True,message='Audience review saved. Provider ratings were kept.')

    @app.get('/api/admin/catalog/<int:identity>/audience/nfo')
    @administrator
    def audience_nfo(identity):
        from xml.etree import ElementTree as ET
        from storiesonhand_core.content_policy import video_certification,VIDEO
        row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:return jsonify(message='Title not found.'),404
        item=json.loads(row[0])
        if item['kind'] not in VIDEO or item.get('provider')!='tmdb':
            raise ValueError('Only a verified movie or show rating can be exported.')
        certification=video_certification(item)
        tmdb=str(item.get('providerId',''))
        if not certification or not re.fullmatch(r'[1-9][0-9]{0,12}',tmdb) or not item.get('usRatingChecked'):
            raise ValueError('Refresh this title to get a verified US certificate before exporting.')
        node=ET.Element('movie' if item['kind']=='movie' else 'tvshow')
        title=re.sub(r'[\x00-\x08\x0b\x0c\x0e-\x1f\ud800-\udfff\ufffe\uffff]','',item['title'])
        ET.SubElement(node,'title').text=title
        ET.SubElement(node,'tmdbid').text=tmdb
        ET.SubElement(node,'mpaa').text=certification
        return send_file(BytesIO(ET.tostring(node,encoding='utf-8',xml_declaration=True)),
                         mimetype='application/xml',as_attachment=True,download_name='audience-preview.nfo')

    def audience_server_sync(kind,identity,provider):
        from . import audience_sync as sync
        from itsdangerous import BadSignature,URLSafeTimedSerializer
        if (kind=='title' and provider!='plex') or (kind=='member' and provider not in ('jellyfin','emby')):
            raise ValueError('Automatic handoff is not available for this server and operation.')
        slot=[kind,identity,provider,account().id]
        signer=URLSafeTimedSerializer(secret_key=config['session_secret'],salt='storiesonhand-audience-handoff-v1')
        expected=None
        if request.method=='POST':
            allowed = {'preview','acknowledgeCatalogOnly'} if provider=='jellyfin' else {'preview'}
            if not isinstance(request.json,dict) or set(request.json)-allowed or not isinstance(request.json.get('preview'),str) or len(request.json['preview'])>1200:
                raise ValueError('Preview this handoff first.')
            try:
                proof=signer.loads(request.json['preview'],max_age=180)
            except BadSignature:
                raise ValueError('This preview has expired. Preview the handoff again.') from None
            if not isinstance(proof,list) or len(proof)!=5 or proof[:4]!=slot:
                raise ValueError('This preview does not match the selected handoff.')
            expected=proof[4]
        if kind=='title':
            row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
            if not row:return jsonify(message='Title not found.'),404
            item=json.loads(row[0])
        else:
            target=g.accounts.get(identity)
            if not target or target['is_admin'] or target['disabled']:
                raise ValueError('Choose an active non-administrator profile.')
        with sync.Server(config,provider) as server:
            server.verify()
            plan=sync.plex_title(server,inventory,item) if kind=='title' else sync.linked_policy(server,db(),identity,g.content_policies.get(identity))
            if expected is None:
                return jsonify(server=sync.SERVER_LABELS[provider],changes=plan[0],preview=signer.dumps([*slot,plan[1]]))
            if not isinstance(expected,str) or not hmac.compare_digest(expected,plan[1]):
                return jsonify(message='The plan changed before it could be sent. Preview it again.'),409
            if provider=='jellyfin' and request.json.get('acknowledgeCatalogOnly') is not True:
                raise ValueError(sync.JELLYFIN_WARNING)
            message=sync.apply_plex_title(server,plan) if kind=='title' else sync.apply_linked_policy(server,plan)
        with db():g.accounts.audit(account().id,'audience-handoff-confirmed',{'targetType':kind,'targetId':identity,'provider':provider})
        if kind=='member':
            return jsonify(ok=True,message=message,playbackVerified=False)
        return jsonify(ok=True,message=message)

    @app.route('/api/admin/catalog/<int:identity>/audience/sync/<provider>',methods=['GET','POST'])
    @administrator
    def sync_title_audience(identity,provider):return audience_server_sync('title',identity,provider)

    @app.route('/api/admin/users/<int:identity>/audience/sync/<provider>',methods=['GET','POST'])
    @administrator
    def sync_member_audience(identity,provider):return audience_server_sync('member',identity,provider)

    @app.get('/api/admin/users/<int:identity>/jellyfin-access')
    @administrator
    def review_jellyfin_access(identity):
        from . import audience_sync as sync
        target=g.accounts.get(identity) if identity<2**63 else None
        if not target or target['is_admin'] or target['disabled']:
            raise ValueError('Choose an active non-administrator profile.')
        with sync.Server(config,'jellyfin') as server:
            server.verify()
            return jsonify(sync.jellyfin_access(server,db(),identity))

    @app.post('/api/admin/users/sync')
    @administrator
    def sync_users():
        if not config.get('user_directory'):raise ValueError('Server user-directory connections need configuring.')
        directory.refresh()
        return jsonify(ok=True,message='Checking server users in the background. Existing accounts stay available.'),202

    @app.post('/api/admin/users/merge')
    @administrator
    def merge_users():
        if request.json.get('confirmed') is not True:raise ValueError('Review the accounts and confirm they are the same person.')
        target,sources=request.json.get('targetId'),request.json.get('sourceIds')
        if not isinstance(sources,list):raise ValueError('Choose the accounts to link.')
        db();user=g.accounts.merge(account(),target_id=target,source_ids=sources)
        return jsonify(ok=True,userId=user['id'],message='Accounts linked. Either service now opens the same Stories on Hand profile. The linked account may need to sign in again.')

    @app.get('/api/account/sign-ins')
    @authenticated
    def account_signins():
        db();return jsonify(items=[{'provider':row['provider'],'name':row['name'],'active':row['active']} for row in
            db().execute('''SELECT i.provider,coalesce(m.display_name,'') AS name,coalesce(m.active,1) AS active
            FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=? ORDER BY i.provider''',(account().id,))])

    if not video_only:
        from .reading_shelves import register as register_reading_shelves
        register_reading_shelves(app, db, account, authenticated)

    @app.get('/api/watchlist')
    @authenticated
    def watchlist():
        page=int(request.args.get('page',1))
        if not 1<=page<=1000:raise ValueError('Choose a valid watchlist page.')
        from .watchlist_search import matches
        query=request.args.get('q','').strip()
        kind=request.args.get('kind','')
        if len(query)>150:raise ValueError('Shorten the watchlist search.')
        principal=account()
        conn=db()
        policy=g.content_policies.get(principal.id)
        enabled=MediaTypes(conn).get()
        skip=(page-1)*48
        offset=0
        visible=[]
        # Count only permitted matches, including the lookahead for Load more.
        while len(visible)<49:
            rows=conn.execute('''SELECT c.metadata FROM watchlist w JOIN catalog c ON c.id=w.catalog_id
                WHERE w.user_id=? ORDER BY w.created_at DESC,w.catalog_id DESC LIMIT 64 OFFSET ?''',
                (principal.id,offset)).fetchall()
            candidates=[json.loads(row[0]) for row in rows]
            allowed=filter_content([item for item in candidates if item.get("kind") in enabled and matches(item,query,kind)],principal)
            visible.extend(allowed[skip:])
            skip=max(0,skip-len(allowed))
            if len(rows)<64:break
            offset+=64
        # A later batch can fetch ratings while household settings change.
        from storiesonhand_core.privileges import active
        if (not active(conn,principal) or g.content_policies.get(principal.id)!=policy
                or MediaTypes(conn).get()!=enabled):
            raise PermissionError()
        blocked=Community(conn).blocks()
        if any(item.get('ref') in blocked or not g.content_policies.permits(policy,item) for item in visible):
            raise PermissionError()
        return jsonify(items=remember(visible[:48]),hasMore=len(visible)>48,page=page)

    @app.post('/api/catalog/<int:identity>/watchlist')
    @authenticated
    def watchlist_update(identity):
        catalog_item(identity);enabled=(request.get_json(silent=True) or {}).get('enabled')
        if type(enabled) is not bool:raise ValueError('Choose save or remove.')
        Community(db()).watch(account().id,identity,enabled)
        return jsonify(ok=True,message='Saved to your watchlist.' if enabled else 'Removed from your watchlist.')

    @app.get('/api/admin/blocklist')
    @administrator
    def blocked_titles():
        rows=db().execute('SELECT c.id,c.title,c.kind,b.created_at FROM blocked_title b JOIN catalog c ON c.id=b.catalog_id ORDER BY b.created_at DESC LIMIT 1000').fetchall()
        return jsonify(items=[dict(row) for row in rows])

    @app.post('/api/admin/catalog/<int:identity>/block')
    @administrator
    def block_title(identity):
        enabled=(request.get_json(silent=True) or {}).get('enabled')
        if type(enabled) is not bool:raise ValueError('Choose block or unblock.')
        row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('Choose a catalog title.')
        item=json.loads(row[0])
        with engine.lock,db():
            if enabled:db().execute('INSERT INTO blocked_title VALUES(?,?,?) ON CONFLICT DO NOTHING',(item['ref'],identity,datetime.now(timezone.utc).isoformat()))
            else:db().execute('DELETE FROM blocked_title WHERE ref=?',(item['ref'],))
            g.accounts.audit(account().id,'title-blocked' if enabled else 'title-unblocked',{'catalogId':identity})
        return jsonify(ok=True,message='Title hidden and new acquisition blocked. Existing files are kept.' if enabled else 'Title unblocked. Existing requests can be retried.')

    @app.get('/api/issues')
    @authenticated
    def issues():
        principal=account();state=request.args.get('state','open');page=int(request.args.get('page',1))
        if state not in ('open','resolved','all') or not 1<=page<=1000:raise ValueError('Choose a valid issue filter.')
        rows=db().execute('''SELECT i.*,c.title,c.kind,c.metadata,u.display_name AS owner FROM media_issue i JOIN catalog c ON c.id=i.catalog_id LEFT JOIN gather_user u ON u.id=i.owner_id
            WHERE (? OR i.owner_id=?) AND (?='all' OR i.state=?) ORDER BY i.updated_at DESC LIMIT 41 OFFSET ?''',(privilege(db(),principal,'issues.view'),principal.id,state,state,(page-1)*40)).fetchall()
        visible=[]
        for row in rows[:40]:
            if not filter_content([json.loads(row['metadata'])]):continue
            value={k:row[k] for k in ('id','catalog_id','title','kind','type','state','body','created_at','updated_at')}
            if principal.is_admin:value.update(owner=row['owner'],owner_id=row['owner_id'])
            visible.append(value)
        return jsonify(items=visible,page=page,hasMore=len(rows)>40,types=ISSUE_TYPES)

    @app.post('/api/issues')
    @authenticated
    def create_issue():
        body=request.get_json(silent=True) or {};identity=body.get('catalogId')
        if type(identity) is not int:raise ValueError('Choose a title to report.')
        catalog_item(identity)
        identity=Community(db()).create(account(),identity,body.get('type'),body.get('body'))
        return jsonify(id=identity,message='Issue reported. You can follow replies under Issues.'),201

    @app.get('/api/issues/<int:identity>')
    @authenticated
    def issue_details(identity):
        row=Community(db()).issue(account(),identity);item=catalog_item(row['catalog_id'])
        can_reply=row['owner_id']==account().id or privilege(db(),account(),'issues.reply')
        can_resolve=privilege(db(),account(),'issues.resolve')
        comments=[]
        for comment in db().execute('SELECT c.*,u.display_name FROM issue_comment c LEFT JOIN gather_user u ON u.id=c.author_id WHERE issue_id=? ORDER BY c.id',(identity,)):
            comments.append({'body':comment['body'],'created_at':comment['created_at'],'byYou':comment['author_id']==account().id,**({'author':comment['display_name']} if account().is_admin else {})})
        if not account().is_admin:row.pop('owner_id',None)
        return jsonify(issue=row,title=item['title'],comments=comments,canReply=can_reply,canResolve=can_resolve)

    @app.post('/api/issues/<int:identity>/comments')
    @authenticated
    def add_issue_comment(identity):
        row=Community(db()).issue(account(),identity);catalog_item(row['catalog_id'])
        Community(db()).comment(account(),identity,(request.get_json(silent=True) or {}).get('body'))
        return jsonify(ok=True,message='Reply added.')

    @app.post('/api/issues/<int:identity>/state')
    @authenticated
    def issue_state(identity):
        row=Community(db()).issue(account(),identity);catalog_item(row['catalog_id'])
        Community(db()).state(account(),identity,(request.get_json(silent=True) or {}).get('state'))
        return jsonify(ok=True,message='Issue updated.')

    from .video_repair import register as register_video_repair
    register_video_repair(app, db, administrator, account, catalogs, filter_content, config['session_secret'])

    @app.get('/api/admin/activity/history/<int:identity>/seed-status')
    @administrator
    def seed_status_check(identity):
        from .seeding import seed_status
        return jsonify(seed_status(db(),engine.services,identity,catalog_item,config))

    @app.route('/api/admin/activity/history/<int:identity>/seed-review',methods=['GET','POST'])
    @administrator
    def seed_review(identity):
        from .seeding import review_cleanup
        return jsonify(review_cleanup(db(),engine.services,identity,account().id,catalog_item,
                                      config['session_secret'],g.accounts.audit))

    @app.post('/api/admin/activity/history/<int:identity>/reconnect')
    @administrator
    def reconnect_missing(identity):
        body=request.get_json(silent=True)
        if (identity>=2**63 or not isinstance(body,dict) or set(body)!={'releaseId'}
                or type(body['releaseId']) is not int or not 0<body['releaseId']<2**63):
            raise ValueError('Refresh history and select the original release.')
        row=db().execute('SELECT catalog_id FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if not row or catalog_item(row[0]).get('kind') not in ('movie','tv','anime'):
            raise ValueError('Select a current video job.')
        if not downloads_enabled():
            raise ValueError('Downloads are paused. No transfer was changed.')
        try:
            engine.reconnect_missing(identity,body['releaseId'],account().id)
        except ServiceError:
            return jsonify(message='The client could not verify this transfer. No download was submitted.'),409
        return jsonify(ok=True,message='Tracking resumed for the original transfer. No new download was submitted.')

    @app.get('/api/admin/activity/history')
    @administrator
    def video_job_history():
        from storiesonhand_core.job_history import history
        return jsonify(history(db(), request.args))

    @app.get('/api/admin/activity')
    @administrator
    def system_activity():
        from storiesonhand_core.activity import activity_jobs
        kind=request.args.get('kind','')
        if kind and kind not in ALL_KINDS:raise ValueError('Choose a media type.')
        jobs=Jobs(db())
        groups=activity_jobs(db(),status=request.args.get('status','current'),kind=kind,query=request.args.get('q',''),page=request.args.get('page','1'))
        return jsonify(downloadsEnabled=jobs.enabled(),states=groups.pop('stateCounts'),jobGroups=groups,cacheEntries=len(getattr(catalogs,'cache',{})),
            recentActions=[dict(row) for row in db().execute('SELECT event,created_at FROM account_audit ORDER BY id DESC LIMIT 40')])

    @app.get('/api/admin/activity/<int:catalog_id>')
    @administrator
    def system_activity_detail(catalog_id):
        from storiesonhand_core.activity import activity_details
        Jobs(db())
        return jsonify(activity_details(db(),catalog_id,page=request.args.get('page','1')))

    @app.post('/api/admin/cache/clear')
    @administrator
    def clear_catalog_cache():
        if hasattr(catalogs,'clear_cache'):catalogs.clear_cache()
        return jsonify(ok=True,message='Catalog cache cleared. Library files and request history are kept.')

    @app.post('/api/admin/users/<int:identity>/access')
    @administrator
    def account_access(identity):
        body=request.get_json(silent=True) or {};keys={'isAdmin':'is_admin','canRequest':'can_request','disabled':'disabled'}
        if not body or set(body)-set(keys) or any(type(v) is not bool for v in body.values()):raise ValueError('Choose valid access settings.')
        if not g.accounts.get(identity):raise ValueError('Account not found.')
        if identity==1 or identity==account().id:raise ValueError('Your current administrator and the owner must retain access.')
        with db():
            for key,value in body.items():db().execute('UPDATE gather_user SET '+keys[key]+'=? WHERE id=?',(int(value),identity))
            if body.get('disabled'):
                db().execute('DELETE FROM media_auth_session WHERE user_id=?',(identity,))
                db().execute('DELETE FROM local_session WHERE user_id=?',(identity,))
            g.accounts.audit(account().id,'account-access-updated',{'userId':identity,'fields':sorted(body)})
        return jsonify(ok=True,message='Access updated. Linked server accounts and their passwords are kept.')

    @app.get('/api/preferences')
    @authenticated
    def get_preferences():
        return jsonify(preference_payload())

    def preference_payload():
        preferences=LanguagePreferences(db());identity=account().id
        settings = preferences.settings(identity)
        settings.setdefault('interfaceMode', 'pro')
        return dict(**settings,requestLanguage=preferences.policy(identity),languages=LANGUAGES)

    @app.get('/api/media-types')
    @authenticated
    def media_types():return jsonify(visibleKinds=MediaTypes(db()).get())

    @app.put('/api/admin/media-types')
    @administrator
    def save_media_types():
        try:kinds=MediaTypes(db()).save(account(),request.get_json(silent=True))
        except ValueError as error:return jsonify(message=str(error)),400
        return jsonify(ok=True,visibleKinds=kinds,message='Media types updated for everyone. Existing requests, downloads and files were kept.')

    @app.post('/api/preferences')
    @authenticated
    def set_preferences():
        body=request.get_json(silent=True) or {}
        if any(type(body.get(key)) is not bool for key in ('recommendationsEnabled','hideRequested')):
            return jsonify(message='Check your recommendation preferences.'),400
        if body.get('preferredLanguage','auto') not in ['auto',*LANGUAGES] or body.get('foreignAudio','dual') not in MODES:
            return jsonify(message='Choose a supported language and foreign audio preference.'),400
        if 'discoveryRegion' in body:
            from .video_tools import region
            country=body['discoveryRegion']
            if not isinstance(country,str):raise ValueError('Choose a two-letter country code.')
            body['discoveryRegion']=region(country.strip().upper())
        if 'discoveryLanguage' in body and body['discoveryLanguage'] not in ('',*LANGUAGES):
            raise ValueError('Choose a supported discovery language.')
        preferences=LanguagePreferences(db());identity=account().id;settings=preferences.settings(identity)
        settings.update({key:body[key] for key in ('recommendationsEnabled','hideRequested')})
        if 'videoShelves' in body:
            from .keyless import SHELVES
            value=body['videoShelves']
            if not isinstance(value,str) or len(value)>1024 or value and not set(value.split(','))<=SHELVES:raise ValueError('Choose valid categories.')
            settings['videoShelves']=value
        if 'interfaceMode' in body and body['interfaceMode'] not in ('simple', 'pro'):
            return jsonify(message='Choose Simple or Pro.'), 400
        for key in ('preferredLanguage','foreignAudio','discoveryRegion','discoveryLanguage','interfaceMode'):
            if key in body:settings[key]=body[key]
        preferences.save(identity,settings)
        return jsonify(ok=True,message='Your preferences have been saved.')

    from . import guide_updates
    if video_only and catalog is None:
        guide_updates.start(database)

    @app.post('/api/admin/guides/schedule')
    @administrator
    def guide_schedule():
        guide_updates.configure(db(), account(), request.get_json(silent=True))
        return jsonify(ok=True, message='Guide settings saved. Active profiles stay unchanged.')

    @app.get('/api/admin/guides')
    @administrator
    def guide_profiles():
        from storiesonhand_core.profile_sizes import size_estimate
        from .guides import profiles as installed_profiles,plan as guide_plan
        source=guide_updates.catalog(db())
        def load():
            revision,entries=installed_profiles(source);result=[]
            for path,profile in entries:
                review=guide_plan(account(),path,revision,data=source);resolved=json.loads(review.payload_json)
                qualities=[item['name'] for item in profile['items'] if item['allowed']]
                result.append({'path':path,'application':path.split('/')[2],'name':profile['name'],
                    'description':plain(profile.get('trash_description'))[:260] or 'Prioritizes '+', '.join(qualities[:3])+'.',
                    'qualities':qualities,'cutoff':profile['cutoff'],'sizeEstimate':size_estimate(profile,path.split('/')[2]),
                    'formatCount':len(resolved['formats']),'available':True,'ready':review.ready})
            return {'revision':revision,'snapshotDate':source['retrieved'],
                    'profiles':sorted(result,key=lambda item:(item['application'],item['name']))}
        return jsonify(**catalogs.cached('guide-list-v5-'+source['revision'],load,ttl=3600), updates=guide_updates.status(db()))

    @app.post('/api/admin/guides/preview')
    @administrator
    def guide_preview():
        from storiesonhand_core.profile_sizes import size_estimate
        from .guides import synchronize
        body = request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'path','revision','maxSizeGB','scores'}:raise ValueError('Check the guide review fields.')
        path, revision = body.get('path', ''), body.get('revision', '')
        plan,sync=synchronize(db(),account(),body,data=guide_updates.catalog(db()));resolved=json.loads(plan.payload_json);profile=resolved['profile']
        return jsonify(name=profile['name'], qualities=profile['items'], cutoff=profile['cutoff'],sizeEstimate=size_estimate(profile,path.split('/')[2]),
                       upgradeAllowed=profile.get('upgradeAllowed'), minFormatScore=profile.get('minFormatScore'),
                       customFormats=[{'id':row['id'],'name':row['name'],'score':row['score'],'guideScore':row['guideScore'],'scoreSet':row['scoreSet']} for row in resolved['formats']],
                       defaultGroups=profile.get('storiesAppliedGroups',[]),maxSizeGB=resolved['maxSizeGB'],scores=resolved['scoreOverrides'],blockers=plan.blockers,
                       revision=revision,digest=sync['digest'],sync=sync,ready=plan.ready,previewOnly=True,
                       message='Review quality, scores and the file limit before activating. Existing files and in-progress downloads are kept.')

    @app.post('/api/admin/guides/sample')
    @administrator
    def score_guide_sample():
        from .guides import synchronize
        from storiesonhand_core.custom_formats import evaluate, EvaluationUnavailable
        body = request.get_json(silent=True)
        fields = {'path', 'revision', 'scores', 'maxSizeGB', 'digest', 'title', 'sizeGB', 'audio', 'original', 'indexerFlags'}
        if not isinstance(body, dict) or set(body) - fields:
            raise ValueError('Check the sample fields.')
        title, size = body.get('title'), body.get('sizeGB')
        if not isinstance(title, str) or not 1 <= len(title.strip()) <= 300 or not title.isprintable():
            raise ValueError('Enter a release name of up to 300 characters.')
        if type(size) not in (int, float) or not 0.001 <= size <= 10000:
            raise ValueError('Enter a file size from 0.001 to 10000 GB.')
        if any(not isinstance(body.get(k), str) or not re.fullmatch('[a-z]{2}', body[k])
               for k in ('audio', 'original')):
            raise ValueError('Use two-letter language codes.')
        review, sync = synchronize(db(), account(), body,data=guide_updates.catalog(db()))
        if not review.ready or body.get('digest') != sync['digest']:
            raise ValueError('Review the profile again before testing a sample.')
        from storiesonhand_core.indexer_flags import COMMON
        flags = body.get('indexerFlags', [])
        if (not isinstance(flags, list) or len(flags)>len(COMMON)
                or any(not isinstance(flag,str) or flag not in COMMON for flag in flags)
                or len(set(flags)) != len(flags)):
            raise ValueError('Select each supported sample indexer flag at most once.')
        release = dict(title=title.strip(), size=int(size * 1024**3), languages=[body['audio']], indexerFlags=flags)
        try:
            result = evaluate(json.loads(review.payload_json), release, dict(language=body['original']), explain=True)
        except EvaluationUnavailable as exc:
            raise ValueError(str(exc)) from None
        return jsonify(result=result, previewOnly=True, message='Sample scored. No changes made.')

    @app.get('/api/admin/profiles')
    @administrator
    def list_profiles():
        profiles=Profiles(db())
        if not video_only:
            from storiesonhand_core.reading_identity import ReadingProfiles
        items=profiles.all()
        for item in items:
            definition=item['definition']
            if definition.get('source') and isinstance(definition.get('formats'),list):
                definition['formats']=[{key:row[key] for key in ('id','name','score') if key in row} for row in definition['formats']]
        return jsonify(profiles=items,defaults=profiles.defaults(),folders=profiles.folders(),downloadsEnabled=downloads_enabled(),reading={} if video_only else ReadingProfiles(db()).all())

    @app.post('/api/admin/profiles/<int:identity>/video-policy')
    @administrator
    def video_profile_policy(identity):
        from storiesonhand_core.quality_policy import save
        return jsonify(policy=save(db(),account(),identity,request.get_json(silent=True)),message='Video policy saved. Existing copies are kept.')

    @app.get('/api/request-policy')
    @authenticated
    def own_request_policy():
        from storiesonhand_core.request_policy import usage
        return jsonify(usage(db(),account().id))

    @app.get('/api/admin/request-policy')
    @administrator
    def admin_request_policy():
        from storiesonhand_core.request_policy import settings,check_scope
        from storiesonhand_core.imported_video_policy import read as imported_policy
        identity=int(request.args.get('userId','0'))
        check_scope(db(),identity)
        return jsonify(importedVideoPolicy=imported_policy(db(),identity),hasOverride=bool(identity and db().execute('SELECT 1 FROM request_policy WHERE scope=?',(identity,)).fetchone()),settings=settings(db(),identity),users=[{'id':r['id'],'name':r['display_name']} for r in db().execute('SELECT id,display_name FROM gather_user WHERE disabled=0 AND merged_into IS NULL ORDER BY display_name')])

    @app.post('/api/admin/request-policy')
    @administrator
    def save_request_policy():
        from storiesonhand_core.request_policy import check_scope, save, settings
        body=request.get_json(silent=True)
        if not isinstance(body,dict):
            raise ValueError('Choose a member policy or the server default.')
        identity=body.get('userId',0)
        connection=db()
        principal=account()
        with connection:
            connection.execute('BEGIN IMMEDIATE')
            if not connection.execute('SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL',(principal.id,)).fetchone():
                raise PermissionError('Administrator access is required.')
            check_scope(connection,identity)
            if set(body)=={'userId','removeImportedVideoPolicy'} and identity and body['removeImportedVideoPolicy'] is True:
                connection.execute('DELETE FROM imported_video_policy WHERE owner_id=?',(identity,))
                return jsonify(message='Imported video limits removed. Local request rules still apply.')
            if set(body)=={'userId','useDefault'} and identity and body['useDefault'] is True:
                connection.execute('DELETE FROM request_policy WHERE scope=?',(identity,))
                return jsonify(settings=settings(connection,identity),message='This member now uses the default policy.')
            if set(body) not in ({'settings'},{'userId','settings'}):
                raise ValueError('Choose a member policy or the server default.')
            # Read inherited fields and save the override under the same lock.
            value=save(connection,principal,identity,body['settings'])
        return jsonify(settings=value,message='Request policy saved.')

    @app.post('/api/admin/requests/<int:identity>/decision')
    @delegated('requests.approve')
    def decide_request(identity):
        from storiesonhand_core.request_policy import decide
        body=request.get_json(silent=True) or {}
        row=db().execute('SELECT catalog_id FROM request WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('Choose an existing request.')
        catalog_item(row['catalog_id'])
        decide(db(),account(),identity,body.get('decision'))
        if body.get('decision')=='approved' and downloads_enabled():
            row=db().execute('SELECT catalog_id FROM request WHERE id=?',(identity,)).fetchone()
            item=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(row[0],)).fetchone()[0])
            engine.enqueue(identity,dict(item,catalogId=row[0]))
        engine.wake.set()
        return jsonify(ok=True,message='Request '+body['decision']+'.')

    @app.post('/api/admin/collection-requests/<int:identity>/decision')
    @delegated('requests.approve')
    def decide_collection_request(identity):
        decision=(request.get_json(silent=True) or {}).get('decision')
        if decision not in ('approved','declined'):raise ValueError('Choose approve or decline.')
        if not db().execute('SELECT 1 FROM collection_request WHERE id=?',(identity,)).fetchone():raise ValueError('This collection no longer exists.')
        for member in db().execute('SELECT r.catalog_id FROM collection_request_member m JOIN request r ON r.id=m.request_id WHERE m.group_id=?',(identity,)).fetchall():catalog_item(member[0])
        with db():
            db().execute('BEGIN IMMEDIATE')
            if not privilege(db(),account(),'requests.approve'):raise PermissionError('Request approval permission is required.')
            from storiesonhand_core.request_policy import check_actor_content
            check_actor_content(db(),account(),[r[0] for r in db().execute('SELECT r.catalog_id FROM collection_request_member m JOIN request r ON r.id=m.request_id WHERE m.group_id=?',(identity,)).fetchall()])
            pending=[r[0] for r in db().execute("SELECT request_id FROM request_approval WHERE state='pending' AND request_id IN (SELECT request_id FROM collection_request_member WHERE group_id=?)",(identity,))]
            changed=db().execute("UPDATE request_approval SET state=?,decided_by=?,decided_at=? WHERE state='pending' AND request_id IN (SELECT request_id FROM collection_request_member WHERE group_id=?)",(decision,account().id,time.time(),identity)).rowcount
            from storiesonhand_core.notifications import request_event
            for request_id in pending:request_event(db(),request_id,'approval','Your request was '+decision+'.',key='decision:'+str(request_id)+':'+str(time.time_ns()))
        engine.wake.set()
        return jsonify(ok=True,message=f'{changed} pending requests {decision}.')

    @app.get('/api/admin/naming')
    @administrator
    def naming_settings():
        settings=Naming(db()).get()
        from storiesonhand_core.naming import video_presets
        return jsonify(settings=settings,preview=Naming.preview(settings),tokens=NAMING_TOKENS,presets=video_presets())

    def removal_item(identity):
        row=db().execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('This title is no longer in the catalog.')
        return json.loads(row[0])

    @app.post('/api/admin/catalog/<int:identity>/removal-preview')
    @administrator
    def preview_library_removal(identity):
        plan=LibraryRemoval(config,db(),inventory).preview(account(),identity,removal_item(identity))
        if video_only:
            matches=removal_requests(identity)
            plan.update(requestCount=len(matches),requestRevision=removal_revision(matches),removeRequests=remove_default())
        return jsonify(plan)

    def removal_requests(identity):
        return [tuple(row) for row in db().execute('SELECT id,owner_id,created_at FROM request WHERE catalog_id=? ORDER BY id',(identity,))]

    def removal_revision(matches):
        import hashlib
        return hashlib.sha256(json.dumps(matches).encode()).hexdigest()

    def remove_default():
        return bool(db().execute("SELECT 1 FROM engine_setting WHERE key='remove-video-requests' AND value='1'").fetchone())

    @app.route('/api/admin/removal-default',methods=['GET','POST'])
    @administrator
    def removal_default():
        if request.method=='POST':
            value=request.get_json().get('removeRequests')
            if type(value)!=bool:raise ValueError('Choose whether to remove requests.')
            with db():db().execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('remove-video-requests',?)",(str(int(value)),))
        return jsonify(ok=True,removeRequests=remove_default())

    @app.post('/api/admin/catalog/<int:identity>/remove-library')
    @administrator
    def remove_library_title(identity):
        body=request.get_json(silent=True) or {}
        if not engine.video_library_lock.acquire(blocking=False):raise ServiceError('Another library operation is finishing. Try removal again shortly.')
        try:
            from .video_library_actions import VideoLibraryActions
            actions=VideoLibraryActions(engine,db())
            try:
                with actions._exclusive():
                    remove=video_only and body.get('removeRequests') is True
                    matches=removal_requests(identity) if remove else []
                    if remove and body.get('requestRevision')!=removal_revision(matches):
                        raise ValueError('Requests changed. Review the new count before removing files.')
                    result=actions.guard.execute(account(),identity,removal_item(identity),body.get('planId'),body.get('confirmation'))
                    if matches and result.get('ok'):
                        try:
                            with db():
                                db().execute('BEGIN IMMEDIATE')
                                actions.guard.authorize(account(),removal_item(identity))
                                if removal_requests(identity)!=matches:raise ValueError('Requests changed.')
                                for rid,_,_ in matches:
                                    Jobs(db()).detach_in_transaction(rid)
                                    db().execute('DELETE FROM request_state WHERE request_id=?',(rid,))
                                    db().execute('DELETE FROM request WHERE id=?',(rid,))
                            result['message']+=f' Removed {len(matches)} matching requests.'
                        except Exception:
                            result['message']+=' Request removal could not finish. Requests were kept.'
            except BlockingIOError:raise ServiceError('Another library operation is finishing. Try removal again shortly.') from None
        finally:engine.video_library_lock.release()
        inventory.trigger.set()
        return jsonify(result)

    @app.post('/api/admin/catalog/<int:identity>/resume-acquisition')
    @administrator
    def resume_title_acquisition(identity):
        item=removal_item(identity)
        body=request.get_json(silent=True) or {}
        if body.get('confirmation')!=item['title']:raise ValueError('Confirm the title to resume automatic acquisition.')
        with db():
            ids=LibraryRemoval(config,db(),inventory).catalog_ids(identity,item)
            for catalog_id in ids:
                metadata=json.loads(db().execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()[0])
                db().execute('DELETE FROM media_retirement WHERE ref=?',(metadata['ref'],))
                db().execute("UPDATE acquisition_job SET state='queued',imported=NULL,message='Automatic acquisition resumed by an administrator.' WHERE catalog_id=? AND state='removed' AND detached=0",(catalog_id,))
        return jsonify(ok=True,message='Automatic acquisition resumed for this title.')

    @app.post('/api/admin/naming/preview')
    @administrator
    def preview_naming():
        return jsonify(Naming.preview(request.get_json(silent=True) or {}))

    @app.post('/api/admin/naming')
    @administrator
    def save_naming():
        settings=Naming(db()).save(account(),request.get_json(silent=True) or {})
        return jsonify(settings=settings,preview=Naming.preview(settings),message='Naming saved for new imports. Existing files and seeding sources are kept.')

    if not video_only:
        @app.post('/api/admin/profiles/reading')
        @administrator
        def save_reading_profile():
            from storiesonhand_core.reading_identity import ReadingProfiles
            body=request.get_json(silent=True) or {};profiles=ReadingProfiles(db())
            profiles.save(body.get('kind'),body.get('definition'))
            return jsonify(ok=True,reading=profiles.all(),message='Reading preferences saved. Existing library files are kept.')

    @app.post('/api/admin/profiles/defaults')
    @administrator
    def profile_defaults():
        body=request.get_json(silent=True) or {}
        profiles=Profiles(db())
        profiles.set_default(account(),body.get('kind'),body.get('profileId'))
        return jsonify(ok=True,defaults=profiles.defaults(),message='Default saved. New searches use this profile; existing files are kept.')

    @app.post('/api/admin/folders')
    @administrator
    def create_folder():
        return jsonify(library_setup.save_folder(db(),account(),request.get_json(silent=True))),201

    @app.post('/api/admin/video-folders/<int:identity>')
    @app.put('/api/admin/folders/<int:identity>')
    @administrator
    def update_folder(identity):
        return jsonify(library_setup.save_folder(db(),account(),request.get_json(silent=True),identity=identity))

    @app.post('/api/admin/folders/profiles/preview')
    @administrator
    def preview_folder_profiles():
        from .folder_profiles import FolderProfiles
        return jsonify(FolderProfiles(db()).preview(account().id,request.get_json(silent=True)))

    @app.post('/api/admin/folders/profiles/apply')
    @administrator
    def apply_folder_profiles():
        from .folder_profiles import FolderProfiles
        return jsonify(FolderProfiles(db()).apply(account().id,request.get_json(silent=True)))

    @app.post('/api/admin/profiles/import')
    @administrator
    def save_profile_draft():
        from .guides import synchronize,definition as guide_definition
        body=request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'path','revision','maxSizeGB','scores','digest'}:raise ValueError('Check the guide import fields.')
        path,revision=body.get('path',''),body.get('revision','')
        profiles=Profiles(db())
        with db():
            db().execute('BEGIN IMMEDIATE')
            review,sync=synchronize(db(),account(),body,data=guide_updates.catalog(db()))
            definition=guide_definition(account(),review,review.digest)
            identity=sync['profileId']
            if identity is not None:
                old=json.loads(db().execute('SELECT definition FROM quality_profile WHERE id=?',(identity,)).fetchone()[0])
                if 'videoPolicy' in old:definition['videoPolicy']=old['videoPolicy']
                if old==definition and body.get('digest') in (sync['digest'],review.digest):
                    return jsonify(id=identity,message='Already up to date. No changes made.'),201
            if body.get('digest')!=sync['digest']:raise ValueError('Profile changed. Review the differences again.')
            if identity is not None:
                db().execute('UPDATE quality_profile SET source_key=? WHERE id=?',('trash:'+path+'@'+revision,identity))
            identity=profiles.save_reviewed_guide(account(),path=path,definition=definition)
        return jsonify(id=identity,message='Guide profile activated. Choose it as a default or folder override. Existing files are kept.'),201

    from .notification_settings import NotificationSettings
    from .notifications import Notifications
    from .notification_routes import register as register_notifications
    notification_settings=NotificationSettings(config)
    notifications=Notifications(config,notification_settings)
    register_notifications(app,db,account,authenticated,administrator,notification_settings,notifications)
    notifications.start()
    app.extensions['notifications']=notifications
    from .video_routes import register as register_video_tools
    register_video_tools(app,config,catalogs,db,account,authenticated,catalog_item,filter_content,remember,inventory)
    from .plex_watchlist import PlexWatchlist,register as register_plex_watchlist
    watchlist_sync=PlexWatchlist(config,catalogs,media,engine)
    def watchlist_identity():
        record=g.auth_sessions.get(session.get('media_session'),account().id)
        return record['identity'] if record else None
    register_plex_watchlist(app,watchlist_sync,account,authenticated,watchlist_identity)
    watchlist_sync.start()
    if not video_only:
        from .reading_access_routes import register as register_reading_access
        register_reading_access(app,db,account,administrator)
        from .native_reading_routes import register as register_native_reading
        register_native_reading(app,config,catalogs,searches,db,account,administrator,authenticated,filter_content,remember,mature_allowed)
    from .administration import register as register_administration
    register_administration(app,config,db,account,authenticated,administrator,instance_settings,catalogs)
    from .webpush import register as register_webpush
    register_webpush(app,db,account,authenticated,notifications)
    from .inventory_settings import register as register_inventory_settings
    register_inventory_settings(app,config,inventory,db,account,administrator)
    from .request_option_routes import register as register_request_options
    register_request_options(app,db,account,authenticated,catalog_item,engine)
    from .video_library_action_routes import register as register_video_actions
    register_video_actions(app,engine,db,account,administrator,catalog_item)
    from .subtitle_routes import register as register_subtitles
    register_subtitles(app,engine,db,account,administrator,catalog_item)
    from .episode_numbering import register as register_numbering
    register_numbering(app,engine,catalogs,db,account,administrator,catalog_item)
    if not video_only:
        from .audiobookshelf_routes import register as register_audiobookshelf
        register_audiobookshelf(app,engine,db,account,administrator,authenticated,catalog_item)
    from .operations import register as register_operations
    register_operations(app,config,db,account,authenticated,administrator,engine,catalogs)
    from .updates import register as register_updates
    register_updates(app,config,authenticated)
    register_library_setup(app,config,db,account,administrator,library_setup)
    from .bulk_library import register as register_bulk_library
    register_bulk_library(app,db,account,administrator,library_setup,engine)
    from .release_management_routes import register as register_release_management
    register_release_management(app,db,account,administrator)
    from .onboarding import register as register_onboarding,required as onboarding_required
    register_onboarding(app,config,db,account,administrator,connection_settings,library_setup)
    from .diagnostics import register as register_problems
    register_problems(app,db,account,administrator,engine.events)
    app.extensions['library_setup']=library_setup
    app.extensions['engine']=engine
    app.wsgi_app=instance_settings.middleware(app.wsgi_app)
    from .help_pages import register as register_help
    register_help(app)
    if video_only:
        from .branding import register as register_branding
        register_branding(app)
        from .video_indexers import register as register_indexers
        register_indexers(app,config,administrator)
        from .flaresolverr import register as register_service_health
        register_service_health(app,db,administrator)
        from .provider_engine import register as register_providers
        register_providers(app,config,administrator)
    engine.start()
    boot_time=time.monotonic()
    @app.post('/api/admin/video-storage')
    @administrator
    def enable_video_storage():
        if not video_only or request.get_json()!=dict(allowLibraryWrites=True):
            raise ValueError('Review library write access first.')
        if library_setup.describe()['mode']!='isolated':
            raise ValueError('Library access already configured.')
        return jsonify(**library_setup.save_storage(db(),account(),dict(mode='shared-library',allowLibraryWrites=True)))

    @app.get('/api/admin/video-system')
    @administrator
    def video_system():
        import shutil
        from . import video_guard
        totals = db().execute("""SELECT count(*), count(*) FILTER (WHERE detached=1),
            count(*) FILTER (WHERE detached=0 AND state IN ('queued','retrying')),
            count(*) FILTER (WHERE detached=0 AND state='searching'),
            count(*) FILTER (WHERE detached=0 AND state='waiting') FROM acquisition_job""").fetchone()
        counts = dict(zip(('detached','queued','searching','waiting'), totals[1:]))
        return jsonify(queueCounts=counts,retryMinutes=video_guard.minutes(db()),version=os.getenv('STORIESONHAND_VERSION'),revision=os.getenv('STORIESONHAND_REVISION'),
                       minutes=int((time.monotonic()-boot_time)/60),jobs=totals[0],
                       journal=db().execute('PRAGMA journal_mode').fetchone()[0].upper(),freeGB=round(shutil.disk_usage(data).free/1e9,1),dbMB=round(database.stat().st_size/1e6,1),
                       downloads=downloads_enabled(),holdMinutes=config['_torrent_hold'],seedMinutes=config['_seed_minutes'],managedSeeds=config['_managed_seeds'],
                       requests=db().execute('SELECT count(*) FROM request').fetchone()[0],
                       members=db().execute('SELECT count(*) FROM gather_user WHERE merged_into IS NULL').fetchone()[0],
                       direct=sum(x['enabled'] for x in config.get('_direct',())),
                       worker=bool(config.get('engine',{}).get('configured') and (not config.get('disable_background') or config.get('_video_worker'))))
    @app.post('/api/admin/video-system')
    @administrator
    def save_seeding():
        if set(request.json)=={'retryMinutes'}:
            value=request.json['retryMinutes']
            if type(value)!=int or not 1<=value<=10080:
                raise ValueError('Choose a cooldown between 1 and 10080 minutes.')
            with db():db().execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('video-retry-minutes',?)",(str(value),))
            engine.wake.set()
            return jsonify(ok=True,message='Retry cooldown saved.')
        if set(request.json)=={'managedSeeds','seedMinutes'}:
            enabled=request.json['managedSeeds']
            minutes=request.json['seedMinutes']
            if type(enabled)!=bool or type(minutes)!=int or not 1<=minutes<=525600:
                raise ValueError('Choose a valid seeding period.')
            with db():
                db().executemany("INSERT OR REPLACE INTO engine_setting(key,value) VALUES(?,?)",
                    [('video-managed-seeds',json.dumps(enabled)),('video-seed-minutes',str(minutes)),
                     ('torrent-hold-minutes','0')])
            config.update(_managed_seeds=enabled,_seed_minutes=minutes,_torrent_hold=0)
            return jsonify(ok=True,message='Updated seeding policy for new torrents.')
        if config['_managed_seeds']:
            raise ValueError('Change the managed seeding policy first.')
        if set(request.json)=={'holdMinutes'}:
            value=request.json['holdMinutes']
            if type(value)!=int or not 0<=value<=525600:
                raise ValueError('Choose a hold between zero and 525600 minutes.')
            with db():db().execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('torrent-hold-minutes',?)",(str(value),))
            config['_torrent_hold']=value
            return jsonify(ok=True,message='Torrent library delay saved. Seeding settings are unchanged.')
        value=request.json.get('seedMinutes')
        if set(request.json)!={'seedMinutes'} or value is not None and (type(value)!=int or not 1<=value<=525600):
            raise ValueError('Enter 1 to 525600 minutes or use the client default.')
        with db():db().execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('video-seed-minutes',?)",(json.dumps(value),))
        config['_seed_minutes']=value
        return jsonify(ok=True,message='Saved for future qBittorrent submissions.')
    return app
