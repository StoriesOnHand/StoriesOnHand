"""Selected audiobook libraries, asynchronous sync and explicit server rescans."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import datetime,timezone
import json
import math
import threading
import time
from flask import Blueprint,jsonify,request
from storiesonhand_core.library import Principal
from storiesonhand_core.content_policy import ContentPolicies
from .audiobookshelf import Audiobookshelf,policy,signature,identifier,POLICY,active
from .services import ServiceError
from .subtitles import administrator


class AudiobookWork:
    def __init__(self,engine):
        self.engine=engine;self.config=engine.config;self.inventory=engine.inventory
        self.executor=ThreadPoolExecutor(max_workers=1,thread_name_prefix='stories-audiobooks');self.lock=threading.Lock();self.busy=False;self.pending=None
        self.state={'state':'idle','message':'Choose audiobook libraries to begin.'};self.library_cache=None

    def available_libraries(self):
        key=signature(self.config)
        with self.lock:
            if self.library_cache and self.library_cache[0]==key and self.library_cache[1]>time.monotonic():return list(self.library_cache[2])
        rows=Audiobookshelf(self.config).libraries()
        with self.lock:
            if key==signature(self.config):self.library_cache=(key,time.monotonic()+30,list(rows))
        return rows

    def authorize(self,actor,expected,*,automatic=False):
        if self.engine.stop.is_set() or signature(self.config)!=expected:raise ServiceError('The Audiobookshelf connection changed. Retry on the active server.')
        if not active(self.config) or (automatic and not policy(self.config)['notifyImports']):raise ServiceError('Audiobook syncing or import notifications were disabled. No scan was requested.')
        with closing(self.engine.connection()) as db:administrator(db,Principal(actor,is_admin=True))

    def queue(self,actor,mode,library=None,*,automatic=False):
        expected=signature(self.config);self.authorize(actor,expected,automatic=automatic)
        selected=policy(self.config)
        if not active(self.config):raise ValueError('Enable an approved Audiobookshelf library selection first.')
        if library is not None and identifier(library) not in selected['libraries']:raise ValueError('Choose an approved audiobook library.')
        with self.lock:
            if self.busy:
                if automatic:self.pending=(actor,mode,library,expected,automatic)
                else:raise ValueError('Audiobook library work is already running. Follow its status below.')
            else:
                self.busy=True;self.state={'state':'queued','message':'Audiobook library work queued.'}
                self.executor.submit(self.run,actor,mode,library,expected,automatic)
        return {'queued':True,'message':'Audiobook library work queued. You can continue using Stories on Hand.'}

    def notice(self):
        selected=policy(self.config)
        if not selected['enabled'] or not selected['notifyImports'] or type(selected.get('actorId')) is not int:return
        try:self.queue(selected['actorId'],'rescan',automatic=True)
        except Exception as error:
            self.engine.events.record('audiobook.failed',error,component='audiobookshelf',action='audiobookshelf')
            return

    def run(self,actor,mode,library,expected,automatic=False):
        try:
            self.authorize(actor,expected,automatic=automatic)
            with self.lock:self.state={'state':'running','message':'Syncing audiobook metadata.' if mode=='refresh' else 'Requesting an Audiobookshelf scan.'}
            client=Audiobookshelf(self.config)
            if mode=='rescan':
                accessible={row['id'] for row in client.libraries()}
                for current in ([library] if library else policy(self.config)['libraries']):
                    if current not in accessible:raise ServiceError('A selected Audiobookshelf library is no longer accessible.')
                    self.authorize(actor,expected,automatic=automatic);client.rescan(current)
                self.inventory.trigger.set()
                message='Audiobookshelf accepted the scan request. Sync the library after its scan finishes.'
            else:
                if not self.inventory.lock.acquire(blocking=False):raise ValueError('A library refresh is already running. Retry after it finishes.')
                try:
                    rows=client.inventory(self.inventory);self.authorize(actor,expected,automatic=automatic)
                    with closing(self.engine.connection()) as db,db:
                        db.execute('BEGIN IMMEDIATE');administrator(db,Principal(actor,is_admin=True))
                        if signature(self.config)!=expected:raise ServiceError('Audiobook settings changed during sync. The previous index was kept.')
                        db.execute("DELETE FROM inventory_item WHERE source='audiobookshelf'")
                        db.executemany("INSERT INTO inventory_item VALUES('audiobookshelf',?,?)",[(identity,json.dumps(record)) for identity,record in rows])
                        db.execute("INSERT INTO inventory_status VALUES('audiobookshelf',1,?,?) ON CONFLICT(source) DO UPDATE SET ok=1,checked_at=excluded.checked_at,count=excluded.count",(datetime.now(timezone.utc).isoformat(),len(rows)))
                    self.inventory.reload()
                    mapped=sum(bool(record['paths']) for _,record in rows)
                    message=f'Synced {len(rows)} audiobooks; {mapped} have verified local audio files.'
                finally:self.inventory.lock.release()
            result={'state':'complete','message':message,'updated':time.time()}
        except PermissionError:result={'state':'failed','message':'Administrator access changed. No further audiobook work was authorized.'}
        except (ValueError,ServiceError) as error:result={'state':'failed','message':str(error)}
        except Exception as error:
            reference=self.engine.events.record('audiobook.failed',error,component='audiobookshelf',action='audiobookshelf')
            result={'state':'failed','message':'Audiobook library work could not finish. Check administrator problems.'+(' Reference: '+reference if reference else '')}
        with self.lock:
            self.state=result
            if self.pending:
                actor,mode,library,queued_signature,automatic=self.pending;self.pending=None
                if queued_signature==signature(self.config) and active(self.config) and (not automatic or policy(self.config)['notifyImports']) and not self.engine.stop.is_set():
                    self.executor.submit(self.run,actor,mode,library,queued_signature,automatic)
                else:self.busy=False
            else:self.busy=False


def register(app,engine,db,account,admin):
    routes=Blueprint('audiobookshelf',__name__);work=AudiobookWork(engine);app.extensions['audiobookshelf_work']=work
    engine.audiobookshelf_refresh=work.notice

    @routes.get('/api/admin/audiobookshelf')
    @admin
    def audiobook_status():
        settings=policy(engine.config);configured=bool(engine.config.get('services',{}).get('audiobookshelf',{}).get('api_key'))
        expected=signature(engine.config);libraries=[];error=None
        if configured:
            try:libraries=work.available_libraries()
            except ServiceError as failure:error=str(failure)
        administrator(db(),account())
        if signature(engine.config)!=expected:raise ValueError('The connection changed. Reload this page.')
        with work.lock:operation=dict(work.state)
        status=db().execute("SELECT ok,checked_at,count FROM inventory_status WHERE source='audiobookshelf'").fetchone()
        return jsonify(configured=configured,settings={key:settings[key] for key in POLICY},libraries=libraries,error=error,operation=operation,
            lastSync={'ok':bool(status[0]),'at':status[1],'count':status[2]} if status else None)

    @routes.post('/api/admin/audiobookshelf/settings')
    @admin
    def audiobook_save():
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!=set(POLICY) or type(body['enabled']) is not bool or type(body['notifyImports']) is not bool or not isinstance(body['libraries'],list) or len(body['libraries'])>20:raise ValueError('Check the audiobook library preferences.')
        libraries=list(dict.fromkeys(identifier(value) for value in body['libraries']));expected=signature(engine.config)
        if body['enabled']:
            actual={row['id'] for row in Audiobookshelf(engine.config).libraries()}
            if not libraries or not set(libraries).issubset(actual):raise ValueError('Select accessible Audiobookshelf libraries.')
        value=dict(body,libraries=libraries,actorId=account().id)
        with db():
            db().execute('BEGIN IMMEDIATE');administrator(db(),account())
            if signature(engine.config)!=expected:raise ValueError('The connection changed. Reload before saving.')
            db().execute("INSERT INTO engine_setting VALUES('audiobookshelf-policy',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(value),))
            db().execute("DELETE FROM inventory_item WHERE source='audiobookshelf'")
            db().execute("DELETE FROM inventory_status WHERE source='audiobookshelf'")
            engine.config['_audiobookshelf']=value
        engine.inventory.reload();engine.inventory.start();engine.inventory.trigger.set()
        return jsonify(ok=True,message='Audiobook libraries saved. Existing files and listening accounts were kept.')

    @routes.post('/api/admin/audiobookshelf/<action>')
    @admin
    def audiobook_action(action):
        body=request.get_json(silent=True)
        if action not in ('refresh','rescan') or not isinstance(body,dict) or set(body)-{'libraryId'} or (action=='refresh' and body):raise ValueError('Choose a supported audiobook action.')
        return jsonify(**work.queue(account().id,action,body.get('libraryId'))),202

    @routes.get('/api/admin/audiobookshelf/books')
    @admin
    def audiobook_books():
        page=max(1,min(100000,request.args.get('page',1,type=int)));key=signature(engine.config);records=[]
        policies=ContentPolicies(db());current_policy=policies.get(account().id)
        for row in db().execute("SELECT json_remove(payload,'$.paths') FROM inventory_item WHERE source='audiobookshelf' ORDER BY identity"):
            record=json.loads(row[0])
            record.setdefault('ref','audiobookshelf:audiobook:'+str(record.get('reader',{}).get('itemId','unverified')))
            if record.get('sourceKey')==key and policies.permits(current_policy,record):records.append(record)
        administrator(db(),account())
        if policies.get(account().id)!=current_policy or signature(engine.config)!=key:raise PermissionError()
        pages=max(1,math.ceil(len(records)/20));page=min(page,pages)
        return jsonify(page=page,total=len(records),totalPages=pages,items=[{key:record.get(key) for key in ('title','authors','narrators','duration','audioTracks','mapped')} for record in records[(page-1)*20:page*20]])

    app.register_blueprint(routes)
