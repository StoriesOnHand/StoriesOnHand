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
from .subtitles import Subtitles,administrator


def register(app,engine,db,account,admin,catalog_item):
    routes=Blueprint('subtitles',__name__);work=Subtitles(engine);app.extensions['subtitles']=work

    def title_context(identity):
        item = catalog_item(identity)
        if item['kind'] not in ('movie','tv','anime'):
            raise ValueError('Choose a movie or show.')
        return item

    @routes.get('/api/admin/catalog/<int:identity>/subtitles/preferences')
    @admin
    def title_preferences(identity):
        title_context(identity)
        overridden = db().execute('SELECT 1 FROM subtitle_title_policy WHERE catalog_id=?',(identity,)).fetchone()
        settings=work.settings(db(),identity)
        title=work.title_for_admin(db(),account(),identity)['title']
        return jsonify(title=title,overridden=bool(overridden),**settings)

    @routes.post('/api/admin/catalog/<int:identity>/subtitles/preferences')
    @admin
    def save_title_preferences(identity):
        title_context(identity)
        body=request.get_json()
        if body == {'inherit': True} and body['inherit'] is True:
            with db():
                db().execute('BEGIN IMMEDIATE')
                work.title_for_admin(db(),account(),identity)
                db().execute('DELETE FROM subtitle_title_policy WHERE catalog_id=?',(identity,))
            return jsonify(message='This title now follows server preferences.')
        result=work.save(db(),account(),body,catalog_id=identity)
        return jsonify(**result,message='Subtitle preferences saved for this title.')

    @routes.get('/api/admin/subtitles/settings')
    @admin
    def subtitle_settings():
        settings=work.settings(db());catalog=work.providers.language_catalog
        languages=catalog.get(refresh=True if request.args.get('refreshLanguages')=='1' else None)
        languages.update({code:catalog.supported().get(code,code) for code in settings['languages'] if code not in languages})
        paused=not Jobs(db()).enabled();administrator(db(),account())
        return jsonify(**settings,languagesAvailable=languages,languageCatalogSource=catalog.source,languageCatalogRefreshed=catalog.last_refresh_ok,
            providers=[{'id':'gestdown','name':'Gestdown','configured':True,'scope':'TV with verified TVDB identities'},
                {'id':'subdl','name':'SubDL','configured':bool(engine.config.get('services',{}).get('subdl',{}).get('api_key')),'scope':'Movies and television · free API key'},
                {'id':'opensubtitles','name':'OpenSubtitles','configured':bool(engine.config.get('services',{}).get('opensubtitles',{}).get('api_key')),'scope':'Movies and television'}],
            acquisitionPaused=paused)

    @routes.post('/api/admin/subtitles/settings')
    @admin
    def subtitle_save_settings():
        result=work.save(db(),account(),request.get_json(silent=True))
        return jsonify(**result,message='Subtitle preferences saved. Existing video and subtitle files are kept.')

    @routes.get('/api/admin/subtitles')
    @admin
    def subtitle_list():
        page=max(1,min(100000,request.args.get('page',1,type=int)));status=request.args.get('status','all')
        if status not in ('all','queued','searching','downloading','missing','review','preview','available','skipped','failed','blocked','cancelled'):raise ValueError('Choose a subtitle status filter.')
        policies=ContentPolicies(db());policy=policies.get(account().id)
        db().execute('CREATE TEMP TABLE IF NOT EXISTS subtitle_visible_catalog(id INTEGER PRIMARY KEY)')
        db().execute('DELETE FROM subtitle_visible_catalog')
        visible=[(row['id'],) for row in db().execute("SELECT id,metadata FROM catalog WHERE id IN (SELECT DISTINCT catalog_id FROM subtitle_job) AND kind IN ('movie','tv','anime') AND NOT EXISTS(SELECT 1 FROM blocked_title b WHERE b.ref=json_extract(catalog.metadata,'$.ref'))") if policies.permits(policy,json.loads(row['metadata']))]
        db().executemany('INSERT INTO subtitle_visible_catalog VALUES(?)',visible)
        where="s.catalog_id IN (SELECT id FROM subtitle_visible_catalog)";params=[]
        if status!='all':where+=' AND s.state=?';params.append(status)
        total=db().execute('SELECT count(*) FROM subtitle_job s WHERE '+where,params).fetchone()[0]
        pages=max(1,math.ceil(total/20));page=min(page,pages)
        rows=db().execute('SELECT s.*,c.title,(SELECT COUNT(*) FROM subtitle_exclusion x WHERE x.job_id=s.id) AS excluded FROM subtitle_job s JOIN catalog c ON c.id=s.catalog_id WHERE '+where+' ORDER BY s.updated DESC,s.id LIMIT 20 OFFSET ?',[*params,(page-1)*20]).fetchall()
        administrator(db(),account())
        if policies.get(account().id)!=policy:raise PermissionError()
        def public(row):
            from pathlib import Path
            choice=json.loads(row['policy'])
            preview=db().execute('SELECT before_sample,after_sample,expires FROM subtitle_preview WHERE job_id=? AND identity=? AND signature=?',(row['id'],row['identity'],row['signature'])).fetchone() if row['state']=='preview' and row['actor_id']==account().id else None
            return {'id':row['id'],'catalogId':row['catalog_id'],'title':row['title'],'file':Path(row['media']).name,'state':row['state'],'message':row['message'],
                'language':choice['language'],'forced':choice['forced'],'updated':row['updated'],'attempts':row['attempts'],'excludedCount':row['excluded'],
                'timingPreview':{'before':json.loads(preview[0]),'after':json.loads(preview[1]),'expired':preview[2]<time.time()} if preview else None,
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
        if not re.fullmatch(r'[0-9a-f]{32}',identity) or action not in ('retry','choose','preview','confirm','cancel','exclude','restore-exclusions'):raise ValueError('Choose an existing subtitle job.')
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!=({'candidateId','timing'} if action=='preview' else {'candidateId'} if action in ('choose','exclude') else set()):raise ValueError('Check the subtitle action.')
        if action=='preview':
            from .subtitle_timing import validate
            timing=validate(body['timing'])
        row=db().execute('SELECT * FROM subtitle_job WHERE id=?',(identity,)).fetchone()
        if not row:raise ValueError('This subtitle job is unavailable.')
        catalog_item(row['catalog_id'])
        with db():
            db().execute('BEGIN IMMEDIATE');administrator(db(),account())
            row=db().execute('SELECT * FROM subtitle_job WHERE id=?',(identity,)).fetchone()
            if not row:raise ValueError('This subtitle job is unavailable.')
            work.title_for_admin(db(),account(),row['catalog_id'])
            if action!='cancel':
                settings=work.settings(db(),row['catalog_id'])
                chosen=json.loads(row['policy'])
                if (chosen['language'] not in settings['languages'] or chosen['hearing']!=settings['hearing']
                        or chosen['forced']!=settings['forced']):
                    raise ValueError('Subtitle preferences changed. Scan this title again.')
            if action=='exclude':
                work.exclude(db(),row,body['candidateId'])
                return jsonify(ok=True,message='Subtitle release skipped.')
            if action=='confirm':
                preview=db().execute('SELECT identity,signature,expires FROM subtitle_preview WHERE job_id=?',(identity,)).fetchone()
                if row['actor_id']!=account().id or row['state']!='preview' or not preview or preview['identity']!=row['identity'] or preview['signature']!=row['signature'] or preview['expires']<time.time():raise ValueError('This timing preview expired or belongs to another administrator. Search again.')
                media=json.loads(row['identity']);media['timingConfirmed']=True;media['scan']=secrets.token_hex(12);encoded=json.dumps(media)
                db().execute('UPDATE subtitle_preview SET identity=? WHERE job_id=?',(encoded,identity))
                db().execute("UPDATE subtitle_job SET state='queued',identity=?,message='Saving the reviewed subtitle preview.',due=?,updated=? WHERE id=?",(encoded,time.time(),time.time(),identity))
            else:
                if action!='cancel' and row['state'] not in ('review','preview','missing','failed','blocked','cancelled'):raise ValueError('Wait for current subtitle work to finish.')
                if action=='restore-exclusions':
                    db().execute('DELETE FROM subtitle_exclusion WHERE job_id=?',(identity,))
                selected=None
                if action in ('choose','preview'):
                    selected=body['candidateId']
                    if not isinstance(selected,str) or not any(c['id']==selected for c in json.loads(row['candidates'])) or time.time()-row['updated']>3600:raise ValueError('These subtitle choices expired. Search again.')
                media=json.loads(row['identity']);media['scan']=secrets.token_hex(12);media.pop('timing',None);media.pop('timingConfirmed',None)
                if action=='preview':media.update(timing=timing,timingConfirmed=False)
                db().execute('DELETE FROM subtitle_preview WHERE job_id=?',(identity,))
                db().execute('UPDATE subtitle_job SET actor_id=?,identity=?,signature=?,state=?,message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?',
                    (account().id,json.dumps(media),work.signature(db(),row['catalog_id']),'cancelled' if action=='cancel' else 'queued','Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.',selected,time.time(),time.time(),identity))
        if action!='cancel':work.start()
        work.wake.set();return jsonify(ok=True,message='Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.')

    app.register_blueprint(routes);work.start()
