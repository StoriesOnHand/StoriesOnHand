"""Native single-season packs, with individual episode fallback and imports."""
import json
import hashlib
import re
from pathlib import Path,PurePosixPath
from contextlib import contextmanager
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.quality_policy import policy
from storiesonhand_core.season_packs import reconcile,episodes,slot_key
from .services import ServiceError,InvalidDownload


def covers_active_pack(db,child):
    unit=json.loads(child['unit'])
    if type(unit.get('episode')) is not int:return False
    return bool(db.execute("""SELECT 1 FROM acquisition_job p,json_each(p.unit,'$._pack') e
        WHERE p.catalog_id=? AND p.language_key=? AND p.scope_key=? AND p.id<>? AND p.detached=0
        AND p.unit_key LIKE 'season-pack:%' AND p.state IN ('queued','retrying','searching','submitting','uncertain','downloading','importing')
        AND coalesce(json_extract(e.value,'$.season'),json_extract(p.unit,'$.season'))=?
        AND json_extract(e.value,'$.episode')=? LIMIT 1""",
        (child['catalog_id'],child['language_key'],child['scope_key'],child['id'],unit.get('season'),unit['episode'])).fetchone())


def source_identity(path,folder):
    stat=path.stat()
    return hashlib.sha256(json.dumps([str(path.relative_to(folder)),stat.st_dev,stat.st_ino,stat.st_size,stat.st_mtime_ns,stat.st_ctime_ns]).encode()).hexdigest()


class SeasonPacks:
    def __init__(self,engine):self.engine=engine

    def enqueue(self,db,subscriptions,item,season,episodes,manual,*,parent=None):
        if manual or season<1 or not 2<=len(episodes)<=300:return
        if not policy(self.engine.with_profile(db,item).get('_quality',{}))['seasonPacks']:return
        seasons=sorted({e.get('season',season) for e in episodes});label='-'.join(map(str,seasons))
        unit={'key':'season-pack:'+label,'name':'Season '+label+' pack','season':season,'_packSeasons':seasons,'_pack':episodes,'_anime':item.get('kind')=='anime',
              'runtime':sum(e['runtime'] for e in episodes) if all(type(e.get('runtime')) in (int,float) and e['runtime']>0 for e in episodes) else None}
        self.engine.child(db,subscriptions,item,unit,False,parent=parent)

    def ready(self,db,job,item):
        unit=json.loads(job['unit'])
        if not policy(self.engine.with_profile(db,item).get('_quality',{}))['seasonPacks']:return False
        manifest=episodes(unit);wanted={(e['season'],e['episode']) for e in manifest}
        others=db.execute("SELECT unit FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND id<>? AND unit_key LIKE 'season-pack:%' AND detached=0 AND state IN ('downloading','importing','submitting','uncertain')",
            (job['catalog_id'],job['language_key'],job['scope_key'],job['id'])).fetchall()
        if any(wanted & {(e['season'],e['episode']) for e in episodes(json.loads(row[0]))} for row in others):return False
        from storiesonhand_core.seasons import SeasonRequests,includes
        subscriptions=[r[0] for r in db.execute('SELECT request_id FROM job_subscription WHERE job_id=?',(job['id'],))]
        if not subscriptions or any(not all(includes(SeasonRequests(db).get(r),s) for s,_ in wanted) for r in subscriptions):return False
        for episode in manifest:
            child=db.execute('SELECT state FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND unit_key=? AND detached=0',
                             (job['catalog_id'],job['language_key'],job['scope_key'],f"s{episode['season']:02}e{episode['episode']:02}")).fetchone()
            if not child or child[0] not in ('queued','waiting','retrying'):return False
            if self.engine.inventory and self.engine.inventory.matches(item,episode):return False
            key=item['ref']+f":s{episode['season']:02}e{episode['episode']:02}"
            if any(self.engine.existing_path(p).is_file() for p in self.engine.config.get('existing_inventory',{}).get(key,[])):return False
        return True

    def import_pack(self,db,job,source,item):
        from .engine import JobChanged
        if job['state']!='importing' or not self.engine.current_job(db,job,item,states=('importing',),require_enabled=False):
            raise JobChanged('This pack is no longer reserved for import.')
        from .download_paths import resolve,job_client,fingerprint
        signature=fingerprint(self.engine.config)
        unit=json.loads(job['unit']);root,folder=resolve(self.engine.config,job_client(job),source)
        if not folder.is_relative_to(root) or not folder.is_dir():raise ServiceError('Pack download is unavailable.')
        files=[]
        for path in folder.rglob('*'):
            if path.suffix.lower() not in ('.mkv','.mp4','.m4v','.avi') or self.engine.sample_extra(path,item):continue
            if path.is_symlink() or not path.resolve().is_relative_to(folder):raise InvalidDownload('A pack file leaves the download folder.')
            if path.is_file():files.append(path)
            if len(files)>300:raise InvalidDownload('Pack contains too many files.')
        try:mapped=reconcile(files,unit)
        except ValueError as error:raise InvalidDownload(str(error)) from None
        # Validate every identity/language/quality before creating any output.
        per_episode={};manifest_hash=hashlib.sha256(job['unit'].encode()).hexdigest()
        from .library_delivery import LibraryDelivery
        delivery=LibraryDelivery(self.engine.config)
        for episode in episodes(unit):
            path=mapped[slot_key(episode,unit)];child_unit={k:v for k,v in unit.items() if k not in ('_pack','runtime','key','_packSeasons')}
            child_unit.update(episode);child_unit['key']=f"s{episode['season']:02}e{episode['episode']:02}"
            child=db.execute('SELECT * FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND unit_key=? AND detached=0',(job['catalog_id'],job['language_key'],job['scope_key'],child_unit['key'])).fetchone()
            if not child:raise ServiceError('A requested pack episode is no longer active.')
            owner={'parentJob':job['id'],'release':job['selected_release'],'manifest':manifest_hash,
                   'source':source_identity(path,folder)}
            previous=json.loads(child['imported']) if child['imported'] else {}
            if child['client_id'] is not None or (child['state'] not in ('queued','waiting','retrying') and not (child['state']=='available' and previous.get('packOwner')==owner)):
                raise JobChanged('An episode is reserved elsewhere or already has an unrelated copy. Pack sources were kept.')
            checked=dict(item);baseline=None
            # The pack-wide limit must not become a per-episode allowance.
            selected=db.execute('SELECT payload FROM acquisition_release WHERE id=?',(job['selected_release'],)).fetchone()
            if selected:
                from storiesonhand_core.acquisition import assess
                release=json.loads(selected[0]);release.update(size=path.stat().st_size,title=item['title']+' '+path.stem+' '+re.sub(r'(?i)(?<!\w)(?:s\d{1,3}(?:[ ._]*[-~][ ._]*s?\d{1,3})?|seasons?[ ._-]+\d{1,3}(?:[ ._]*(?:-|to)[ ._]*\d{1,3})?)(?!\w)','',release['title']))
                result=assess(release,self.engine.with_profile(db,item),child_unit)
                if not result['eligible']:raise InvalidDownload('A pack episode fails its quality or size policy.')
                checked['_maximumSizeGB']=result.get('maximumSizeGB',500)
                checked['_expectedResolution']=result.get('resolution')
                if result.get('sizeLimits'):checked['_minimumSizeBytes']=result['sizeLimits']['minimum']
                checked['_release']={'qualityTitle':result.get('quality'),'qualityFull':result.get('quality'),
                    'customFormats':[r['name'] for r in result.get('customFormats',[])],
                    'releaseGroup':release.get('releaseGroup'),'editionTags':release.get('edition')}
                baseline=dict(release,assessment=result,baselineOnly=True,guid=release['guid']+':episode:'+str(episode['episode']))
            self.engine.validate_file(path,item['kind'],checked)
            per_episode[slot_key(episode,unit)]=(child,path,checked,baseline,owner)
        for episode in episodes(unit):
            child,path,checked,baseline,owner=per_episode[slot_key(episode,unit)]
            @contextmanager
            def publish():
                from .engine import JobChanged
                with self.engine.publication_guard(db,job,item,states=('importing',),require_enabled=False):
                    if fingerprint(self.engine.config)!=signature:raise JobChanged('Download path settings changed. Review the completed pack before importing.')
                    current=self.engine.current_job(db,child,checked,states=(child['state'],),require_enabled=False)
                    if not current or any(current[key]!=child[key] for key in ('message','updated','imported')):raise JobChanged('A requested episode changed during pack import.')
                    yield
            copied=self.engine.import_files(child,None,checked,local_source=path,publication_guard=publish)
            # Owned hardlinks legitimately change POSIX ctime/link count. Record
            # identity after their temporary publication link has been removed.
            owner=dict(owner,source=source_identity(path,folder))
            updates={}
            if baseline:
                Jobs(db).releases(child['id'],[baseline])
                release_fingerprint=hashlib.sha256((baseline['provider']+'\0'+baseline['guid']).encode()).hexdigest()
                updates['selected_release']=db.execute('SELECT id FROM acquisition_release WHERE job_id=? AND fingerprint=?',(child['id'],release_fingerprint)).fetchone()[0]
            jobs=Jobs(db)
            with publish():jobs.update(child['id'],state='available',progress=100,imported=json.dumps({'existing':False,'root':'library' if delivery.enabled else 'test','files':copied,'packOwner':owner}),message='Ready from a verified season pack.',**updates)
        jobs=Jobs(db)
        with self.engine.publication_guard(db,job,item,states=('importing',),require_enabled=False):jobs.update(job['id'],state='expanded',progress=100,message='Season pack validated and imported as individual episodes.')
