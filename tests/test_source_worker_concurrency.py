"""Real isolated source workers must not hold the HTTP mutex over file work."""
from concurrent.futures import ThreadPoolExecutor,TimeoutError
from contextlib import closing
from io import BytesIO
from pathlib import Path
from unittest.mock import patch
import copy,json,threading,time

from storiesonhand_web.raster import Image
from test_administration import AdministrationFixture
from test_public_imports import epub
from test_native_reading import TITLE,SERIES,CHAPTER
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.reading_identity import ReadingProfiles
from storiesonhand_web.native_reading import NativeReading
from storiesonhand_web.services import ServiceError


class SourceWorkerConcurrencyTests(AdministrationFixture):
    def setUp(self):
        super().setUp()
        self.engine=self.app.extensions['engine'];self.target=self.root/'target';self.target.mkdir()
        self.config['engine']['test_library']=str(self.target)
        self.config['native_reading_sources']=['webtoon'];Jobs(self.db).set_enabled(True)

    def prepare(self,source):
        if source=='public':
            item={'providerId':'standard:example/fictional-free-book','provider':'free-source','ref':'free-source:book:standard:example/fictional-free-book',
                'kind':'book','title':'Fictional Free Book','authors':['Example Writer'],'destination':'Books','language':'en',
                'sourceUrl':'https://standardebooks.org/ebooks/example/fictional-free-book','rightsUrl':'https://standardebooks.org/uncopyright','attribution':'Fictional attribution'}
            unit={};worker=self.engine.public_imports;client='public:'
        else:
            reader=NativeReading(self.config)
            series=SERIES;chapter_url=CHAPTER;provider='webtoon'
            if source=='toonily':
                provider='toonily';series='https://toonily.com/serie/fictional-story/';chapter_url=series+'chapter-1/'
                self.config['native_reading_sources'].append('toonily')
                ContentPolicies(self.db).save(self.member,{'matureSources':True})
            with patch.object(reader,'fetch',return_value=TITLE.replace(SERIES,series)):item=reader.resolve(series,allow_mature=source=='toonily')
            chapter=reader.chapter_identity(provider,series,chapter_url)
            unit={'key':'chapter:'+chapter['id'],'chapterId':chapter['id'],'name':'Fictional chapter','number':1,'_native':chapter}
            worker=self.engine.native_chapters;client='native-chapter:'
        catalog=Library(self.db).catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
        request=Library(self.db).request(Principal(self.member,True),catalog)
        if source=='public':
            with self.db:self.db.execute('INSERT INTO free_request_rights VALUES(?,?,?,?)',(request,item['providerId'],item['rightsUrl'],time.time()))
        jobs=Jobs(self.db);job=jobs.enqueue(request,catalog,unit);jobs.update(job,state='downloading',client_id=client+str(job))
        return worker,item,request,job,catalog

    def patches(self,source,item):
        from contextlib import ExitStack
        stack=ExitStack()
        disk=stack.enter_context(patch('shutil.disk_usage'));disk.return_value.free=1024**4
        if source=='public':
            stack.enter_context(patch('storiesonhand_web.public_imports.FreeCatalog.resolve',side_effect=lambda _: (copy.deepcopy(item),{'maximum':1024**2,'extension':'.epub'})))
            stack.enter_context(patch('storiesonhand_web.public_imports.PublicImports.transfer',side_effect=lambda manifest,target,cancelled,progress:epub(target)))
        else:
            output=BytesIO()
            with Image.new('RGB',(64,64),'#e7b67b') as picture:picture.save(output,format='JPEG')
            stack.enter_context(patch('storiesonhand_web.native_reading.NativeReading.images',return_value=['https://webtoon-phinf.pstatic.net/fictional.jpg']))
            stack.enter_context(patch('storiesonhand_web.native_reading.NativeReading.fetch',return_value=output.getvalue()))
        return stack

    def responsive(self,source):
        worker,item,request,job,catalog=self.prepare(source);entered=threading.Event();release=threading.Event()
        original=self.engine.validate_file
        def slow(path,*args,**kwargs):
            if path.name in ('chapter.cbz','publisher-edition.epub'):
                entered.set();self.assertTrue(release.wait(3))
            return original(path,*args,**kwargs)
        with self.patches(source,item),patch.object(self.engine,'validate_file',side_effect=slow),ThreadPoolExecutor(max_workers=2) as pool:
            running=pool.submit(worker.run,job)
            try:
                self.assertTrue(entered.wait(2))
                adding=pool.submit(self.post,self.other,'/api/requests',{'catalogId':self.catalog})
                try:response=adding.result(timeout=.7);completed=True
                except TimeoutError:completed=False
            finally:release.set()
            running.result(timeout=3);response=adding.result(timeout=3)
        self.assertTrue(completed,'Source file validation blocked unrelated Add request.')
        self.assertEqual(response.status_code,201)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'available')

    def test_publisher_validation_keeps_unrelated_add_responsive(self):self.responsive('public')
    def test_native_archive_validation_keeps_unrelated_add_responsive(self):self.responsive('native')

    def mutation_during_copy(self,source,mutation):
        worker,item,request,job,catalog=self.prepare(source)
        import shutil
        original=shutil.copyfileobj;changed=False
        def copying(src,dst,*args,**kwargs):
            nonlocal changed
            original(src,dst,*args,**kwargs)
            if changed:return
            changed=True
            with closing(self.engine.connection()) as other,other:
                if mutation=='permission':ContentPolicies(other).save(self.member,{'allowedKinds':['movie']})
                elif mutation=='detach':
                    other.execute('DELETE FROM job_subscription WHERE request_id=?',(request,));other.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(job,))
                elif mutation=='unit':
                    row=other.execute('SELECT unit FROM acquisition_job WHERE id=?',(job,)).fetchone();unit=json.loads(row[0]);unit['manual']=True
                    other.execute("UPDATE acquisition_job SET unit=?,state='manual' WHERE id=?",(json.dumps(unit),job))
                elif mutation=='rights':other.execute('DELETE FROM free_request_rights WHERE request_id=?',(request,))
                elif mutation=='profile':ReadingProfiles(other).save('book',{'formats':['pdf'],'maximumGB':2})
                elif mutation=='source':self.config['native_reading_sources']=[]
                elif mutation=='grant':ContentPolicies(other).save(self.member,{'matureSources':False})
                elif mutation=='destination':self.config['engine']['test_library']=str(self.root/'different-target')
        with self.patches(source,item),patch('storiesonhand_web.engine.shutil.copyfileobj',side_effect=copying):worker.run(job)
        self.assertTrue(changed)
        row=self.db.execute('SELECT state,detached FROM acquisition_job WHERE id=?',(job,)).fetchone()
        self.assertNotEqual(row['state'],'available')
        if mutation=='unit':self.assertEqual(row['state'],'manual','A stale exception handler rewrote a newer manual choice.')
        if mutation=='detach':self.assertTrue(row['detached'])
        self.assertFalse(list(self.target.rglob('*.epub'))+list(self.target.rglob('*.cbz')),'An obsolete transfer published a new library file.')
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='diagnostic_problem'").fetchone():
            self.assertEqual(self.db.execute("SELECT count(*) FROM diagnostic_problem WHERE code IN ('reading.failed','public.failed')").fetchone()[0],0,'An intentional source cancellation was reported as a failure.')

    def test_actual_publisher_and_chapter_validation_failures_are_reported(self):
        for source,code in [('public','public.failed'),('native','reading.failed')]:
            worker,item,request,job,catalog=self.prepare(source)
            with self.patches(source,item),patch.object(self.engine,'validate_file',side_effect=ServiceError('Fictional validation failure')),self.assertLogs('storiesonhand.problems'):
                worker.run(job)
            self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'waiting')
            self.assertEqual(self.db.execute('SELECT count(*) FROM diagnostic_problem WHERE code=? AND job_id=?',(code,job)).fetchone()[0],1)

    def test_publisher_copy_rechecks_permission_before_publication(self):self.mutation_during_copy('public','permission')
    def test_native_copy_rechecks_permission_before_publication(self):self.mutation_during_copy('native','permission')
    def test_publisher_copy_rechecks_rights_consent_before_publication(self):self.mutation_during_copy('public','rights')
    def test_publisher_copy_rechecks_reading_profile_before_publication(self):self.mutation_during_copy('public','profile')
    def test_native_copy_rechecks_source_enabled_before_publication(self):self.mutation_during_copy('native','source')
    def test_existing_source_grant_revocation_stops_chapter_publication(self):self.mutation_during_copy('toonily','grant')
    def test_publisher_copy_rechecks_destination_before_publication(self):self.mutation_during_copy('public','destination')
    def test_native_copy_rechecks_destination_before_publication(self):self.mutation_during_copy('native','destination')
    def test_publisher_detach_does_not_publish_or_reactivate_history(self):self.mutation_during_copy('public','detach')
    def test_native_detach_does_not_publish_or_reactivate_history(self):self.mutation_during_copy('native','detach')
    def test_publisher_stale_failure_does_not_reset_new_manual_state(self):self.mutation_during_copy('public','unit')
    def test_native_stale_failure_does_not_reset_new_manual_state(self):self.mutation_during_copy('native','unit')

    def test_unwanted_publisher_format_is_refused_before_transfer(self):
        worker,item,request,job,catalog=self.prepare('public')
        ReadingProfiles(self.db).save('book',{'formats':['pdf'],'maximumGB':2})
        with self.patches('public',item),patch.object(worker,'transfer') as transfer:worker.run(job)
        transfer.assert_not_called();self.assertFalse(list(self.target.rglob('*.epub')))
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'waiting')

    def test_declared_oversize_publisher_file_is_refused_before_transfer(self):
        worker,item,request,job,catalog=self.prepare('public')
        ReadingProfiles(self.db).save('book',{'formats':['epub'],'maximumGB':.01})
        manifest={'maximum':64*1024**2,'expectedSize':32*1024**2,'extension':'.epub'}
        with self.patches('public',item),patch('storiesonhand_web.public_imports.FreeCatalog.resolve',return_value=(copy.deepcopy(item),manifest)),patch.object(worker,'transfer') as transfer:worker.run(job)
        transfer.assert_not_called();self.assertFalse(list(self.target.rglob('*.epub')))
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'waiting')

    def test_existing_chapter_validation_cannot_replace_a_new_manual_state(self):
        worker,item,request,job,catalog=self.prepare('native')
        with self.patches('native',item):worker.run(job)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'available')
        Jobs(self.db).update(job,state='downloading')
        captured=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone();original=self.engine.validate_file
        def changed(*args,**kwargs):
            result=original(*args,**kwargs)
            with closing(self.engine.connection()) as other,other:other.execute("UPDATE acquisition_job SET state='manual' WHERE id=?",(job,))
            return result
        with patch.object(self.engine,'validate_file',side_effect=changed),self.assertRaises(ServiceError):worker.existing(self.db,captured,item)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'manual')
