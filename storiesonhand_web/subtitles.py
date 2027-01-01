"""Native subtitle queue: verified video identities, bounded work, no overwrites."""
from collections import deque
from contextlib import closing, contextmanager
from pathlib import Path
import hashlib
import json
import os
import re
import secrets
import sqlite3
import stat
import subprocess
import tempfile
import threading
import time

from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from .subtitle_languages import subtitle_language,sidecar_codes
from storiesonhand_core.library import Principal
from .library_removal import LibraryRemoval, fingerprint, retired
from storiesonhand_core.languages import caption_traits
from .services import ServiceError
from .subtitle_providers import SubtitleProviders, SubtitleProviderError, MAX_FILE, movie_hash, match_evidence
from .video_library_actions import VideoLibraryActions

SCHEMA='''CREATE TABLE IF NOT EXISTS subtitle_job(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
 media TEXT NOT NULL,identity TEXT NOT NULL,policy TEXT NOT NULL,signature TEXT NOT NULL,
 state TEXT NOT NULL,message TEXT NOT NULL,candidates TEXT NOT NULL DEFAULT '[]',
 selected TEXT,attempts INTEGER NOT NULL DEFAULT 0,due REAL NOT NULL,updated REAL NOT NULL,
 UNIQUE(catalog_id,media,policy));
 CREATE TABLE IF NOT EXISTS subtitle_title_policy(catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE, policy TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS subtitle_exclusion(
 job_id TEXT NOT NULL REFERENCES subtitle_job(id) ON DELETE CASCADE,provider TEXT NOT NULL,file_id TEXT NOT NULL,
 PRIMARY KEY(job_id,provider,file_id));
 CREATE TABLE IF NOT EXISTS subtitle_transition(
 seq INTEGER PRIMARY KEY, job_id TEXT NOT NULL REFERENCES subtitle_job(id) ON DELETE CASCADE,
 state TEXT NOT NULL, changed REAL NOT NULL);
 CREATE INDEX IF NOT EXISTS subtitle_timeline ON subtitle_transition(job_id,seq);
 CREATE TRIGGER IF NOT EXISTS subtitle_created AFTER INSERT ON subtitle_job BEGIN
   INSERT INTO subtitle_transition(job_id,state,changed) VALUES(NEW.id,NEW.state,NEW.updated);
 END;
 CREATE TRIGGER IF NOT EXISTS subtitle_changed AFTER UPDATE OF state ON subtitle_job
 WHEN OLD.state<>NEW.state BEGIN
   INSERT INTO subtitle_transition(job_id,state,changed)
     SELECT OLD.id,OLD.state,OLD.updated WHERE NOT EXISTS
       (SELECT 1 FROM subtitle_transition WHERE job_id=OLD.id);
   INSERT INTO subtitle_transition(job_id,state,changed) VALUES(NEW.id,NEW.state,NEW.updated);
   DELETE FROM subtitle_transition WHERE job_id=NEW.id AND seq<=(
     SELECT seq FROM subtitle_transition WHERE job_id=NEW.id ORDER BY seq DESC LIMIT 1 OFFSET 20);
 END;
 CREATE INDEX IF NOT EXISTS subtitle_due ON subtitle_job(state,due);
 CREATE TABLE IF NOT EXISTS subtitle_preview(job_id TEXT PRIMARY KEY,identity TEXT NOT NULL,signature TEXT NOT NULL,
 content BLOB NOT NULL,before_sample TEXT NOT NULL,after_sample TEXT NOT NULL,expires REAL NOT NULL);'''
DEFAULTS={'enabled':False,'languages':['en'],'hearing':'any','forced':False}
VIDEO_SUFFIXES={'.mkv','.mp4','.m4v','.avi','.mov','.webm'}
EMBEDDED_AVAILABLE='A matching non-commentary subtitle is embedded in the video.'
SIDECAR_AVAILABLE='An existing subtitle was kept.'
SIDECAR_EXTENSIONS={'.srt','.vtt','.ass','.ssa','.sub'}
SIDECAR_SCAN_LIMIT=4096


def acquisition_enabled(db):
    row=db.execute("SELECT value FROM engine_setting WHERE key='enabled'").fetchone()
    return bool(row and row[0]=='true')


def administrator(db,principal):
    if not principal.is_admin:raise PermissionError()
    row=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
    if not row or not row[0] or row[1] or row[2] is not None:raise PermissionError()


@contextmanager
def video_parent(root,relative):
    """Anchor all video reads and new sidecar writes to the same checked directory."""
    parts=Path(relative).parts
    if not parts or Path(relative).is_absolute() or any(p in ('..','.') for p in parts):raise ServiceError('Invalid subtitle video path.')
    if os.open in os.supports_dir_fd:
        fd=os.open(root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
        try:
            for component in parts[:-1]:
                child=os.open(component,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=fd);os.close(fd);fd=child
            yield fd,parts[-1]
        finally:os.close(fd)
    else:
        current=Path(root)
        for component in parts:
            current=current/component
            if current.is_symlink():raise ServiceError('Symbolic library paths cannot receive subtitle files.')
        yield None,parts[-1]


class Subtitles:
    def __init__(self,engine):
        self.engine=engine;self.providers=SubtitleProviders(engine.config);self.stop=threading.Event();self.wake=threading.Event();self.lock=threading.Lock();self.thread=None;self.start_lock=threading.Lock()
        self.scan_queue=deque();self.offsets={};self.next_scan=0
        self._last_probe=(None,None)
        with closing(engine.connection()) as db,db:
            db.executescript(SCHEMA)

    @staticmethod
    def excluded(db, job_id):
        return {(row[0], row[1]) for row in db.execute(
            'SELECT provider,file_id FROM subtitle_exclusion WHERE job_id=?', (job_id,))}

    @staticmethod
    def release_key(candidate):
        return candidate['provider'], str(candidate['fileId'])

    @staticmethod
    def record_choice(db, job_id, action):
        # The worker trigger only records state changes. A skip can leave a job in review.
        db.execute('''INSERT INTO subtitle_transition(job_id,state,changed)
                      SELECT id,state,updated FROM subtitle_job WHERE id=? AND NOT EXISTS
                      (SELECT 1 FROM subtitle_transition WHERE job_id=?)''',(job_id,job_id))
        db.execute('INSERT INTO subtitle_transition(job_id,state,changed) VALUES(?,?,?)',
                   (job_id,action,time.time()))
        db.execute('''DELETE FROM subtitle_transition WHERE job_id=? AND seq<=(
                      SELECT seq FROM subtitle_transition WHERE job_id=? ORDER BY seq DESC LIMIT 1 OFFSET 20)''',
                   (job_id,job_id))

    def exclude(self, db, row, choice):
        if row['state'] not in ('review','failed') or time.time()-row['updated']>3600:
            raise ValueError('Search again before skipping a subtitle release.')
        candidates=json.loads(row['candidates'])
        target=next((v for v in candidates if v['id']==choice),None)
        if target is None:
            raise ValueError('Choose a subtitle from the current search results.')
        provider,file_id=self.release_key(target)
        excluded=self.excluded(db,row['id'])
        if len(excluded)>=100:
            raise ValueError('This search already skips 100 releases. Restore the skipped releases to start over.')
        db.execute('INSERT OR IGNORE INTO subtitle_exclusion VALUES(?,?,?)',(row['id'],provider,file_id))
        excluded.add((provider,file_id))
        remaining=[v for v in candidates if self.release_key(v) not in excluded]
        # Rotating the scan identity also invalidates an older worker snapshot.
        media=json.loads(row['identity'])
        media['scan']=secrets.token_hex(12)
        media.pop('timing',None)
        media.pop('timingConfirmed',None)
        db.execute('DELETE FROM subtitle_preview WHERE job_id=?',(row['id'],))
        message='Release skipped. Choose another subtitle.' if remaining else 'All matching releases were skipped. A later search is scheduled.'
        if not remaining:self.record_choice(db,row['id'],'release skipped')
        # Keep the original choice expiry while other results are still selectable.
        db.execute('UPDATE subtitle_job SET identity=?,state=?,message=?,selected=NULL,candidates=?,due=?,updated=? WHERE id=?',
                   (json.dumps(media),'review' if remaining else 'missing',message,json.dumps(remaining),time.time()+21600,row['updated'] if remaining else time.time(),row['id']))
        if remaining:self.record_choice(db,row['id'],'release skipped')

    def settings(self,db,catalog_id=None,path=None):
        if catalog_id is not None:
            override = db.execute('SELECT policy FROM subtitle_title_policy WHERE catalog_id=?', (catalog_id,)).fetchone()
            if override:
                return json.loads(override[0])
        row=db.execute("SELECT value FROM engine_setting WHERE key='subtitle-policy'").fetchone()
        settings=dict(DEFAULTS,**(json.loads(row[0]) if row else {}))
        if path is not None and catalog_id is not None and self.has_folders(db):
            folders=[]
            for folder_id,location in db.execute(
                'SELECT f.id,f.path FROM library_folder f JOIN catalog c ON c.kind=f.kind WHERE c.id=?',
                (catalog_id,)):
                root=Path(location).resolve()
                if Path(path).is_relative_to(root):folders.append((len(root.parts),folder_id))
            if folders:
                values=[r[0] for r in db.execute(
                    'SELECT language FROM subtitle_folder_language WHERE folder_id=? ORDER BY ordinal',
                    (max(folders)[1],))]
                if values:settings['languages']=values
        return settings

    @staticmethod
    def has_folders(db):
        return bool(db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folder'").fetchone())

    def folder_profiles(self,db):
        if not self.has_folders(db):return []
        return [{'id':folder_id,'name':name,'kind':kind,'languages':[r[0] for r in db.execute(
            'SELECT language FROM subtitle_folder_language WHERE folder_id=? ORDER BY ordinal',(folder_id,))]}
            for folder_id,name,kind in db.execute(
                "SELECT id,name,kind FROM library_folder WHERE kind IN ('movie','tv','anime') ORDER BY name,id")]

    def save_folder(self,db,principal,folder_id,languages):
        administrator(db,principal)
        if not self.has_folders(db):raise ValueError('Add a video library folder first.')
        supported=self.providers.language_catalog.supported()
        if (not isinstance(languages,list) or len(languages)>5 or
                any(not isinstance(code,str) or code not in supported or
                    not re.fullmatch(r'[a-z]{2,3}(?:-[a-z]{2,3})?',code) for code in languages)):
            raise ValueError('Choose up to five supported subtitle languages.')
        with db:
            db.execute('BEGIN IMMEDIATE');administrator(db,principal)
            if not db.execute("SELECT 1 FROM library_folder WHERE id=? AND kind IN ('movie','tv','anime')",(folder_id,)).fetchone():
                raise ValueError('Choose an existing video library folder.')
            db.execute('DELETE FROM subtitle_folder_language WHERE folder_id=?',(folder_id,))
            db.executemany('INSERT INTO subtitle_folder_language VALUES(?,?,?)',
                           [(folder_id,code,n) for n,code in enumerate(dict.fromkeys(languages))])
        self.wake.set()
        return self.folder_profiles(db)


    @staticmethod
    def title_for_admin(db,principal,catalog_id):
        """Local, current access check, safe to repeat inside a final write transaction."""
        administrator(db,principal)
        row=db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
        if not row:raise ValueError('Choose an existing title.')
        item=json.loads(row[0])
        policies=ContentPolicies(db)
        if not policies.permits(policies.get(principal.id),item):raise PermissionError()
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone():
            if db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(item.get('ref',''),)).fetchone():raise PermissionError()
        if item['kind'] not in ('movie','tv','anime'):raise ValueError('Choose a movie or show.')
        return item

    def save(self,db,principal,body,catalog_id=None):
        administrator(db,principal)
        optional={'skipMatchingAudio','bothTracks'}|({'upgradeDays'} if catalog_id is None else set())
        if not isinstance(body,dict) or set(body)-optional!=set(DEFAULTS) or type(body.get('skipMatchingAudio',False)) is not bool or type(body['enabled']) is not bool or type(body['forced']) is not bool or body['hearing'] not in ('any','prefer','exclude'):
            raise ValueError('Check the subtitle preferences.')
        days=body.get('upgradeDays',self.settings(db).get('upgradeDays',0)) if catalog_id is None else 0
        if type(days) is not int or not 0<=days<=30:
            raise ValueError('Choose 0 to 30 days for verified subtitle upgrades.')
        supported=set(self.providers.language_catalog.supported())|set(self.settings(db,catalog_id)['languages'])
        if not isinstance(body['languages'],list) or not 1<=len(body['languages'])<=5 or any(not isinstance(v,str) or v not in supported or not re.fullmatch(r'[a-z]{2,3}(?:-[a-z]{2,3})?',v) for v in body['languages']):raise ValueError('Choose one to five subtitle languages.')
        value=dict(body,languages=list(dict.fromkeys(body['languages'])))
        if type(value.get('bothTracks',False)) is not bool or value.get('bothTracks') and value['forced']:
            raise ValueError('Choose full, forced only or both subtitle tracks.')
        if not value.get('bothTracks'):value.pop('bothTracks',None)
        if not value.get('skipMatchingAudio'):
            value.pop('skipMatchingAudio',None)
        if days:value['upgradeDays']=days
        else:value.pop('upgradeDays',None)
        with db:
            db.execute('BEGIN IMMEDIATE');administrator(db,principal)
            if catalog_id is not None:
                self.title_for_admin(db,principal,catalog_id)
                db.execute('INSERT INTO subtitle_title_policy VALUES(?,?) ON CONFLICT(catalog_id) DO UPDATE SET policy=excluded.policy',
                           (catalog_id, json.dumps(value)))
            else:
                db.execute("INSERT INTO engine_setting VALUES('subtitle-policy',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",(json.dumps(value),))
        self.wake.set();self.start();return value

    def signature(self,db,catalog_id=None,path=None):
        cfg=self.engine.config
        data=[self.settings(db,catalog_id,path),cfg.get('engine',{}),cfg.get('services',{}).get('opensubtitles',{}),cfg.get('services',{}).get('subdl',{}),cfg.get('services',{}).get('gestdown',{})]
        # Global automation is a master switch even for titles with an enabled override.
        # Keep the existing signature for inherited policies and already queued work.
        if catalog_id is not None and data[0]['enabled'] and not self.settings(db)['enabled']:
            data.append('server-automation-paused')
        return hashlib.sha256(json.dumps(data,sort_keys=True,default=str).encode()).hexdigest()

    def authorize(self,db,row,*,guard=None,actions=None):
        if self.stop.is_set() or self.engine.stop.is_set():raise ServiceError('The application is restarting. Subtitle work will retry on the active server.')
        principal=Principal(row['actor_id'],is_admin=True);administrator(db,principal)
        if not acquisition_enabled(db):raise ServiceError('Acquisition is paused. Resume it before downloading subtitles.')
        catalog=db.execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()
        if not catalog:raise PermissionError()
        item=json.loads(catalog[0]);policies=ContentPolicies(db)
        if not policies.permits(policies.get(principal.id),item) or retired(db,item.get('ref','')):raise PermissionError()
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute("SELECT 1 FROM blocked_title WHERE ref=?",(item.get('ref'),)).fetchone():raise PermissionError()
        if self.engine.video_operation_busy(db,row['catalog_id']):raise ServiceError('A library file operation is active. Subtitle work will retry later.')
        if db.execute("SELECT 1 FROM acquisition_job WHERE catalog_id=? AND detached=0 AND state IN ('submitting','uncertain','downloading','importing')",(row['catalog_id'],)).fetchone():raise ServiceError('Wait for this title’s active import to finish.')
        live=db.execute('SELECT identity,signature,state FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()
        if not live or live['identity']!=row['identity'] or live['signature']!=row['signature'] or live['state'] in ('cancelled','blocked','available','preview'):raise ServiceError('This subtitle job changed. No further work was authorized.')
        identity=json.loads(row['identity']);guard=guard or LibraryRemoval(self.engine.config,db,self.engine.inventory)
        path=guard.safe(guard.root/row['media'])
        if row['signature']!=self.signature(db,row['catalog_id'],path):raise ServiceError('Subtitle preferences or connections changed. Scan this title again.')
        # _path checks every parent component and the current approved write roots.
        (actions or VideoLibraryActions(self.engine,db))._path(row['media'])
        if fingerprint(path)!=identity['fingerprint']:raise ServiceError('The video changed. Scan this title again before adding subtitles.')
        folders=[Path(r[0]).resolve() for r in db.execute('SELECT path FROM library_folder WHERE kind=?',(item['kind'],))]
        if not any(path.is_relative_to(folder) for folder in folders):raise ServiceError('The video is outside this title’s configured library folders.')
        if json.loads(row['policy']).get('automaticUpgrade'):
            master=self.settings(db)
            if (not master['enabled'] or not self.settings(db,row['catalog_id'],path)['enabled']
                    or not self.recent_baseline(identity.get('subtitleBaseline'),master.get('upgradeDays',0))):
                raise ServiceError('Verified subtitle upgrades are disabled or this subtitle is outside the review window.')
        return item,path,guard

    @staticmethod
    def target(path,policy,candidate=None):
        return path.with_name(path.stem+'.'+policy['language']+('.forced' if policy['forced'] else '')+('.sdh' if candidate and candidate.get('hearingImpaired') else '')+'.srt')

    @staticmethod
    def recent_baseline(baseline,days):
        if not isinstance(baseline,dict) or not days:return False
        stamp=baseline.get('saved')
        return type(stamp) in (int,float) and 0<=time.time()-stamp<=days*86400

    @classmethod
    def verified_target(cls,path,policy,baseline):
        target=cls.target(path,policy,baseline)
        return target.with_name(target.stem+'.verified'+target.suffix)

    @staticmethod
    def can_improve(baseline):
        # Legacy managed subtitles predate stored scores and were exact matches.
        score=baseline.get('matchScore',80)
        return type(score) is int and 0<=score<100

    def check_upgrade_target(self,path,policy,baseline,parent):
        self.verify_baseline(path,policy,baseline,parent)
        target=self.verified_target(path,policy,baseline)
        try:
            if parent is not None:os.stat(target.name,dir_fd=parent,follow_symlinks=False)
            else:target.lstat()
        except FileNotFoundError:return True
        return False

    def verify_baseline(self,path,policy,baseline,parent=None):
        original=self.target(path,policy,baseline)
        source=original.name if parent is not None else original
        options={'dir_fd':parent} if parent is not None else {}
        try:
            if parent is None and original.is_symlink():raise OSError()
            fd=os.open(source,os.O_RDONLY|getattr(os,'O_NOFOLLOW',0)|getattr(os,'O_NONBLOCK',0),**options)
            with os.fdopen(fd,'rb') as stream:
                info=os.fstat(stream.fileno())
                if not stat.S_ISREG(info.st_mode) or not 0<info.st_size<=MAX_FILE:raise OSError()
                digest=hashlib.sha256(stream.read(MAX_FILE+1)).hexdigest()
            if digest!=baseline.get('sha256'):raise OSError()
        except OSError:
            raise ServiceError('The managed subtitle is missing or has been edited. No upgrade was saved.') from None

    @staticmethod
    def existing_sidecar(path,policy):
        codes=sidecar_codes(policy['language'])
        flags=[('.forced' if policy['forced'] else '')+extra for extra in ['',*(['.sdh','.hi'] if policy['hearing']!='exclude' else [])]]
        for code in codes:
            for flag in flags:
                for ext in SIDECAR_EXTENSIONS:
                    try:entry=path.with_name(path.stem+'.'+code+flag+ext).lstat()
                    except FileNotFoundError:continue
                    if stat.S_ISREG(entry.st_mode) and entry.st_size:return True
        # Other managers can put flags in a different order or capitalize them.
        # Keep the title stem exact on case-sensitive filesystems.
        prefix=path.stem+'.'
        with os.scandir(path.parent) as entries:
            for index,entry in enumerate(entries,1):
                if index>SIDECAR_SCAN_LIMIT:
                    raise ServiceError('There are too many entries to verify existing subtitles here. Existing files were kept.')
                if not entry.name.startswith(prefix):continue
                stem,ext=os.path.splitext(entry.name[len(prefix):].casefold())
                if ext not in SIDECAR_EXTENSIONS:continue
                # Managers may write .forced.eng or .sdh.en.forced.
                # 'hi' in first position is Hindi, never infer an HI flag
                # from it. Require one explicit language and reject mixtures.
                markers=stem.split('.')
                position=next((i for i,m in enumerate(markers)
                               if m not in ('forced','sdh','cc','default')),None)
                if position is None:continue
                code=markers.pop(position)
                if code not in codes or ('forced' in markers)!=policy['forced']:continue
                if policy['hearing']=='exclude' and {'sdh','hi','cc'}.intersection(markers):continue
                if any(marker not in ('forced','sdh','hi','cc','default','verified')
                       and not re.fullmatch(r'alternate-[a-f0-9]{12}',marker) for marker in markers):continue
                try:info=entry.stat(follow_symlinks=False)
                except FileNotFoundError:continue
                if stat.S_ISREG(info.st_mode) and info.st_size:return True
        return False

    def scan(self,db,principal,catalog_id,*,offset=0,automatic=False,upgrade=False):
        administrator(db,principal)
        if type(offset) is not int or not 0<=offset<=100000:raise ValueError('Choose a valid subtitle scan page.')
        row=db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
        if not row:raise ValueError('Choose an existing title.')
        item=json.loads(row[0])
        if item['kind'] not in ('movie','tv','anime'):raise ValueError('Choose a movie or show for subtitles.')
        LibraryRemoval(self.engine.config,db,self.engine.inventory).authorize(principal,item)
        settings=self.settings(db,catalog_id)
        if automatic and (not settings['enabled'] or not self.settings(db)['enabled']):
            return {'queued':0, 'existing':0, 'hasMore':False, 'nextOffset':0}
        actions=VideoLibraryActions(self.engine,db)
        contexts=sorted(actions._contexts(catalog_id,item).items())
        queued=existing=0
        for value,(checked,job) in contexts[offset:offset+20]:
            path=Path(value)
            if path.suffix.casefold() not in VIDEO_SUFFIXES:continue
            path=actions.guard.safe(path);relative=str(path.relative_to(actions.root));actions._path(relative)
            settings=self.settings(db,catalog_id,path);signature=self.signature(db,catalog_id,path)
            identity={key:item[key] for key in ('imdbId','tvdbId') if key in item}
            if item.get('provider')=='tmdb' and str(item.get('providerId','')).isdigit():identity['tmdbId']=int(item['providerId'])
            unit=json.loads(job.get('unit','{}'))
            if item['kind']!='movie':
                if type(unit.get('episode')) is not int or type(unit.get('season')) is not int:continue
                # Current providers identify a single episode. A subtitle for its first
                # episode alone cannot establish timing across an entire combined file.
                if unit.get('episodeEnd') is not None:continue
                identity.update(season=unit['season'],episode=unit['episode'])
            identity.update(fingerprint=fingerprint(path),release=path.stem,probeBatch=secrets.token_hex(12))
            if job.get('selected_release'):
                release=db.execute('SELECT payload FROM acquisition_release WHERE id=?',(job['selected_release'],)).fetchone()
                if release:identity['release']=str(json.loads(release[0]).get('title') or path.stem)[:500]
            modes=(False,True) if settings.get('bothTracks') else (settings['forced'],)
            for language,forced in ((lang,mode) for lang in settings['languages'] for mode in modes):
                job_identity=dict(identity)
                policy={'language':language,'hearing':settings['hearing'],'forced':forced}
                has_sidecar=self.existing_sidecar(path,policy)
                if upgrade:
                    if automatic or not has_sidecar:continue
                    policy['upgrade']=True
                elif has_sidecar:
                    existing+=1
                    days=self.settings(db).get('upgradeDays',0)
                    if not automatic or not days:continue
                    normal=db.execute("SELECT identity FROM subtitle_job WHERE catalog_id=? AND media=? AND policy=? AND state='available'",
                                      (catalog_id,relative,json.dumps(policy,sort_keys=True))).fetchone()
                    if not normal:continue
                    known=json.loads(normal['identity']);baseline=known.get('managedSubtitle')
                    if known.get('fingerprint')!=identity['fingerprint'] or not self.recent_baseline(baseline,days):continue
                    if not self.can_improve(baseline):continue
                    policy.update(upgrade=True,automaticUpgrade=True)
                    job_identity['subtitleBaseline']=baseline
                payload=json.dumps(policy,sort_keys=True)
                previous=db.execute('SELECT identity,signature,state,message FROM subtitle_job WHERE catalog_id=? AND media=? AND policy=?',(catalog_id,relative,payload)).fetchone()
                if automatic and previous and previous['signature']==signature and json.loads(previous['identity'])['fingerprint']==identity['fingerprint']:
                    # A sidecar can disappear without the video changing. Keep
                    # the no-rescan behavior for embedded tracks, paused work,
                    # manually skipped matches and jobs with their own retries.
                    if policy.get('automaticUpgrade'):
                        if json.loads(previous['identity']).get('subtitleBaseline')==job_identity['subtitleBaseline']:continue
                    elif previous['state']!='available' or previous['message']==EMBEDDED_AVAILABLE:continue
                job_identity['scan']=secrets.token_hex(12)
                administrator(db,principal)
                if signature!=self.signature(db,catalog_id,path):raise ServiceError('Subtitle preferences changed during the scan. Retry this title.')
                with db:
                    if db.execute("SELECT count(*) FROM subtitle_job WHERE state IN ('queued','searching','downloading')").fetchone()[0]>=500:raise ServiceError('The subtitle queue is full. Let current work finish before scanning more titles.')
                    # A replacement encode at the same library path has different
                    # timing. Reconsider previously skipped releases for that file.
                    db.execute("""DELETE FROM subtitle_exclusion WHERE job_id IN (
                        SELECT id FROM subtitle_job WHERE catalog_id=? AND media=? AND policy=?
                        AND json_extract(identity,'$.fingerprint') IS NOT json(?))""",
                        (catalog_id,relative,payload,json.dumps(identity['fingerprint'])))
                    db.execute('''INSERT INTO subtitle_job(id,actor_id,catalog_id,media,identity,policy,signature,state,message,due,updated)
                        VALUES(?,?,?,?,?,?,?,'queued','Waiting to search for subtitles.',?,?)
                        ON CONFLICT(catalog_id,media,policy) DO UPDATE SET actor_id=excluded.actor_id,identity=excluded.identity,signature=excluded.signature,state='queued',message=excluded.message,candidates='[]',selected=NULL,attempts=0,due=excluded.due,updated=excluded.updated''',
                        (secrets.token_hex(16),principal.id,catalog_id,relative,json.dumps(job_identity),payload,signature,time.time(),time.time()))
                    queued+=1
        self.wake.set();self.start()
        return {'queued':queued,'existing':existing,'hasMore':len(contexts)>offset+20,'nextOffset':offset+20}

    def identity(self,db,row,path):
        identity=json.loads(row['identity'])
        with video_parent(LibraryRemoval(self.engine.config,db,self.engine.inventory).root,row['media']) as (parent,name):
            fd=os.open(name if parent is not None else path,os.O_RDONLY|getattr(os,'O_NOFOLLOW',0),**({'dir_fd':parent} if parent is not None else {}))
            with os.fdopen(fd,'rb') as stream:
                st=os.fstat(stream.fileno())
                observed=[st.st_dev,st.st_ino,st.st_size,st.st_mtime_ns,st.st_ctime_ns,st.st_nlink]
                # Windows exposes differing ctime semantics through path and handle
                # APIs. Device/inode/size/mtime/link count must still match exactly.
                indices=(0,1,2,3,5) if os.name=='nt' else range(6)
                if not stat.S_ISREG(st.st_mode) or any(observed[i]!=identity['fingerprint'][i] for i in indices):raise ServiceError('The video changed before its subtitle identity could be checked.')
                identity['hash']=movie_hash(stream,identity['fingerprint'][2])
                # Consecutive language and forced jobs from this scan can
                # share stream metadata. Never cache authorization or paths
                # across a rescan, and keep checking the open file each time.
                batch=identity.get('probeBatch')
                key=(batch,str(path),tuple(observed))
                previous,tracks=self._last_probe
                if not batch or previous!=key:
                    tracks=self.embedded(stream,path)
                    if batch:self._last_probe=(key,tracks)
                identity['embedded']=[dict(track) for track in tracks]
        self.authorize(db,row)
        if identity.get('tmdbId') and not identity.get('imdbId') and not identity.get('tvdbId'):
            item=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(row['catalog_id'],)).fetchone()[0])
            kind='movie' if item['kind']=='movie' else 'tv'
            details=self.engine.catalog.cached(('subtitle-ids',kind,identity['tmdbId']),lambda:self.engine.catalog.tmdb(f'{kind}/{identity["tmdbId"]}/external_ids'),ttl=86400)
            if details.get('id')!=identity['tmdbId']:raise ServiceError('The catalog returned a different title identity.')
            if isinstance(details.get('imdb_id'),str) and re.fullmatch(r'tt\d{5,12}',details['imdb_id']):identity['imdbId']=details['imdb_id']
            if type(details.get('tvdb_id')) is int and details['tvdb_id']>0:identity['tvdbId']=details['tvdb_id']
        return identity

    @staticmethod
    def embedded(stream,path):
        """Probe local streams once in background; network demuxers stay disabled."""
        inherited={'pass_fds':(stream.fileno(),)} if os.name=='posix' else {}
        source='/proc/self/fd/'+str(stream.fileno()) if os.name=='posix' else str(path)
        with tempfile.TemporaryFile() as output:
            try:
                result=subprocess.run(['ffprobe','-v','error','-protocol_whitelist','file','-format_whitelist','mov,matroska,webm,avi',
                    '-probesize','1000000','-analyzeduration','1000000',
                    '-show_entries','stream=codec_type:stream_tags=language,title:stream_disposition=forced,hearing_impaired,comment,visual_impaired','-of','json',source],
                    stdout=output,stderr=subprocess.DEVNULL,timeout=15,**inherited)
                output.seek(0);raw=output.read(200001)
                if result.returncode or len(raw)>200000:raise ValueError()
                rows=json.loads(raw).get('streams',[])
                tracks=[]
                for row in rows[:100]:
                    kind=row.get('codec_type')
                    flags=row.get('disposition',{})
                    if kind not in ('audio','subtitle') or flags.get('comment'):continue
                    if kind=='subtitle':
                        track=caption_traits(row,subtitle_language)
                        if not track.pop('commentary'):tracks.append(dict(kind=kind,**track))
                        continue
                    if kind=='audio' and flags.get('visual_impaired'):continue
                    tracks.append(dict(kind=kind,language=subtitle_language(row.get('tags',{}).get('language')),
                                       forced=bool(flags.get('forced')),hearingImpaired=bool(flags.get('hearing_impaired'))))
                return tracks
            except (OSError,subprocess.TimeoutExpired,ValueError,TypeError):
                raise ServiceError('The video’s embedded subtitles could not be checked. Verify ffprobe and the file, then retry.') from None

    def publish(self,db,row,candidate,content):
        actions=VideoLibraryActions(self.engine,db)
        with self.engine.video_library_lock,actions._exclusive():
            item,path,guard=self.authorize(db,row);policy=json.loads(row['policy']);target=self.target(path,policy,candidate)
            upgrade=policy.get('upgrade',False)
            automatic=policy.get('automaticUpgrade',False)
            media=json.loads(row['identity'])
            if upgrade:
                if not automatic and media.get('timingConfirmed') is not True:
                    raise ServiceError('Review the alternate subtitle before saving it.')
                digest=hashlib.sha256(content).hexdigest()
                if automatic:
                    baseline=media['subtitleBaseline']
                    if not self.is_verified_upgrade(candidate,baseline) or row['selected']:
                        raise ServiceError('This alternate is not verified against the same video file and subtitle type.')
                    if digest==baseline['sha256']:
                        with video_parent(guard.root,row['media']) as (parent,_):
                            self.verify_baseline(path,policy,baseline,parent)
                        with db:db.execute("""UPDATE subtitle_job SET state='skipped',message=?,candidates='[]',updated=?
                            WHERE id=? AND identity=? AND state='downloading'""",
                            ('The verified release is identical to the existing subtitle.',time.time(),row['id'],row['identity']))
                        return
                    target=self.verified_target(path,policy,baseline)
                    media["verifiedMatchScore"]=match_evidence(candidate,media)["matchScore"]
                else:
                    target=target.with_name(target.stem+'.alternate-'+digest[:12]+target.suffix)
            with video_parent(guard.root,row['media']) as (parent,name):
                options={'dir_fd':parent} if parent is not None else {}
                target_name=target.name if parent is not None else target
                stage_name='.stories-subtitle-'+row['id']+'-'+secrets.token_hex(5)
                stage=stage_name if parent is not None else path.parent/stage_name
                fd=os.open(stage,os.O_WRONLY|os.O_CREAT|os.O_EXCL|getattr(os,'O_NOFOLLOW',0),0o640,**options);stage_stat=os.fstat(fd)
                try:
                    with os.fdopen(fd,'wb') as stream:
                        stream.write(content);stream.flush();os.fsync(stream.fileno());stage_stat=os.fstat(stream.fileno())
                    with db:
                        db.execute('BEGIN IMMEDIATE');self.authorize(db,row,guard=guard,actions=actions)
                        live=db.execute('SELECT state,signature,identity FROM subtitle_job WHERE id=?',(row['id'],)).fetchone()
                        if not live or live['state']!='downloading' or live['signature']!=row['signature'] or live['identity']!=row['identity']:raise ServiceError('The subtitle job changed. Its download was not published.')
                        if not acquisition_enabled(db):raise ServiceError('Automatic requests are paused. Existing files were kept.')
                        current_stage=os.stat(stage,follow_symlinks=False,**options)
                        if not stat.S_ISREG(current_stage.st_mode) or (current_stage.st_dev,current_stage.st_ino,current_stage.st_size,current_stage.st_mtime_ns)!=(stage_stat.st_dev,stage_stat.st_ino,stage_stat.st_size,stage_stat.st_mtime_ns):raise ServiceError('The temporary subtitle changed. No file was published.')
                        if not db.in_transaction:raise ServiceError('The subtitle publication lock was lost. Retry this job.')
                        if upgrade and not self.existing_sidecar(path,policy):
                            raise ServiceError('The original subtitle is no longer present. Scan this title again.')
                        if automatic:self.verify_baseline(path,policy,baseline,parent)
                        if not upgrade and self.existing_sidecar(path,policy):
                            db.execute("UPDATE subtitle_job SET state='available',message=?,candidates='[]',selected=NULL,updated=? WHERE id=? AND identity=?",(SIDECAR_AVAILABLE,time.time(),row['id'],row['identity']))
                            return
                        try:
                            if parent is not None:os.link(stage,target_name,src_dir_fd=parent,dst_dir_fd=parent,follow_symlinks=False)
                            else:os.link(stage,target_name)
                        except FileExistsError:raise ServiceError('A subtitle with this language already exists. It was kept.') from None
                        if not upgrade and not row['selected'] and candidate['exact'] and not candidate.get('hashMatch'):
                            media['managedSubtitle']={'sha256':hashlib.sha256(content).hexdigest(),
                                'hearingImpaired':bool(candidate.get('hearingImpaired')),'saved':time.time(),
                                'matchScore':match_evidence(candidate,media)['matchScore'],
                                'release':list(self.release_key(candidate))}
                        message=('File-hash-verified alternate saved. The original was kept.' if automatic else
                                 'Alternate subtitle saved. The original was kept.' if upgrade else 'Subtitle saved alongside its video.')
                        db.execute("UPDATE subtitle_job SET state='available',identity=?,message=?,candidates='[]',selected=NULL,updated=? WHERE id=? AND identity=?",
                                   (json.dumps(media),message,time.time(),row['id'],row['identity']))
                finally:
                    try:
                        current_stage=os.stat(stage,follow_symlinks=False,**options)
                        if (current_stage.st_dev,current_stage.st_ino)==(stage_stat.st_dev,stage_stat.st_ino):os.unlink(stage,**options)
                    except FileNotFoundError:pass

    @staticmethod
    def matches_track(candidate,policy):
        return (candidate.get('language')==policy['language']
                and candidate.get('forced') is policy['forced']
                and (policy['hearing']!='exclude' or candidate.get('hearingImpaired') is False))

    def is_verified_upgrade(self,candidate,baseline):
        return (candidate.get('exact') is True and candidate.get('hashMatch') is True
                and self.can_improve(baseline)
                and type(baseline.get('hearingImpaired')) is bool
                and candidate.get('hearingImpaired') is baseline['hearingImpaired']
                and list(self.release_key(candidate))!=baseline['release'])

    def download_exact(self,db,row,policy,choices):
        # Only automatic first-time searches may switch providers. Keep the
        # highest ranked exact file per provider and respect the longest backoff.
        tried=set()
        failure=None
        for choice in choices:
            provider=choice['provider']
            if provider in tried or choice.get('exact') is not True or not self.matches_track(choice,policy):
                continue
            if tried:
                self.authorize(db,row)
                live=db.execute('SELECT state,selected FROM subtitle_job WHERE id=? AND identity=? AND signature=?',
                                (row['id'],row['identity'],row['signature'])).fetchone()
                if not live or live['state']!='downloading' or live['selected']:
                    raise ServiceError('Subtitle work changed. Search again.')
                if self.release_key(choice) in self.excluded(db,row['id']):continue
            tried.add(provider)
            try:
                return choice,self.providers.download(choice)
            except SubtitleProviderError as error:
                if failure is None or error.retry_after>failure.retry_after:failure=error
                if len(tried)>=3:break
        if failure is not None:raise failure
        raise ServiceError('No exact subtitle match remains. Search again.')

    def process(self,db,row):
        try:
            item,path,guard=self.authorize(db,row);policy=json.loads(row['policy'])
            upgrade=policy.get("upgrade",False)
            automatic=policy.get('automaticUpgrade',False)
            if automatic:
                baseline=json.loads(row['identity'])['subtitleBaseline']
                with video_parent(guard.root,row['media']) as (parent,_):
                    if not self.can_improve(baseline) or not self.check_upgrade_target(path,policy,baseline,parent):
                        self.fail(db,row,'No upgrade needed or the alternate path is occupied. Existing files were kept.',86400,state='skipped')
                        return
            if not upgrade and self.existing_sidecar(path,policy):
                with db:db.execute("UPDATE subtitle_job SET state='available',message=?,updated=? WHERE id=? AND identity=?",(SIDECAR_AVAILABLE,time.time(),row['id'],row['identity']))
                return
            with db:db.execute("UPDATE subtitle_job SET state='searching',message='Searching subtitle providers.',updated=? WHERE id=? AND identity=?",(time.time(),row['id'],row['identity']))
            if row['selected']:
                candidate=next((v for v in json.loads(row['candidates']) if v['id']==row['selected']),None)
                if not candidate or self.release_key(candidate) in self.excluded(db,row['id']):raise ValueError('Search again before choosing this subtitle.')
            else:
                identity=self.identity(db,row,path);self.authorize(db,row)
                if automatic and not identity.get('hash'):
                    self.fail(db,row,'This file cannot be checked by hash. Its existing subtitle was kept.',86400,state='skipped')
                    return
                if (not upgrade and not policy['forced'] and policy['hearing']=='any' and
                        self.settings(db,row['catalog_id'],path).get('skipMatchingAudio') and
                        any(v.get('kind')=='audio' and v['language']==policy['language'] for v in identity['embedded'])):
                    with db:
                        db.execute("UPDATE subtitle_job SET state='skipped',message='Audio is already available in this language.',updated=? WHERE id=? AND identity=?",
                                   (time.time(),row['id'],row['identity']))
                    return
                if not upgrade and any(v.get('kind','subtitle')=='subtitle' and v['language']==policy['language'] and v['forced']==policy['forced'] and (policy['hearing']!='exclude' or not v['hearingImpaired']) for v in identity.get('embedded',[])):
                    with db:db.execute("UPDATE subtitle_job SET state='available',message=?,updated=? WHERE id=? AND identity=?",(EMBEDDED_AVAILABLE,time.time(),row['id'],row['identity']))
                    return
                candidates,partial=self.providers.search(identity,policy['language'],hearing=policy['hearing'],forced=policy['forced'])
                self.authorize(db,row)
                partial_delay=max(21600,partial) if partial else 0
                # Rank first, then skip excluded and duplicate provider files before
                # limiting what is saved. A skipped file should reveal the next match.
                seen=self.excluded(db,row['id'])
                choices=[]
                for candidate in candidates:
                    if not self.matches_track(candidate,policy):continue
                    key=self.release_key(candidate)
                    if key in seen:continue
                    seen.add(key)
                    choices.append(dict(candidate,id=secrets.token_hex(12)))
                    if len(choices)==100:break
                candidates=choices
                if automatic:
                    candidate=next((v for v in candidates if self.is_verified_upgrade(v,baseline)),None)
                    if candidate is None:
                        self.fail(db,row,'No better file-hash match yet. The original subtitle was kept.',partial_delay or 86400)
                        return
                else:
                    with db:db.execute('UPDATE subtitle_job SET candidates=?,updated=? WHERE id=? AND identity=?',(json.dumps(candidates),time.time(),row['id'],row['identity']))
                    candidate=next((v for v in candidates if v['exact']),None)
                if upgrade and not automatic or candidate is None:
                    message=('Choose and preview an alternate subtitle. The existing subtitle will stay in place.' if upgrade else 'Choose a release match; timing could not be verified automatically.') if candidates else 'No matching subtitles were found. A later search is scheduled.'
                    if upgrade and not candidates:message='No alternate subtitles were found. Search again when ready.'
                    if partial:message+=' One provider is temporarily unavailable.'
                    # Search first at 6 hours, then back off to at most a week
                    # for persistent misses. Partial outages respect provider
                    # cooldowns without inheriting the missed-search multiplier.
                    delay=partial_delay or min(604800,21600*2**min(5,max(0,row['attempts'])))
                    now=time.time()
                    with db:db.execute("UPDATE subtitle_job SET state=?,message=?,due=?,attempts=attempts+1,updated=? WHERE id=? AND identity=?",('review' if candidates or upgrade else 'missing',message,now+delay,now,row['id'],row['identity']))
                    return
            self.authorize(db,row)
            if automatic:
                with video_parent(guard.root,row['media']) as (parent,_):
                    if not self.check_upgrade_target(path,policy,baseline,parent):
                        self.fail(db,row,'The alternate path is occupied. Existing files were kept.',86400,state='skipped')
                        return
            with db:db.execute("UPDATE subtitle_job SET state='downloading',message='Downloading and checking subtitle timing.',updated=? WHERE id=? AND identity=?",(time.time(),row['id'],row['identity']))
            if not self.matches_track(candidate,policy):
                raise ServiceError('Subtitle language or track type changed. Search again.')
            timing=json.loads(row['identity']).get('timing')
            confirmed=json.loads(row['identity']).get('timingConfirmed') is True
            preview=db.execute('SELECT * FROM subtitle_preview WHERE job_id=?',(row['id'],)).fetchone() if timing else None
            if timing and confirmed:
                if not preview:raise ValueError('This timing preview is no longer cached. Request a new preview before saving.')
                if preview['identity']!=row['identity'] or preview['signature']!=row['signature'] or preview['expires']<time.time():raise ValueError('This timing preview expired. Search again before adjusting subtitles.')
                content=preview['content']
            else:
                if not row['selected'] and not timing and not upgrade and not automatic:
                    try:
                        candidate,content=self.download_exact(db,row,policy,candidates)
                    except SubtitleProviderError as error:
                        # Keep longer search cooldowns if the fallback file also fails.
                        if partial and partial>error.retry_after:
                            raise SubtitleProviderError(str(error),retry_after=partial) from error
                        raise
                else:
                    content=self.providers.download(candidate)
                if timing:
                    from .subtitle_timing import adjust,review_samples
                    adjusted=adjust(content,timing)
                    before_sample,after_sample=review_samples(content,adjusted)
                    actions=VideoLibraryActions(self.engine,db);guard=actions.guard
                    with db:
                        db.execute('BEGIN IMMEDIATE');self.authorize(db,row,guard=guard,actions=actions)
                        live=db.execute('SELECT selected,state FROM subtitle_job WHERE id=? AND identity=? AND signature=?',(row['id'],row['identity'],row['signature'])).fetchone()
                        if not db.in_transaction or not live or live['state']!='downloading' or live['selected']!=row['selected']:raise ServiceError('The subtitle preview changed. Request it again.')
                        db.execute('DELETE FROM subtitle_preview WHERE expires<?',(time.time(),))
                        if db.execute('SELECT count(*) FROM subtitle_preview').fetchone()[0]>=20:raise ServiceError('There are too many timing previews. Finish or cancel one first.')
                        db.execute('INSERT OR REPLACE INTO subtitle_preview VALUES(?,?,?,?,?,?,?)',(row['id'],row['identity'],row['signature'],adjusted,json.dumps(before_sample),json.dumps(after_sample),time.time()+900))
                        db.execute("UPDATE subtitle_job SET state='preview',message='Review your changes before saving the new subtitle.',updated=? WHERE id=? AND identity=?",(time.time(),row['id'],row['identity']))
                    return
            self.authorize(db,row);self.publish(db,row,candidate,content)
            with db:db.execute('DELETE FROM subtitle_preview WHERE job_id=?',(row['id'],))
        except PermissionError:
            self.fail(db,row,'Access changed. Subtitle work was stopped.',86400,state='blocked')
        except (ValueError,ServiceError) as error:
            self.fail(db,row,str(error),getattr(error,'retry_after',1800))
        except Exception as error:
            reference=self.engine.events.record('subtitle.failed',error,component='subtitles',action='subtitles')
            self.fail(db,row,'Subtitle work could not finish. Check administrator problems.'+(' Reference: '+reference if reference else ''),3600)

    @staticmethod
    def fail(db,row,message,delay,*,state='failed'):
        with db:db.execute('UPDATE subtitle_job SET state=?,message=?,due=?,attempts=attempts+1,updated=? WHERE id=? AND identity=? AND state NOT IN ("cancelled","available")',(state,message[:500],time.time()+delay,time.time(),row['id'],row['identity']))

    @contextmanager
    def worker_lock(self):
        fd=os.open(self.engine.database.parent/'subtitle-worker.lock',os.O_RDWR|os.O_CREAT|getattr(os,'O_NOFOLLOW',0),0o600)
        try:
            try:
                if os.name=='posix':
                    import fcntl
                    fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB)
                else:
                    import msvcrt
                    if os.fstat(fd).st_size==0:os.write(fd,b'0')
                    os.lseek(fd,0,0);msvcrt.locking(fd,msvcrt.LK_NBLCK,1)
            except (BlockingIOError,OSError):yield False;return
            yield True
        finally:os.close(fd)

    def library_titles(self,db):
        # Inventory reload replaces the index atomically. Snapshot just the IDs,
        # then recheck permissions, paths and availability in scan() at use time.
        index=getattr(self.engine.inventory,'index',None)
        recent=db.execute("""SELECT catalog_id FROM acquisition_job
            WHERE imported IS NOT NULL AND state='available'
            GROUP BY catalog_id ORDER BY max(updated) DESC,catalog_id""")
        imported=[r[0] for r in recent]
        titles={r[0]:r[1] for r in db.execute("""SELECT id,json_extract(metadata,'$.ref')
            FROM catalog WHERE kind IN ('movie','tv','anime') AND json_valid(metadata) ORDER BY id""")}
        for identity in imported:
            if identity in titles:
                yield identity
                del titles[identity]
        for identity,ref in titles.items():
            if not isinstance(index,dict) or ref in index:
                yield identity

    def tick(self):
        if not self.lock.acquire(blocking=False):return
        try:
            with self.worker_lock() as owned:
                if not owned:return
                with closing(self.engine.connection()) as db:
                    if not acquisition_enabled(db):return
                    settings=self.settings(db)
                    due=db.execute("SELECT 1 FROM subtitle_job WHERE (state='missing' OR (state IN ('queued','failed','searching','downloading') AND attempts<6)) AND due<=? LIMIT 1",(time.time(),)).fetchone()
                    if not due and (not settings['enabled'] or time.time()<self.next_scan):return
                    if settings['enabled'] and time.time()>=self.next_scan:
                        self.next_scan=time.time()+60
                        actor=db.execute('SELECT id FROM gather_user WHERE is_admin=1 AND disabled=0 AND merged_into IS NULL ORDER BY id LIMIT 1').fetchone()
                        if actor:
                            if not self.scan_queue:
                                self.scan_queue.extend(self.library_titles(db))
                            for _ in range(min(5,len(self.scan_queue))):
                                identity=self.scan_queue[0]
                                if db.execute("SELECT count(*) FROM subtitle_job WHERE state IN ('queued','searching','downloading')").fetchone()[0]>=500:
                                    break
                                try:
                                    result=self.scan(db,Principal(actor[0],is_admin=True),identity,offset=self.offsets.get(identity,0),automatic=True)
                                    if result['hasMore']:
                                        self.offsets[identity]=result['nextOffset']
                                        break
                                except (ValueError,ServiceError,PermissionError):pass
                                self.offsets.pop(identity,None)
                                self.scan_queue.popleft()
                            if not self.scan_queue and getattr(self.engine.inventory,'index',None):self.next_scan=time.time()+1800
                    row=db.execute("SELECT * FROM subtitle_job WHERE (state='missing' OR (state IN ('queued','failed','searching','downloading') AND attempts<6)) AND due<=? ORDER BY due LIMIT 1",(time.time(),)).fetchone()
                    if row:self.process(db,row)
        finally:self.lock.release()

    def start(self):
        if self.engine.config.get('disable_background'):return
        with self.start_lock:
            if self.thread and self.thread.is_alive():return
            with closing(self.engine.connection()) as db:
                pending=db.execute("SELECT 1 FROM subtitle_job WHERE state IN ('queued','missing','failed','searching','downloading') LIMIT 1").fetchone()
                if not self.settings(db)['enabled'] and not pending:return
            def run():
                while not self.stop.is_set() and not self.engine.stop.is_set():
                    try:self.tick()
                    except Exception as error:self.engine.events.record('subtitle.failed',error,component='subtitles',action='subtitles')
                    self.wake.wait(15);self.wake.clear()
            self.thread=threading.Thread(target=run,name='stories-subtitles',daemon=True);self.thread.start()
