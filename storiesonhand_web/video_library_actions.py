"""Previewed no-overwrite video renames and opt-in retirement of owned upgrades."""
from pathlib import Path
import hashlib,json,os,re,secrets,time
import errno
import shutil
import stat
from contextlib import contextmanager
from functools import wraps
from .library_delivery import LibraryDelivery
from .library_removal import LibraryRemoval,fingerprint
from .services import ServiceError

SCHEMA='''CREATE TABLE IF NOT EXISTS video_file_plan(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,title TEXT NOT NULL,
 operation TEXT NOT NULL,manifest TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);'''


class TransferUnavailable(ServiceError):
    """Expected local condition that is safe to show after verified rollback."""


def digest(path):
    with path.open('rb') as stream:return hashlib.file_digest(stream,'sha256').hexdigest()


def exclusive(operation):
    @wraps(operation)
    def run(self,*args,**kwargs):
        with self.engine.video_library_lock:
            try:
                with self._exclusive():return operation(self,*args,**kwargs)
            except BlockingIOError:
                if operation.__name__=='recover':return
                raise ServiceError('Another library file operation is finishing. Retry shortly.') from None
    return run


class VideoLibraryActions:
    def __init__(self,engine,db):
        self.engine=engine;self.db=db;db.execute(SCHEMA)
        self.guard=LibraryRemoval(engine.config,db,engine.inventory);self.root=self.guard.root
        self._held=False
        self._configuration=self._configuration_signature()

    def _configuration_signature(self):
        # Only the digest is retained; credential-bearing settings never enter a plan or diagnostic.
        sections={key:self.engine.config.get(key,{}) for key in ('engine','media_providers','user_directory','services','library_inventory')}
        return hashlib.sha256(json.dumps(sections,sort_keys=True,separators=(',',':'),default=str).encode()).hexdigest()

    @contextmanager
    def _exclusive(self):
        if self._held:yield;return
        try:import fcntl
        except ImportError:yield;return # Native production workers run on Linux.
        fd=os.open(self.engine.database.parent/'video-library-operations.lock',os.O_RDWR|os.O_CREAT|getattr(os,'O_NOFOLLOW',0),0o600)
        try:
            fcntl.flock(fd,fcntl.LOCK_EX|fcntl.LOCK_NB);self._held=True
            yield
        finally:self._held=False;os.close(fd)

    def _admin(self,principal):
        if not principal.is_admin:raise PermissionError('Only administrators can change existing library files.')
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
            user=self.db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(principal.id,)).fetchone()
            if not user or not user[0] or user[1] or user[2]:raise PermissionError('Administrator access is required.')

    def policy(self):
        row=self.db.execute("SELECT value FROM engine_setting WHERE key='video-replace-upgrades'").fetchone()
        hardlinks=self.db.execute("SELECT value FROM engine_setting WHERE key='video-hardlink-imports'").fetchone()
        from .video_nfo import enabled
        return {'replaceUpgrades':bool(row and row[0]=='true'),'hardlinkImports':bool(hardlinks and hardlinks[0]=='true'),'writeNfo':enabled(self.db)}

    def set_policy(self,principal,body):
        self._admin(principal)
        if not isinstance(body,dict) or not body or set(body)-{'replaceUpgrades','hardlinkImports','writeNfo'} or any(type(v) is not bool for v in body.values()):raise ValueError('Choose explicit video import and replacement settings.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE');self._admin(principal)
            for name,key in (('replaceUpgrades','video-replace-upgrades'),('hardlinkImports','video-hardlink-imports'),('writeNfo','video-write-nfo')):
                if name in body:self.db.execute('INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value',(key,json.dumps(body[name])))
        return self.policy()

    def _path(self,relative,*,exists=True):
        if not isinstance(relative,str) or Path(relative).is_absolute() or '..' in Path(relative).parts:raise ServiceError('Invalid library operation path.')
        path=self.root/relative
        if exists:return self.guard.safe(path)
        from storiesonhand_core.profiles import scan_only_path
        if scan_only_path(self.db,path):raise ServiceError('This folder is scan-only. Its files cannot be removed or changed.')
        if path.is_symlink() or not path.resolve().is_relative_to(self.root) or path.resolve().is_relative_to(self.guard.downloads):raise ServiceError('The proposed filename is outside the writable library.')
        if not any(root.is_dir() and path.resolve().is_relative_to(root) for root in self.guard.approved):raise ServiceError('The proposed filename is outside approved writable folders.')
        current=path.parent
        while current!=self.root:
            if current.is_symlink():raise ServiceError('Symbolic library folders cannot be changed.')
            current=current.parent
        return path

    def _idle(self,paths):
        inventory=self.engine.inventory
        if not inventory or not hasattr(inventory,'active_paths'):raise ServiceError('Connect verified playback status before changing existing library files.')
        try:active={Path(p).resolve() for p in inventory.active_paths()}
        except Exception:raise ServiceError('Current playback could not be checked. Existing files were kept.') from None
        if self._configuration_signature()!=self._configuration:raise ServiceError('Connection or library settings changed during playback verification. Preview again.')
        if any(Path(p).resolve() in active for p in paths):raise ServiceError('A matched title is playing or paused. Retry after playback ends.')

    def _busy(self,catalog_id,*,worker=False):
        if worker and self.engine.video_operation_busy(self.db,catalog_id,include_plans=False):raise ServiceError('An administrator is reviewing this title’s files. Earlier copies were kept.')
        if self.db.execute("SELECT 1 FROM acquisition_job WHERE catalog_id=? AND detached=0 AND state IN ('downloading','importing','submitting','uncertain')",(catalog_id,)).fetchone():raise ServiceError('Wait for this title’s active downloads and imports to finish.')

    def _authorize(self,principal,catalog_id,item,manifest,*,job=None):
        """Fresh local checks only: callers never hold a DB lock over a remote read."""
        from storiesonhand_core.content_policy import ContentPolicies
        from storiesonhand_core.request_policy import allowed
        from .library_removal import retired
        expected=manifest[0].get('configuration',self._configuration) if manifest else self._configuration
        if self._configuration_signature()!=expected:raise ServiceError('Connection or library settings changed after preview. Preview again.')
        row=self.db.execute('SELECT title,metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
        if not row or row[0]!=item['title']:raise ServiceError('The title changed. Preview again before changing files.')
        current=json.loads(row[1]);policies=ContentPolicies(self.db)
        if principal is not None:
            self._admin(principal)
            if not policies.permits(policies.get(principal.id),current):raise PermissionError('Current content permissions prevent this file operation.')
        else:
            if not self.policy()['replaceUpgrades']:raise ServiceError('Automatic replacement was disabled. Earlier copies were kept.')
            live=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()
            if not live or live['detached'] or live['state']!='available' or live['selected_release']!=job['selected_release']:raise ServiceError('The completed upgrade changed. Earlier copies were kept.')
            owners=self.db.execute('SELECT r.id,r.owner_id FROM request r JOIN job_subscription s ON s.request_id=r.id WHERE s.job_id=?',(job['id'],)).fetchall()
            permitted=False
            for request,owner in owners:
                user=self.db.execute('SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?',(owner,)).fetchone() if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone() else None
                if user and (user[0] or user[1] or not (user[2] or user[3])):continue
                if allowed(self.db,request) and policies.permits(policies.get(owner),current):permitted=True;break
            if not permitted:raise PermissionError('Current request permissions prevent replacing earlier copies.')
            if self._shared_baseline(job['id'],[entry['source'] for entry in manifest]):raise ServiceError('An earlier copy fulfills another request option and was kept.')
        if retired(self.db,current.get('ref','')) or (self.db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and self.db.execute('SELECT 1 FROM blocked_title WHERE ref=?',(current.get('ref'),)).fetchone()):raise PermissionError('This title is blocked or retired. Its files were kept.')
        options=self.engine.config.get('engine',{})
        if Path(options.get('library_root','/library')).resolve()!=self.root:raise ServiceError('Library mounts changed. Preview again.')
        self.guard.enabled=options.get('import_mode')=='shared-library';self.guard.approved=[Path(p).resolve() for p in options.get('library_write_roots',[])]
        self.guard.downloads=Path(options.get('downloads_root','/downloads')).resolve()
        if not self.guard.enabled:raise ServiceError('Writable shared-library operations were disabled. Existing files were kept.')
        folders=[Path(r[0]).resolve() for r in self.db.execute('SELECT path FROM library_folder WHERE kind=?',(current['kind'],))]
        for entry in manifest:
            if 'moveFolder' in entry:
                destination=self.db.execute('SELECT path FROM library_folder WHERE id=? AND kind=?',
                    (entry['moveFolder'],current['kind'])).fetchone()
                if not destination or destination[0]!=entry['moveRoot']:
                    raise ServiceError('The selected destination changed. Preview again.')
            for name in (entry['source'],entry['target']):
                if not name:continue
                path=self._path(name,exists=False)
                if not any(path.resolve().is_relative_to(folder) for folder in folders):raise ServiceError('The configured title folders changed. Preview again.')
        self._busy(catalog_id,worker=job is not None)

    def _entry(self,path,target,plan,index):
        path=self.guard.safe(path);relative=str(path.relative_to(self.root))
        return {'source':relative,'target':str(target.relative_to(self.root)) if target else None,
                'stage':str(path.with_name('.stories-file-'+plan+'-'+str(index)).relative_to(self.root)),
                'fingerprint':fingerprint(path),'sha256':digest(path),'configuration':self._configuration}

    def _contexts(self,catalog_id,item):
        contexts={}
        for job in self.db.execute("SELECT * FROM acquisition_job WHERE catalog_id=? AND imported IS NOT NULL AND state='available'",(catalog_id,)):
            imported=json.loads(job['imported']);base=self.guard.existing if imported.get('existing') else self.root if imported.get('root')=='library' else None
            if base:
                carrier=dict(job)
                if imported.get('episodeRange'):
                    carrier['unit']=json.dumps(dict(json.loads(carrier['unit']),**imported['episodeRange']))
                for name in imported.get('files',[]):contexts.setdefault(str((base/name).resolve()),(self.engine.item(self.db,job),carrier))
        if self.engine.inventory:
            for entry in self.engine.inventory.entries(item):
                found=[re.fullmatch(re.escape(item['ref'])+r':s(\d+)e(\d+)',ref) for ref in entry.get('refs',[])]
                found=[m for m in found if m]
                unit={} if item['kind']=='movie' else {'season':int(found[0][1]),'episode':int(found[0][2])} if len(found)==1 else None
                if unit is None:continue
                if item['kind'] in ('tv','anime'):
                    from storiesonhand_core.episode_numbering import apply
                    unit=apply(self.db,catalog_id,unit)
                for value in entry.get('paths',[]):contexts.setdefault(str(Path(value).resolve()),(item,{'catalog_id':catalog_id,'selected_release':None,'unit':json.dumps(unit)}))
        return contexts

    def preview(self,principal,catalog_id,item):
        self._admin(principal)
        self.recover()
        if item['kind'] not in ('movie','tv','anime'):raise ValueError('Choose a video title.')
        self._busy(catalog_id);plan=secrets.token_hex(16);manifest=[];seen=set();more=False
        delivery=LibraryDelivery(self.engine.config)
        for value,(checked,job) in self._contexts(catalog_id,item).items():
            if len(manifest)>=20:more=True;break
            source=self.guard.safe(Path(value))
            if source.suffix.lower() not in ('.mkv','.mp4','.m4v','.avi'):continue
            # Preview must not create missing category folders.
            options=checked.get('_requestOptions',{});folder=self.db.execute('SELECT path FROM library_folder WHERE kind=? AND '+('id=?' if options.get('folderId') else 'name=?'),(checked['kind'],options.get('folderId') or checked.get('destination'))).fetchall()
            if len(folder)!=1 or not Path(folder[0][0]).is_dir():raise ServiceError('Configure an existing writable category folder before previewing renames.')
            record=self.engine.validate_file(source,checked['kind'],checked) or {};video=next((s for s in record.get('streams',[]) if s.get('codec_type')=='video'),{})
            checked=dict(checked,_namingMetadata={'videoCodec':video.get('codec_name',''),'quality':str(video.get('height',''))+'p'})
            target=delivery.destination(checked,job)/delivery.filename(source,checked,job)
            files=[(source,target)]
            for subtitle,_ in self.engine.subtitle_files(source):files.append((subtitle,target.parent/delivery.filename(subtitle,checked,job,video_source=source)))
            for old,new in files:
                if old==new:continue
                if len(manifest)>=20:more=True;break
                relative=str(new.relative_to(self.root));self._path(relative,exists=False)
                if new.exists() or relative in seen:raise ServiceError('A proposed filename already exists or is ambiguous. No files were changed.')
                seen.add(relative);manifest.append(self._entry(old,new,plan,len(manifest)))
        self._idle([self.root/r['source'] for r in manifest])
        self._authorize(principal,catalog_id,item,manifest)
        with self.db:self.db.execute('INSERT INTO video_file_plan VALUES(?,?,?,?,?,?,?,?)',(plan,principal.id,catalog_id,item['title'],'rename',json.dumps(manifest),time.time()+600,'preview'))
        return {'planId':plan,'title':item['title'],'files':[{'from':r['source'],'to':r['target'],'bytes':r['fingerprint'][2]} for r in manifest],
                'fileCount':len(manifest),'hasMore':more,'canApply':bool(manifest),'message':'Only verified title files and paired subtitles are renamed. Downloads and seeding paths are kept; existing target files are never replaced.'+(' Preview again after this batch for remaining files.' if more else '')}

    def move_preview(self,principal,catalog_id,item,destination_id):
        """Plan relocation of verified title files with filenames kept intact."""
        self._admin(principal)
        self._busy(catalog_id)
        folders={row['id']:Path(row['path']).absolute() for row in self.db.execute(
            'SELECT id,path FROM library_folder WHERE kind=?',(item['kind'],))}
        destination=folders.get(destination_id)
        if not destination or not destination.is_dir() or destination.is_symlink() or not destination.is_relative_to(self.root):
            raise ValueError('Choose an existing destination for this media type.')
        self._path(str((destination/'.move-check').relative_to(self.root)),exists=False)
        plan=secrets.token_hex(16);manifest=[];seen=set();more=False
        for value in self._contexts(catalog_id,item):
            candidate=Path(value)
            if candidate.suffix.lower() not in ('.mkv','.mp4','.m4v','.avi'):continue
            if candidate.is_relative_to(destination):continue
            roots=[folder for folder in folders.values() if candidate.is_relative_to(folder)]
            if not roots:continue
            source=self.guard.safe(candidate)
            original=max(roots,key=lambda folder:len(folder.parts))
            if destination.is_relative_to(original) or original.is_relative_to(destination):
                raise ServiceError('Choose separate source and destination folders.')
            relative=source.relative_to(original)
            target=destination/relative
            files=[(source,target)]
            files.extend((path,target.parent/path.name) for path,_ in self.engine.subtitle_files(source))
            sidecar=source.with_suffix('.nfo')
            if sidecar.exists():files.append((sidecar,target.parent/sidecar.name))
            if manifest and len(manifest)+len(files)>20:
                more=True
                break
            if len(files)>20:raise ServiceError('This video has more than 20 related files. Review its sidecars before moving it.')
            for old,new in files:
                relative_target=str(new.relative_to(self.root))
                self._path(relative_target,exists=False)
                if new.exists() or relative_target in seen:
                    raise ServiceError('A destination filename already exists or is ambiguous. No files were changed.')
                seen.add(relative_target)
                row=self._entry(old,new,plan,len(manifest))
                row['moveFolder']=destination_id
                row['moveRoot']=str(destination)
                row['copyStage']=str(new.with_name('.stories-transfer-'+plan+'-'+str(len(manifest))).relative_to(self.root))
                row['crossDevice']=old.stat().st_dev!=self._existing_parent(new).stat().st_dev
                manifest.append(row)
        self._idle([self.root/r['source'] for r in manifest])
        self._authorize(principal,catalog_id,item,manifest)
        with self.db:self.db.execute('INSERT INTO video_file_plan VALUES(?,?,?,?,?,?,?,?)',
            (plan,principal.id,catalog_id,item['title'],'move',json.dumps(manifest),time.time()+600,'preview'))
        return {'planId':plan,'title':item['title'],'files':[{'from':r['source'],'to':r['target'],'bytes':r['fingerprint'][2]} for r in manifest],
                'fileCount':len(manifest),'hasMore':more,'canApply':bool(manifest),
                'message':'Move these verified video files and their matching sidecars. Filenames are kept. Future imports follow your request settings.'+
                (' Files crossing filesystems are copied and verified before the originals are removed.' if any(r['crossDevice'] for r in manifest) else '')+
                (' Preview again after this batch for the remaining files.' if more else '')}

    def _existing_parent(self,path):
        parent=path.parent
        while parent!=self.root and not parent.is_dir():parent=parent.parent
        return parent

    def _parent(self,relative,create=False):
        fd=os.open(self.root,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW)
        try:
            for part in Path(relative).parts[:-1]:
                if create:
                    try:
                        os.mkdir(part,0o755,dir_fd=fd)
                        os.fsync(fd)
                    except FileExistsError:pass
                child=os.open(part,os.O_RDONLY|os.O_DIRECTORY|os.O_NOFOLLOW,dir_fd=fd);os.close(fd);fd=child
            return fd
        except Exception:os.close(fd);raise

    def _link(self,source,target):
        self._path(source);destination=self._path(target,exists=False)
        if os.link in os.supports_dir_fd and hasattr(os,'O_NOFOLLOW'):
            src=self._parent(source);dst=None
            try:
                dst=self._parent(target,True)
                os.link(Path(source).name,Path(target).name,src_dir_fd=src,dst_dir_fd=dst,follow_symlinks=False)
                os.fsync(dst)
            finally:
                os.close(src)
                if dst is not None:os.close(dst)
        else:
            destination.parent.mkdir(parents=True,exist_ok=True);self._path(target,exists=False)
            os.link(self.root/source,destination,follow_symlinks=False)

    def _unlink(self,relative,*,authorize=None,expected=None):
        path=self._path(relative)
        if expected is None:expected=fingerprint(path)
        if authorize:
            with self.db:
                self.db.execute('BEGIN IMMEDIATE')
                authorize()
                LibraryRemoval.unlink_verified(self.root,relative,expected,check=authorize,sync_directory=True)
        else:LibraryRemoval.unlink_verified(self.root,relative,expected,sync_directory=True)

    def _copied_stage(self,row):
        name=row.get('copyStage')
        if not name:return None
        candidate=self.root/name
        if not os.path.lexists(candidate):return None
        path=self._path(name)
        if fingerprint(path)[:2]!=row.get('copyIdentity'):
            raise ServiceError('An unverified transfer file was kept for administrator review.')
        return path

    def _copy_target(self,plan,manifest,row,authorize):
        staged=self._path(row['copyStage'],exists=False)
        if shutil.disk_usage(self._existing_parent(staged)).free<row['fingerprint'][2]:
            raise TransferUnavailable('The destination does not have enough free space. The original files were kept.')
        if authorize:authorize()
        # Linux opens both parents without following directory symlinks. A
        # completed destination name is always a no-clobber hard link.
        with self._transfer_open(row['stage'],row['copyStage']) as (reader,writer):
            info=os.fstat(writer.fileno())
            row['copyIdentity']=[info.st_dev,info.st_ino]
            with self.db:
                self.db.execute("UPDATE video_file_plan SET manifest=? WHERE id=? AND state='executing'",(json.dumps(manifest),plan))
            source_info=os.fstat(reader.fileno())
            if (not stat.S_ISREG(source_info.st_mode) or
                    [source_info.st_dev,source_info.st_ino,source_info.st_size]!=row['fingerprint'][:3]):
                raise ServiceError('The source changed before copying.')
            copied=0;checksum=hashlib.sha256();last_check=time.monotonic()
            for block in iter(lambda:reader.read(1024*1024),b''):
                copied+=len(block)
                if copied>row['fingerprint'][2] or self.engine.stop.is_set():
                    raise ServiceError('The file changed or the server shut down while copying.')
                if authorize and time.monotonic()-last_check>=1:
                    authorize();last_check=time.monotonic()
                writer.write(block);checksum.update(block)
            writer.flush()
            if hasattr(os,'fchmod'):
                os.fchmod(writer.fileno(),stat.S_IMODE(source_info.st_mode)&0o666)
            if os.utime in os.supports_fd:
                os.utime(writer.fileno(),ns=(source_info.st_atime_ns,source_info.st_mtime_ns))
            os.fsync(writer.fileno())
            if copied!=row['fingerprint'][2] or checksum.hexdigest()!=row['sha256']:
                raise ServiceError('The copied file could not be verified.')
        if authorize:authorize()
        if digest(self._copied_stage(row))!=row['sha256']:
            raise ServiceError('The copied file did not pass a read-back comparison.')
        self._link(row['copyStage'],row['target'])

    @contextmanager
    def _transfer_open(self,source,target):
        from contextlib import ExitStack
        with ExitStack() as stack:
            flags=getattr(os,'O_NOFOLLOW',0)
            src,dst=self._path(source),self._path(target,exists=False)
            if os.open in os.supports_dir_fd and flags:
                src_fd=self._parent(source);stack.callback(os.close,src_fd)
                dst_fd=self._parent(target,True);stack.callback(os.close,dst_fd)
                open_source=lambda:os.open(src.name,os.O_RDONLY|flags|os.O_NONBLOCK,dir_fd=src_fd)
                open_target=lambda:os.open(dst.name,os.O_WRONLY|os.O_CREAT|os.O_EXCL|flags,0o600,dir_fd=dst_fd)
            else:
                dst.parent.mkdir(parents=True,exist_ok=True);self._path(target,exists=False)
                open_source=lambda:os.open(src,os.O_RDONLY|flags)
                open_target=lambda:os.open(dst,os.O_WRONLY|os.O_CREAT|os.O_EXCL|flags,0o600)
            reader=stack.enter_context(os.fdopen(open_source(),'rb'))
            writer=stack.enter_context(os.fdopen(open_target(),'wb'))
            yield reader,writer

    def _rollback(self,manifest):
        # Restore original names first; a playback-status outage must never keep
        # a partially renamed title inaccessible at its previous location.
        for row in reversed(manifest):
            stage=self.root/row['stage'];source=self.root/row['source'];target=self.root/row['target'] if row['target'] else None
            if not stage.exists():continue
            self.guard.safe(stage)
            if fingerprint(stage)[:2]!=row['fingerprint'][:2]:raise ServiceError('A staged file identity changed and needs administrator review.')
            if source.exists() and not source.samefile(stage):raise ServiceError('An original filename changed during recovery; staged files were kept for review.')
            if not source.exists():self._link(row['stage'],row['source'])
        self._idle([self.root/r['target'] for r in manifest if r['target'] and (self.root/r['target']).exists()])
        for row in reversed(manifest):
            stage=self.root/row['stage'];target=self.root/row['target'] if row['target'] else None
            copied=self._copied_stage(row)
            if not stage.exists() and not copied:continue
            if copied:
                # An operator, cleanup service or changed mount may remove the
                # original hard-link stage. Keep the transfer copy unless a
                # verified original still exists, including after a restart.
                if not stage.exists():raise ServiceError('The original stage is missing. Both destination copies were kept for review.')
                original=self._path(row['source'])
                if fingerprint(original)[:2]!=row['fingerprint'][:2] or digest(original)!=row['sha256']:
                    raise ServiceError('The original could not be verified. Both destination files were kept for review.')
            owner=copied or stage
            if target and os.path.lexists(target):
                observed=fingerprint(self._path(row['target']))
                if observed[:2]!=fingerprint(owner)[:2]:raise ServiceError('A target filename changed during recovery; nothing was overwritten.')
                self._unlink(row['target'],expected=observed)
            if copied:self._unlink(row['copyStage'],expected=fingerprint(copied))
            if stage.exists():self._unlink(row['stage'])

    @exclusive
    def recover(self):
        """Rollback interrupted file operations under the exclusive worker lock."""
        for row in self.db.execute("SELECT id,manifest,state FROM video_file_plan WHERE state IN ('executing','complete')").fetchall():
            manifest=json.loads(row['manifest'])
            try:
                if row['state']=='executing':self._rollback(manifest)
                else:
                    for entry in manifest:
                        copied=self._copied_stage(entry)
                        stage=self.root/entry['stage']
                        if copied:
                            observed=fingerprint(copied)
                            if digest(copied)!=entry['sha256']:raise ServiceError('A staged transfer changed and was kept for administrator review.')
                            # Keep the staged copy if the committed destination
                            # was moved or replaced outside this application.
                            target=self._path(entry['target'])
                            if fingerprint(target)[:2]!=observed[:2]:raise ServiceError('The completed destination changed. The verified transfer copy was kept.')
                            self._unlink(entry['copyStage'],expected=observed)
                        if stage.exists() and entry['target']:
                            # Recovery may resume after deleting the transfer
                            # stage, so validate the published file independently.
                            target=self._path(entry['target'])
                            expected=entry.get('copyIdentity') or entry['fingerprint'][:2]
                            current=fingerprint(target)
                            intact=(current[:4]==observed[:4] if copied else digest(target)==entry['sha256'])
                            if current[:2]!=expected or not intact:
                                raise ServiceError('The completed destination could not be verified. The original stage was kept.')
                        if stage.exists():
                            if digest(self.guard.safe(stage))!=entry['sha256']:raise ServiceError('A staged file changed and was kept for administrator review.')
                            self._unlink(entry['stage'])
                with self.db:self.db.execute('UPDATE video_file_plan SET state=? WHERE id=?',('recovered' if row['state']=='executing' else 'finished',row['id']))
            except (OSError,ServiceError):continue # Preserve all changed files for explicit review.

    def _apply(self,plan,manifest,catalog_id,*,worker=False,authorize=None):
        self._busy(catalog_id,worker=worker)
        for row in manifest:
            source=self._path(row['source'])
            if fingerprint(source)!=row['fingerprint'] or digest(source)!=row['sha256']:raise ServiceError('A file changed after preview. Preview again; nothing was changed.')
            if any(os.path.lexists(self._path(name,exists=False)) for name in (row['stage'],row['target'],row.get('copyStage')) if name):raise ServiceError('An operation filename already exists. Nothing was overwritten.')
        self._idle([self.root/r['source'] for r in manifest])
        if authorize:authorize()
        with self.db:
            self.db.execute('BEGIN IMMEDIATE');self._busy(catalog_id,worker=worker)
            if self.db.execute("UPDATE video_file_plan SET state='executing' WHERE id=? AND state='preview'",(plan,)).rowcount!=1:raise ServiceError('This operation was already started.')
        try:
            for row in manifest:
                if authorize:authorize()
                self._link(row['source'],row['stage'])
                if not self._path(row['source']).samefile(self._path(row['stage'])):raise ServiceError('A file changed while staging.')
                if row['target']:
                    if row.get('crossDevice'):self._copy_target(plan,manifest,row,authorize)
                    else:
                        try:self._link(row['stage'],row['target'])
                        except OSError as error:
                            if error.errno!=errno.EXDEV or not row.get('copyStage'):raise
                            # Two independent bind mounts can have the same
                            # st_dev even though the kernel rejects hard links.
                            self._copy_target(plan,manifest,row,authorize)
            self._idle([self.root/r['source'] for r in manifest]+[self.root/r['target'] for r in manifest if r['target']])
            if authorize:authorize()
            # Playback checks yield to other actors. Verify all bytes again before
            # deleting any original name, with bounded streaming memory.
            for row in manifest:
                stage=self._path(row['stage'])
                if digest(stage)!=row['sha256']:raise ServiceError('A file changed during playback verification. Original filenames were kept.')
                row['_checked']=fingerprint(stage)
                if row.get('copyIdentity'):
                    copied=self._copied_stage(row)
                    if not copied or not self._path(row['target']).samefile(copied) or digest(copied)!=row['sha256']:
                        raise ServiceError('A transferred file changed before final verification.')
                    row['_targetChecked']=fingerprint(copied)
            for row in manifest:
                if authorize:authorize()
                # Refuse to unlink if the original path was swapped after staging.
                if not self._path(row['source']).samefile(self._path(row['stage'])) or fingerprint(self._path(row['stage']))!=row['_checked']:raise ServiceError('An original file changed after verification.')
                if row['target'] and fingerprint(self._path(row['target']))!=row.get('_targetChecked',row['_checked']):
                    raise ServiceError('A destination file changed after verification.')
                self._unlink(row['source'],authorize=authorize,expected=row['_checked'])
            return {r['source']:r['target'] for r in manifest}
        except Exception as error:
            self._rollback(manifest)
            with self.db:self.db.execute("UPDATE video_file_plan SET state='recovered' WHERE id=?",(plan,))
            if isinstance(error,TransferUnavailable):raise
            raise ServiceError('File changes stopped and the original filenames were restored. Nothing was overwritten.') from None

    def _remap(self,mapping):
        for job in self.db.execute('SELECT id,imported FROM acquisition_job WHERE imported IS NOT NULL').fetchall():
            value=json.loads(job['imported'])
            if value.get('existing') or value.get('root')!='library':continue
            for field in ('files','currentFiles'):
                if field in value:value[field]=[mapping.get(p,p) for p in value[field] if mapping.get(p,p) is not None]
            self.db.execute('UPDATE acquisition_job SET imported=? WHERE id=?',(json.dumps(value),job['id']))
        for entry in self.db.execute('SELECT source,identity,payload FROM inventory_item').fetchall() if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='inventory_item'").fetchone() else []:
            value=json.loads(entry['payload']);translated={str(self.root/k):str(self.root/v) for k,v in mapping.items() if v}
            value['paths']=[translated.get(p,p) for p in value.get('paths',[]) if not any(p==str(self.root/k) and v is None for k,v in mapping.items())]
            value['video']={translated.get(p,p):v for p,v in value.get('video',{}).items()}
            self.db.execute('UPDATE inventory_item SET payload=? WHERE source=? AND identity=?',(json.dumps(value),entry['source'],entry['identity']))

    @exclusive
    def execute(self,principal,catalog_id,item,plan_id,confirmation):
        self._admin(principal)
        if confirmation!=item['title']:raise ValueError('Type the title exactly to confirm its new filenames.')
        row=self.db.execute('SELECT * FROM video_file_plan WHERE id=?',(plan_id,)).fetchone()
        if not row or row['actor_id']!=principal.id or row['catalog_id']!=catalog_id or row['title']!=item['title'] or row['operation'] not in ('rename','move') or row['state']!='preview' or row['expires']<time.time():raise ValueError('This filename preview expired or was already used.')
        manifest=json.loads(row['manifest'])
        if not manifest:raise ValueError('This preview contains no files.')
        mapping=self._apply(plan_id,manifest,catalog_id,authorize=lambda:self._authorize(principal,catalog_id,item,manifest))
        with self.db:self._remap(mapping);self.db.execute("UPDATE video_file_plan SET state='complete' WHERE id=?",(plan_id,))
        self.recover()
        if self.engine.inventory and hasattr(self.engine.inventory,'reload'):self.engine.inventory.reload()
        if row['operation']=='move':
            return {'ok':True,'movedFiles':len(manifest),'message':'Verified library files moved. Requests, downloads and seeding files were kept.'}
        return {'ok':True,'renamedFiles':len(manifest),'message':'Verified library filenames updated. Requests, downloads and seeding files were kept.'}

    @exclusive
    def replace_upgrade(self,job,item,old,fresh):
        if not self.policy()['replaceUpgrades']:return False
        prior=json.loads(old['imported']);new=json.loads(fresh['imported'])
        if prior.get('existing') or new.get('existing') or prior.get('root')!='library' or new.get('root')!='library':raise ServiceError('Only owned shared-library copies can be replaced.')
        captured=old.get('fingerprints',{})
        paths=[p for p in prior.get('files',[]) if p not in new.get('files',[])]
        # A separate profile/destination/variant can deliberately retain its own
        # baseline. Retiring this job must not erase that other job's copy.
        if self._shared_baseline(job['id'],paths):raise ServiceError('An earlier file also fulfills another request option. It was kept.')
        if not paths or any(p not in captured for p in paths):raise ServiceError('The earlier file identities were not captured; earlier copies were kept.')
        for name in new.get('files',[]):
            path=self._path(name)
            if path.suffix.lower() in ('.mkv','.mp4','.m4v','.avi'):self.engine.validate_file(path,item['kind'],item)
        self._idle([self.root/p for p in [*paths,*new.get('files',[])]])
        plan=secrets.token_hex(16);manifest=[]
        for name in paths:
            row=self._entry(self._path(name),None,plan,len(manifest))
            if row['fingerprint']!=captured[name]['fingerprint'] or row['sha256']!=captured[name]['sha256']:raise ServiceError('An earlier copy changed; it was kept.')
            manifest.append(row)
        from .recycle_bin import RecycleBin
        recycle=RecycleBin(self.guard);days=recycle.policy()['retentionDays']
        if days:
            self._idle([self.root/p for p in [*paths,*new.get('files',[])]])
            self._authorize(None,job['catalog_id'],item,manifest,job=job)
            for row in manifest:
                original=self._path(row['source'])
                if fingerprint(original)!=row['fingerprint'] or digest(original)!=row['sha256']:raise ServiceError('An earlier copy changed during playback verification. It was kept.')
            from storiesonhand_core.library import Principal
            policy=self.db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()
            actor=json.loads(policy[0])['actor'] if policy else None
            if actor is None:
                if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                    owner=self.db.execute('SELECT id FROM gather_user WHERE is_admin=1 AND disabled=0 AND merged_into IS NULL ORDER BY id LIMIT 1').fetchone()
                    if not owner:raise ServiceError('An administrator must review recycle-bin retention before earlier copies can be retired.')
                    actor=owner[0]
                else:actor=1
            recycle.stage(Principal(actor,is_admin=True),job['catalog_id'],item,[{'path':row['source'],'fingerprint':row['fingerprint']} for row in manifest],days,
                          authorize=lambda:self._authorize(None,job['catalog_id'],item,manifest,job=job))
            with self.db:self._remap({row['source']:None for row in manifest})
            return True
        with self.db:self.db.execute('INSERT INTO video_file_plan VALUES(?,?,?,?,?,?,?,?)',(plan,0,job['catalog_id'],item['title'],'replace',json.dumps(manifest),time.time()+600,'preview'))
        def authorize_replacement():
            self._authorize(None,job['catalog_id'],item,manifest,job=job)
            if recycle.policy()['retentionDays']!=days:raise ServiceError('Recycle-bin retention changed. Earlier copies were kept; retry after reviewing the new policy.')
        mapping=self._apply(plan,manifest,job['catalog_id'],worker=True,authorize=authorize_replacement)
        with self.db:self._remap(mapping);self.db.execute("UPDATE video_file_plan SET state='complete' WHERE id=?",(plan,))
        self.recover();return True

    def _shared_baseline(self,job_id,paths):
        if not paths:return False
        return bool(self.db.execute("SELECT 1 FROM acquisition_job j,json_each(j.imported,'$.files') f WHERE j.id<>? AND j.detached=0 AND json_extract(j.imported,'$.root')='library' AND coalesce(json_extract(j.imported,'$.existing'),0)=0 AND f.value IN ("+','.join('?' for _ in paths)+') LIMIT 1',(job_id,*paths)).fetchone())

    def adoption_preview(self,principal,catalog_id,item,request_id,offset=0):
        """Review filename source claims separately from measured video resolution."""
        self._admin(principal);self._busy(catalog_id)
        if type(offset) is not int or not 0<=offset<=10000:raise ValueError('Choose an existing baseline preview page.')
        from storiesonhand_core.request_options import RequestOptions
        from storiesonhand_core.acquisition import Jobs
        from storiesonhand_core.request_policy import allowed
        from storiesonhand_core.seasons import SeasonRequests,includes
        from storiesonhand_core.custom_formats import media_quality
        request=self.db.execute('SELECT * FROM request WHERE id=? AND catalog_id=?',(request_id,catalog_id)).fetchone()
        if not request or not allowed(self.db,request_id):raise ValueError('Choose an existing approved request for this title before adopting its files.')
        options=RequestOptions(self.db).snapshot(request_id);language=Jobs(self.db).language_policy(request_id);checked=dict(item,_language=language)
        if options:checked['_requestOptions']=options;checked['_variant']=options['variant']
        profile=self.engine.with_profile(self.db,checked);application='radarr' if item['kind']=='movie' else 'sonarr'
        choices=[q for tier in profile['_quality'].get('profile',{}).get('items',[]) for q in tier.get('items',[tier['name']])]
        if not choices:choices=[source+'-'+str(resolution)+'p' for source in ('WEBDL','WEBRip','Bluray','HDTV') for resolution in (480,576,720,1080,2160)]
        plan=secrets.token_hex(16);manifest=[];files=[]
        candidates=[]
        for value,(_,job) in sorted(self._contexts(catalog_id,item).items()):
            if Path(value).suffix.lower() not in ('.mkv','.mp4','.m4v','.avi'):continue
            unit=json.loads(job['unit'])
            if item['kind']!='movie' and (type(unit.get('season')) is not int or type(unit.get('episode')) is not int or not includes(SeasonRequests(self.db).get(request_id),unit['season'],unit['episode'])):continue
            candidates.append((value,unit))
        batch=candidates[offset:offset+20]
        for value,unit in batch:
            path=self.guard.safe(Path(value))
            if item['kind'] in ('tv','anime'):
                from storiesonhand_core.episode_identity import matches as episode_matches
                if not episode_matches(path.stem,unit,anime=item['kind']=='anime',allow_opaque=True,canonical=True):continue
            elif item['kind']=='movie':
                from storiesonhand_core.video_editions import matches as edition_matches
                if not edition_matches(path.stem,checked):continue
            try:record=self.engine.validate_file(path,item['kind'],checked) or {}
            except ServiceError:continue
            stream=next((s for s in record.get('streams',[]) if s.get('codec_type')=='video'),{})
            width=stream.get('width',0);height=stream.get('height',0)
            if not width or not height:continue
            resolution=2160 if width>=3200 or height>=1800 else 1080 if width>=1600 or height>=900 else 720 if width>=1000 or height>=600 else 576 if height>480 else 480
            selected=[q for q in choices if media_quality(q,application)['resolution']==resolution]
            parsed=media_quality(path.stem,application);suggested=parsed['name'] if parsed['name'] in selected else None
            if not selected:continue
            entry=self._entry(path,None,plan,len(manifest));entry.update(requestId=request_id,unit={k:v for k,v in unit.items() if k in ('season','episode','absolute','airDate','runtime','name','scene','absoluteVerified','episodeId','dateUnique','_numberingSignature','_numberingScheme')},resolution=resolution,choices=selected,profile=profile['_profileSignature'],options=options,language=language)
            unit_key='title' if item['kind']=='movie' else f"s{unit['season']:02}e{unit['episode']:02}"
            unit_label='Movie' if item['kind']=='movie' else f"Season {unit['season']} · Episode {unit['episode']}"
            manifest.append(entry);files.append({'fileId':len(manifest)-1,'path':entry['source'],'unitKey':unit_key,'unitLabel':unit_label,'measuredResolution':resolution,'suggestedQuality':suggested,'qualityChoices':selected,
                'warning':'Filename quality is a source claim; confirm it after reviewing this copy.' if suggested else 'Source quality is unknown. Choose a verified quality explicitly; resolution alone does not establish its source.'})
        self._idle([self.root/r['source'] for r in manifest]);self._authorize(principal,catalog_id,item,manifest)
        with self.db:self.db.execute('INSERT INTO video_file_plan VALUES(?,?,?,?,?,?,?,?)',(plan,principal.id,catalog_id,item['title'],'adopt',json.dumps(manifest),time.time()+600,'preview'))
        more=offset+len(batch)<len(candidates)
        return {'planId':plan,'title':item['title'],'requestId':request_id,'files':files,'canAdopt':bool(files),'offset':offset,'hasMore':more,'nextOffset':offset+len(batch) if more else None,'message':'Adoption records reviewed quality and file identity only. Existing files and request history are unchanged. Upgrade monitoring requires a separate explicit choice.'}

    @exclusive
    def adopt(self,principal,catalog_id,item,plan_id,confirmation,selections,monitor=False):
        self._admin(principal)
        if confirmation!=item['title'] or type(monitor) is not bool:raise ValueError('Confirm the exact title and whether upgrade monitoring is enabled.')
        if not isinstance(selections,list) or not 1<=len(selections)<=20 or any(not isinstance(s,dict) or set(s)!={'fileId','quality'} or type(s['fileId']) is not int or not isinstance(s['quality'],str) for s in selections):raise ValueError('Choose verified baseline qualities from the current preview.')
        row=self.db.execute('SELECT * FROM video_file_plan WHERE id=?',(plan_id,)).fetchone()
        if not row or row['actor_id']!=principal.id or row['catalog_id']!=catalog_id or row['operation']!='adopt' or row['state']!='preview' or row['expires']<time.time():raise ValueError('This baseline preview expired or was already used.')
        manifest=json.loads(row['manifest']);selected=[];seen=set();slots=set()
        from storiesonhand_core.request_options import RequestOptions
        from storiesonhand_core.request_policy import allowed,check_actor_content
        from storiesonhand_core.acquisition import Jobs,assess,now
        from storiesonhand_core.languages import policy_key
        from storiesonhand_core.seasons import SeasonRequests,fingerprint as season_fingerprint,includes
        from storiesonhand_core.quality_policy import policy
        jobs=Jobs(self.db);options=RequestOptions(self.db)
        for choice in selections:
            index=choice['fileId']
            if index in seen or not 0<=index<len(manifest) or choice['quality'] not in manifest[index]['choices']:raise ValueError('The chosen baseline is not in this preview.')
            seen.add(index);entry=manifest[index];request_id=entry['requestId'];source=self._path(entry['source']);checked=dict(item)
            if jobs.language_policy(request_id)!=entry['language']:raise ValueError('Request language changed. Preview the baseline again.')
            checked['_language']=entry['language']
            snapshot=options.snapshot(request_id)
            if snapshot!=entry['options']:raise ValueError('Request options changed. Preview the baseline again.')
            if snapshot:checked['_requestOptions']=snapshot;checked['_variant']=snapshot['variant']
            checked=self.engine.with_profile(self.db,checked)
            if checked['_profileSignature']!=entry['profile']:raise ValueError('The profile or folder changed. Preview the baseline again.')
            if monitor and not policy(checked['_quality'])['upgrades']:raise ValueError('Enable upgrades in an activated guide profile before monitoring better copies.')
            if fingerprint(source)!=entry['fingerprint'] or digest(source)!=entry['sha256']:raise ServiceError('A baseline file changed. Preview again; nothing was adopted.')
            self.engine.validate_file(source,item['kind'],dict(checked,_expectedResolution=entry['resolution']))
            unit=dict(entry['unit']);unit['key']=f"s{unit['season']:02}e{unit['episode']:02}" if item['kind']!='movie' else 'title'
            if item['kind'] in ('tv','anime'):
                from storiesonhand_core.episode_identity import matches as episode_matches
                if not episode_matches(source.stem,unit,anime=item['kind']=='anime',allow_opaque=True,canonical=True):raise ValueError('The existing file names a different episode. Preview again.')
            else:
                from storiesonhand_core.video_editions import matches as edition_matches
                if not edition_matches(source.stem,checked):raise ValueError('The existing file does not confirm the requested movie edition.')
            if unit['key'] in slots:raise ValueError('Select only one existing copy for each movie or episode baseline.')
            slots.add(unit['key'])
            unit.update(manual=not monitor,_adoptedBaseline=True,_monitorUpgrades=monitor,_language=entry['language'])
            if snapshot:unit['_requestOptions']=snapshot
            scope=options.scope(request_id,season_fingerprint(SeasonRequests(self.db).get(request_id)) if unit['key']=='title' else '')
            selected.append((entry,unit,scope,choice['quality'],checked))
        self._idle([self.root/e['source'] for e,_,_,_,_ in selected]);self._authorize(principal,catalog_id,item,[e for e,_,_,_,_ in selected])
        # Rehash after the remote playback read; this is still metadata-only adoption.
        for entry,_,_,_,_ in selected:
            if fingerprint(self._path(entry['source']))!=entry['fingerprint'] or digest(self._path(entry['source']))!=entry['sha256']:raise ServiceError('A baseline file changed during verification. Nothing was adopted.')
        self.db.execute('BEGIN IMMEDIATE')
        try:
            self._authorize(principal,catalog_id,item,[e for e,_,_,_,_ in selected])
            if self.db.execute('SELECT state FROM video_file_plan WHERE id=?',(plan_id,)).fetchone()[0]!='preview':raise ValueError('This baseline was already adopted.')
            for entry,unit,scope,quality,checked in selected:
                request_id=entry['requestId'];request=self.db.execute('SELECT owner_id FROM request WHERE id=? AND catalog_id=?',(request_id,catalog_id)).fetchone()
                if not request or not allowed(self.db,request_id):raise PermissionError('The original request is no longer approved.')
                check_actor_content(self.db,principal,[catalog_id])
                if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                    user=self.db.execute('SELECT can_request,is_admin,disabled,merged_into FROM gather_user WHERE id=?',(request[0],)).fetchone()
                    if not user or user[2] or user[3] or not (user[0] or user[1]):raise PermissionError('The request owner no longer has request access.')
                from storiesonhand_core.library import Principal
                check_actor_content(self.db,Principal(request[0],True),[catalog_id])
                if options.snapshot(request_id)!=entry['options']:raise ValueError('Request options changed. Preview again.')
                current_language=self.db.execute('SELECT policy FROM request_language WHERE request_id=?',(request_id,)).fetchone()
                if not current_language or json.loads(current_language[0])!=entry['language']:raise ValueError('Request language changed during verification. Preview again.')
                if unit['key']!='title' and not includes(SeasonRequests(self.db).get(request_id),unit['season'],unit['episode']):raise PermissionError('This season is no longer requested.')
                if self.engine.profile_signature(self.db,checked)!=entry['profile']:raise ValueError('The profile changed. Preview again.')
                source=self._path(entry['source'])
                if fingerprint(source)!=entry['fingerprint']:raise ServiceError('A baseline file changed after verification.')
                language_key=policy_key(unit['_language'])
                job=self.db.execute('SELECT * FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=? AND scope_key=? AND detached=0',(catalog_id,unit['key'],language_key,scope)).fetchone()
                if job and (job['client_id'] or job['state'] in ('downloading','importing','submitting','uncertain')):raise ValueError('A download or submission is active for this copy.')
                if job:job_id=job['id']
                else:job_id=self.db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated,language_key,scope_key) VALUES(?,?,?,?,?,?,?,?)",(request_id,catalog_id,unit['key'],json.dumps(unit),'available',now(),language_key,scope)).lastrowid
                title=item['title']+(' '+str(item.get('year','')) if item['kind']=='movie' else f" S{unit['season']:02}E{unit['episode']:02}")+' '+quality
                release={'title':title,'provider':'Administrator-reviewed library copy','guid':'adopted:'+plan_id+':'+str(manifest.index(entry)),
                    'protocol':'usenet','size':source.stat().st_size,'fetched':time.time(),'baselineOnly':True,'adoptedVerified':True,'adoptionEvidence':{'qualityReviewed':quality,'measuredResolution':entry['resolution'],'sha256':entry['sha256']}}
                release['assessment']=assess(release,checked,unit);key=hashlib.sha256((release['provider']+'\0'+release['guid']).encode()).hexdigest()
                release_id=self.db.execute('INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)',(job_id,key,json.dumps(release))).lastrowid
                imported={'root':'library','existing':False,'adoptedVerified':True,'files':[entry['source']],'currentFiles':[entry['source']]}
                self.db.execute("UPDATE acquisition_job SET unit=?,state='available',selected_release=?,client_id=NULL,imported=?,progress=100,message=?,updated=? WHERE id=?",(json.dumps(unit),release_id,json.dumps(imported),'Existing copy adopted with administrator-reviewed quality; upgrade monitoring '+('enabled.' if monitor else 'off.'),now(),job_id))
                self.db.execute('INSERT INTO job_subscription VALUES(?,?) ON CONFLICT DO NOTHING',(request_id,job_id))
            self.db.execute("UPDATE video_file_plan SET state='finished' WHERE id=?",(plan_id,));self.db.commit()
        except Exception:self.db.rollback();raise
        return {'ok':True,'adoptedFiles':len(selected),'monitoring':monitor,'message':'Reviewed existing-copy baselines recorded. No files were changed and no downloads were started.'}
