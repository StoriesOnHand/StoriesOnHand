"""Bounded direct publisher transfers into the normal validated import path."""
from contextlib import closing,contextmanager
from urllib.parse import urlsplit,urljoin
import hashlib,json,os,threading,time,uuid
import requests
from storiesonhand_core.acquisition import Jobs,now
from .free_catalog import FreeCatalog
from .library_delivery import LibraryDelivery
from .services import ServiceError


def import_state_signature(engine,db,catalog_id):
    """Only a digest of local routing/metadata survives a slow transfer."""
    row=db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()
    tables=[]
    for name in ('library_folder','library_scan_only','media_naming','reading_profile'):
        present=db.execute("SELECT 1 FROM sqlite_master WHERE name=?",(name,)).fetchone()
        tables.append((name,[tuple(r) for r in db.execute('SELECT * FROM '+name+' ORDER BY 1')] if present else []))
    return hashlib.sha256(json.dumps([engine.config.get('engine',{}),row[0] if row else None,tables],sort_keys=True,default=str).encode()).digest()


def allowed_url(url,hosts):
    try:
        parsed=urlsplit(url);host=parsed.hostname or ''
        return parsed.scheme=='https' and parsed.port in (None,443) and not parsed.username and not parsed.password and not parsed.fragment and any(host==h or h.startswith('*.') and host.endswith(h[1:]) and host!=h[2:] for h in hosts)
    except ValueError:return False


class PublicImports:
    def __init__(self,engine):self.engine=engine;self.lock=threading.Lock();self.active=set()

    def start(self,db,job,item):
        jobs=Jobs(db)
        if not jobs.enabled():raise ServiceError('New downloads are paused.')
        with self.lock:
            if job['id'] in self.active:return
            if len(self.active)>=2:raise ServiceError('Public downloads are busy; this request will retry.')
            self.active.add(job['id'])
        jobs.update(job['id'],state='downloading',client_id='public:'+str(job['id']),message='Downloading the publisher’s free edition.')
        threading.Thread(target=self.run,args=(job['id'],),name='storiesonhand-public-import',daemon=True).start()

    def run(self,identity):
        folder=None;job=None;item=None;signature=None
        try:
            with closing(self.engine.connection()) as db:
                job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
                if not job:return
                item=self.engine.item(db,job)
                if not self.current(db,identity,item,job):raise ServiceError('Content permissions changed.')
                item,manifest=FreeCatalog(self.engine.catalog).resolve(item['providerId'])
                if not self.consent(db,job,item):raise ServiceError('The source rights changed; review the title before downloading.')
                item.update(catalogId=job['catalog_id'],destination=self.engine.item(db,job)['destination'],_language=json.loads(job['unit']).get('_language',{}))
                item=self.engine.with_profile(db,item)
                if item.get('_readingProfile'):
                    profile=item['_readingProfile']
                    if manifest['extension'].lstrip('.') not in profile['formats']:raise ServiceError('The publisher edition is outside the reading profile.')
                    item['_maximumSizeGB']=profile['maximumGB']
                    manifest=dict(manifest,maximum=min(manifest['maximum'],int(profile['maximumGB']*1024**3)))
                    if manifest.get('expectedSize',0)>manifest['maximum']:raise ServiceError('The publisher edition exceeds the reading profile size limit.')
                LibraryDelivery(self.engine.config) # Initialize naming before capturing local settings.
                signature=import_state_signature(self.engine,db,job['catalog_id'])
                cancelled=lambda:self.engine.stop.is_set() or not self.current(db,identity,item,job,signature)
                if cancelled():raise ServiceError('This request changed while resolving its source.')
                base=(self.engine.database.parent/'public-downloads').resolve();base.mkdir(mode=0o700,exist_ok=True)
                folder=base/(str(identity)+'-'+uuid.uuid4().hex);folder.mkdir(mode=0o700)
                file=folder/('publisher-edition'+manifest['extension'])
                from .storage import require_free
                require_free(self.engine.config,base,manifest['maximum']*2,'a public edition')
                def progress(size):
                    if cancelled():raise ServiceError('The publisher download was stopped.')
                    expected=manifest.get('expectedSize') or manifest['maximum']
                    with db:db.execute("UPDATE acquisition_job SET progress=?,updated=? WHERE id=? AND detached=0 AND unit=? AND client_id IS ? AND state IN ('queued','downloading','importing')",(min(95,round(95*size/expected,1)),now(),identity,job['unit'],job['client_id']))
                self.transfer(manifest,file,cancelled,progress)
                if cancelled():raise ServiceError('This request is no longer permitted.')
                self.engine.validate_file(file,item['kind'],item)
                jobs=Jobs(db)
                @contextmanager
                def guard(snapshot=job,states=('queued','downloading','importing')):
                    with self.engine.publication_guard(db,snapshot,item,states=states,require_enabled=False):
                        if self.engine.stop.is_set() or import_state_signature(self.engine,db,job['catalog_id'])!=signature or not self.consent(db,snapshot,item):raise ServiceError('The source, profile or destination changed during import.')
                        yield
                with guard():jobs.update(identity,state='importing',message='Validating the free edition before adding it to your library.')
                snapshot=db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
                published=dict(snapshot);published['selected_release']='public-'+str(identity)
                publication=lambda:guard(snapshot,('importing',))
                files=self.engine.import_files(published,'',item,public_source=file,cancelled=cancelled,publication_guard=publication)
                target_root=LibraryDelivery(self.engine.config).root;credits=[]
                for relative in files:
                    target=(target_root/relative).resolve()
                    if not target.is_relative_to(target_root):raise ServiceError('Attribution target is outside the library.')
                    credit=target.with_name(target.name+'.source.txt')
                    if not credit.exists():
                        candidate=credit.with_name('.stories-credit-'+uuid.uuid4().hex)
                        try:
                            with candidate.open('x',encoding='utf-8') as handle:
                                handle.write(item['title']+'\nSource: '+item['sourceUrl']+'\nRights: '+item['rightsUrl']+'\n'+item.get('attribution','')+'\n')
                            with publication():os.link(candidate,credit)
                            credits.append(str(credit.relative_to(target_root)))
                        except FileExistsError:pass
                        finally:candidate.unlink(missing_ok=True)
                shared=LibraryDelivery(self.engine.config).enabled
                with publication():jobs.update(identity,state='available',progress=100,imported=json.dumps({'existing':False,'root':'library' if shared else 'test','files':files,
                    'sourceUrl':item['sourceUrl'],'rightsUrl':item['rightsUrl'],'attribution':item.get('attribution',''),'credits':credits}),message='Free edition ready in your library.')
        except Exception as error:
            try:
                if job is not None:
                    with closing(self.engine.connection()) as db,db:
                        current=db.execute('SELECT 1 FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
                        if current and not self.engine.stop.is_set() and (item is None or self.current(db,identity,item,job,signature)):
                            self.engine.events.record('public.failed',error,component='free',action='import',job_id=identity,db=db)
                        db.execute("UPDATE acquisition_job SET state='waiting',client_id=NULL,message=? WHERE id=? AND detached=0 AND unit=? AND scope_key=? AND selected_release IS ? AND state IN ('queued','downloading','importing') AND (client_id IS NULL OR client_id=?)",('The free edition could not be verified or imported. Existing files were kept; it will retry later.',identity,job['unit'],job['scope_key'],job['selected_release'],'public:'+str(identity)))
            except Exception:pass
        finally:
            try:
                if folder is not None:
                    # Only this transfer’s generated files can be removed.
                    for path in folder.iterdir():
                        if path.name.startswith('publisher-edition') and not path.is_symlink() and path.is_file():path.unlink()
                    folder.rmdir()
            except OSError:pass
            finally:
                with self.lock:self.active.discard(identity)
                self.engine.wake.set()

    def current(self,db,identity,item,snapshot=None,signature=None):
        job=db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0',(identity,)).fetchone()
        return bool(job and not self.engine.stop.is_set() and self.engine.current_job(db,snapshot or job,item,states=('queued','downloading','importing'),require_enabled=False)
            and (signature is None or signature==import_state_signature(self.engine,db,job['catalog_id'])) and self.consent(db,job,item))

    def consent(self,db,job,item):
        from storiesonhand_core.content_policy import ContentPolicies
        from storiesonhand_core.request_policy import allowed
        policies=ContentPolicies(db)
        for request_id,owner in db.execute('''SELECT r.id,r.owner_id FROM free_request_rights f JOIN job_subscription s ON s.request_id=f.request_id
                JOIN request r ON r.id=f.request_id WHERE s.job_id=? AND f.source_id=? AND f.rights_url=?''',(job['id'],item['providerId'],item['rightsUrl'])):
            if not allowed(db,request_id):continue
            if db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
                user=db.execute('SELECT disabled,merged_into,can_request,is_admin FROM gather_user WHERE id=?',(owner,)).fetchone()
                if not user or user[0] or user[1] or not (user[2] or user[3]):continue
            if policies.permits(policies.get(owner),item):return True
        return False

    @staticmethod
    def transfer(manifest,target,cancelled,progress=None):
        url=manifest['url'];started=time.monotonic();checked=0;total=0;digest=hashlib.sha1()
        if not allowed_url(url,manifest['hosts']):raise ServiceError('Publisher transfer location is invalid.')
        for redirects in range(4):
            response=requests.get(url,stream=True,timeout=(3,15),allow_redirects=False,headers={'User-Agent':'Stories on Hand/0.1 publisher edition downloader'})
            if response.status_code in (301,302,303,307,308):
                next_url=urljoin(url,response.headers.get('Location',''));response.close()
                if not allowed_url(next_url,manifest['hosts']):raise ServiceError('Publisher redirected outside its approved download hosts.')
                url=next_url;continue
            with response:
                if response.status_code!=200:raise ServiceError('The publisher download is unavailable.')
                with target.open('xb') as output:
                    for chunk in response.iter_content(1024*256):
                        total+=len(chunk)
                        stamp=time.monotonic()
                        if total>manifest['maximum'] or stamp-started>1800:raise ServiceError('The publisher download exceeded its limits.')
                        if stamp-checked>=1:
                            checked=stamp
                            if cancelled():raise ServiceError('The publisher download was stopped.')
                            if progress:progress(total)
                        output.write(chunk);digest.update(chunk)
            if manifest.get('expectedSize') and total!=manifest['expectedSize']:raise ServiceError('The publisher file size could not be verified.')
            if manifest.get('sha1') and digest.hexdigest()!=manifest['sha1']:raise ServiceError('The publisher checksum did not match.')
            return
        raise ServiceError('Too many publisher redirects.')
