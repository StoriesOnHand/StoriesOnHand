"""Real worker I/O must yield to web writes and reject stale request snapshots."""
from contextlib import closing
from pathlib import Path
from unittest.mock import Mock,patch
import hashlib,json,secrets,sqlite3,tempfile,threading,time,unittest
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.request_options import RequestOptions
from storiesonhand_web.app import create_app
from owner_fixture import owner_proof


class Catalog:
    def details(self,item):return item
    def cached(self,key,operation,**kwargs):return operation()


class WorkerConcurrencyTests(unittest.TestCase):
    def test_blocked_search_respects_timer_and_leaves_job_for_review(self):
        from storiesonhand_web import video_guard
        self.engine.config['_video_only']=True
        self.jobs.update(self.identity,state='blocked')
        def current():return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        with patch.object(self.engine.services,'search',return_value=([],1)) as search,patch.object(self.engine.services,'submit') as submit:
            self.engine.search(self.identity,actor=1)
            with self.assertRaisesRegex(video_guard.ServiceError,'cooling down'):
                self.engine.search(self.identity,actor=1)
            self.assertEqual(current()['state'],'blocked')
            search.assert_called_once();submit.assert_not_called()

    def test_search_response_rechecks_privilege_after_final_rating_lookup(self):
        from storiesonhand_core.content_policy import ContentPolicies
        ContentPolicies(self.db).save(1,{'movieRating':'PG'})
        calls=0
        def rated(item):
            nonlocal calls
            calls+=1
            if calls==3:
                with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            return dict(item,usRatingChecked=True,usRatingCheckedAt=time.time(),certification='PG',usRatings=['PG'])
        with patch.object(self.engine.catalog,'details',side_effect=rated),patch.object(self.engine.services,'search',return_value=([dict(self.release_data,assessment=assess(self.release_data,self.item,{}))],1)),patch.object(self.engine.services,'submit') as submit:
            response=self.post('/api/admin/jobs/'+str(self.identity)+'/search',{})
            self.assertEqual(calls,3);self.assertEqual(response.status_code,403);self.assertNotIn('items',response.get_json());submit.assert_not_called()

    def test_search_response_rechecks_permission_content_and_detachment_after_provider_io(self):
        from storiesonhand_core.content_policy import ContentPolicies
        for change in ('permission','content','detached'):
            with self.subTest(change=change):
                def changed(item,unit,**kwargs):
                    if change=='permission':
                        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
                    elif change=='content':ContentPolicies(self.db).save(1,{'allowedKinds':['book']})
                    else:
                        with self.db:self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(self.identity,))
                    return [dict(self.release_data,assessment=assess(self.release_data,item,unit))],1
                with patch.object(self.engine.services,'search',side_effect=changed),patch.object(self.engine.services,'submit') as submit:
                    response=self.post('/api/admin/jobs/'+str(self.identity)+'/search',{})
                    self.assertIn(response.status_code,(400,403,404));self.assertNotIn('items',response.get_json());submit.assert_not_called()
                with self.db:
                    self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=1')
                    self.db.execute('UPDATE acquisition_job SET detached=0 WHERE id=?',(self.identity,))
                ContentPolicies(self.db).save(1,{'allowedKinds':['movie','book']})

    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.url='https://fixture.example.invalid';self.config={'data_dir':str(self.root),'public_url':self.url,'session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional owner'},'disable_background':True,
            'engine':{'configured':False,'downloads_root':str(self.root/'downloads'),'test_library':str(self.root/'testing')}}
        (self.root/'downloads').mkdir();(self.root/'testing').mkdir()
        self.app=create_app(self.config,catalog=Catalog());self.engine=self.app.extensions['engine'];self.client=self.app.test_client()
        self.engine.services.config['download_clients']={'sabnzbd':{'url':'http://sab.invalid'}}
        self.addCleanup(lambda:self.app.extensions['video_library_work'].executor.shutdown(wait=True))
        with self.client.session_transaction(base_url=self.url) as session:session.update(owner_session=owner_proof(self.config),user_id=1,csrf='fictional-csrf')
        self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        self.library=Library(self.db);self.jobs=Jobs(self.db);self.jobs.set_enabled(True)
        self.item={'kind':'movie','title':'Fictional Film','year':2024,'provider':'tmdb','providerId':'1','ref':'tmdb:movie:1','destination':'Movies',
                   'regionalReleaseDates':{'US':{'home':'2024-01-01'}}}
        self.catalog=self.library.catalog(kind='movie',provider='tmdb',provider_id='1',title=self.item['title'],metadata=self.item)
        self.request=self.library.request(Principal(1,True,True),self.catalog);RequestOptions(self.db).save(Principal(1,True,True),self.request,{})
        self.identity=self.engine.enqueue(self.request,dict(self.item,catalogId=self.catalog))
        other=dict(self.item,title='Another Fictional Film',providerId='2',ref='tmdb:movie:2')
        self.other=self.library.catalog(kind='movie',provider='tmdb',provider_id='2',title=other['title'],metadata=other)
        self.started=threading.Event();self.release=threading.Event();self.errors=[];self.threads=[]
        self.addCleanup(self.finish)
        self.release_data={'title':'Fictional.Film.2024.1080p.WEB-DL','protocol':'usenet','provider':'Fictional index','guid':'fictional-release','size':2*1024**3,'fetched':time.time()}

    def finish(self):
        self.release.set()
        for thread in self.threads:thread.join(5)

    def worker(self):
        def run():
            try:self.engine.tick()
            except Exception as error:self.errors.append(type(error).__name__)
        thread=threading.Thread(target=run);self.threads.append(thread);thread.start();self.assertTrue(self.started.wait(2))

    def post(self,path,body):return self.client.post(path,json=body,base_url=self.url,headers={'X-CSRF-Token':'fictional-csrf'})

    def add_while_blocked(self):
        finished=threading.Event();responses=[]
        def add():
            responses.append(self.post('/api/requests',{'catalogId':self.other}));finished.set()
        thread=threading.Thread(target=add);self.threads.append(thread);thread.start()
        try:self.assertTrue(finished.wait(1),'Background I/O blocked an unrelated request write.');self.assertEqual(responses[0].status_code,201)
        finally:self.release.set();thread.join(3)

    def slow_search(self,item,unit):
        self.started.set();self.release.wait(5)
        return [dict(self.release_data,assessment=assess(self.release_data,item,unit))],True

    def test_actual_tick_provider_wait_does_not_block_unrelated_post(self):
        with patch.object(self.engine.inventory,'matches',return_value=[]),patch.object(self.engine.services,'search',side_effect=self.slow_search),patch.object(self.engine.services,'submit',return_value='sabnzbd:fictional') as submit,patch('storiesonhand_web.engine.shutil.disk_usage',return_value=Mock(free=1024**4)):
            self.worker();self.add_while_blocked();self.finish()
            submit.assert_called_once()
        self.assertEqual(self.errors,[])

    def test_actual_tick_hash_wait_does_not_block_post_and_detach_prevents_publication(self):
        source=self.root/'downloads'/'Fictional.mkv';source.write_bytes(b'fictional media'*100)
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();item=self.engine.with_profile(self.db,self.engine.item(self.db,job))
        self.jobs.releases(self.identity,[dict(self.release_data,assessment=assess(self.release_data,item,json.loads(job['unit'])))])
        release_id=self.db.execute('SELECT id FROM acquisition_release').fetchone()[0];self.jobs.update(self.identity,state='importing',client_id='sabnzbd:fixture',selected_release=release_id)
        original_digest=hashlib.file_digest
        def slow_hash(stream,*args,**kwargs):
            self.started.set();self.release.wait(5);return original_digest(stream,*args,**kwargs)
        record={'streams':[{'codec_type':'video','width':1920,'height':1080}],'format':{'duration':'120'}}
        with patch.object(self.engine.services,'progress',return_value={'state':'importing','progress':100,'path':'/data/downloads/Fictional.mkv'}),patch.object(self.engine,'validate_file',return_value=record),patch('storiesonhand_web.engine.hashlib.file_digest',side_effect=slow_hash),patch('storiesonhand_web.engine.shutil.disk_usage',return_value=Mock(free=1024**4)):
            self.worker()
            removed=self.client.delete('/api/requests/'+str(self.request),json={},base_url=self.url,headers={'X-CSRF-Token':'fictional-csrf'});self.assertEqual(removed.status_code,200)
            self.add_while_blocked();self.finish()
        self.assertEqual(self.errors,[]);self.assertTrue(source.exists());self.assertFalse(list((self.root/'testing').rglob('*.mkv')))
        row=self.db.execute('SELECT state,detached FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();self.assertTrue(row['detached']);self.assertNotEqual(row['state'],'available')

    def test_options_change_during_provider_wait_detaches_old_job_without_submission(self):
        with patch.object(self.engine.inventory,'matches',return_value=[]),patch.object(self.engine.services,'search',side_effect=self.slow_search),patch.object(self.engine.services,'submit') as submit:
            self.worker()
            response=self.post('/api/requests/'+str(self.request)+'/options',{'profileId':1});self.assertEqual(response.status_code,200)
            self.release.set();self.finish();submit.assert_not_called()
        row=self.db.execute('SELECT detached,state FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();self.assertTrue(row['detached']);self.assertNotEqual(row['state'],'downloading');self.assertEqual(self.errors,[])

    def test_unit_change_during_dispatch_disk_read_prevents_final_submission(self):
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();item=self.engine.with_profile(self.db,self.engine.item(self.db,job));self.jobs.releases(self.identity,[dict(self.release_data,assessment=assess(self.release_data,item,json.loads(job['unit'])))])
        release_id=self.db.execute('SELECT id FROM acquisition_release').fetchone()[0]
        def changed(*args):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('UPDATE acquisition_job SET unit=? WHERE id=?',(json.dumps({'manual':True}),self.identity))
            return Mock(free=1024**4)
        from storiesonhand_web.engine import JobChanged
        with patch('storiesonhand_web.engine.shutil.disk_usage',side_effect=changed),patch.object(self.engine.services,'submit') as submit,self.assertRaises(JobChanged):self.engine.dispatch(self.db,job,release_id)
        submit.assert_not_called();self.assertEqual(json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()[0]),{'manual':True})

    def test_tv_expansion_during_scope_change_does_not_create_obsolete_children(self):
        self.jobs.update(self.identity,detached=1)
        item={'kind':'tv','title':'Fictional Show','provider':'tmdb','providerId':'3','ref':'tmdb:tv:3','destination':'TV Shows'}
        catalog=self.library.catalog(kind='tv',provider='tmdb',provider_id='3',title=item['title'],metadata=item)
        request=self.library.request(Principal(1,True,True),catalog);RequestOptions(self.db).save(Principal(1,True,True),request,{})
        identity=self.engine.enqueue(request,dict(item,catalogId=catalog))
        def metadata(path):
            self.started.set();self.release.wait(5)
            if path=='tv/3':return {'status':'Ended','seasons':[{'season_number':1,'episode_count':2,'air_date':'2020-01-01'}]}
            return {'episodes':[{'episode_number':n,'air_date':'2020-01-01'} for n in (1,2)]}
        self.engine.catalog.tmdb=metadata
        with patch.object(self.engine.services,'submit') as submit:
            self.worker();changed=self.post('/api/requests/'+str(request)+'/options',{'profileId':2});self.assertEqual(changed.status_code,200)
            self.release.set();self.finish();submit.assert_not_called()
        self.assertEqual(self.db.execute("SELECT count(*) FROM acquisition_job WHERE catalog_id=? AND unit_key<>'title'",(catalog,)).fetchone()[0],0);self.assertTrue(self.db.execute('SELECT detached FROM acquisition_job WHERE id=?',(identity,)).fetchone()[0]);self.assertEqual(self.errors,[])

    def test_approval_change_during_copy_blocks_publication_and_keeps_client_for_retry(self):
        source=self.root/'downloads'/'Fictional.mkv';source.write_bytes(b'fictional media'*100)
        self.jobs.update(self.identity,state='importing',client_id='sabnzbd:fixture')
        original_digest=hashlib.file_digest
        def slow_hash(stream,*args,**kwargs):self.started.set();self.release.wait(5);return original_digest(stream,*args,**kwargs)
        record={'streams':[{'codec_type':'video','width':1920,'height':1080}],'format':{'duration':'120'}}
        with patch.object(self.engine.services,'progress',return_value={'state':'importing','progress':100,'path':'/data/downloads/Fictional.mkv'}),patch.object(self.engine,'validate_file',return_value=record),patch('storiesonhand_web.engine.hashlib.file_digest',side_effect=slow_hash),patch('storiesonhand_web.engine.shutil.disk_usage',return_value=Mock(free=1024**4)):
            self.worker()
            with self.db:self.db.execute("UPDATE request_approval SET state='declined' WHERE request_id=?",(self.request,))
            self.release.set();self.finish()
        self.assertFalse(list((self.root/'testing').rglob('*.mkv')));self.assertTrue(source.exists());row=self.db.execute('SELECT state,client_id FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();self.assertEqual(tuple(row),('blocked','sabnzbd:fixture'));self.assertEqual(self.errors,[])

    def test_explicit_import_retry_reviews_changed_profile_without_new_submission(self):
        source=self.root/'downloads'/'Fictional.mkv';source.write_bytes(b'fictional media'*100)
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();item=self.engine.with_profile(self.db,self.engine.item(self.db,job));unit=json.loads(job['unit']);unit['_profileAtSubmission']='previous-profile'
        self.jobs.releases(self.identity,[dict(self.release_data,assessment=assess(self.release_data,item,unit))]);release_id=self.db.execute('SELECT id FROM acquisition_release').fetchone()[0]
        with self.db:self.db.execute("UPDATE acquisition_job SET state='blocked',unit=?,client_id='sabnzbd:fixture',selected_release=? WHERE id=?",(json.dumps(unit),release_id,self.identity))
        record={'streams':[{'codec_type':'video','width':1920,'height':1080}],'format':{'duration':'120'}}
        with patch.object(self.engine.services,'progress',return_value={'state':'importing','progress':100,'path':'/data/downloads/Fictional.mkv'}),patch.object(self.engine,'validate_file',return_value=record),patch('storiesonhand_web.engine.shutil.disk_usage',return_value=Mock(free=1024**4)),patch.object(self.engine.services,'submit') as submit,patch.object(self.engine.services,'search') as search:
            self.assertEqual(self.engine.retry_import(self.db,self.request,actor_id=1),1)
            current=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone();self.engine.poll(self.db,current);submit.assert_not_called();search.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()[0],'available');self.assertTrue(source.exists());self.assertEqual(len(list((self.root/'testing').rglob('*.mkv'))),1)

    def test_process_preserves_new_manual_paused_or_blocked_state_during_existing_chapter_validation(self):
        from storiesonhand_web.library_delivery import LibraryDelivery
        from storiesonhand_web.native_reading import NativeReading
        series='https://www.webtoons.com/en/canvas/fictional/list?title_no=123'
        url='https://www.webtoons.com/en/canvas/fictional/chapter-1/viewer?title_no=123&episode_no=1'
        chapter=NativeReading.chapter_identity('webtoon',series,url)
        item={'kind':'webtoon','title':'Fictional Chapter Story','provider':'native-reading','providerId':'fictional','ref':'native-reading:webtoon:fictional','destination':'Webtoons','nativeSource':{'source':'webtoon','url':series}}
        catalog=self.library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
        request=self.library.request(Principal(1,True,True),catalog);identity=self.jobs.enqueue(request,catalog,{'key':'chapter:'+chapter['id'],'chapterId':chapter['id'],'number':1,'name':'Fictional chapter','_native':chapter})
        initial=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone();folder=LibraryDelivery(self.config).destination(item,dict(initial),chapter=True);folder.mkdir(parents=True)
        target=folder/('Chapter 000001 - '+chapter['id']+'.cbz');target.write_bytes(b'fictional existing archive')
        for state in ('manual','paused','blocked'):
            with self.subTest(state=state):
                self.jobs.update(identity,state='queued');job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
                def changed(*args):
                    with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('UPDATE acquisition_job SET state=? WHERE id=?',(state,identity))
                with patch.object(self.engine.inventory,'entries',return_value=[]),patch.object(self.engine,'validate_file',side_effect=changed),patch.object(self.engine.native_chapters,'source_matches',return_value=True),patch.object(self.engine.native_chapters,'start') as start:self.engine.process(self.db,job);start.assert_not_called()
                current=self.db.execute('SELECT state,imported FROM acquisition_job WHERE id=?',(identity,)).fetchone();self.assertEqual(current['state'],state);self.assertIsNone(current['imported']);self.assertEqual(target.read_bytes(),b'fictional existing archive')
