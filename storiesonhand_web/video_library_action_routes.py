"""Bounded asynchronous library organization, with live administrator rechecks."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import re
import secrets
import threading
import time

from flask import Blueprint,jsonify,request
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Principal
from .services import ServiceError
from .video_library_actions import VideoLibraryActions

SCHEMA='''CREATE TABLE IF NOT EXISTS video_operation(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
 phase TEXT NOT NULL,state TEXT NOT NULL,result TEXT NOT NULL,created REAL NOT NULL,updated REAL NOT NULL);'''


class VideoWork:
    def __init__(self,engine):
        self.engine=engine
        self.executor=ThreadPoolExecutor(max_workers=1,thread_name_prefix='stories-library-operations')
        self.lock=threading.Lock()
        with closing(engine.connection()) as db,db:
            db.execute(SCHEMA)
            db.execute("UPDATE video_operation SET state='interrupted',result=?,updated=? WHERE state IN ('queued','running')",
                (json.dumps({'message':'The server restarted. Review library status and make a fresh preview before retrying.'}),time.time()))

    def queue(self,principal,catalog_id,phase,body):
        if not principal.is_admin:raise PermissionError()
        identity=secrets.token_hex(16);stamp=time.time()
        with self.lock,closing(self.engine.connection()) as db,db:
            db.execute('BEGIN IMMEDIATE')
            if db.execute("SELECT count(*) FROM video_operation WHERE state IN ('queued','running')").fetchone()[0]>=4:
                raise ValueError('Four library operations are already queued. Wait for one to finish.')
            user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
            if not user or not user[0] or user[1] or user[2]:raise PermissionError()
            db.execute('INSERT INTO video_operation VALUES(?,?,?,?,?,?,?,?)',
                (identity,principal.id,catalog_id,phase,'queued','{}',stamp,stamp))
            db.execute("DELETE FROM video_operation WHERE id IN (SELECT id FROM video_operation WHERE state NOT IN ('queued','running') ORDER BY updated DESC LIMIT -1 OFFSET 200)")
        self.executor.submit(self.run,identity,principal.id,catalog_id,phase,dict(body))
        return {'taskId':identity,'state':'queued','message':'Checking files in the background. You can continue using Stories on Hand.'}

    def run(self,identity,actor,catalog_id,phase,body):
        with closing(self.engine.connection()) as db:
            try:
                with db:db.execute("UPDATE video_operation SET state='running',updated=? WHERE id=?",(time.time(),identity))
                # Library hashing/ffprobe never runs in a browser request. Only one
                # such operation competes for disk I/O, independently of web reads.
                # File operations use their own cross-process lock and durable
                # catalog hold. A global engine mutex here would make unrelated
                # Add/request-option HTTP calls wait for multi-GB file hashing.
                user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor,)).fetchone()
                if not user or not user[0] or user[1] or user[2]:raise PermissionError()
                row=db.execute('SELECT kind,metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
                if not row or (not phase.startswith('recycle-') and row['kind'] not in ('movie','tv','anime')):raise ValueError('Choose an existing title.')
                item=dict(json.loads(row['metadata']),catalogId=catalog_id)
                policies=ContentPolicies(db)
                if not policies.permits(policies.get(actor),item):raise PermissionError()
                actions=VideoLibraryActions(self.engine,db);principal=Principal(actor,is_admin=True)
                if phase=='preview':result=actions.preview(principal,catalog_id,item)
                elif phase=='move-preview':result=actions.move_preview(principal,catalog_id,item,body['destinationId'])
                elif phase=='execute':result=actions.execute(principal,catalog_id,item,body.get('planId'),body.get('confirmation'))
                elif phase=='adoption-preview':result=actions.adoption_preview(principal,catalog_id,item,body.get('requestId'),offset=body.get('offset',0))
                elif phase=='adoption-apply':result=actions.adopt(principal,catalog_id,item,body.get('planId'),body.get('confirmation'),body.get('selections'),monitor=body.get('monitor',False))
                elif phase in ('recycle-restore','recycle-purge'):
                    from .recycle_bin import RecycleBin
                    with self.engine.video_library_lock,actions._exclusive():
                        recycle=RecycleBin(actions.guard)
                        batch,_=recycle._batch(principal,body['id'])
                        if batch['catalog_id']!=catalog_id:raise ValueError('This recycle-bin item changed.')
                        result=(recycle.restore if phase=='recycle-restore' else recycle.purge)(principal,body['id'],body['confirmation'])
                    if self.engine.inventory:self.engine.inventory.trigger.set()
                else:raise ValueError('Choose a supported library operation.')
                state='complete'
            except PermissionError:
                result={'message':'Administrator access or title permission changed. No further action was authorized.'};state='failed'
            except (ValueError,ServiceError) as error:
                result={'message':str(error)[:500]};state='failed'
            except Exception:
                result={'message':'The library operation could not finish. Existing files were preserved or left for recovery; make a fresh preview.'};state='failed'
            with db:db.execute('UPDATE video_operation SET state=?,result=?,updated=? WHERE id=?',(state,json.dumps(result),time.time(),identity))

    def status(self,principal,identity):
        if not principal.is_admin:raise PermissionError()
        if not re.fullmatch(r'[0-9a-f]{32}',identity):raise ValueError('Choose an existing library operation.')
        with closing(self.engine.connection()) as db:
            row=db.execute('SELECT * FROM video_operation WHERE id=? AND actor_id=?',(identity,principal.id)).fetchone()
            if not row:raise ValueError('This library operation is unavailable.')
            return {'taskId':row['id'],'state':row['state'],'phase':row['phase'],'result':json.loads(row['result'])}


def register(app,engine,db,account,administrator,catalog_item):
    routes=Blueprint('video_library_actions',__name__);work=VideoWork(engine)
    app.extensions['video_library_work']=work

    @routes.get('/api/admin/library/video-policy')
    @administrator
    def policy():return jsonify(**VideoLibraryActions(engine,db()).policy())

    @routes.post('/api/admin/library/video-policy')
    @administrator
    def save_policy():
        result=VideoLibraryActions(engine,db()).set_policy(account(),request.get_json())
        return jsonify(**result,message='Video file policies saved. Existing files were not changed.')

    def recycle_bin():
        from .recycle_bin import RecycleBin
        return RecycleBin(VideoLibraryActions(engine,db()).guard)

    @routes.get('/api/admin/library/recycle-bin')
    @administrator
    def recycle_items():
        try:offset=int(request.args.get('offset','0'))
        except ValueError:raise ValueError('Choose a valid recycle-bin page.') from None
        return jsonify(**recycle_bin().list(account(),offset))

    @routes.post('/api/admin/library/recycle-bin/policy')
    @administrator
    def recycle_policy():
        if not engine.video_library_lock.acquire(blocking=False):raise ServiceError('A library file operation is finishing. Retry retention shortly.')
        try:
            actions=VideoLibraryActions(engine,db())
            try:
                with actions._exclusive():
                    from .recycle_bin import RecycleBin
                    result=RecycleBin(actions.guard).set_policy(account(),request.get_json())
            except BlockingIOError:raise ServiceError('A library file operation is finishing. Retry retention shortly.') from None
        finally:engine.video_library_lock.release()
        engine.wake.set()
        return jsonify(**result,message='Retention saved. It also applies to files already in the recycle bin; expired files are removed by background cleanup.')

    @routes.post('/api/admin/library/recycle-bin/<identity>/<operation>')
    @administrator
    def recycle_operation(identity,operation):
        if operation not in ('restore','purge'):raise ValueError('Choose restore or permanent deletion.')
        body=request.get_json()
        if not isinstance(body,dict) or set(body)!={'confirmation'} or not isinstance(body['confirmation'],str) or len(body['confirmation'])>500:
            raise ValueError('Confirm the exact title before changing retained files.')
        row,_=recycle_bin()._batch(account(),identity)
        return jsonify(**work.queue(account(),row['catalog_id'],'recycle-'+operation,dict(body,id=identity))),202

    @routes.get('/api/admin/library/organize')
    @administrator
    def organize_titles():
        from storiesonhand_core.profiles import scan_only_folder
        query=request.args.get('q','').strip()[:150].replace('’',"'")
        if not query:
            return jsonify(items=[],folders=[],more=False)
        rows=db().execute('''SELECT id,title,kind,provider,provider_id FROM catalog
            WHERE kind IN ('movie','tv','anime') AND instr(lower(replace(title,'’',char(39))),lower(?))>0
            ORDER BY title COLLATE NOCASE,id LIMIT 51''',(query,)).fetchall()
        items=[]
        for row in rows:
            try:
                item=catalog_item(row['id'])
            except PermissionError:
                continue
            items.append(dict(id=row['id'],title=row['title'],kind=row['kind'],year=item.get('year'),
                              provider=row['provider'],providerId=row['provider_id']))
            if len(items)>20:
                break
        folders=[dict(f) for f in db().execute("SELECT id,name,kind,path FROM library_folder WHERE kind IN ('movie','tv','anime') ORDER BY name,id")
                 if not scan_only_folder(db(),f['id'])]
        return jsonify(items=items[:20],folders=folders,more=len(items)>20 or len(rows)==51)

    @routes.post('/api/admin/catalog/<int:identity>/organize-preview')
    @administrator
    def preview(identity):
        item=catalog_item(identity)
        if item['kind'] not in ('movie','tv','anime'):raise ValueError('Choose a video title.')
        body=request.get_json(silent=True) or {}
        if body:
            if not isinstance(body,dict) or set(body)!={'destinationId'} or type(body['destinationId']) is not int or body['destinationId']<1:
                raise ValueError('Choose a configured destination folder.')
            return jsonify(**work.queue(account(),identity,'move-preview',body)),202
        return jsonify(**work.queue(account(),identity,'preview',{})),202

    @routes.post('/api/admin/catalog/<int:identity>/organize-apply')
    @administrator
    def apply(identity):
        catalog_item(identity);body=request.get_json()
        if not isinstance(body,dict) or set(body)!={'planId','confirmation'} or not isinstance(body['planId'],str) or not re.fullmatch(r'[0-9a-f]{32}',body['planId']) or not isinstance(body['confirmation'],str) or len(body['confirmation'])>500:
            raise ValueError('Confirm a current filename preview and its exact title.')
        return jsonify(**work.queue(account(),identity,'execute',body)),202

    @routes.get('/api/admin/library/operations/<identity>')
    @administrator
    def operation(identity):return jsonify(**work.status(account(),identity))

    @routes.get('/api/admin/catalog/<int:identity>/managed-copy-requests')
    @administrator
    def managed_requests(identity):
        item=catalog_item(identity)
        if item['kind'] not in ('movie','tv','anime'):raise ValueError('Choose a video title.')
        from storiesonhand_core.request_policy import allowed
        rows=[{'id':row['id'],'variant':row['variant']} for row in db().execute('SELECT id,variant FROM request WHERE catalog_id=? ORDER BY id LIMIT 100',(identity,)) if allowed(db(),row['id'])]
        return jsonify(requests=rows)

    @routes.post('/api/admin/catalog/<int:identity>/adoption-preview')
    @administrator
    def adoption_preview(identity):
        catalog_item(identity);body=request.get_json()
        if not isinstance(body,dict) or set(body)-{'requestId','offset'} or type(body.get('requestId')) is not int or body['requestId']<1 or type(body.get('offset',0)) is not int or not 0<=body.get('offset',0)<=100000:
            raise ValueError('Choose an approved request for these existing files.')
        return jsonify(**work.queue(account(),identity,'adoption-preview',body)),202

    @routes.post('/api/admin/catalog/<int:identity>/adoption-apply')
    @administrator
    def adoption_apply(identity):
        catalog_item(identity);body=request.get_json()
        if not isinstance(body,dict) or set(body)!={'planId','confirmation','selections','monitor'} or not isinstance(body['planId'],str) or not re.fullmatch(r'[0-9a-f]{32}',body['planId']) or not isinstance(body['confirmation'],str) or len(body['confirmation'])>500 or type(body['monitor']) is not bool:
            raise ValueError('Confirm the current quality review and exact title.')
        selections=body['selections']
        if not isinstance(selections,list) or not 1<=len(selections)<=20 or any(not isinstance(row,dict) or set(row)!={'fileId','quality'} or type(row['fileId']) is not int or row['fileId']<0 or not isinstance(row['quality'],str) or not 1<=len(row['quality'])<=100 for row in selections):
            raise ValueError('Choose a reviewed quality for each selected file.')
        return jsonify(**work.queue(account(),identity,'adoption-apply',body)),202

    app.register_blueprint(routes)
