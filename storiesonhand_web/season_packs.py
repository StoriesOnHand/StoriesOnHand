"""Verified season-pack delivery, including files shared by consecutive episodes."""
import json
import hashlib
import re
import os
from pathlib import Path
from contextlib import contextmanager, ExitStack
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.quality_policy import policy
from storiesonhand_core.season_packs import reconcile,episodes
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


def pack_files(folder):
    """Bound directory enumeration even when a download contains only unrelated files."""
    pending=[(Path(folder),0)]
    inspected=0
    while pending:
        current,depth=pending.pop()
        # Queued directories may have been replaced since enumeration.
        if current.resolve()!=current:
            raise InvalidDownload('Pack directory changed while inspecting the download.')
        with ExitStack() as stack:
            if os.scandir in os.supports_fd and hasattr(os,'O_NOFOLLOW'):
                handle=os.open(current,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
                stack.callback(os.close,handle)
                scan=os.scandir(handle)
            else:
                scan=os.scandir(current)
            entries=stack.enter_context(scan)
            for entry in entries:
                inspected+=1
                if inspected>10000:raise InvalidDownload('Pack contains too many directory entries.')
                if entry.is_dir(follow_symlinks=False):
                    if depth>=20:raise InvalidDownload('Pack directories are too deeply nested.')
                    pending.append((current/entry.name,depth+1))
                else:
                    yield current/entry.name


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
        if not subscriptions:return False
        scopes=SeasonRequests(db)
        for request_id in subscriptions:
            selection=scopes.get(request_id)
            if any(not includes(selection,s,n) for s,n in wanted):return False
        for episode in manifest:
            child=db.execute('SELECT state FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND unit_key=? AND detached=0',
                             (job['catalog_id'],job['language_key'],job['scope_key'],f"s{episode['season']:02}e{episode['episode']:02}")).fetchone()
            if not child or child[0] not in ('queued','waiting','retrying'):return False
            if self.engine.inventory and self.engine.inventory.matches(item,episode):return False
            key=item['ref']+f":s{episode['season']:02}e{episode['episode']:02}"
            if any(self.engine.existing_path(p).is_file() for p in self.engine.config.get('existing_inventory',{}).get(key,[])):return False
        return True

    @staticmethod
    def still_requested(db,child):
        from storiesonhand_core.request_policy import allowed
        from storiesonhand_core.seasons import SeasonRequests
        retry=json.loads(child['unit'])['_packRetry']
        request=retry['request']
        return (db.execute("""SELECT 1 FROM job_subscription s JOIN request r ON r.id=s.request_id
                WHERE s.job_id=? AND r.id=? AND r.created_at=?""",(child['id'],request,retry['created'])).fetchone()
                and allowed(db,request) and SeasonRequests(db).selected_jobs(request,[child]))

    @staticmethod
    def range_members(db,child,request):
        """Only the first episode can reserve a shared file, for one complete viewer."""
        from storiesonhand_core.seasons import SeasonRequests
        data=json.loads(child['imported'])
        if 'episodeRange' not in data:return [child]
        span=data['episodeRange']
        if not isinstance(span,dict):return []
        season,start,end=(span.get(k) for k in ('season','episode','episodeEnd'))
        if (any(type(n) is not int for n in (season,start,end)) or not 0<start<end<=start+299
                or child['unit_key']!=f's{season:02}e{start:02}'):return []
        keys=[f's{season:02}e{n:02}' for n in range(start,end+1)]
        owner=data.get('packOwner')
        if not isinstance(owner,dict) or type(owner.get('release')) is not int:return []
        rows=db.execute("""SELECT j.* FROM acquisition_job j
            JOIN job_subscription s ON s.job_id=j.id AND s.request_id=?
            JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id
            JOIN acquisition_release p ON p.id=?
            WHERE j.catalog_id=? AND j.scope_key=? AND j.language_key=? AND j.detached=0
            AND json_extract(r.payload,'$.baselineOnly')=1
            AND json_extract(r.payload,'$.guid')=json_extract(p.payload,'$.guid')||':episode:'||json_extract(j.unit,'$.episode')
            AND j.client_id IS NULL AND j.imported=? AND (j.id=? OR j.state='available')
            AND j.unit_key IN (SELECT value FROM json_each(?))""",
            (request,owner['release'],child['catalog_id'],child['scope_key'],child['language_key'],child['imported'],child['id'],json.dumps(keys))).fetchall()
        members={row['unit_key']:row for row in SeasonRequests(db).selected_jobs(request,rows)}
        if members.get(keys[0])!=child or len(members)!=len(keys):return []
        for number,key in enumerate(keys,start):
            unit=json.loads(members[key]['unit'])
            if (unit.get('season'),unit.get('episode'))!=(season,number):return []
        return [members[key] for key in keys]

    @staticmethod
    def receipt(db,child,request=None):
        # A pack baseline is not a client receipt. Only its exact expanded
        # parent can confirm completion; never borrow another covering pack.
        if child['client_id'] is not None or not child['imported']:return None
        data=json.loads(child['imported'])
        if not isinstance(data,dict):return None
        if request is None:request=json.loads(child['unit']).get('_packRetry',{}).get('request')
        if not SeasonPacks.range_members(db,child,request):return None
        owner=data.get('packOwner')
        if not isinstance(owner,dict) or type(owner.get('parentJob')) is not int:return None
        parent=db.execute("""SELECT p.* FROM acquisition_job p
            JOIN acquisition_release r ON r.job_id=p.id AND r.id=p.selected_release
            WHERE p.id=? AND p.catalog_id=? AND p.scope_key=? AND p.language_key=?
            AND p.unit_key LIKE 'season-pack:%' AND p.state='expanded' AND p.detached=0
            AND (p.client_id GLOB 'sabnzbd:?*' OR p.client_id GLOB 'qbittorrent:?*'
                OR p.client_id GLOB 'qbittorrent-shared:?*')""",
            (owner['parentJob'],child['catalog_id'],child['scope_key'],child['language_key'])).fetchone()
        if (parent and parent['selected_release']==owner.get('release')
                and hashlib.sha256(parent['unit'].encode()).hexdigest()==owner.get('manifest')):
            return parent

    def import_pack(self,db,job,source,item,*,recovery=None):
        from .engine import JobChanged
        states=('expanded',) if recovery else ('importing',)
        if job['state'] not in states or not self.engine.current_job(db,job,item,states=states,require_enabled=bool(recovery)):
            raise JobChanged('This pack is no longer reserved for import.')
        from .download_paths import resolve,job_client,fingerprint
        signature=fingerprint(self.engine.config)
        unit=json.loads(job['unit']);root,folder=resolve(self.engine.config,job_client(job),source)
        if not folder.is_relative_to(root) or not folder.exists():raise ServiceError('Pack download is unavailable.')
        if folder.is_file():
            candidates=[folder]
            folder=folder.parent
        else:
            candidates=pack_files(folder)
        files=[];seen_files=set()
        for path in candidates:
            if path.suffix.lower() not in ('.mkv','.mp4','.m4v','.avi') or self.engine.sample_extra(path,item):continue
            if path.is_symlink() or not path.resolve().is_relative_to(folder):raise InvalidDownload('A pack file leaves the download folder.')
            if path.is_file():
                stat=path.stat()
                identity=(stat.st_dev,stat.st_ino)
                if identity in seen_files:raise InvalidDownload('A pack video appears under multiple filenames.')
                seen_files.add(identity)
                files.append(path)
            if len(files)>300:raise InvalidDownload('Pack contains too many files.')
        try:mapped=reconcile(files,unit)
        except ValueError as error:raise InvalidDownload(str(error)) from None
        # Validate every identity/language/quality before creating any output.
        manifest=episodes(unit)
        multiple_seasons=len({episode['season'] for episode in manifest})>1
        groups={}
        for episode in sorted(manifest,key=lambda row:(row['season'],row['episode'])):
            identity=(episode['season'],episode['episode'])
            path=mapped[identity if multiple_seasons else identity[1]]
            groups.setdefault(path,[]).append(episode)
        manifest_hash=hashlib.sha256(job['unit'].encode()).hexdigest()
        from .library_delivery import LibraryDelivery
        delivery=LibraryDelivery(self.engine.config)
        prepared=[]
        selected=db.execute('SELECT payload FROM acquisition_release WHERE id=?',(job['selected_release'],)).fetchone()
        jobs=Jobs(db)
        from storiesonhand_core.episode_identity import RANGE,combined
        if selected:
            template=json.loads(selected[0])
            pack_title=release_name=template['title']
            from storiesonhand_core.season_packs import explicit_season_ranges,pack_identity
            if explicit_season_ranges(release_name):
                if not pack_identity(release_name,unit):
                    raise InvalidDownload('The selected release ranges no longer match this pack.')
                release_name=RANGE.sub(' ',release_name)
            elif combined(release_name):
                release_name=RANGE.sub(' ',release_name)
        for path,group in groups.items():
            first=group[0]
            if recovery:
                if recovery['unit_key']!=f"s{first['season']:02}e{first['episode']:02}":continue
                retry=json.loads(recovery['unit'])['_packRetry']
                expected=self.range_members(db,recovery,retry['request'])
                if recovery['state']!='importing' or len(group)!=len(expected):
                    raise JobChanged('The original episode range changed.')
            # Only reconcile() can establish this range-to-library mapping.
            verified_span=combined(path.stem) if len(group)>1 else None
            child_unit={k:v for k,v in unit.items() if k not in ('_pack','runtime','key','_packSeasons')}
            child_unit.update(first)
            if len(group)>1:
                child_unit.update(episodeEnd=group[-1]['episode'],
                                  runtime=sum(row['runtime'] for row in group) if all(type(row.get('runtime')) in (int,float) and row['runtime']>0 for row in group) else None)
            owner={'parentJob':job['id'],'release':job['selected_release'],'manifest':manifest_hash,
                   'source':source_identity(path,folder)}
            children=[]
            for episode in group:
                key=f"s{episode['season']:02}e{episode['episode']:02}"
                child=db.execute('SELECT * FROM acquisition_job WHERE catalog_id=? AND language_key=? AND scope_key=? AND unit_key=? AND detached=0',
                    (job['catalog_id'],job['language_key'],job['scope_key'],key)).fetchone()
                if not child:raise ServiceError('A requested pack episode is no longer active.')
                previous=json.loads(child['imported']) if child['imported'] else {}
                if recovery:
                    if (child!=expected[len(children)] or previous.get('packOwner')!=owner
                            or not self.engine.missing_download(child)):
                        raise JobChanged('The episode or its original pack source changed.')
                elif child['client_id'] is not None or (child['state'] not in ('queued','waiting','retrying') and not (child['state']=='available' and previous.get('packOwner')==owner)):
                    raise JobChanged('An episode is reserved elsewhere or already has an unrelated copy. Pack sources were kept.')
                children.append(child)
            checked=dict(item);baseline=None
            # The pack-wide limit must not become a per-episode allowance.
            if selected:
                from storiesonhand_core.acquisition import assess
                release=dict(template)
                release.update(size=path.stat().st_size,title=item['title']+' '+path.stem+' '+re.sub(r'(?i)(?<!\w)(?:s\d{1,3}(?:[ ._]*[-~][ ._]*s?\d{1,3})?|seasons?[ ._-]+\d{1,3}(?:[ ._]*(?:-|to)[ ._]*\d{1,3})?)(?!\w)','',release_name))
                checked=self.engine.with_profile(db,item)
                result=assess(release,checked,child_unit,verified_pack_span=verified_span,pack_title=pack_title)
                if not result['eligible']:raise InvalidDownload('A pack episode fails its quality or size policy.')
                checked['_maximumSizeGB']=result.get('maximumSizeGB',500)
                checked['_expectedResolution']=result.get('resolution')
                if result.get('sizeLimits'):checked['_minimumSizeBytes']=result['sizeLimits']['minimum']
                checked['_release']={'qualityTitle':result.get('quality'),'qualityFull':result.get('quality'),
                    'customFormats':[r['name'] for r in result.get('customFormats',[])],
                    'releaseGroup':release.get('releaseGroup'),'editionTags':release.get('edition')}
                baseline=dict(release,assessment=result,baselineOnly=True)
            self.engine.check_series_file(path, checked)
            self.engine.validate_file(path,item['kind'],checked)
            prepared.append((path,children,child_unit,checked,baseline,owner,verified_span))
        if recovery and len(prepared)!=1:raise JobChanged('The pack no longer identifies one matching episode.')
        for path,children,child_unit,checked,baseline,owner,verified_span in prepared:
            # Hardlink publication legitimately changes ctime and link count. Device, inode,
            # file size and modification time must remain fixed even across that operation.
            def stable_source():
                info=path.stat()
                return info.st_dev,info.st_ino,info.st_size,info.st_mtime_ns
            expected_source=stable_source()
            @contextmanager
            def publish():
                with self.engine.publication_guard(db,job,item,states=states,require_enabled=bool(recovery)):
                    if recovery and (self.receipt(db,recovery)!=job or not self.still_requested(db,recovery)):
                        raise JobChanged('The pack receipt or request changed.')
                    if fingerprint(self.engine.config)!=signature:raise JobChanged('Download path settings changed. Review the completed pack before importing.')
                    if stable_source()!=expected_source:raise JobChanged('A pack source changed before publication.')
                    for child in children:
                        current=self.engine.current_job(db,child,checked,states=(child['state'],),require_enabled=False)
                        if not current or any(current[key]!=child[key] for key in ('message','updated','imported')):raise JobChanged('A requested episode changed during pack import.')
                    yield
            if source_identity(path,folder)!=owner['source']:raise JobChanged('A pack source changed after validation.')
            carrier=dict(children[0])
            if recovery:
                # Initial delivery precedes creation of the episode baseline.
                # Its new release ID must not redirect the retry to another path.
                carrier['selected_release']=None

            range_metadata={}
            if len(children)>1:
                # The on-disk file covers the range; each persistent child keeps its individual identity.
                first_unit=json.loads(children[0]['unit'])
                range_metadata={'season':child_unit['season'],'episode':child_unit['episode'],
                                'episodeEnd':child_unit['episodeEnd'],'name':first_unit.get('name','')}
                last_unit=json.loads(children[-1]['unit'])
                if last_unit.get('name') and last_unit['name']!=range_metadata['name']:
                    range_metadata['name']=' / '.join(filter(None,(range_metadata['name'],last_unit['name'])))
                numbers=[json.loads(child['unit']).get('absolute') for child in children]
                verified=all(json.loads(child['unit']).get('absoluteVerified') is True for child in children)
                if verified and all(type(n) is int and n==numbers[0]+i for i,n in enumerate(numbers)):
                    range_metadata.update(absolute=numbers[0],absoluteEnd=numbers[-1])
                else:range_metadata.update(absolute=None,absoluteEnd=None)
                if recovery and range_metadata!=json.loads(recovery['imported'])['episodeRange']:
                    raise JobChanged('The recorded episode range changed.')
                carrier['unit']=json.dumps(dict(first_unit,**range_metadata))
            copied=self.engine.import_files(carrier,None,checked,local_source=path,publication_guard=publish,verified_pack_span=verified_span,
                                            **({'pack_target':json.loads(recovery['imported'])} if recovery else {}))
            owner=dict(owner,source=source_identity(path,folder))
            imported={'existing':False,'root':'library' if delivery.enabled else 'test','files':copied,'packOwner':owner}
            if range_metadata:imported['episodeRange']=range_metadata
            with publish():
                # Keep all episode credits and baseline release links in the same transaction.
                for child in children:
                    release_id=child['selected_release']
                    if recovery:
                        if child['id']!=recovery['id']:
                            # Keep the shared source stamp in sync after a hardlink,
                            # without replaying releases or availability notifications.
                            db.execute('UPDATE acquisition_job SET imported=? WHERE id=?',(json.dumps(imported),child['id']))
                            continue
                        unit=json.loads(child['unit']);unit.pop('_packRetry')
                        db.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps(unit),child['id']))
                    elif baseline:
                        child_release=dict(baseline,guid=baseline['guid']+':episode:'+str(json.loads(child['unit'])['episode']))
                        release_id=jobs.record_release(child['id'],child_release)
                    jobs.update_in_transaction(child['id'],state='available',progress=100,imported=json.dumps(imported),
                                               selected_release=release_id,message='Ready from a verified season pack.')
        if recovery:return
        with self.engine.publication_guard(db,job,item,states=('importing',),require_enabled=False):
            from storiesonhand_core.release_management import record
            jobs.update_in_transaction(job['id'],state='expanded',progress=100,message='Season pack imported. All verified episodes are ready.')
            record(db,job['id'],job['selected_release'],'imported')
