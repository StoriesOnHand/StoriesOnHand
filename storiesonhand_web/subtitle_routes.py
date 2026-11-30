"""Administrator subtitle controls; all provider and file work is background work."""
from contextlib import closing
import json
import math
import re
import secrets
import time
from flask import Blueprint,jsonify,request
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.languages import LANGUAGES
from .subtitles import Subtitles,administrator


def register(app,engine,db,account,admin,catalog_item):
    routes=Blueprint('subtitles',__name__);work=Subtitles(engine);app.extensions['subtitles']=work

    @routes.get('/api/admin/subtitles/settings')
    @admin
    def subtitle_settings():
        return jsonify(**work.settings(db()),languagesAvailable=LANGUAGES,
            providers=[{'id':'gestdown','name':'Gestdown','configured':True,'scope':'TV with verified TVDB identities'},
                {'id':'opensubtitles','name':'OpenSubtitles','configured':bool(engine.config.get('services',{}).get('opensubtitles',{}).get('api_key')),'scope':'Movies and television'}],
            acquisitionPaused=not Jobs(db()).enabled())

    @routes.post('/api/admin/subtitles/settings')
    @admin
    def subtitle_save_settings():
        result=work.save(db(),account(),request.get_json(silent=True))
        return jsonify(**result,message='Subtitle preferences saved. Existing video and subtitle files are kept.')

    @routes.get('/api/admin/subtitles')
    @admin
    def subtitle_list():
        page=max(1,min(100000,request.args.get('page',1,type=int)));status=request.args.get('status','all')
        if status not in ('all','queued','searching','downloading','missing','review','available','failed','blocked','cancelled'):raise ValueError('Choose a subtitle status filter.')
        policies=ContentPolicies(db());policy=policies.get(account().id)
        db().execute('CREATE TEMP TABLE IF NOT EXISTS subtitle_visible_catalog(id INTEGER PRIMARY KEY)')
        db().execute('DELETE FROM subtitle_visible_catalog')
        visible=[(row['id'],) for row in db().execute("SELECT id,metadata FROM catalog WHERE kind IN ('movie','tv','anime')") if policies.permits(policy,json.loads(row['metadata']))]
        db().executemany('INSERT INTO subtitle_visible_catalog VALUES(?)',visible)
        where="s.catalog_id IN (SELECT id FROM subtitle_visible_catalog)";params=[]
        if status!='all':where+=' AND s.state=?';params.append(status)
        total=db().execute('SELECT count(*) FROM subtitle_job s WHERE '+where,params).fetchone()[0]
        pages=max(1,math.ceil(total/20));page=min(page,pages)
        rows=db().execute('SELECT s.*,c.title FROM subtitle_job s JOIN catalog c ON c.id=s.catalog_id WHERE '+where+' ORDER BY s.updated DESC,s.id LIMIT 20 OFFSET ?',[*params,(page-1)*20]).fetchall()
        administrator(db(),account())
        if policies.get(account().id)!=policy:raise PermissionError()
        def public(row):
            from pathlib import Path
            choice=json.loads(row['policy'])
            return {'id':row['id'],'catalogId':row['catalog_id'],'title':row['title'],'file':Path(row['media']).name,'state':row['state'],'message':row['message'],
                'language':choice['language'],'forced':choice['forced'],'updated':row['updated'],'attempts':row['attempts'],
                'candidates':[{key:c[key] for key in ('id','provider','release','language','hearingImpaired','forced','exact','hashMatch')} for c in json.loads(row['candidates'])]}
        return jsonify(items=[public(row) for row in rows],total=total,page=page,totalPages=pages,perPage=20)

    @routes.post('/api/admin/catalog/<int:identity>/subtitles/scan')
    @admin
    def subtitle_scan(identity):
        catalog_item(identity);body=request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'offset'}:raise ValueError('Check the subtitle scan page.')
        result=work.scan(db(),account(),identity,offset=body.get('offset',0))
        return jsonify(**result,message='Subtitle checks queued. Follow progress in Settings → Subtitles.'),202

    @routes.post('/api/admin/subtitles/<identity>/<action>')
    @admin
    def subtitle_action(identity,action):
        if not re.fullmatch(r'[0-9a-f]{32}',identity) or action not in ('retry','choose','cancel'):raise ValueError('Choose an existing subtitle job.')
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!=({'candidateId'} if action=='choose' else set()):raise ValueError('Check the subtitle action.')
        row=db().execute('SELECT * FROM subtitle_job WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('This subtitle job is unavailable.')
        catalog_item(row['catalog_id'])
        with db():
            db().execute('BEGIN IMMEDIATE');administrator(db(),account())
            row=db().execute('SELECT * FROM subtitle_job WHERE id=?',(identity,)).fetchone()
            if action!='cancel' and row['state'] not in ('review','missing','failed','blocked','cancelled'):raise ValueError('Wait for current subtitle work to finish.')
            selected=None
            if action=='choose':
                selected=body['candidateId']
                if not isinstance(selected,str) or not any(c['id']==selected for c in json.loads(row['candidates'])) or time.time()-row['updated']>3600:raise ValueError('These subtitle choices expired. Search again.')
            media=json.loads(row['identity']);media['scan']=secrets.token_hex(12)
            db().execute('UPDATE subtitle_job SET actor_id=?,identity=?,signature=?,state=?,message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?',
                (account().id,json.dumps(media),work.signature(db()),'cancelled' if action=='cancel' else 'queued','Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.',selected,time.time(),time.time(),identity))
        if action!='cancel':work.start()
        work.wake.set();return jsonify(ok=True,message='Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.')

    app.register_blueprint(routes);work.start()
