"""Administrator-confirmed removal of verified library files, never downloads."""
from pathlib import Path
import json
import os
import secrets
import re
from glob import escape
import stat
import time

from .services import ServiceError

SCHEMA='''
CREATE TABLE IF NOT EXISTS media_retirement(ref TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL,actor_id INTEGER NOT NULL,created REAL NOT NULL);
CREATE TABLE IF NOT EXISTS media_removal_plan(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,title TEXT NOT NULL,manifest TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);
'''
ACTIVE=('submitting','uncertain','downloading','importing')
SIDECARS={'.srt','.vtt','.ass','.sub','.idx','.nfo'}


def retired(db,ref):
    parts=ref.split(':',2)
    aliases=[ref]
    if len(parts)==3 and parts[1] in ('tv','anime'):aliases.append(parts[0]+(':'+('anime' if parts[1]=='tv' else 'tv')+':')+parts[2])
    return bool(db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='media_retirement'").fetchone()
                and any(db.execute('SELECT 1 FROM media_retirement WHERE ref=?',(value,)).fetchone() for value in aliases))


def fingerprint(path):
    s=path.lstat()
    if not stat.S_ISREG(s.st_mode):raise ServiceError('A library file changed. Preview again.')
    return [s.st_dev,s.st_ino,s.st_size,s.st_mtime_ns,s.st_ctime_ns,s.st_nlink]


def file_season(name):
    """Only trust explicit episode filenames with consistent folder evidence."""
    from storiesonhand_core.episode_identity import PAIR
    path=Path(name)
    seasons={int(m[1] or m[3]) for m in PAIR.finditer(path.stem)}
    if len(seasons)!=1:return None
    season=seasons.pop()
    if season>999:return None
    # A filename may also name a second season without an episode marker.
    if any(int(n)!=season for n in re.findall(r'(?i)(?<![a-z0-9])(?:s|season[ ._-]+)([0-9]{1,3})(?![0-9])',path.stem)):
        return None
    folder=re.fullmatch(r'(?i)(?:season[ ._-]*|s)(\d+)',path.parent.name)
    if folder and int(folder[1])!=season:return None
    if path.parent.name.casefold()=='specials' and season!=0:return None
    return season


def pause_seasons(db,ids,seasons):
    """Narrow existing subscriptions without retiring the series or its future seasons."""
    from storiesonhand_core.seasons import SeasonRequests,whole_season
    scopes=SeasonRequests(db)
    slots=','.join('?' for _ in ids)
    for rid, in db.execute(f'SELECT id FROM request WHERE catalog_id IN ({slots})',ids).fetchall():
        previous=scopes.get(rid) or {'mode':'all'}
        maximum=max(max(seasons),previous.get('knownMax',0))
        keep={n for n in range(maximum+1) if whole_season(previous,n)}
        keep.update(previous.get('seasons',[]))
        policy=dict(previous,mode='selected',knownMax=maximum,seasons=sorted(keep-seasons),
                    futureSeasons=previous['mode']=='all' or previous.get('futureSeasons',False))
        for field in ('episodes','excludedEpisodes'):
            for n in seasons:policy.get(field,{}).pop(str(n),None)
        scopes.store(rid,policy)
    affected=[]
    for job_id,encoded in db.execute(f"SELECT id,unit FROM acquisition_job WHERE detached=0 AND catalog_id IN ({slots})",ids):
        unit=json.loads(encoded or '{}')
        numbers={row.get('season',unit.get('season')) for row in unit.get('_pack') or [unit]}
        if numbers & seasons:
            if numbers-seasons:raise ServiceError('A download covers several seasons. Review that pack first.')
            affected.append((job_id,))
    db.executemany("UPDATE acquisition_job SET state='removed',progress=0,message='Season removed by an administrator.' WHERE id=?",affected)
    db.executemany('DELETE FROM release_selection WHERE job_id=?',affected)


class LibraryRemoval:
    def __init__(self,config,db,inventory):
        self.config=config;self.db=db;self.inventory=inventory
        db.executescript(SCHEMA)
        options=config.get('engine',{})
        self.enabled=options.get('import_mode')=='shared-library'
        self.root=Path(options.get('library_root','/library')).resolve()
        self.existing=Path(options.get('existing_root','/existing')).resolve()
        self.approved=[Path(p).resolve() for p in options.get('library_write_roots',[])]
        self.downloads=Path(options.get('downloads_root','/downloads')).resolve()

    def authorize(self,principal,item):
        if not principal.is_admin:raise PermissionError('Only administrators can remove library media.')
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='gather_user'").fetchone():
            actor=self.db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
            if not actor or not actor[0] or actor[1] or actor[2] is not None:raise PermissionError('Administrator access changed before file removal.')
        from storiesonhand_core.content_policy import ContentPolicies
        policies=ContentPolicies(self.db)
        if not policies.permits(policies.get(principal.id),item):raise PermissionError('Current title permissions prevent file removal.')

    def safe(self,path,*,missing=False,recycled=False):
        if not self.enabled:raise ServiceError('Library removal needs explicitly configured writable library mounts.')
        if path.is_symlink():raise ServiceError('Symbolic links are not removed through library management.')
        if not recycled and '.storiesonhand-recycle' in path.parts:raise ServiceError('Use the recycle-bin controls for retained library files.')
        current=path.parent
        while current!=self.root and current.is_relative_to(self.root):
            if current.is_symlink():raise ServiceError('Symbolic library folders cannot be changed.')
            current=current.parent
        resolved=path.resolve()
        from storiesonhand_core.profiles import scan_only_path
        if scan_only_path(self.db,resolved):raise ServiceError('This folder is scan-only. Its files cannot be removed or changed.')
        if not resolved.is_relative_to(self.root) and resolved.is_relative_to(self.existing):
            candidate=self.root/resolved.relative_to(self.existing)
            if not candidate.is_file() or not candidate.samefile(resolved):
                raise ServiceError('This file has no verified writable library mapping.')
            resolved=candidate.resolve()
        if not self.root.is_dir() or not resolved.is_relative_to(self.root) or resolved.is_relative_to(self.downloads):
            raise ServiceError('A matched file is outside the writable library. Downloads are always protected.')
        roots=[root for root in self.approved if root.is_dir() and resolved.is_relative_to(root) and root.is_relative_to(self.root)]
        if not roots:raise ServiceError('A matched file is outside the approved writable mounts.')
        check=resolved
        while missing and not check.exists() and check!=self.root:check=check.parent
        if hasattr(os,'statvfs') and os.statvfs(check).f_flag & getattr(os,'ST_RDONLY',1):
            raise ServiceError('This library mount is read-only. Its files were kept.')
        if not missing:fingerprint(resolved)
        return resolved

    def paths(self,identity,item):
        values=list(self.inventory.matches(item)) if self.inventory else []
        ids=self.catalog_ids(identity,item)
        for row in self.db.execute('SELECT imported FROM acquisition_job WHERE catalog_id IN ('+','.join('?' for _ in ids)+') AND imported IS NOT NULL',ids):
            try:
                data=json.loads(row[0]);base=self.existing if data.get('existing') else self.root if data.get('root')=='library' else Path(self.config.get('engine',{}).get('test_library','/testing')).resolve()
                for relative in [*data.get('files',[]),*data.get('credits',[])]:
                    if not isinstance(relative,str) or Path(relative).is_absolute() or '..' in Path(relative).parts:continue
                    p=base/relative
                    if p.is_file():values.append(str(p))
            except (TypeError,ValueError):continue
        paths={self.safe(Path(value)) for value in values}
        # Only exact-stem subtitle/metadata companions; never arbitrary directory contents.
        for path in list(paths):
            for sibling in path.parent.glob(escape(path.stem)+'.*'):
                if sibling.is_file() and sibling.suffix.lower() in SIDECARS:paths.add(self.safe(sibling))
        if len(paths)>10000:raise ServiceError('This title is too large for one removal. Review its folders first.')
        return sorted(paths,key=str)

    def catalog_ids(self,identity,item):
        parts=item['ref'].split(':',2)
        if len(parts)==3 and parts[1] in ('tv','anime'):
            return [r[0] for r in self.db.execute("SELECT id FROM catalog WHERE provider=? AND provider_id=? AND kind IN ('tv','anime')",(parts[0],parts[2]))] or [identity]
        return [identity]

    def active(self,identity,item):
        ids=self.catalog_ids(identity,item)
        return self.db.execute("SELECT count(*) FROM acquisition_job WHERE catalog_id IN ("+','.join('?' for _ in ids)+") AND detached=0 AND state IN ('submitting','uncertain','downloading','importing')",ids).fetchone()[0]

    def preview(self,principal,identity,item):
        self.authorize(principal,item)
        paths=self.paths(identity,item)
        active=self.active(identity,item)
        manifest=[{'path':str(p.relative_to(self.root)),'fingerprint':fingerprint(p)} for p in paths]
        series=item.get('kind') in ('tv','anime')
        if series:
            for entry in manifest:entry['season']=file_season(entry['path'])
        from .recycle_bin import RecycleBin
        days=RecycleBin(self).policy()['retentionDays']
        plan=secrets.token_urlsafe(32)
        with self.db:
            self.authorize(principal,item)
            self.db.execute('DELETE FROM media_removal_plan WHERE expires<?',(time.time(),))
            self.db.execute('INSERT INTO media_removal_plan VALUES(?,?,?,?,?,?,?)',(plan,principal.id,identity,item['title'],json.dumps({'files':manifest,'retentionDays':days}),time.time()+600,'preview'))
        return {'planId':plan,'title':item['title'],'series':series,'files':[{'season':r.get('season'),'name':r['path'],'bytes':r['fingerprint'][2],'sharedLink':r['fingerprint'][5]>1} for r in manifest],
                'fileCount':len(manifest),'bytes':sum(r['fingerprint'][2] for r in manifest),
                'estimatedReclaimedBytes':sum(r['fingerprint'][2] for r in manifest if r['fingerprint'][5]==1) if days==0 else 0,
                'retentionDays':days,
                'activeDownloads':active,'canDelete':bool(manifest) and not active,'monitoringPaused':retired(self.db,item['ref']),
                'message':'Only matched library files and paired subtitles/metadata are included. Unmatched files, downloads and seeding sources are kept. History and recommendation signals are retained.'}

    @staticmethod
    def unlink_verified(root,relative,expected,*,check=None,sync_directory=False):
        path=root/relative
        if fingerprint(path)!=expected:raise ServiceError('A file changed after preview. Preview again; the changed file was kept.')
        # Directory descriptors prevent a swapped parent symlink escaping the approved root.
        if os.open in os.supports_dir_fd and os.unlink in os.supports_dir_fd:
            fd=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
            try:
                for component in Path(relative).parts[:-1]:
                    child=os.open(component,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=fd)
                    os.close(fd);fd=child
                s=os.stat(Path(relative).name,dir_fd=fd,follow_symlinks=False)
                if [s.st_dev,s.st_ino,s.st_size,s.st_mtime_ns,s.st_ctime_ns,s.st_nlink]!=expected or not stat.S_ISREG(s.st_mode):
                    raise ServiceError('A file changed after preview. Its contents were kept.')
                if check:check()
                os.unlink(Path(relative).name,dir_fd=fd)
                if sync_directory:os.fsync(fd)
            finally:os.close(fd)
        else:
            if check:check()
            path.unlink()

    def execute(self,principal,identity,item,plan_id,confirmation,*,seasons=None):
        self.authorize(principal,item)
        if confirmation!=item['title']:raise ValueError('Type the title exactly to confirm library removal.')
        plan=self.db.execute('SELECT actor_id,catalog_id,title,manifest,expires,state FROM media_removal_plan WHERE id=?',(plan_id,)).fetchone()
        if not plan or plan[0]!=principal.id or plan[1]!=identity or plan[2]!=item['title'] or plan[4]<time.time() or plan[5]!='preview':
            raise ValueError('This removal preview expired or was already used. Preview again.')
        if self.active(identity,item):
            raise ServiceError('This title has an active download or import. Wait for it to finish before removing the library copy.')
        lease=self.db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
        if lease and float(lease[0])>time.time():raise ServiceError('Background work is finishing. Try removal again shortly.')
        encoded=json.loads(plan[3])
        # Pre-upgrade previews represented immediate deletion. A changed policy
        # always requires another preview, never silently broadens confirmation.
        manifest=encoded if isinstance(encoded,list) else encoded['files']
        days=0 if isinstance(encoded,list) else encoded['retentionDays']
        from .recycle_bin import RecycleBin
        recycle=RecycleBin(self)
        if days!=recycle.policy()['retentionDays']:raise ServiceError('Recycle-bin retention changed. Preview again before removing files.')
        if seasons is not None:
            if (item.get('kind') not in ('tv','anime') or not isinstance(seasons,list) or not seasons
                    or len(seasons)>1001 or any(type(n) is not int or not 0<=n<=1000 for n in seasons)
                    or len(set(seasons))!=len(seasons)):
                raise ValueError('Choose one or more valid seasons.')
            seasons=set(seasons)
            manifest=[r for r in manifest if r.get('season') in seasons]
            if {r['season'] for r in manifest}!=seasons:
                raise ValueError('Season selection changed. Preview again.')
        manifest=[{k:v for k,v in row.items() if k!='season'} for row in manifest]
        if not manifest:raise ValueError('No matched files were found for removal.')
        for row in manifest:
            path=self.safe(self.root/row['path'])
            if fingerprint(path)!=row['fingerprint']:raise ServiceError('A file changed after preview. Preview again; nothing was removed.')
        # Commit durable monitoring suppression before unlinking; never erase taste/history.
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            self.authorize(principal,item)
            lease=self.db.execute("SELECT value FROM engine_setting WHERE key='worker-lease'").fetchone()
            if lease and float(lease[0])>time.time():raise ServiceError('Background work is finishing. Try removal again shortly.')
            if self.active(identity,item):raise ServiceError('This title has an active download or import. Wait for it to finish.')
            if self.db.execute('SELECT state FROM media_removal_plan WHERE id=?',(plan_id,)).fetchone()[0]!='preview':raise ValueError('This removal was already started.')
            if seasons is None:self.db.execute('INSERT INTO media_retirement VALUES(?,?,?,?) ON CONFLICT(ref) DO UPDATE SET actor_id=excluded.actor_id,created=excluded.created',(item['ref'],identity,principal.id,time.time()))
            changed=self.db.execute("UPDATE media_removal_plan SET state='executing' WHERE id=? AND state='preview'",(plan_id,)).rowcount
            if changed!=1:raise ValueError('This removal was already started.')
            ids=self.catalog_ids(identity,item);slots=','.join('?' for _ in ids)
            if seasons is not None:
                pause_seasons(self.db,ids,seasons)
            else:
                self.db.execute("UPDATE acquisition_job SET state='removed',message='Removed from library by an administrator. Automatic acquisition is off.',progress=0 WHERE catalog_id IN ("+slots+") AND detached=0",ids)
                self.db.execute('DELETE FROM release_selection WHERE job_id IN (SELECT id FROM acquisition_job WHERE catalog_id IN ('+slots+'))',ids)
        removed=0;unlinked={};batch=None
        try:
            if days:
                batch=recycle.stage(principal,identity,item,manifest,days)
                removed=len(manifest)
            for row in ([] if days else manifest):
                self.authorize(principal,item)
                self.safe(self.root/row['path'])
                expected=row['fingerprint'];inode=tuple(expected[:2]);count=unlinked.get(inode,0)
                if count:
                    current=fingerprint(self.root/row['path'])
                    if current[:4]!=expected[:4] or current[5]!=expected[5]-count:raise ServiceError('A shared file changed during removal.')
                    expected=current
                with self.db:
                    self.db.execute('BEGIN IMMEDIATE')
                    def authorize_delete():
                        self.authorize(principal,item)
                        if recycle.policy()['retentionDays']!=days:raise ServiceError('Retention changed. Preview again before removing any remaining files.')
                    authorize_delete()
                    self.unlink_verified(self.root,row['path'],expected,check=authorize_delete)
                removed+=1;unlinked[inode]=count+1
            with self.db:self.db.execute("UPDATE media_removal_plan SET state='complete' WHERE id=?",(plan_id,))
        except (OSError,ServiceError,PermissionError):
            with self.db:self.db.execute("UPDATE media_removal_plan SET state='partial' WHERE id=?",(plan_id,))
            scope='these seasons' if seasons is not None else 'this title'
            raise ServiceError(f'{removed} files removed before a file or permission changed. Monitoring remains off for {scope}. Preview again to review the remaining files.') from None
        finally:
            # Empty directories only. Category folders and mount roots always remain.
            keep={self.root,*self.approved}
            if self.db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folder'").fetchone():
                keep.update(Path(row[0]).resolve() for row in self.db.execute('SELECT path FROM library_folder'))
            for row in manifest:
                parent=(self.root/row['path']).parent
                while parent not in keep and parent.is_relative_to(self.root):
                    from storiesonhand_core.profiles import scan_only_path
                    if scan_only_path(self.db,parent):break
                    try:parent.rmdir()
                    except OSError:break
                    parent=parent.parent
        if seasons is not None:
            return {'ok':True,'removedFiles':removed,'recycleId':batch,'retentionDays':days,'historyPreserved':True,
                    'removedSeasons':sorted(seasons),'monitoringPaused':False,
                    'message':f'{removed} files '+('moved to the recycle bin.' if days else 'permanently deleted.')+
                    ' Monitoring stopped for the selected seasons. Other seasons and requests were kept.'}
        return {'ok':True,'removedFiles':removed,'recycleId':batch,'retentionDays':days,'historyPreserved':True,'monitoringPaused':True,
                'message':('Library files moved to the recycle bin for '+str(days)+' days. ' if days else 'Library files permanently deleted. ')+'History and recommendations were kept. Automatic acquisition is off for this title.'}
