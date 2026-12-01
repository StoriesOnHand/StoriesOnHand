"""Administrator source selection and policy-checked public series links."""
import json,time,threading
from . import native_cutover
from flask import Blueprint,jsonify,request
from .native_reading import NativeReading,SOURCES
from .services import ServiceError


def register(app,config,catalog,searches,db,account,administrator,authenticated,filter_content,remember,mature_allowed):
    routes=Blueprint('native_reading',__name__)
    migration_lock=threading.Lock()
    @routes.post('/api/admin/native-reading/<int:identity>/migration/preview')
    @administrator
    def migration_preview(identity):
        if not migration_lock.acquire(blocking=False):
            return jsonify(message='Another series check is running. Try again shortly.'),409
        try:
            return jsonify(native_cutover.preview(db(),config,account().id,identity))
        except ServiceError:
            return jsonify(message='The connector or publisher could not verify this series. Check its connection and try again.'),422
        finally:
            migration_lock.release()
    @routes.post('/api/admin/native-reading/<int:identity>/migration/apply')
    @administrator
    def migration_apply(identity):
        result=native_cutover.apply(db(),config,account().id,identity,request.get_json())
        if hasattr(catalog,'clear_cache'):catalog.clear_cache()
        return jsonify(result)
    @routes.get('/api/admin/native-reading')
    @administrator
    def settings():return jsonify(mangadexDataSaver=config.get('mangadex_data_saver') is True,sources=[{'id':key,'name':value['name'],'enabled':key in config.get('native_reading_sources',[]),'matureGrantRequired':key=='toonily'} for key,value in SOURCES.items()])
    @routes.post('/api/admin/native-reading')
    @administrator
    def save():
        body=request.get_json()
        if not isinstance(body,dict):raise ValueError('Choose supported native reading sources.')
        sources=body.get('sources')
        if 'mangadexDataSaver' in body and type(body['mangadexDataSaver']) is not bool:raise ValueError('Choose a supported MangaDex image quality.')
        if not isinstance(sources,list) or len(sources)>len(SOURCES) or any(not isinstance(v,str) or v not in SOURCES for v in sources):raise ValueError('Choose supported native reading sources.')
        with db():
            db().execute("INSERT INTO engine_setting VALUES('native-reading-sources',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(sorted(set(sources))),))
            if 'mangadexDataSaver' in body:
                db().execute("INSERT INTO engine_setting VALUES('mangadex-data-saver',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(body['mangadexDataSaver']),))
        if 'mangadexDataSaver' in body:config['mangadex_data_saver']=body['mangadexDataSaver']
        config['native_reading_sources']=sorted(set(sources))
        if hasattr(catalog,'clear_cache'):catalog.clear_cache()
        if searches:
            with searches.lock:
                for job in searches.jobs.values():
                    for _,future in job['parts']:future.cancel()
                searches.jobs.clear();searches.latest.clear()
        return jsonify(message='Native reading sources saved. Existing connector downloads and files are kept.')
    @routes.post('/api/reading-source/resolve')
    @authenticated
    def resolve():
        db().execute('CREATE TABLE IF NOT EXISTS native_source_check(owner_id INTEGER PRIMARY KEY,checked REAL NOT NULL)')
        with db():
            db().execute('BEGIN IMMEDIATE')
            previous=db().execute('SELECT checked FROM native_source_check WHERE owner_id=?',(account().id,)).fetchone()
            if previous and time.time()-previous[0]<15:return jsonify(message='Wait a few seconds before checking another source link.'),429
            db().execute('INSERT INTO native_source_check VALUES(?,?) ON CONFLICT(owner_id) DO UPDATE SET checked=excluded.checked',(account().id,time.time()))
        try:item=NativeReading(config).resolve(request.get_json().get('url'),allow_mature=mature_allowed())
        except (ServiceError,ValueError):return jsonify(message='This public series page could not be verified. Check that its native source is enabled; a source may reject direct access.'),422
        if not filter_content([item]):raise PermissionError()
        visible=remember([item])
        if not visible:raise PermissionError()
        return jsonify(item=visible[0])
    app.register_blueprint(routes)
