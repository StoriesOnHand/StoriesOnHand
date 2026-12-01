"""Reviewed, future-chapters-only cutover for a connector-owned series."""
import hashlib
import json
import re
import time
import uuid

from storiesonhand_core.chapter_scope import chapter_number
from storiesonhand_core.content_policy import ContentPolicies
from .native_reading import NativeReading, SOURCES, series_url
from .services import ServiceError, Services


def check_access(db,actor,item,identity=None):
    from .library_removal import retired
    ref=item['ref']
    if db.execute('SELECT 1 FROM blocked_title WHERE ref=? OR catalog_id=?',(ref,identity)).fetchone() or retired(db,ref):
        raise PermissionError('This series is blocked or retired.')
    policies=ContentPolicies(db)
    if not policies.permits(policies.get(actor),item):raise PermissionError()


def snapshot(db, config, actor, identity):
    user=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor,)).fetchone()
    if not user or not user[0] or user[1] or user[2] is not None:raise PermissionError()
    row=db.execute('SELECT provider,provider_id,metadata,kind FROM catalog WHERE id=?',(identity,)).fetchone()
    if not row or row[0]!='suwayomi' or not re.fullmatch(r'[1-9]\d{0,9}',row[1]):
        raise ValueError('Choose an existing Suwayomi series.')
    item=json.loads(row[2]);policy=ContentPolicies(db)
    if (not isinstance(item,dict) or row[3] not in ('manga','manhwa','webtoon') or item.get('kind')!=row[3]
            or item.get('provider')!=row[0] or item.get('providerId')!=row[1] or item.get('ref')!=f'{row[0]}:{row[3]}:{row[1]}'):
        raise ValueError('The saved connector record has an inconsistent identity.')
    check_access(db,actor,item,identity)
    if item.get('nativeMigration'):raise ValueError('This series already uses a built-in source.')
    connector=config.get('services',{}).get('suwayomi',{})
    sources={str(v) for v in config.get('illustrated_sources',[])}
    sources.update(str(v['id']) for v in connector.get('catalog_sources',[]) if 'id' in v)
    if not connector.get('url') or not sources:raise ValueError('Connect the current Suwayomi source to verify this series.')
    jobs=list(db.execute("""SELECT id,unit_key,unit,state,detached FROM acquisition_job
        WHERE catalog_id=? ORDER BY id LIMIT 15001""",(identity,)))
    if len(jobs)>15000:raise ValueError('This title exceeds the migration review limit.')
    highest=0;retained=0
    for _,key,unit,state,detached in jobs:
        if key=='title':
            if state in ('expanding','searching','submitting','uncertain','downloading','importing'):
                raise ValueError('A series check is running. Preview again after it finishes.')
        else:
            if state in ('submitting','uncertain','downloading','importing') or not detached and state not in ('available','removed'):
                raise ValueError('Finish or resolve outstanding connector chapter jobs before switching this series.')
            number=json.loads(unit).get('number')
            if number is None:raise ValueError('A historical chapter has no verified number. Keep its connector binding.')
            highest=max(highest,chapter_number(number))
            retained+=1
    state=[row[0],row[1],item.get('ref'),item.get('title'),item.get('nativeSource'),item.get('sourceBindings'),
           item.get('requiresMature'),connector['url'],sorted(sources),sorted(config.get('native_reading_sources',[])),
           policy.fingerprint(policy.get(actor)),[list(job) for job in jobs]]
    digest=hashlib.sha256(json.dumps(state,sort_keys=True).encode()).hexdigest()
    return item,connector['url'].rstrip('/'),sources,highest,retained,digest


def connector_json(service,url,deadline):
    with service.call('GET',url,params={'onlineFetch':'false'},stream=True,timeout=(3,8)) as response:
        body=bytearray()
        for chunk in response.iter_content(65536):
            if time.monotonic()>deadline or len(body)+len(chunk)>4*1024**2:
                raise ValueError('The connector catalog exceeds the migration review limit.')
            body.extend(chunk)
    try:return json.loads(body)
    except (ValueError,UnicodeError):raise ServiceError('Suwayomi returned an unreadable catalog.') from None


def preview(db,config,actor,identity):
    item,base,sources,highest,retained,digest=snapshot(db,config,actor,identity)
    deadline=time.monotonic()+40
    source=Services(config)
    resource=base+'/api/v1/manga/'+item['providerId']
    old=connector_json(source,resource,deadline)
    if (not isinstance(old,dict) or str(old.get('id'))!=item['providerId']
            or str(old.get('sourceId')) not in sources or not old.get('realUrl')):
        raise ValueError('The connector could not verify its publisher address and source identity.')
    bindings=item.get('sourceBindings') or []
    if bindings and not any(str(binding.get('sourceId'))==str(old['sourceId'])
                            and str(binding.get('mangaId'))==item['providerId'] for binding in bindings):
        raise ValueError('The connector source no longer matches this saved library record.')
    name,canonical=series_url(old['realUrl'])
    reader=NativeReading(config)
    mature=ContentPolicies(db).get(actor)['matureSources']
    if not reader.enabled(name):raise ValueError('Enable this publisher under Built-in reading sources before checking the series.')
    native=reader.resolve(canonical,allow_mature=mature)
    check_access(db,actor,native)
    if (native.get('ref')!=f"native-reading:{native['kind']}:{native['nativeSource']['key']}" or native['nativeSource']['source']!=name or native['nativeSource']['url']!=canonical
            or item['kind']!=native['kind']):
        raise ValueError('The publisher could not verify the same series and format.')
    old_chapters=connector_json(source,resource+'/chapters',deadline)
    if not isinstance(old_chapters,list) or len(old_chapters)>15000:
        raise ValueError('The connector chapter list could not be verified.')
    for row in old_chapters:
        if not isinstance(row,dict) or str(row.get('mangaId'))!=item['providerId']:
            raise ValueError('The connector returned a chapter with an unverified parent.')
        highest=max(highest,chapter_number(row.get('chapterNumber')))
    known=set()
    for page in range(1,81):
        if time.monotonic()>deadline:raise ValueError('The full catalog could not be verified in time.')
        result=reader.chapters(native,page,allow_mature=mature)
        before=len(known)
        for chapter in result['items']:
            known.add(chapter['id'])
            highest=max(highest,chapter_number(chapter['number']))
        if len(known)>15000 or before==len(known):
            raise ValueError('The publisher chapter list is too large or repeated a page.')
        if not result['hasMore']:break
    else:raise ValueError('This catalog exceeds the migration page limit.')
    summary={'title':item['title'],'publisherTitle':native['title'],'publisherUrl':canonical,'source':SOURCES[name]['name'],
             'through':highest,'nativeChapters':len(known),'connectorChapters':len(old_chapters),'historicalJobs':retained}
    if time.monotonic()>deadline:raise ValueError('The full catalog could not be verified in time.')
    review=uuid.uuid4().hex
    plan={'summary':summary,'binding':native['nativeSource'],'mature':bool(native.get('requiresMature') or native.get('isAdult')),
          'audience':{field:native[field] for field in ('kind','ref','categories','isAdult','requiresMature') if field in native},
          'cover':native.get('cover'),'ids':sorted(known)}
    with db:
        db.execute('BEGIN IMMEDIATE')
        if snapshot(db,config,actor,identity)[-1]!=digest:
            raise ValueError('The series changed during review. Check it again.')
        check_access(db,actor,plan['audience'])
        check_available(db,plan['binding']['key'])
        db.execute('DELETE FROM native_cutover_preview WHERE expires<=?',(time.time(),))
        db.execute('INSERT OR REPLACE INTO native_cutover_preview VALUES(?,?,?,?,?,?)',
                   (actor,identity,review,time.time()+600,digest,json.dumps(plan)))
    return dict(summary,review=review)


def check_available(db,key):
    if db.execute('SELECT 1 FROM native_cutover_binding WHERE source_key=?',(key,)).fetchone():
        raise ValueError('This built-in series is already connected to another library record.')
    if db.execute("SELECT 1 FROM catalog WHERE provider='native-reading' AND provider_id=?",(key,)).fetchone():
        raise ValueError('This built-in series already has a separate catalog record. An automatic merge would be ambiguous.')


def apply(db,config,actor,identity,body):
    if not isinstance(body,dict) or set(body)!={'review','confirmation'} or not isinstance(body['review'],str):
        raise ValueError('Preview the series and confirm its title.')
    with db:
        db.execute('BEGIN IMMEDIATE')
        item,_,_,_,_,digest=snapshot(db,config,actor,identity)
        row=db.execute('SELECT plan,snapshot FROM native_cutover_preview WHERE actor=? AND catalog_id=? AND review=? AND expires>?',
                       (actor,identity,body['review'],time.time())).fetchone()
        if not row or row[1]!=digest or body['confirmation']!=item['title']:
            raise ValueError('Preview this series again and enter its exact title.')
        plan=json.loads(row[0]);key=plan['binding']['key']
        check_access(db,actor,plan['audience'])
        check_available(db,key)
        item['nativeSource']=plan['binding']
        item['requiresMature']=bool(item.get('requiresMature') or plan['mature'])
        item['nativeMigration']={'after':plan['summary']['through'],'sourceKey':key}
        item['cover']=plan['cover']
        policies=ContentPolicies(db)
        if not policies.permits(policies.get(actor),item):raise PermissionError()
        db.execute('INSERT INTO native_cutover_binding VALUES(?,?)',(identity,key))
        db.executemany('INSERT INTO native_cutover_chapter VALUES(?,?)',((identity,chapter) for chapter in plan['ids']))
        db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(item),identity))
        parents=db.execute("SELECT id,unit FROM acquisition_job WHERE catalog_id=? AND unit_key='title' AND detached=0",(identity,)).fetchall()
        for job,encoded in parents:
            unit=json.loads(encoded)
            unit.pop('illustratedMangaId',None);unit.pop('nativePage',None)
            unit['_nativeCutover']=key
            db.execute("""UPDATE acquisition_job SET unit=?,state=CASE WHEN state='expanded' THEN 'monitoring' ELSE state END
                WHERE id=?""",(json.dumps(unit),job))
        db.execute('DELETE FROM native_cutover_preview WHERE catalog_id=?',(identity,))
    return plan['summary']
