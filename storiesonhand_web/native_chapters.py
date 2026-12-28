"""Private staging and no-overwrite imports for supported public chapter pages."""
from contextlib import closing,contextmanager
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile,ZIP_STORED
from xml.etree import ElementTree
from defusedxml import ElementTree as SafeET
import json,re,threading,time,uuid
from .raster import Image
from storiesonhand_core.acquisition import Jobs,now
from .comic_pages import jpeg_page,dimensions,MAX_TOTAL_PIXELS
from .native_reading import NativeReading,SOURCES
from .library_delivery import LibraryDelivery
from .services import ServiceError
from .public_imports import import_state_signature


class NativeChapters:
    def __init__(self,engine):self.engine=engine;self.lock=threading.Lock();self.active=set()

    def recover_staging(self):
        """Called only under the exclusive acquisition worker lock."""
        base=self.engine.database.parent/'native-chapters'
        if base.is_symlink() or not base.is_dir():return
        base=base.resolve();root=LibraryDelivery(self.engine.config).root.resolve()
        for folder in list(base.iterdir())[:10000]:
            match=re.fullmatch(r'(\d+)-[a-f0-9]{32}',folder.name)
            if not match or folder.is_symlink() or not folder.is_dir() or folder.resolve().parent!=base:continue
            registry=folder/'import-candidate.json'
            if registry.is_file() and not registry.is_symlink() and registry.stat().st_size<4096:
                try:
                    path=Path(json.loads(registry.read_text())['candidate'])
                    from storiesonhand_core.profiles import scan_only_path
                    with closing(self.engine.connection()) as db:
                        if scan_only_path(db,path):continue # Keep the ledger and candidate for administrator review.
                    if path.resolve().is_relative_to(root) and not path.is_symlink() and re.fullmatch(r'\.stories-chapter-'+match[1]+r'-[a-f0-9]{32}\.cbz',path.name):
                        for candidate in (path,path.with_name(path.stem+'-pages.cbz')):
                            if not candidate.is_symlink() and candidate.resolve().is_relative_to(root) and candidate.is_file():candidate.unlink()
                except (OSError,ValueError,KeyError,TypeError):pass
            for name in ('chapter.cbz','import-candidate.json'):
                path=folder/name
                if not path.is_symlink() and path.is_file():path.unlink()
            try:folder.rmdir()
            except OSError:pass # Unknown sibling files are preserved.

    def existing(self,db,job,item):
        unit=json.loads(job['unit']);chapter=unit['_native'];delivery=LibraryDelivery(self.engine.config)
        signature=import_state_signature(self.engine,db,job['catalog_id'])
        candidates=[]
        if self.engine.inventory:
            candidates=[Path(value) for entry in self.engine.inventory.entries(item,unit) if entry.get('sourceUrl')==chapter['url'] for value in entry.get('paths',[])]
        folder=delivery.destination(item,dict(job),chapter=True)
        candidates.append(folder/('Chapter '+str(unit['number']).zfill(6)+' - '+str(unit['chapterId'])+'.cbz'))
        roots=[('library',Path(self.engine.config.get('engine',{}).get('library_root','/library')).resolve()),('existing',Path(self.engine.config.get('engine',{}).get('existing_root','/existing')).resolve()),('test',Path(self.engine.config.get('engine',{}).get('test_library','/testing')).resolve())]
        for candidate in candidates:
            candidate=candidate.resolve()
            if not candidate.is_file():continue
            match=next(((name,root) for name,root in roots if candidate.is_relative_to(root)),None)
            if not match:continue
            try:
                self.engine.validate_file(candidate,'comic')
                if not self.source_matches(candidate,chapter):continue
            except Exception:continue
            name,root=match
            jobs=Jobs(db)
            with self.engine.publication_guard(db,job,item,states=(job['state'],),require_enabled=False):
                if import_state_signature(self.engine,db,job['catalog_id'])!=signature:raise ServiceError('The chapter destination or metadata changed during validation.')
                jobs.update(job['id'],state='available',progress=100,imported=json.dumps({'existing':name=='existing','root':name,'files':[str(candidate.relative_to(root))]}),message='This verified chapter is already in your library.')
            return True
        if candidates[-1].exists():raise ServiceError('An existing native chapter file needs review. It was kept and was not marked ready.')
        return False

    @staticmethod
    def source_matches(file,chapter):
        try:
            with ZipFile(file) as archive:
                names=[n for n in archive.namelist() if Path(n).name.casefold()=='comicinfo.xml']
                if len(names)!=1 or archive.getinfo(names[0]).file_size>128*1024:return False
                metadata=SafeET.fromstring(archive.read(names[0]));url=metadata.findtext('Web')
                verified=NativeReading.chapter_identity(chapter['source'],chapter['series'],url)
                return verified['id']==chapter['id']
        except Exception:return False

    def start(self,db,job):
        if not Jobs(db).enabled():raise ServiceError('Downloads are paused.')
        with self.lock:
            if job['id'] in self.active:return
            if len(self.active)>=2:raise ServiceError('Native chapter transfers are busy.')
            self.active.add(job['id'])
        Jobs(db).update(job['id'],state='downloading',client_id='native-chapter:'+str(job['id']),message='Fetching the public chapter from its source.')
        threading.Thread(target=self.run,args=(job['id'],),name='storiesonhand-chapter',daemon=True).start()

    def current(self,db,identity,item,snapshot=None,signature=None):
        job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        if job and json.loads(job['unit']).get('_native',{}).get('source')=='toonily' and not self.engine.mature_access(db,job):return False
        return bool(job and not self.engine.stop.is_set() and self.engine.current_job(db,snapshot or job,item,states=('queued','downloading','importing'),require_enabled=False)
            and (signature is None or signature==import_state_signature(self.engine,db,job['catalog_id'])))

    def run(self,identity):
        file=None;folder=None;job=None;item=None;signature=None;reader=None;chapter=None;deadline=time.monotonic()+900
        try:
            with closing(self.engine.connection()) as db:
                job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
                if not job:return
                item=self.engine.item(db,job);unit=json.loads(job['unit']);chapter=unit['_native'];reader=NativeReading(self.engine.config)
                if not self.current(db,identity,item) or not reader.enabled(chapter['source']):raise ServiceError('This chapter is no longer permitted.')
                if self.existing(db,job,item):return
                if chapter['source']=='toonily' and not self.engine.mature_access(db,job):raise PermissionError()
                binding=item.get('nativeSource') or {}
                if binding.get('source')!=chapter['source'] or binding.get('url')!=chapter['series'] or unit.get('chapterId')!=chapter['id'] or unit.get('number')!=chapter['number']:raise ServiceError('The chapter no longer matches its series.')
                signature=import_state_signature(self.engine,db,job['catalog_id'])
                cancelled=lambda:time.monotonic()>deadline or not self.current(db,identity,item,job,signature) or not reader.enabled(chapter['source'])
                urls=reader.images(chapter,cancelled,allow_mature=self.engine.mature_access(db,job))
                base=(self.engine.database.parent/'native-chapters').resolve();base.mkdir(mode=0o700,exist_ok=True)
                from .storage import require_free
                require_free(self.engine.config,base,512*1024**2,'a chapter')
                folder=base/(str(identity)+'-'+uuid.uuid4().hex);folder.mkdir(mode=0o700);file=folder/'chapter.cbz'
                def progress(number):
                    if cancelled():raise ServiceError('The chapter transfer was stopped.')
                    with db:db.execute("UPDATE acquisition_job SET progress=?,updated=? WHERE id=? AND detached=0 AND unit=? AND client_id IS ? AND state IN ('queued','downloading','importing')",(min(95,95*number/len(urls)),now(),identity,job['unit'],job['client_id']))
                self.archive(reader,chapter,urls,file,item,cancelled,progress)
                if cancelled():raise ServiceError('This request is no longer permitted.')
                self.engine.validate_file(file,'comic');jobs=Jobs(db)
                @contextmanager
                def guard(snapshot=job,states=('queued','downloading','importing')):
                    with self.engine.publication_guard(db,snapshot,item,states=states,require_enabled=False):
                        if (self.engine.stop.is_set() or time.monotonic()>deadline or not reader.enabled(chapter['source'])
                                or chapter['source']=='toonily' and not self.engine.mature_access(db,snapshot)
                                or import_state_signature(self.engine,db,job['catalog_id'])!=signature):raise ServiceError('The source or destination changed during chapter import.')
                        yield
                with guard():jobs.update(identity,state='importing',message='Validating the chapter before adding it to the library.')
                current=db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
                publication=lambda:guard(current,('importing',))
                files=self.engine.import_chapter(current,str(file),item,cancelled=cancelled,publication_guard=publication)
                shared=LibraryDelivery(self.engine.config).enabled
                with publication():jobs.update(identity,state='available',progress=100,imported=json.dumps({'existing':False,'root':'library' if shared else 'test','files':files,'sourceUrl':chapter['url']}),message='Chapter ready in your library.')
        except Exception as error:
            try:
                if job is not None:
                    with closing(self.engine.connection()) as db,db:
                        current=db.execute('SELECT 1 FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
                        relevant=bool(current and not self.engine.stop.is_set() and (item is None or self.current(db,identity,item,job,signature)) and (reader is None or chapter is None or reader.enabled(chapter['source'])))
                        if relevant:self.engine.events.record('reading.failed',error,component='reading',job_id=identity,db=db)
                        db.execute("UPDATE acquisition_job SET state='waiting',client_id=NULL,message=? WHERE id=? AND detached=0 AND unit=? AND scope_key=? AND selected_release IS ? AND state IN ('queued','downloading','importing') AND (client_id IS NULL OR client_id=?)",('The public chapter could not be verified or imported. Source restrictions and existing files were kept; retrying later.',identity,job['unit'],job['scope_key'],job['selected_release'],'native-chapter:'+str(identity)))
            except Exception:pass
        finally:
            try:
                if file:
                    file.unlink(missing_ok=True);(file.parent/'import-candidate.json').unlink(missing_ok=True)
                if folder:folder.rmdir()
            except OSError:pass
            with self.lock:self.active.discard(identity)
            self.engine.wake.set()

    @staticmethod
    def archive(reader,chapter,urls,file,item,cancelled,progress):
        total=0;pixels=0
        with ZipFile(file,'x',compression=ZIP_STORED) as archive:
            for n,url in enumerate(urls,1):
                if cancelled():raise ServiceError('This chapter transfer was canceled.')
                raw=reader.fetch(url,SOURCES[chapter['source']]['images'],maximum=64*1024**2,binary=True,referer=chapter['url'],cancelled=cancelled)
                total+=len(raw)
                if total>256*1024**2:raise ServiceError('This chapter exceeds the source byte limit.')
                with Image.open(BytesIO(raw)) as image:
                    dimensions(image.width,image.height)
                    pixels+=image.width*image.height
                    if pixels>MAX_TOTAL_PIXELS or image.format not in ('JPEG','PNG','WEBP') or getattr(image,'n_frames',1)!=1:raise ServiceError('This chapter exceeds the safe image limits.')
                    image.load() # Header recognition does not prove the original JPEG decodes.
                    encoded=raw if image.format=='JPEG' else jpeg_page(image)[0]
                archive.writestr(f'{n:05}.jpg',encoded);progress(n)
            metadata=ElementTree.Element('ComicInfo')
            for key,value in {'Series':item['title'],'Title':item['title']+' · Chapter '+str(chapter['number']),'Number':str(chapter['number']),'LanguageISO':'en','Web':chapter['url'],'PageCount':str(len(urls))}.items():ElementTree.SubElement(metadata,key).text=value
            archive.writestr('ComicInfo.xml',ElementTree.tostring(metadata,encoding='utf-8',xml_declaration=True))
