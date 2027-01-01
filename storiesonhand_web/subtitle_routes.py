"""Administrator subtitle controls; all provider and file work is background work."""
from contextlib import closing
import hashlib
from itertools import islice
import hmac
import json
import os
from pathlib import Path
import stat
import math
import re
import secrets
import time
import threading
from flask import Blueprint,jsonify,request
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from .subtitles import Subtitles,administrator


def register(app,engine,db,account,admin,catalog_item):
    routes=Blueprint('subtitles',__name__);work=Subtitles(engine);app.extensions['subtitles']=work

    def skipped_groups(row):
        groups={}
        for provider,file_id in db().execute(
                'SELECT provider,file_id FROM subtitle_exclusion WHERE job_id=? ORDER BY provider,file_id',(row['id'],)):
            groups.setdefault(provider,[]).append(file_id)
        for provider,files in groups.items():
            scope=json.dumps(['skipped-provider',account().id,row['id'],row['identity'],provider,files])
            token=hmac.new(engine.config['session_secret'].encode(),scope.encode(),hashlib.sha256).hexdigest()
            yield dict(provider=provider,count=len(files),token=token)

    def title_context(identity):
        item = catalog_item(identity)
        if item['kind'] not in ('movie','tv','anime'):
            raise ValueError('Choose a movie or show.')
        return item

    def local_sidecars(identity,offset):
        """Only expose bounded SRT choices paired with a verified video."""
        from .subtitle_providers import MAX_FILE
        from .services import ServiceError
        from .subtitles import VIDEO_SUFFIXES,subtitle_language
        from .video_library_actions import VideoLibraryActions

        item=work.title_for_admin(db(),account(),identity)
        actions=VideoLibraryActions(engine,db())
        actions.guard.authorize(account(),item)
        contexts=sorted(actions._contexts(identity,item))
        results={};siblings={}
        for value in contexts[offset:offset+20]:
            video=Path(value)
            if video.suffix.casefold() not in VIDEO_SUFFIXES:continue
            try:video=actions.guard.safe(video)
            except (OSError,ValueError,ServiceError):continue
            if video.parent not in siblings:
                with os.scandir(video.parent) as entries:
                    siblings[video.parent]=[Path(entry.path) for entry in islice(entries,2000)
                                            if entry.name.casefold().endswith('.srt')]
            for sidecar in siblings[video.parent]:
                if len(results)>=80:break
                if sidecar.stem!=video.stem:
                    if not sidecar.name.startswith(video.stem+'.'):continue
                    parts=sidecar.stem[len(video.stem)+1:].split('.')
                    if not subtitle_language(parts[0]) or any(p.casefold() not in {'forced','sdh','hi','cc','default'} for p in parts[1:]):
                        continue
                if sidecar.is_symlink():continue
                try:
                    info=sidecar.stat()
                    if not stat.S_ISREG(info.st_mode) or not 0<info.st_size<=MAX_FILE:continue
                    relative=str(actions.guard.safe(sidecar).relative_to(actions.root))
                except (OSError,ValueError,ServiceError):continue
                key=hashlib.sha256(relative.encode()).hexdigest()
                results[key]={'id':key,'name':sidecar.name,'video':video.name,'relative':relative}
        return actions,results,len(contexts)>offset+20

    @routes.get('/api/admin/catalog/<int:identity>/subtitles/local')
    @admin
    def list_local_subtitles(identity):
        title_context(identity)
        offset=request.args.get('offset',0,type=int)
        if not 0<=offset<=100000:raise ValueError('Choose a valid subtitle page.')
        _,items,more=local_sidecars(identity,offset)
        return jsonify(items=[{k:v for k,v in item.items() if k!='relative'} for item in items.values()],
                       hasMore=more,offset=offset)

    @routes.post('/api/admin/catalog/<int:identity>/subtitles/local')
    @admin
    def adjust_local_subtitle(identity):
        from .subtitle_timing import adjust, review_samples
        from .subtitle_providers import MAX_FILE
        from .subtitles import video_parent

        title_context(identity)
        body=request.get_json(silent=True)
        if (not isinstance(body,dict) or set(body)-{'id','offset','timing','previewId'}
                or not isinstance(body.get('id'),str) or not re.fullmatch('[a-f0-9]{64}',body['id'])
                or type(body.get('offset')) is not int or not 0<=body['offset']<=100000):
            raise ValueError('Choose a local subtitle and adjustment.')
        actions,items,_=local_sidecars(identity,body['offset'])
        choice=items.get(body['id'])
        if not choice:raise ValueError('The subtitle is no longer available. Refresh the file list.')
        relative=choice['relative']
        with video_parent(actions.root,relative) as (parent,name):
            options={'dir_fd':parent} if parent is not None else {}
            fd=os.open(name if parent is not None else actions.root/relative,
                       os.O_RDONLY|getattr(os,'O_NOFOLLOW',0)|getattr(os,'O_NONBLOCK',0),**options)
            with os.fdopen(fd,'rb') as source:
                info=os.fstat(source.fileno())
                if not stat.S_ISREG(info.st_mode) or not 0<info.st_size<=MAX_FILE:
                    raise ValueError('Choose a readable SRT under 4 MB.')
                original=source.read(MAX_FILE+1)
        corrected=adjust(original,body.get('timing'))
        key=json.dumps([account().id,identity,relative,info.st_dev,info.st_ino,info.st_mtime_ns],
                       separators=(',',':')).encode()
        proof=hashlib.sha256(key+hashlib.sha256(original).digest()+hashlib.sha256(corrected).digest()).hexdigest()
        work.title_for_admin(db(),account(),identity)
        if 'previewId' not in body:
            before,after=review_samples(original,corrected)
            return jsonify(previewId=proof,before=before,after=after)
        if not isinstance(body['previewId'],str) or not re.fullmatch('[a-f0-9]{64}',body['previewId']) or not hmac.compare_digest(body['previewId'],proof):
            raise ValueError('The subtitle or adjustment changed. Preview again.')
        return jsonify(filename=Path(choice['name']).stem+'.corrected.srt',content=corrected.decode('utf8'))

    extraction_slot=threading.BoundedSemaphore(1)

    def embedded_videos(identity,offset):
        from .book_reader import edition_key
        from .embedded_subtitles import MAX_VIDEO
        from .services import ServiceError
        from .subtitles import VIDEO_SUFFIXES
        from .video_library_actions import VideoLibraryActions
        item=work.title_for_admin(db(),account(),identity)
        actions=VideoLibraryActions(engine,db())
        actions.guard.authorize(account(),item)
        contexts=sorted(actions._contexts(identity,item))
        choices={}
        for value in contexts[offset:offset+20]:
            candidate=Path(value)
            if candidate.suffix.casefold() not in VIDEO_SUFFIXES:continue
            try:
                path=actions.guard.safe(candidate)
                info=path.stat()
                if not stat.S_ISREG(info.st_mode) or not 0<info.st_size<=MAX_VIDEO:continue
                choices[edition_key(path,info)]=path
            except (OSError,ValueError,ServiceError):continue
        return actions,choices,len(contexts)>offset+20

    @routes.route('/api/admin/catalog/<int:identity>/subtitles/embedded',methods=['GET','POST'])
    @admin
    def embedded_subtitles(identity):
        from .book_reader import READ_ERRORS,open_book
        from .embedded_subtitles import MAX_VIDEO,extract,track_choices
        from .services import ServiceError
        title_context(identity)
        if request.method=='GET':
            offset=request.args.get('offset',0,type=int)
            if not 0<=offset<=100000:raise ValueError('Choose a valid video page.')
            _,choices,more=embedded_videos(identity,offset)
            return jsonify(items=[{'id':key,'name':path.name} for key,path in choices.items()],offset=offset,hasMore=more)
        body=request.get_json(silent=True)
        if (not isinstance(body,dict) or set(body) not in ({'video','offset'},{'video','offset','track'},{'video','offset','track','ocr'},{'video','offset','track','preview'})
                or not isinstance(body.get('video'),str) or not re.fullmatch('[a-f0-9]{64}',body['video'])
                or type(body.get('offset')) is not int or not 0<=body['offset']<=100000
                or ('track' in body and (type(body['track']) is not int or not 0<=body['track']<1024))):
            raise ValueError('Choose a verified video and embedded caption track.')
        if 'preview' in body and body['preview'] is not True:
            raise ValueError('Choose a text track to preview.')
        ocr=body.get('ocr')
        if 'ocr' in body and (not isinstance(ocr,dict) or set(ocr)!={'start','seconds','language'}
                or type(ocr['start']) is not int or not 0<=ocr['start']<43200
                or type(ocr['seconds']) is not int or not 1<=ocr['seconds']<=300
                or not isinstance(ocr['language'],str) or not re.fullmatch('[a-z]{3}(?:_[a-z]{3,4})?',ocr['language'])):
            raise ValueError('Choose a readable time window and an installed OCR language.')
        if not extraction_slot.acquire(blocking=False):
            return jsonify(message='Another embedded subtitle is being read. Try again shortly.'),429
        try:
            actions,choices,_=embedded_videos(identity,body['offset'])
            path=choices.get(body['video'])
            if path is None:raise ValueError('The video changed. Refresh the file list.')
            try:
                with open_book(actions.root,path.relative_to(actions.root),body['video'],max_size=MAX_VIDEO) as video:
                    before=os.fstat(video.fileno())
                    tracks=track_choices(video)
                    if 'track' in body:
                        selected=next((row for row in tracks if row['index']==body['track']),None)
                        if ocr is not None:
                            if not selected or selected['codec']!='hdmv_pgs_subtitle':
                                raise ValueError('This OCR mode reads Blu-ray PGS image tracks.')
                            from .pgs_ocr import export,installed_languages
                            if ocr['language'] not in installed_languages():
                                raise ValueError('Select an installed OCR language. Inspect the tracks again.')
                            content=export(video,selected['index'],ocr['start'],ocr['seconds'],ocr['language'])
                        else:
                            if selected is None or not selected['exportable']:
                                raise ValueError('Only embedded text tracks can be exported directly.')
                            content=extract(video,selected)
                    after=os.fstat(video.fileno())
            except READ_ERRORS as error:
                if isinstance(error,ValueError):raise
                raise ServiceError('The video could not be read. Refresh the file list.') from None
            _,checked,_=embedded_videos(identity,body['offset'])
            if (body['video'] not in checked or before.st_ctime_ns!=after.st_ctime_ns):
                raise ValueError('The video or its access changed. Refresh the file list.')
            if 'track' not in body:
                if any(t['codec']=='hdmv_pgs_subtitle' for t in tracks):
                    from .pgs_ocr import installed_languages
                    languages=installed_languages()
                    for track in tracks:
                        if track['codec']=='hdmv_pgs_subtitle':track['ocrLanguages']=languages
                return jsonify(tracks=tracks)
            if body.get('preview'):
                return jsonify(sample=content.decode('utf-8')[:480])
            language=selected.get('language') or 'und'
            flags=''.join('.'+label for key,label in (('commentary','commentary'),('forced','forced'),
                          ('hearingImpaired','sdh')) if selected.get(key))
            filename=f'subtitle-track-{selected["index"]}'+(f'-ocr-{ocr["start"]}' if ocr else '')+f'.{language}{flags}.srt'
            return jsonify(filename=filename,content=content.decode('utf-8'))
        finally:extraction_slot.release()

    speech_slot=threading.BoundedSemaphore(1)

    @routes.post('/api/admin/catalog/<int:identity>/subtitles/speech')
    @admin
    def speech_subtitles(identity):
        from .book_reader import READ_ERRORS,open_book
        from .embedded_subtitles import MAX_VIDEO
        from .speech_subtitles import audio_clip,audio_tracks,transcribe
        title_context(identity)
        settings=dict(engine.config.get('services',{}).get('speech',{}) or {})
        if not settings.get('url'):
            return jsonify(configured=False,tracks=[])
        body=request.get_json(silent=True)
        fields={'track','start','seconds','language','connection'}
        if (not isinstance(body,dict) or set(body) not in ({'video','offset'},{'video','offset'}|fields)
                or not isinstance(body.get('video'),str) or not re.fullmatch('[a-f0-9]{64}',body['video'])
                or type(body.get('offset')) is not int or not 0<=body['offset']<=100000):
            raise ValueError('Choose a verified video file.')
        # Inspection is specific to this title, file version, and page.
        inspection=translator_proof(settings,account(),['speech',identity,body['video'],body['offset']])
        if 'track' in body and (not isinstance(body['connection'],str)
                or not re.fullmatch('[a-f0-9]{64}',body['connection'])
                or not hmac.compare_digest(body['connection'],inspection)
                or type(body['track']) is not int or not 0<=body['track']<1024
                or type(body['start']) is not int or not 0<=body['start']<=43199
                or type(body['seconds']) is not int or not 1<=body['seconds']<=120
                or not isinstance(body['language'],str)
                or (body['language'] and not re.fullmatch('[a-z]{2}',body['language']))):
            raise ValueError('Choose an audio track, language, and clip up to 120 seconds.')
        if not speech_slot.acquire(blocking=False):
            return jsonify(message='Another audio clip is being processed. Try again shortly.'),429
        try:
            actions,choices,_=embedded_videos(identity,body['offset'])
            path=choices.get(body['video'])
            if not path:raise ValueError('The video changed. Refresh the file list.')
            try:
                with open_book(actions.root,path.relative_to(actions.root),body['video'],max_size=MAX_VIDEO) as video:
                    before=os.fstat(video.fileno())
                    tracks=audio_tracks(video)
                    if 'track' in body:
                        if not any(row['index']==body['track'] for row in tracks):
                            raise ValueError('Choose an available audio track.')
                        clip=audio_clip(video,body['track'],body['start'],body['seconds'])
                    if os.fstat(video.fileno()).st_ctime_ns!=before.st_ctime_ns:
                        raise ValueError('The video changed while reading the audio.')
            except READ_ERRORS as error:
                if isinstance(error,ValueError):raise
                raise ValueError('The video could not be read.') from None
            _,current,_=embedded_videos(identity,body['offset'])
            if body['video'] not in current or engine.config.get('services',{}).get('speech',{})!=settings:
                raise ValueError('The video or speech connection changed. Review the clip again.')
            if 'track' not in body:
                return jsonify(configured=True,tracks=tracks,connection=inspection)
            result=transcribe(settings,clip,body['start'],body['seconds'],body['language'])
            _,current,_=embedded_videos(identity,body['offset'])
            if body['video'] not in current or engine.config.get('services',{}).get('speech',{})!=settings:
                raise ValueError('The video or speech connection changed. Review the clip again.')
            return jsonify(filename=f'speech-{body["start"]}.srt',content=result.decode('utf-8'))
        finally:speech_slot.release()

    translate_slot=threading.BoundedSemaphore(1)

    def translator_proof(settings,principal,service='translation'):
        key=app.secret_key
        if isinstance(key,str):key=key.encode('utf-8')
        return hmac.new(key,json.dumps(['subtitle-provider-v1',service,principal.id,settings],
                      sort_keys=True,separators=(',',':')).encode('utf-8'),hashlib.sha256).hexdigest()


    @routes.get('/api/admin/subtitles/translation')
    @admin
    def translation_languages():
        from .subtitle_translation import languages
        settings=engine.config.get('services',{}).get('libretranslate',{})
        if not settings.get('url'):return jsonify(configured=False,connection=None,languages=[])
        if not translate_slot.acquire(blocking=False):
            return jsonify(message='Another translation request is running. Try again shortly.'),429
        try:
            available=languages(settings)
            administrator(db(),account())
            return jsonify(configured=True,connection=translator_proof(settings,account()),languages=available)
        finally:translate_slot.release()

    @routes.post('/api/admin/subtitles/translation')
    @admin
    def translate_subtitles():
        from .subtitle_translation import translate
        if not translate_slot.acquire(blocking=False):
            return jsonify(message='Another caption batch is translating. Try again shortly.'),429
        try:
            settings=engine.config.get('services',{}).get('libretranslate',{})
            body=request.get_json(silent=True)
            if (not isinstance(body,dict) or not isinstance(body.get('connection'),str)
                    or not re.fullmatch('[a-f0-9]{64}',body['connection'])
                    or not hmac.compare_digest(body['connection'],translator_proof(settings,account()))):
                raise ValueError('The translator connection changed. Reopen the translation panel.')
            text=translate(settings,{key:value for key,value in body.items() if key!='connection'})
            administrator(db(),account())
            if engine.config.get('services',{}).get('libretranslate',{})!=settings:
                raise ValueError('The translator connection changed. Preview the translation again.')
            return jsonify(cues=text)
        finally:translate_slot.release()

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
        return jsonify(**settings,folderProfiles=work.folder_profiles(db()),languagesAvailable=languages,languageCatalogSource=catalog.source,languageCatalogRefreshed=catalog.last_refresh_ok,
            providers=[{'id':'gestdown','name':'Gestdown','configured':True,'scope':'TV with verified TVDB identities'},
                {'id':'subdl','name':'SubDL','configured':bool(engine.config.get('services',{}).get('subdl',{}).get('api_key')),'scope':'Movies and television · free API key'},
                {'id':'opensubtitles','name':'OpenSubtitles','configured':bool(engine.config.get('services',{}).get('opensubtitles',{}).get('api_key')),'scope':'Movies and television'}],
            acquisitionPaused=paused)

    @routes.post('/api/admin/subtitles/settings')
    @admin
    def subtitle_save_settings():
        result=work.save(db(),account(),request.get_json(silent=True))
        return jsonify(**result,message='Subtitle preferences saved. Existing video and subtitle files are kept.')

    @routes.post('/api/admin/subtitles/folders/<int:folder_id>')
    @admin
    def subtitle_folder(folder_id):
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'languages'}:raise ValueError('Check the folder subtitle preferences.')
        return jsonify(folderProfiles=work.save_folder(db(),account(),folder_id,body['languages']),
                       message='Folder subtitle languages saved.')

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
        # Limit history to the current authorized page. Never retain provider payloads or captions.
        timeline={row['id']:[] for row in rows}
        if timeline:
            marks=','.join('?' for _ in timeline)
            for job,state,stamp in db().execute(
                    f'SELECT job_id,state,changed FROM subtitle_transition WHERE job_id IN ({marks}) ORDER BY seq DESC',
                    tuple(timeline)):
                timeline[job].append(dict(state=state,changed=stamp))

        def public(row):
            from pathlib import Path
            from .subtitle_providers import match_evidence
            identity=json.loads(row['identity'])
            choice=json.loads(row['policy'])
            comparison=None
            if choice.get('automaticUpgrade') and row['state']=='available' and identity.get('verifiedMatchScore')==100:
                baseline=identity.get('subtitleBaseline')
                score=baseline.get('matchScore') if isinstance(baseline,dict) else None
                if type(score) is int and 0<=score<100:
                    comparison=dict(original=score,verified=100)
            preview=db().execute('SELECT before_sample,after_sample,expires FROM subtitle_preview WHERE job_id=? AND identity=? AND signature=?',(row['id'],row['identity'],row['signature'])).fetchone() if row['state']=='preview' and row['actor_id']==account().id else None
            return {'id':row['id'],'catalogId':row['catalog_id'],'title':row['title'],'file':Path(row['media']).name,'state':row['state'],'message':row['message'],
                'language':choice['language'],'forced':choice['forced'],'upgrade':choice.get('upgrade',False),'updated':row['updated'],'attempts':row['attempts'],'excludedCount':row['excluded'],
                'upgradeScores':comparison,'history':timeline[row['id']] or [dict(state=row['state'],changed=row['updated'])],
                'skippedProviders':list(skipped_groups(row)) if row['excluded'] else [],
                'timingPreview':{'before':json.loads(preview[0]),'after':json.loads(preview[1]),'expired':preview[2]<time.time()} if preview else None,
                'candidates':[{key:c[key] for key in ('id','provider','release','language','hearingImpaired','forced','exact','hashMatch')} | match_evidence(c,identity) for c in json.loads(row['candidates'])]}
        return jsonify(items=[public(row) for row in rows],total=total,page=page,totalPages=pages,perPage=20)

    @routes.post('/api/admin/catalog/<int:identity>/subtitles/scan')
    @admin
    def subtitle_scan(identity):
        catalog_item(identity);body=request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'offset','upgrade'} or type(body.get('upgrade',False)) is not bool:raise ValueError('Check the subtitle scan page.')
        upgrade=body.get('upgrade',False)
        result=work.scan(db(),account(),identity,offset=body.get('offset',0),upgrade=upgrade)
        if upgrade:
            return jsonify(**result,message='Alternate subtitle searches queued. Preview candidates in Settings → Subtitles.'
                           if result['queued'] else 'No existing subtitle matches the language preferences on this page.'),202
        return jsonify(**result,message='Subtitle checks queued. Follow progress in Settings → Subtitles.'),202

    @routes.post('/api/admin/subtitles/<identity>/<action>')
    @admin
    def subtitle_action(identity,action):
        if not re.fullmatch(r'[0-9a-f]{32}',identity) or action not in ('retry','choose','preview','confirm','cancel','exclude','restore-exclusions','restore-provider'):raise ValueError('Choose an existing subtitle job.')
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!=({'token'} if action=='restore-provider' else {'candidateId','timing'} if action=='preview' else {'candidateId'} if action in ('choose','exclude') else set()):raise ValueError('Check the subtitle action.')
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
            path=(Path(engine.config.get('engine',{}).get('library_root','/library'))/row['media']).resolve()
            if action!='cancel':
                settings=work.settings(db(),row['catalog_id'],path)
                chosen=json.loads(row['policy'])
                if chosen.get('automaticUpgrade') and action!='retry':raise ValueError('Verified upgrades only support retry or cancel.')
                if chosen.get('upgrade') and action=='choose':raise ValueError('Preview the alternate subtitle before saving it.')
                if (chosen['language'] not in settings['languages'] or chosen['hearing']!=settings['hearing']
                        or (not settings.get('bothTracks') and chosen['forced']!=settings['forced'])):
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
                if action=='restore-provider':
                    token=body['token']
                    if not isinstance(token,str) or not re.fullmatch(r'[0-9a-f]{64}',token):
                        raise ValueError('Select a provider from the subtitle queue.')
                    group=next((g for g in skipped_groups(row) if hmac.compare_digest(g['token'],token)),None)
                    if not group:raise ValueError('Skipped matches changed. Refresh the subtitle queue.')
                    db().execute('DELETE FROM subtitle_exclusion WHERE job_id=? AND provider=?',(identity,group['provider']))
                    work.record_choice(db(),identity,'provider skips cleared')
                if action=='restore-exclusions':
                    removed=db().execute('DELETE FROM subtitle_exclusion WHERE job_id=?',(identity,))
                    if removed.rowcount:
                        work.record_choice(db(),identity,'all skips cleared')
                selected=None
                if action in ('choose','preview'):
                    selected=body['candidateId']
                    if not isinstance(selected,str) or not any(c['id']==selected for c in json.loads(row['candidates'])) or time.time()-row['updated']>3600:raise ValueError('These subtitle choices expired. Search again.')
                media=json.loads(row['identity']);media['scan']=secrets.token_hex(12);media.pop('timing',None);media.pop('timingConfirmed',None)
                if action=='preview':media.update(timing=timing,timingConfirmed=False)
                db().execute('DELETE FROM subtitle_preview WHERE job_id=?',(identity,))
                db().execute('UPDATE subtitle_job SET actor_id=?,identity=?,signature=?,state=?,message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?',
                    (account().id,json.dumps(media),work.signature(db(),row['catalog_id'],path),'cancelled' if action=='cancel' else 'queued','Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.',selected,time.time(),time.time(),identity))
        if action!='cancel':work.start()
        work.wake.set();return jsonify(ok=True,message='Subtitle work cancelled.' if action=='cancel' else 'Subtitle check queued.')

    app.register_blueprint(routes);work.start()
