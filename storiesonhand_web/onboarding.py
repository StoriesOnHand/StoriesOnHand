"""Administrator-only, resumable setup without enabling acquisition."""
from flask import jsonify,request
from .library_setup import LibrarySetup
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.media_types import MediaTypes

def setting(db,key,default=None):
    row=db.execute('SELECT value FROM engine_setting WHERE key=?',(key,)).fetchone()
    return row[0] if row else default

def required(db,config):return bool(config.get('initial_setup_required') and setting(db,'onboarding-complete')!='1')

def effective_settings(db,config):
    # Derived, secret-free state only. Never edit the operator's bootstrap file.
    import json,os,tempfile,logging
    from pathlib import Path
    target=Path(config.get('data_dir','/data'))/'effective-settings.json'
    tmp=None
    try:
        values={'initial_setup_required':required(db,config),
                'engine':{'import_mode':'shared-library' if config.get('engine',{}).get('import_mode')=='shared-library' else 'isolated'}}
        with tempfile.NamedTemporaryFile(mode='w',dir=target.parent,delete=False) as f:
            tmp=Path(f.name)
            json.dump(values,f,indent=2)
        os.replace(tmp,target)
    except OSError:
        logging.getLogger(__name__).warning('Could not write the effective settings summary.')
    finally:
        if tmp:
            try:tmp.unlink(missing_ok=True)
            except OSError:pass


def register(app,config,db,account,administrator,connections,library_setup):
    @app.get('/api/admin/settings/overview')
    @administrator
    def overview():
        from .recycle_bin import retention_policy
        database=db()
        LibrarySetup.admin(database,account())
        engine=config.get('engine',{})
        return jsonify(libraryImports=engine.get('import_mode')=='shared-library' and bool(library_setup.approved()),
                       configuredServices=sum(bool(row['configured']) for row in connections.describe()),
                       retentionDays=retention_policy(database)['retentionDays'])

    @app.get('/api/admin/setup')
    @administrator
    def status():
        database=db();LibrarySetup.admin(database,account())
        result={'step':int(setting(database,'onboarding-step','0')),'required':required(database,config),'completed':not required(database,config),
                'videoCatalogSkipped':setting(database,'onboarding-video-skipped')=='1','visibleKinds':MediaTypes(database).get(),
                'downloadsEnabled':Jobs(database).enabled(),'importMode':config.get('engine',{}).get('import_mode','isolated'),'connections':connections.describe(),
                'folders':[dict(id=row[0],name=row[1],kind=row[2],path=row[3]) for row in database.execute('SELECT id,name,kind,path FROM library_folder ORDER BY id')] if database.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone() else []}
        LibrarySetup.admin(database,account());return jsonify(result)

    def save(key,value):
        database=db()
        with database:
            database.execute('BEGIN IMMEDIATE');LibrarySetup.admin(database,account())
            database.execute('INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value',(key,value))

    @app.post('/api/admin/setup/progress')
    @administrator
    def progress():
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'step'} or type(body['step']) is not int or not 0<=body['step']<=4:raise ValueError('Choose a setup step.')
        save('onboarding-step',str(body['step']));return jsonify(ok=True)

    @app.post('/api/admin/setup/finish')
    @administrator
    def finish():
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)-{'confirm','skipVideoCatalog'} or body.get('confirm') is not True or type(body.get('skipVideoCatalog',False)) is not bool:raise ValueError('Review your setup before finishing.')
        database=db()
        with database:
            database.execute('BEGIN IMMEDIATE');LibrarySetup.admin(database,account())
            skipped=not config.get('_video_only') and not bool(config.get('tmdb_key'))
            needs_video=bool(set(MediaTypes(database).get())&{'movie','tv','anime'})
            if skipped and needs_video and body.get('skipVideoCatalog') is not True:return jsonify(message='Connect TMDB for movie, TV and anime search, or explicitly choose to continue without video search for now.',requiresTmdb=True),400
            for key,value in (('onboarding-complete','1'),('onboarding-video-skipped','1' if skipped else '0')):
                database.execute('INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value',(key,value))
        effective_settings(database,config)
        return jsonify(ok=True,message='Setup complete. Video browsing is hidden by your media-type settings. Downloads were not changed.' if not needs_video else 'Setup complete. Movie, TV and anime search stays unavailable until you connect TMDB. Downloads were not changed.' if skipped else 'Setup complete. Your acquisition setting was kept; review Connections before resuming downloads.')
