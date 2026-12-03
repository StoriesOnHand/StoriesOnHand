"""Selected audiobook libraries, asynchronous sync and explicit server rescans."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from datetime import datetime,timezone
import hashlib
import json
import math
import os
from pathlib import Path
import secrets
import threading
import time
from itsdangerous import BadData,URLSafeTimedSerializer
from flask import Blueprint,jsonify,request
from storiesonhand_core.library import Principal
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.privileges import active as active_account
from .audiobookshelf import Audiobookshelf,policy,signature,identifier,POLICY,active
from . import audio_player,book_reader
from .readers import public_readers,reading_targets
from .services import ServiceError
from .subtitles import administrator


MAX_TRANSFER_PARTS=40


def multipart_durations(media,places,local_path):
    """Use documented expanded track offsets only when the local order agrees."""
    tracks=media.get('tracks')
    if not isinstance(tracks,list) or len(tracks)!=len(places):return None
    if any(not isinstance(row,dict) or type(row.get('index')) is not int for row in tracks):return None
    lengths=[];expected_start=0
    for index,(track,place) in enumerate(zip(sorted(tracks,key=lambda row:row['index']),places),1):
        start,duration=track.get('startOffset'),track.get('duration')
        if (track['index']!=index or type(start) not in (int,float) or type(duration) not in (int,float)
                or not 0<=start<=audio_player.MAX_SECONDS or not 0<duration<=audio_player.MAX_SECONDS
                or abs(start-expected_start)>0.05):return None
        metadata=track.get('metadata')
        if not isinstance(metadata,dict) or not isinstance(metadata.get('path'),str):return None
        mapped=local_path('audiobookshelf',metadata['path'])
        if not mapped or Path(mapped)!=place[0]/place[1]:return None
        lengths.append(duration);expected_start+=duration
    return lengths


def transfer_rows(values,durations):
    position,source_duration,finished,_=values
    if (not 1<=len(durations)<=MAX_TRANSFER_PARTS
            or any(type(d) not in (float,int) or not 0<d<=audio_player.MAX_SECONDS for d in durations)):
        raise ValueError('This recording has an unsupported part timeline.')
    total=sum(durations)
    if abs(total-source_duration)>1:
        raise ValueError('The local recording duration does not match the source.')
    rows=[]
    for index,duration in enumerate(durations):
        complete=bool(finished or index<len(durations)-1 and position>=duration)
        rows.append((duration if complete else min(position,duration),duration,int(complete)))
        if not complete:break
        position=max(0,position-duration)
    return rows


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


EDITABLE={'title':500,'subtitle':500,'description':8000,'publisher':500,'publishedYear':20,'language':80}

def digest(value):
    return hashlib.sha256(json.dumps(value,ensure_ascii=True,sort_keys=True).encode()).hexdigest()

def metadata_changes(value):
    if not isinstance(value,dict) or not value or set(value)-EDITABLE.keys():raise ValueError('Choose supported audiobook metadata fields.')
    if any(not isinstance(text,str) or len(text)>EDITABLE[field] or any(char in text for char in ('\0','<','>'))
           or (field=='title' and not text.strip()) for field,text in value.items()):
        raise ValueError('Check the audiobook metadata values.')
    return {field:text.strip() for field,text in value.items()}

def progress_values(item,identity):
    progress=item.get('userMediaProgress')
    if progress is None:return None
    if not isinstance(progress,dict) or progress.get('libraryItemId')!=identity or progress.get('episodeId') is not None:
        raise ServiceError('Audiobookshelf returned progress for a different recording.')
    position,duration,finished,updated=(progress.get(key) for key in ('currentTime','duration','isFinished','lastUpdate'))
    if (type(position) not in (int,float) or type(duration) not in (int,float)
        or not 0<=position<=duration<=31_536_000 or type(finished) is not bool
        or type(updated) is not int or not 0<=updated<=9_999_999_999_999):
        raise ServiceError('Audiobookshelf returned invalid listening progress.')
    return position,duration,int(finished),updated

def register(app,engine,db,account,admin,authenticated,catalog_item):
    routes=Blueprint('audiobookshelf',__name__);work=AudiobookWork(engine);app.extensions['audiobookshelf_work']=work
    engine.audiobookshelf_refresh=work.notice
    previews=URLSafeTimedSerializer(app.secret_key,salt='audiobookshelf-metadata-preview-v1')
    progress_context=URLSafeTimedSerializer(app.secret_key,salt='audiobookshelf-progress-context-v1')
    native_preview=URLSafeTimedSerializer(app.secret_key,salt='audiobookshelf-native-transfer-v2')
    editor_lock=threading.Lock()

    def book_record(identity,expected,*,paths=False):
        field='payload' if paths else "json_remove(payload,'$.paths')"
        row=db().execute(f"SELECT {field} FROM inventory_item WHERE source='audiobookshelf' AND identity=?",(identity,)).fetchone()
        record=json.loads(row[0]) if row else {}
        link=record.get('reader') or {}
        if (not active(engine.config) or signature(engine.config)!=expected or record.get('sourceKey')!=expected
                or link.get('itemId')!=identity or link.get('libraryId') not in policy(engine.config)['libraries']):
            raise ValueError('Sync an enabled Audiobookshelf library before choosing this book.')
        return record

    def progress_record(catalog_id,identity,expected):
        item=catalog_item(catalog_id)
        record=book_record(identity,expected,paths=True)
        if item['kind']!='audiobook' or not any(link.get('progressId')==identity for link in
                reading_targets(engine.config,engine.inventory,item)):
            raise PermissionError()
        return item,record

    def matching_native(catalog_id,actor,item,record,values):
        paths=record.get('paths',[])
        if (not record.get('mapped') or not 1<=len(paths)<=MAX_TRANSFER_PARTS
                or record.get('playableTracks')!=len(paths) or not 0<values[1]<=audio_player.MAX_SECONDS):
            return None
        duration=record.get('duration')
        if type(duration) not in (int,float) or not math.isfinite(duration) or abs(duration-values[1])>1:
            return None
        recordings=[]
        files=audio_player.choices(engine.config,engine.inventory,db(),catalog_id,item,actor,recordings=recordings)
        wanted={Path(path) for path in paths}
        matches={edition:place for edition,place in files.items() if place[0]/place[1] in wanted}
        if len(matches)!=len(paths):return None
        if len(paths)==1:return list(matches.items())
        order=audio_player.playlist(files,recordings,next(iter(matches)))
        if not order or set(order)!=set(matches):return None
        return [(edition,matches[edition]) for edition in order]

    def recording_stamp(recording):
        stamps=[]
        for edition,place in recording:
            with book_reader.open_book(*place,edition,max_size=audio_player.MAX_BYTES) as file:
                stamps.append([edition,os.fstat(file.fileno()).st_ctime_ns])
        return digest(stamps)

    def has_local_progress(actor,catalog_id,recording):
        return any(audio_player.playback_state(db(),(actor.id,catalog_id,edition))['revision'] is not None
                   for edition,_ in recording)

    def verified_book(result,identity,library):
        if result.get('id')!=identity or result.get('libraryId')!=library or result.get('mediaType')!='book':
            raise ServiceError('Audiobookshelf returned a different book or library.')
        return result

    @routes.route('/api/admin/audiobookshelf/books/<identity>/metadata',methods=['GET','POST'])
    @admin
    def audiobook_metadata(identity):
        identity=identifier(identity);actor=account();expected=signature(engine.config)
        body=request.get_json(silent=True) if request.method=='POST' else None
        if request.method=='POST' and (not isinstance(body,dict) or set(body) not in ({'changes'},{'changes','preview'})):
            raise ValueError('Check the audiobook metadata edit.')
        changes=metadata_changes(body['changes']) if body else {}
        def authorized():
            administrator(db(),actor)
            record=book_record(identity,expected)
            policies=ContentPolicies(db());record.setdefault('ref','audiobookshelf:audiobook:'+identity)
            if not policies.permits(policies.get(actor.id),record):raise PermissionError()
            return record['reader']['libraryId']
        if not editor_lock.acquire(blocking=False):
            raise ValueError('Another audiobook metadata edit is being checked. Try again in a moment.')
        try:
            library=authorized()
            client=Audiobookshelf(engine.config);path='/api/items/'+identity
            before=verified_book(client.request('GET',path),identity,library).get('media',{}).get('metadata',{})
            if not isinstance(before,dict):raise ServiceError('Audiobookshelf returned unreadable book metadata.')
            authorized()
            before={field:before.get(field) for field in EDITABLE}
            before={field:(value[:EDITABLE[field]] if isinstance(value,str) else '') for field,value in before.items()}
            if body is None:return jsonify(fields=before)
            payload={field:value for field,value in changes.items() if value!=before[field]}
            if not payload:raise ValueError('Change at least one metadata field before saving.')
            confirmation=[actor.id,identity,library,expected,digest(before),digest(payload)]
            if 'preview' not in body:
                return jsonify(before={key:before[key] for key in payload},after=payload,preview=previews.dumps(confirmation))
            if not isinstance(body['preview'],str) or len(body['preview'])>2048:raise ValueError('Preview this metadata edit first.')
            try:confirmed=previews.loads(body['preview'],max_age=600)
            except BadData:raise ValueError('This preview expired. Review the changes again.') from None
            if confirmed!=confirmation:raise ValueError('The book or requested edits changed. Review the changes again.')
            authorized()
            result=verified_book(client.request('PATCH',path+'/media',body={'metadata':payload}),identity,library)
            authorized()
            actual=(result.get('media') or {}).get('metadata') or {}
            if any((actual.get(field) or '')!=value for field,value in payload.items()):
                raise ServiceError('Audiobookshelf did not confirm every change. Check the book before trying again.')
            return jsonify(message='Metadata saved in Audiobookshelf. Sync books to refresh the Stories on Hand catalog.')
        finally:editor_lock.release()

    @routes.route('/api/catalog/<int:catalog_id>/audiobookshelf/<identity>/progress',methods=['GET','POST'])
    @authenticated
    def audiobook_progress(catalog_id,identity):
        identity=identifier(identity);actor=account();expected=signature(engine.config)
        def authorized():
            _,record=progress_record(catalog_id,identity,expected)
            return record['reader']['libraryId']
        from urllib.parse import urlsplit
        client=Audiobookshelf(engine.config)
        library=authorized();origin=urlsplit(client.base)
        source=digest([client.base,library]);context=[actor.id,catalog_id,identity,expected,source]
        review=None
        if request.method=='POST':
            if origin.scheme!='https':
                raise ValueError('Listening progress import requires an HTTPS Audiobookshelf connection.')
            body=request.get_json(silent=True)
            if not isinstance(body,dict) or set(body)!={'key','context'} or not isinstance(body['context'],str) or len(body['context'])>2048:
                raise ValueError('Reopen Listening progress before importing.')
            try:confirmed=progress_context.loads(body['context'],max_age=600)
            except BadData:raise ValueError('This progress form expired. Reopen it before importing.') from None
            if confirmed!=context:raise ValueError('The connection changed. Reopen Listening progress before importing.')
            key=body['key']
            if not isinstance(key,str) or not 16<=len(key)<=4096 or any(not 33<=ord(char)<=126 for char in key):
                raise ValueError('Enter an Audiobookshelf key for your own listening account.')
            if key==client.key:raise ValueError('Use your own listening key, not the configured server key.')
            client.key=key
            result=verified_book(client.request('GET','/api/items/'+identity,params={'expanded':1,'include':'progress'}),identity,library)
            values=progress_values(result,identity)
            if values is None:
                authorized()
                raise ValueError('This listening account has no progress for this recording.')
            with db():
                db().execute('BEGIN IMMEDIATE');authorized()
                live=db().execute('SELECT disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
                if not live or live['disabled'] or live['merged_into'] is not None:raise PermissionError()
                db().execute("""INSERT INTO audiobook_progress_snapshot VALUES(?,?,?,?,?,?,?)
                    ON CONFLICT(user_id,source_key,item_id) DO UPDATE SET position=excluded.position,
                    duration=excluded.duration,finished=excluded.finished,updated=excluded.updated
                    WHERE excluded.updated>audiobook_progress_snapshot.updated""",
                    (actor.id,source,identity,*values))
            item,synced=progress_record(catalog_id,identity,expected)
            compared=matching_native(catalog_id,actor,item,synced,values)
            if compared:
                try:fresh=Audiobookshelf.record(result,library,engine.inventory,expected,deadline=time.monotonic()+5)
                except (OSError,ValueError,TypeError,AttributeError,ServiceError):fresh=None
                latest=db().execute('SELECT position,duration,finished,updated FROM audiobook_progress_snapshot WHERE user_id=? AND source_key=? AND item_id=?',
                                    (actor.id,source,identity)).fetchone()
                fresh_file=matching_native(catalog_id,actor,item,fresh,values) if fresh and latest and tuple(latest)==tuple(values) else None
                if fresh_file==compared and not has_local_progress(actor,catalog_id,compared):
                    try:
                        durations=([values[1]] if len(compared)==1 else multipart_durations(
                            result.get('media') or {},[place for _,place in compared],engine.inventory.local_path))
                        if durations:
                            rows=transfer_rows(values,durations)
                            review={'title':item['title'],'part':len(rows),'parts':len(durations),
                                    'position':rows[-1][0],
                                    'preview':native_preview.dumps([*context,recording_stamp(compared),durations,values])}
                    except book_reader.READ_ERRORS:
                        pass
        row=db().execute('SELECT position,duration,finished,updated FROM audiobook_progress_snapshot WHERE user_id=? AND source_key=? AND item_id=?',
                         (actor.id,source,identity)).fetchone()
        browser_address=next((entry['url'] for entry in public_readers(engine.config) if entry['provider']=='audiobookshelf'),'')
        return jsonify(progress=dict(position=row[0],duration=row[1],finished=bool(row[2]),updated=row[3]) if row else None,
                       nativePreview=review,
                       context=progress_context.dumps(context) if origin.scheme=='https' else None,
                       server=urlsplit(browser_address).netloc if origin.scheme=='https' else None)

    @routes.post('/api/catalog/<int:catalog_id>/audiobookshelf/<identity>/progress/native-transfer')
    @authenticated
    def transfer_native(catalog_id,identity):
        actor=account();identity=identifier(identity);expected=signature(engine.config)
        token=(request.get_json(silent=True) or {}).get('preview')
        if not isinstance(token,str) or not 1<=len(token)<=4096:
            raise ValueError('Import and review your source listening position first.')
        try:review=native_preview.loads(token,max_age=600)
        except BadData:raise ValueError('This preview expired. Import your listening position again.') from None
        with db():
            db().execute('BEGIN IMMEDIATE')
            if not active_account(db(),actor):raise PermissionError()
            item,record=progress_record(catalog_id,identity,expected)
            source=digest([Audiobookshelf(engine.config).base,record['reader']['libraryId']])
            if review[:5]!=[actor.id,catalog_id,identity,expected,source]:raise PermissionError()
            stamp,durations,values=review[5:]
            row=db().execute('SELECT position,duration,finished,updated FROM audiobook_progress_snapshot WHERE user_id=? AND source_key=? AND item_id=?',
                             (actor.id,source,identity)).fetchone()
            target=matching_native(catalog_id,actor,item,record,values)
            if not row or tuple(row)!=tuple(values) or not target or len(target)!=len(durations):
                raise ValueError('The source progress or audiobook changed. Import and review it again.')
            try:
                if recording_stamp(target)!=stamp:raise ValueError()
            except book_reader.READ_ERRORS:
                raise ValueError('The audiobook changed. Import and review it again.') from None
            if has_local_progress(actor,catalog_id,target):
                raise ValueError('Existing Stories on Hand listening progress was kept.')
            stamp=time.time_ns()
            for index,((edition,_),(position,duration,finished)) in enumerate(zip(target,transfer_rows(values,durations))):
                db().execute('INSERT INTO native_audio_position VALUES(?,?,?,?,?,?,?,?)',
                             (actor.id,catalog_id,edition,position,duration,finished,secrets.token_hex(12),stamp+index))
        return jsonify(message='Listening position saved to the Stories on Hand player.')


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
        for row in db().execute("SELECT json_remove(payload,'$.paths'),identity FROM inventory_item WHERE source='audiobookshelf' ORDER BY identity"):
            record=json.loads(row[0])
            record.setdefault('ref','audiobookshelf:audiobook:'+str(record.get('reader',{}).get('itemId','unverified')))
            if record.get('sourceKey')==key and policies.permits(current_policy,record):records.append(dict(record,id=row[1]))
        administrator(db(),account())
        if policies.get(account().id)!=current_policy or signature(engine.config)!=key:raise PermissionError()
        pages=max(1,math.ceil(len(records)/20));page=min(page,pages)
        return jsonify(page=page,total=len(records),totalPages=pages,items=[{key:record.get(key) for key in ('id','title','authors','narrators','duration','audioTracks','mapped')} for record in records[(page-1)*20:page*20]])

    app.register_blueprint(routes)
