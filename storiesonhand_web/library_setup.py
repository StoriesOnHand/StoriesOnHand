"""Approved-root library discovery and explicit, no-move folder setup."""
from contextlib import closing,contextmanager,ExitStack
from pathlib import Path
import hashlib,json,os,re,secrets,shutil,sqlite3,time,stat as stat_mode
from itertools import islice
from flask import jsonify,request
from storiesonhand_core.profiles import Profiles,KINDS,scan_only_path
from storiesonhand_core.acquisition import Jobs
from .services import ServiceError

SCHEMA='''CREATE TABLE IF NOT EXISTS library_storage(id INTEGER PRIMARY KEY CHECK(id=1),payload TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS library_setup_plan(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,payload TEXT NOT NULL,expires REAL NOT NULL);'''
CATEGORY_NAMES={'movie':'Movies','tv':'TV Shows','anime':'Anime','book':'Books','audiobook':'Audiobooks','manga':'Manga','manhwa':'Manhwa','comic':'Comics','webtoon':'Webtoons'}
ALIASES={'movie':{'movies','films','kids movies','children movies','family movies','4k movies','movies 4k'},'tv':{'tv','tv shows','television','series','kids tv','kids shows','4k tv'},'anime':{'anime'},'book':{'books','ebooks','e books','novels'},'audiobook':{'audiobooks','audio books'},'manga':{'manga'},'manhwa':{'manhwa'},'comic':{'comics','comic books'},'webtoon':{'webtoons','webtoon'}}
def words(value):return ' '.join(re.findall(r'[a-z0-9]+',str(value).casefold().replace('_',' ')))

@contextmanager
def directory_handle(root,path,*,create=False):
    """Walk beneath an existing approved root without following directory symlinks."""
    root=Path(root).absolute();path=Path(path).absolute()
    if root.is_symlink() or not root.is_dir() or not path.is_relative_to(root) or '..' in path.relative_to(root).parts:raise ServiceError('Choose a folder inside an available approved library root.')
    flags=os.O_RDONLY|getattr(os,'O_DIRECTORY',0)|getattr(os,'O_NOFOLLOW',0)
    if os.open in os.supports_dir_fd and os.mkdir in os.supports_dir_fd:
        fd=os.open(root,flags)
        try:
            for part in path.relative_to(root).parts:
                if create:
                    try:os.mkdir(part,mode=0o775,dir_fd=fd)
                    except FileExistsError:pass
                child=os.open(part,flags,dir_fd=fd);os.close(fd);fd=child
            yield fd
        finally:os.close(fd)
    else:
        current=root
        for part in path.relative_to(root).parts:
            current/=part
            if current.is_symlink():raise ServiceError('Linked folders need an explicit mounted root.')
            if create:current.mkdir(exist_ok=True)
            if not current.is_dir():raise ServiceError('The library folder is not available.')
        yield None

def safe_directory(root,path,*,create=False):
    with directory_handle(root,path,create=create):pass
    return path

class LibrarySetup:
    def __init__(self,config):
        self.config=config;self.database=Path(config.get('data_dir','/data'))/'gather.sqlite3'
        with closing(sqlite3.connect(self.database)) as db,db:db.executescript(SCHEMA)
        self.engine=None;self.load()

    @property
    def root(self):return Path(self.config.get('engine',{}).get('library_root','/library')).absolute()
    def signature(self):return hashlib.sha256(str(self.root).encode()).hexdigest()
    def load(self):
        with closing(sqlite3.connect(self.database)) as db:row=db.execute('SELECT payload FROM library_storage WHERE id=1').fetchone()
        if row:
            engine=self.config.setdefault('engine',{})
            try:
                value=json.loads(row[0]);paths=value['writeRoots']
                valid=(value.get('rootSignature')==self.signature() and value.get('mode') in ('isolated','shared-library')
                       and isinstance(paths,list) and all(isinstance(p,str) and Path(p).is_absolute() and '..' not in Path(p).parts and Path(p).is_relative_to(self.root) for p in paths))
            except (ValueError,KeyError,TypeError):valid=False
            if valid:engine.update(import_mode=value['mode'],library_write_roots=paths if value['mode']=='shared-library' else [])
            else:engine.update(import_mode='isolated',library_write_roots=[])

    def roots(self):
        options=self.config.get('engine',{});paths=[self.root,Path(options.get('existing_root','/existing')).absolute()]
        return list(dict.fromkeys(paths))
    def approved(self):return [Path(p).absolute() for p in self.config.get('engine',{}).get('library_write_roots',[]) if Path(p).absolute().is_relative_to(self.root)]
    @staticmethod
    def admin(db,actor):
        if not actor.is_admin:raise PermissionError('Only administrators can configure library folders.')
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
            row=db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?',(actor.id,)).fetchone()
            if not row or not row[0] or row[1] or row[2]:raise PermissionError('Administrator access is required.')
    def describe(self):
        return {'mode':self.config.get('engine',{}).get('import_mode','isolated'),'roots':[{'path':str(p),'available':p.is_dir(),'writable':p.is_dir() and os.access(p,os.W_OK),'library':p==self.root} for p in self.roots()],'writeRoots':[str(p) for p in self.approved()],'categories':CATEGORY_NAMES,
                'testFolder':self.config.get('engine',{}).get('test_library','/testing'),
                'videoCatalogConfigured':bool(self.config.get('tmdb_key')),
                'videoServerConfigured':any(value.get('server_id') for value in self.config.get('media_providers',{}).values())}
    def save_storage(self,db,actor,body):
        with ExitStack() as locks:
            if self.engine:
                for lock in (self.engine.worker_lock,self.engine.video_library_lock):
                    if not lock.acquire(blocking=False):raise ValueError('A library operation is finishing. Try again shortly.')
                    locks.callback(lock.release)
            return self._save_storage(db,actor,body)

    def _save_storage(self,db,actor,body):
        self.admin(db,actor)
        if not isinstance(body,dict) or set(body)-{'mode','allowLibraryWrites'} or body.get('mode') not in ('isolated','shared-library'):raise ValueError('Choose test imports or shared libraries.')
        mode=body['mode'];roots=[]
        if mode=='shared-library':
            if body.get('allowLibraryWrites') is not True:raise ValueError('Approve creating new files inside the library mount.')
            candidates=[self.root,*self.approved()]
            roots=list(dict.fromkeys(str(p) for p in candidates if p.is_dir() and not p.is_symlink() and os.access(p,os.W_OK)))
            if not roots:raise ValueError('Mount a writable library folder in Compose first. Check its ownership and permissions.')
        current=self.config.get('engine',{})
        jobs=Jobs(db)
        value={'mode':mode,'writeRoots':roots,'rootSignature':self.signature()}
        with db:
            db.execute('BEGIN IMMEDIATE');self.admin(db,actor)
            if mode!=current.get('import_mode','isolated') or roots!=[str(p) for p in self.approved()]:
                if jobs.enabled() or db.execute("SELECT 1 FROM acquisition_job WHERE state IN ('submitting','downloading','searching','expanding','importing','uncertain') AND detached=0 LIMIT 1").fetchone():raise ValueError('Pause requests and wait for active transfers/imports before changing library write access.')
                for table,states in (('video_operation',"'queued','running'"),('video_file_plan',"'executing','complete'")):
                    if db.execute('SELECT 1 FROM sqlite_master WHERE name=?',(table,)).fetchone() and db.execute('SELECT 1 FROM '+table+' WHERE state IN ('+states+') LIMIT 1').fetchone():raise ValueError('Finish pending library file operations before changing write access.')
            db.execute('INSERT INTO library_storage VALUES(1,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload',(json.dumps(value),))
        self.config.setdefault('engine',{}).update(import_mode=mode,library_write_roots=roots)
        result=self.describe();self.admin(db,actor);return result

    def prepare(self,path,*,create=True):
        path=Path(path).absolute();root=next((p for p in sorted(self.approved(),key=lambda p:len(p.parts),reverse=True) if path.is_relative_to(p)),None)
        if root is None:raise ServiceError('Approve the writable library mount before creating library folders.')
        downloads=Path(self.config.get('engine',{}).get('downloads_root','/downloads')).absolute()
        if path.is_relative_to(downloads):raise ServiceError('Choose a library folder outside the download source.')
        try:return safe_directory(root,path,create=create)
        except OSError:raise ServiceError('The folder could not be created or opened. Check its mount and permissions.') from None

    def refresh_inventory(self):
        if self.engine and self.engine.inventory:self.engine.inventory.trigger.set()

    def save_folder(self,db,actor,body,identity=None):
        from storiesonhand_core.naming import Naming
        if not isinstance(body,dict):raise ValueError('Enter a library folder.')
        profiles=Profiles(db);naming=Naming(db).get()
        values=profiles.folder_values(actor,name=body.get('name'),path=body.get('path'),kind=body.get('kind'),profile_id=body.get('profileId'))
        from storiesonhand_core.catalog_tags import validate as validate_tags
        routing=validate_tags(body['routingTags'],values[2]) if 'routingTags' in body else None
        with ExitStack() as locks:
            if self.engine:
                for lock in (self.engine.worker_lock,self.engine.video_library_lock):
                    if not lock.acquire(blocking=False):raise ValueError('A library operation is finishing. Try again shortly.')
                    locks.callback(lock.release)
            self.admin(db,actor)
            if identity is not None and not db.execute('SELECT 1 FROM library_folder WHERE id=?',(identity,)).fetchone():raise ValueError('Choose an existing library folder.')
            path=Path(values[1]).absolute()
            read_root=next((root for root in self.roots() if path.is_relative_to(root)),None)
            if read_root is None:raise ValueError('Choose a folder inside a mounted library or existing-media parent.')
            prior=next((folder for folder in profiles.folders() if folder['id']==identity),None)
            writable=bool(any(path.is_relative_to(root) for root in self.approved()) and not scan_only_path(db,path))
            write_enabled=writable or bool(prior and prior['path']==values[1] and not prior['scanOnly'])
            if routing and not write_enabled:raise ValueError('Enable this folder for new imports before adding routing tags.')
            prepared=bool(naming['createMissingFolders'] and writable)
            if prepared:self.prepare(path)
            elif path.exists():safe_directory(read_root,path)
            self.admin(db,actor)
            with db:
                db.execute('BEGIN IMMEDIATE')
                self.admin(db,actor)
                if identity is not None and not db.execute('SELECT 1 FROM library_folder WHERE id=?',(identity,)).fetchone():raise ValueError('Choose an existing library folder.')
                if identity is None:identity=db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,?)',values).lastrowid
                else:db.execute('UPDATE library_folder SET name=?,path=?,kind=?,profile_id=? WHERE id=?',(*values,identity))
                if routing is not None or values[2] not in ('movie','tv','anime'):
                    db.execute('UPDATE library_folder SET routing_tags=? WHERE id=?',(json.dumps(routing or []),identity))
                if write_enabled:db.execute('DELETE FROM library_scan_only WHERE folder_id=?',(identity,))
                else:db.execute('INSERT OR IGNORE INTO library_scan_only VALUES(?)',(identity,))
        self.refresh_inventory()
        return {'id':identity,'prepared':prepared,'scanOnly':not write_enabled,'message':'Library folder saved for new imports.' if write_enabled else 'Folder saved for read-only scanning. New imports are controlled separately.'}

    def preview_move(self,db,actor,body):
        """Inspect two registered folders and classify a proposed contents move."""
        self.admin(db,actor)
        if not isinstance(body,dict) or any(type(body.get(key)) is not int for key in ('sourceId','destinationId')):
            raise ValueError('Select two registered library folders.')
        source_id,destination_id=body['sourceId'],body['destinationId']
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone():
            raise ValueError('Register two library folders before previewing a move.')
        rows={row['id']:dict(row) for row in db.execute(
            'SELECT id,name,kind,path FROM library_folder WHERE id IN (?,?)',(source_id,destination_id))}
        source_row,destination_row=rows.get(source_id),rows.get(destination_id)
        if not source_row or not destination_row or source_row['kind']!=destination_row['kind']:
            raise ValueError('Select two folders for the same media type.')
        source,destination=(Path(row['path']).absolute() for row in (source_row,destination_row))
        try:
            for path in (source,destination):
                root=next((root for root in self.roots() if path.is_relative_to(root)),None)
                if root is None:raise ValueError('Both folders must be inside configured mounts.')
                safe_directory(root,path)
            if source.resolve().is_relative_to(destination.resolve()) or destination.resolve().is_relative_to(source.resolve()) or source.samefile(destination):
                raise ValueError('Choose separate folders that do not contain each other.')
            # A bind mount can expose another filesystem path to the same directory.
            ancestors=lambda path: [parent for parent in path.parents if parent.is_dir()]
            if any(source.samefile(parent) for parent in ancestors(destination)) or any(destination.samefile(parent) for parent in ancestors(source)):
                raise ValueError('Choose folders that do not overlap through another mount.')
            result=self._inspect_move(source,destination)
            result['source']=str(source)
            result['destination']=str(destination)
            result['writable']=self.config.get('engine',{}).get('import_mode')=='shared-library' and all(
                any(path.is_relative_to(root) for root in self.approved())
                and not scan_only_path(db,path) and os.access(path,os.W_OK) for path in (source,destination))
        except OSError:
            raise ServiceError('A folder changed or could not be read. Check the mounts and try again.') from None
        self.admin(db,actor)
        return result

    @staticmethod
    def _inspect_move(source,destination,*,entry_limit=5000):
        source_device=source.stat().st_dev
        same_device=source_device==destination.stat().st_dev
        result={'files':0,'bytes':0,'conflicts':0,'unsupported':0,'examples':[],'limited':False,
                'sameFilesystem':same_device,'freeBytes':shutil.disk_usage(destination).free}
        pending=[(source,destination,False)]
        deadline=time.monotonic()+2
        entries=0
        while pending and not result['limited']:
            folder,target,blocked=pending.pop()
            with directory_handle(source,folder) as fd, os.scandir(folder if fd is None else fd) as children:
                for child in children:
                    entries+=1
                    if entries>entry_limit or time.monotonic()>deadline:
                        result['limited']=True
                        break
                    relative=folder.relative_to(source)/child.name
                    output=target/child.name
                    info=os.stat(child.name,dir_fd=fd,follow_symlinks=False) if fd is not None else os.lstat(folder/child.name)
                    reparse=getattr(info,'st_file_attributes',0)&getattr(stat_mode,'FILE_ATTRIBUTE_REPARSE_POINT',0)
                    if reparse or info.st_dev!=source_device:
                        result['unsupported']+=1
                        continue
                    existing=None
                    if not blocked:
                        try:existing=output.lstat()
                        except FileNotFoundError:pass
                    if stat_mode.S_ISDIR(info.st_mode):
                        if existing and (not stat_mode.S_ISDIR(existing.st_mode) or
                                         getattr(existing,'st_file_attributes',0)&getattr(stat_mode,'FILE_ATTRIBUTE_REPARSE_POINT',0)):
                            result['conflicts']+=1
                            if len(result['examples'])<10:result['examples'].append(relative.as_posix())
                            blocked_child=True
                        else:blocked_child=blocked
                        if len(relative.parts)>=64:
                            result['limited']=True
                            break
                        pending.append((folder/child.name,output,blocked_child))
                    elif stat_mode.S_ISREG(info.st_mode):
                        result['files']+=1
                        result['bytes']+=info.st_size
                        if existing:
                            result['conflicts']+=1
                            if len(result['examples'])<10:result['examples'].append(relative.as_posix())
                    else:result['unsupported']+=1
        return result

    def preview(self,db,actor,body):
        self.admin(db,actor)
        if not isinstance(body,dict) or set(body)-{'root','mode','kinds'} or body.get('mode') not in ('existing','new'):raise ValueError('Choose new or existing libraries.')
        if not isinstance(body.get('root'),str):raise ValueError('Choose an available mounted parent folder.')
        root=Path(body['root']).absolute()
        if root not in self.roots() or not root.is_dir() or root.is_symlink():raise ValueError('Choose an available mounted parent folder.')
        safe_directory(root,root);identity_before=root.stat();rows=[];visited=0;limited=False;deadline=time.monotonic()+2
        if body['mode']=='new':
            kinds=body.get('kinds',[])
            if not isinstance(kinds,list) or not kinds or len(kinds)>len(KINDS) or any(not isinstance(kind,str) or kind not in KINDS for kind in kinds):raise ValueError('Choose the categories to create.')
            if root!=self.root:raise ValueError('New libraries belong inside the writable library mount.')
            rows=[{'name':CATEGORY_NAMES[kind],'kind':kind,'path':str(root/CATEGORY_NAMES[kind]),'exists':(root/CATEGORY_NAMES[kind]).is_dir()} for kind in dict.fromkeys(kinds)]
        else:
            queue=[(root,0)]
            while queue:
                if time.monotonic()>deadline or len(rows)>=60:limited=True;break
                parent,depth=queue.pop(0);kind=next((k for k,names in ALIASES.items() if words(parent.name) in names),None)
                if kind:
                    try:safe_directory(root,parent);stat=parent.stat()
                    except (OSError,ServiceError):continue
                    label=('Kids ' if words(parent.parent.name) in ('kids','children','family') and not words(parent.name).startswith('kids') else '')+parent.name
                    rows.append({'name':label[:100],'kind':kind,'path':str(parent),'exists':True,'identity':[stat.st_dev,stat.st_ino]});continue
                if depth>=3 or visited>=1000:
                    if visited>=1000:limited=True
                    continue
                try:
                    with directory_handle(root,parent) as handle:
                        with os.scandir(handle if handle is not None and os.scandir in os.supports_fd else parent) as scan:
                            entries=[(entry.name,entry.is_dir(follow_symlinks=False),entry.is_symlink()) for entry in islice(scan,1001-visited)]
                    entries.sort(key=lambda entry:entry[0].casefold())
                except (OSError,ServiceError):continue
                for entry in entries:
                    visited+=1
                    if visited>1000:limited=True;break
                    child=parent/entry[0]
                    if child.name.startswith('.') or entry[2] or not entry[1] or words(child.name) in ('downloads','download','incomplete','complete','cache','config','data','trash','music'):continue
                    queue.append((child,depth+1))
        stat=root.stat();payload={'root':str(root),'rootIdentity':[stat.st_dev,stat.st_ino],'rows':rows,'mode':body['mode']}
        if (stat.st_dev,stat.st_ino)!=(identity_before.st_dev,identity_before.st_ino):raise ValueError('The parent mount changed. Make a fresh preview.')
        self.admin(db,actor)
        identity=secrets.token_hex(16)
        with db:
            db.execute('BEGIN IMMEDIATE');self.admin(db,actor)
            db.execute('DELETE FROM library_setup_plan WHERE expires<?',(time.time(),));db.execute('INSERT INTO library_setup_plan VALUES(?,?,?,?)',(identity,actor.id,json.dumps(payload),time.time()+900))
        return {'id':identity,'items':[{k:v for k,v in row.items() if k!='identity'} for row in rows],'limited':limited,'message':'Review these mappings. Existing files stay in place.' if rows else 'No standard category folders found. Add a folder manually, or choose a more specific mounted parent.'}

    def apply(self,db,actor,body):
        with ExitStack() as locks:
            if self.engine:
                for lock in (self.engine.worker_lock,self.engine.video_library_lock):
                    if not lock.acquire(blocking=False):raise ValueError('A library operation is finishing. Try again shortly.')
                    locks.callback(lock.release)
            profiles=Profiles(db)
            return self._apply(db,actor,body,profiles)

    def _apply(self,db,actor,body,profiles):
        self.admin(db,actor)
        if not isinstance(body,dict) or set(body)-{'planId','selected','allowImports'} or type(body.get('allowImports',False)) is not bool or not isinstance(body.get('planId'),str) or not re.fullmatch('[0-9a-f]{32}',body['planId']) or not isinstance(body.get('selected'),list) or not body['selected'] or len(body['selected'])>60:raise ValueError('Select the folders to add.')
        row=db.execute('SELECT payload FROM library_setup_plan WHERE id=? AND actor_id=? AND expires>?',(body.get('planId'),actor.id,time.time())).fetchone()
        if not row:raise ValueError('Make a fresh library folder preview.')
        plan=json.loads(row[0]);root=Path(plan['root']);stat=root.stat()
        if [stat.st_dev,stat.st_ino]!=plan['rootIdentity'] or root not in self.roots():raise ValueError('The parent mount changed. Make a fresh preview.')
        selections=body['selected']
        if any(type(i) is not int or not 0<=i<len(plan['rows']) for i in selections) or len(set(selections))!=len(selections):raise ValueError('Choose folders from this preview.')
        chosen=[plan['rows'][i] for i in selections]
        for item in chosen:
            self.admin(db,actor)
            if plan['mode']=='existing':
                safe_directory(root,item['path'])
                path=Path(item['path'])
                stat=path.stat()
                if [stat.st_dev,stat.st_ino]!=item['identity']:raise ValueError('A folder changed since the preview. Make a fresh preview.')
                if not path.is_relative_to(self.root):
                    candidate=self.root/path.relative_to(root)
                    if not candidate.is_symlink() and candidate.is_dir() and candidate.samefile(path):
                        safe_directory(self.root,candidate);item['path']=str(candidate)
                if body.get('allowImports'):self.prepare(item['path'],create=False)
            else:self.prepare(item['path'])
            stat=os.stat(item['path'],follow_symlinks=False)
            if not stat_mode.S_ISDIR(stat.st_mode):raise ValueError('A folder changed since the preview. Make a fresh preview.')
            expected=item.get('identity',[stat.st_dev,stat.st_ino])
            if [stat.st_dev,stat.st_ino]!=expected:raise ValueError('A folder changed since the preview. Make a fresh preview.')
            item['preparedIdentity']=expected
        # Walk/create directories without holding the application's SQLite writer.
        # The plan, current authority and mappings are finalized atomically below.
        self.admin(db,actor)
        with db:
            db.execute('BEGIN IMMEDIATE');self.admin(db,actor)
            current=db.execute('SELECT payload FROM library_setup_plan WHERE id=? AND actor_id=? AND expires>?',(body['planId'],actor.id,time.time())).fetchone()
            if not current or current[0]!=row[0]:raise ValueError('Make a fresh library folder preview.')
            stat=root.stat()
            if [stat.st_dev,stat.st_ino]!=plan['rootIdentity'] or root not in self.roots():raise ValueError('The parent mount changed. Make a fresh preview.')
            existing={p['path']:p for p in profiles.folders()};ids=[]
            for item in chosen:
                stat=os.stat(item['path'],follow_symlinks=False)
                if not stat_mode.S_ISDIR(stat.st_mode) or [stat.st_dev,stat.st_ino]!=item['preparedIdentity']:raise ValueError('A folder changed since the preview. Make a fresh preview.')
                prior=existing.get(item['path'])
                if prior and prior['kind']!=item['kind']:raise ValueError('This folder already has a different media category. Edit the existing folder instead.')
                values=profiles.folder_values(actor,name=item['name'],path=item['path'],kind=item['kind'])
                identity=prior['id'] if prior else db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,?)',values).lastrowid
                ids.append(identity)
                if plan['mode']=='new' or body.get('allowImports'):db.execute('DELETE FROM library_scan_only WHERE folder_id=?',(identity,))
                elif not prior:db.execute('INSERT OR IGNORE INTO library_scan_only VALUES(?)',(identity,))
            db.execute('DELETE FROM library_setup_plan WHERE id=?',(body['planId'],))
        self.refresh_inventory()
        return {'ids':ids,'message':'Existing library folders added for scanning. No write access was enabled and no media was moved or renamed.' if plan['mode']=='existing' and not body.get('allowImports') else 'Library folders enabled for new imports. Existing media was not moved or renamed.'}

def register(app,config,db,account,administrator,manager):
    def result(operation):
        try:return jsonify(operation())
        except (ValueError,ServiceError) as error:return jsonify(message=str(error)),400
    @app.get('/api/admin/library/setup')
    @administrator
    def setup_status():
        result=manager.describe()
        connection=db()
        manager.admin(connection,account())
        result['moveFolders']=[]
        if connection.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone():
            result['moveFolders']=[dict(row) for row in connection.execute(
                'SELECT id,name,kind,path FROM library_folder ORDER BY kind,name,id')]
        return jsonify(result)
    @app.put('/api/admin/library/storage')
    @administrator
    def storage_save():return result(lambda:manager.save_storage(db(),account(),request.get_json(silent=True)))
    @app.post('/api/admin/library/setup/preview')
    @administrator
    def setup_preview():return result(lambda:manager.preview(db(),account(),request.get_json(silent=True)))
    @app.post('/api/admin/library/move/preview')
    @administrator
    def move_preview():return result(lambda:manager.preview_move(db(),account(),request.get_json(silent=True)))
    @app.post('/api/admin/library/setup/apply')
    @administrator
    def setup_apply():return result(lambda:manager.apply(db(),account(),request.get_json(silent=True)))
