"""Bounded saved-request backfill and fictional read-only operation pages."""
from contextlib import closing,contextmanager
from pathlib import Path
from unittest.mock import patch
import secrets,sqlite3,tempfile,unittest
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.app import create_app
from storiesonhand_web.demo import create_demo
from owner_fixture import owner_proof


class Catalog:
    def details(self,item):return item
    def cached(self,key,operation,**kwargs):return operation()


class SavedRequestBackfillTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.url='https://fixture.example.invalid';self.config={'data_dir':str(self.root),'public_url':self.url,'session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional owner'},'disable_background':True,
            'engine':{'configured':True,'test_library':str(self.root/'testing')}}
        self.app=create_app(self.config,catalog=Catalog());self.engine=self.app.extensions['engine'];self.client=self.app.test_client()
        self.addCleanup(lambda:self.app.extensions['video_library_work'].executor.shutdown(wait=True))
        with self.client.session_transaction(base_url=self.url) as session:session.update(user_id=1,owner_session=owner_proof(self.config),csrf='fictional-proof')
        self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        self.library=Library(self.db);self.jobs=Jobs(self.db);self.serial=0

    def post(self,path,body):return self.client.post(path,json=body,base_url=self.url,headers={'X-CSRF-Token':'fictional-proof'})

    def catalog(self):
        self.serial+=1;item={'kind':'movie','title':'Fictional Film '+str(self.serial),'provider':'tmdb','providerId':str(self.serial),'ref':'tmdb:movie:'+str(self.serial),'destination':'Movies'}
        return self.library.catalog(kind='movie',provider='tmdb',provider_id=str(self.serial),title=item['title'],metadata=item)

    def save(self,owner=1,manual=False):
        catalog=self.catalog();identity=self.library.request(Principal(owner,True,owner==1),catalog)
        with self.db:self.db.execute("INSERT INTO request_state VALUES(?,'saved','gather-test')",(identity,))
        self.engine.remember_start_mode(self.db,identity,manual)
        return identity,catalog

    def test_resume_http_never_loops_over_saved_requests_and_worker_batches_without_duplicates(self):
        for _ in range(45):self.save()
        with patch.object(self.engine,'enqueue',wraps=self.engine.enqueue) as enqueue:
            response=self.post('/api/admin/engine',{'enabled':True});self.assertEqual(response.status_code,200);self.assertTrue(response.json['backfillPending']);self.assertEqual(response.json['started'],0);enqueue.assert_not_called()
            first=self.engine.enqueue_saved_requests(self.db);self.assertGreater(first,0);self.assertLessEqual(first,20);self.assertEqual(enqueue.call_count,first)
            for _ in range(50):self.engine.enqueue_saved_requests(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],45)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription').fetchone()[0],45)

    def test_backfill_preserves_approval_history_retirement_and_current_owner_access(self):
        pending,_=self.save();history,_=self.save();retired,catalog=self.save();normal,_=self.save();manual,_=self.save(manual=True)
        accounts=Accounts(self.db,self.config['owner']);disabled_owner=accounts.external('emby','fictional','disabled','Fictional disabled')['id'];restricted_owner=accounts.external('emby','fictional','restricted','Fictional restricted')['id']
        disabled,_=self.save(disabled_owner);restricted,_=self.save(restricted_owner)
        with self.db:
            self.db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(pending,))
            self.db.execute("UPDATE request_state SET state='imported',origin='seerr-history' WHERE request_id=?",(history,))
            self.db.execute('INSERT INTO media_retirement VALUES(?,?,?,?)',('tmdb:movie:'+str(catalog),catalog,1,0))
            self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?',(disabled_owner,))
        ContentPolicies(self.db).save(restricted_owner,{'allowedKinds':['book']});self.jobs.set_enabled(True)
        for _ in range(4):self.engine.enqueue_saved_requests(self.db)
        actual={r[0] for r in self.db.execute('SELECT request_id FROM job_subscription')};self.assertEqual(actual,{normal,manual})
        manual_state=self.db.execute('SELECT state FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=?',(manual,)).fetchone()[0];self.assertEqual(manual_state,'manual')

    def test_paused_manual_api_request_stays_manual_when_actual_worker_resumes(self):
        result=self.post('/api/requests',{'catalogId':self.catalog(),'manual':True});self.assertEqual(result.status_code,201);identity=result.json['id'];self.assertFalse(result.json['downloadsEnabled'])
        self.assertEqual(self.post('/api/admin/engine',{'enabled':True}).status_code,200)
        with patch.object(self.engine,'process') as process,patch.object(self.engine.services,'submit') as submit:self.engine.tick();process.assert_not_called();submit.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE request_id=?',(identity,)).fetchone()[0],'manual')

    def test_pause_during_batch_stops_further_scheduling(self):
        for _ in range(3):self.save()
        self.jobs.set_enabled(True);enqueue=self.engine.enqueue
        def first(*args,**kwargs):
            result=enqueue(*args,**kwargs);self.jobs.set_enabled(False);return result
        with patch.object(self.engine,'enqueue',side_effect=first) as schedule:self.assertEqual(self.engine.enqueue_saved_requests(self.db),1);schedule.assert_called_once()
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],1)

    def test_explicit_start_clears_manual_mode_before_options_are_changed(self):
        result=self.post('/api/requests',{'catalogId':self.catalog(),'manual':True});identity=result.json['id']
        self.jobs.set_enabled(True);self.engine.enqueue_saved_requests(self.db)
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/start',{}).status_code,200)
        self.assertEqual(self.db.execute('SELECT manual FROM saved_request_start WHERE request_id=?',(identity,)).fetchone()[0],0)
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/options',{'profileId':1}).status_code,200)
        self.assertEqual(self.engine.enqueue_saved_requests(self.db),0)
        self.assertFalse(self.db.execute('SELECT 1 FROM job_subscription WHERE request_id=?',(identity,)).fetchone())
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/start',{}).status_code,200)
        current=self.db.execute('SELECT j.state,j.unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0',(identity,)).fetchone()
        self.assertEqual(current['state'],'queued');self.assertFalse(__import__('json').loads(current['unit'])['manual'])

    def test_options_edit_of_never_started_paused_request_requires_explicit_start(self):
        identity,_=self.save(manual=True)
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/options',{'profileId':1}).status_code,200)
        self.jobs.set_enabled(True)
        self.assertEqual(self.engine.enqueue_saved_requests(self.db),0)
        self.assertFalse(self.db.execute('SELECT 1 FROM job_subscription WHERE request_id=?',(identity,)).fetchone())
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/start',{}).status_code,200)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription WHERE request_id=?',(identity,)).fetchone()[0],1)

    def test_stale_backfill_candidate_rechecks_new_explicit_start_hold(self):
        identity,_=self.save();self.jobs.set_enabled(True)
        @contextmanager
        def changed_before_lock():
            self.engine.hold_saved_request(self.db,identity)
            yield
        with patch.object(self.engine,'lock',changed_before_lock()),patch.object(self.engine,'enqueue') as enqueue:
            self.assertEqual(self.engine.enqueue_saved_requests(self.db),0);enqueue.assert_not_called()

    def test_paused_free_edition_resumes_only_with_recorded_rights_consent(self):
        item={'kind':'book','title':'Fictional Free Book','provider':'free-source','providerId':'gutenberg:1','ref':'free-source:gutenberg:1',
            'rightsUrl':'https://www.gutenberg.org/policy/permission.html','authors':['Fictional Author']}
        with patch('storiesonhand_web.free_catalog.FreeCatalog.resolve',return_value=(item,{})):
            self.assertEqual(self.post('/api/free-catalog/request',{'id':'gutenberg:1','rightsConfirmed':False}).status_code,400)
            result=self.post('/api/free-catalog/request',{'id':'gutenberg:1','rightsConfirmed':True})
        self.assertEqual(result.status_code,201);self.assertEqual(result.json['status'],'saved');identity=result.json['id']
        self.assertEqual(self.db.execute('SELECT source_id FROM free_request_rights WHERE request_id=?',(identity,)).fetchone()[0],'gutenberg:1')
        self.jobs.set_enabled(True);self.assertEqual(self.engine.enqueue_saved_requests(self.db),1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription WHERE request_id=?',(identity,)).fetchone()[0],1)

    def test_paused_reading_edition_change_resumes_in_manual_selection(self):
        item={'kind':'book','title':'Fictional Book','provider':'hardcover','providerId':'1','ref':'hardcover:1','authors':['Fictional Author'],'destination':'Books'}
        catalog=self.library.catalog(kind='book',provider='hardcover',provider_id='1',title=item['title'],metadata=item)
        identity=self.post('/api/requests',{'catalogId':catalog}).json['id']
        self.assertEqual(self.post('/api/requests/'+str(identity)+'/reading-edition',{'isbn':['0441172717']}).status_code,200)
        self.jobs.set_enabled(True);self.assertEqual(self.engine.enqueue_saved_requests(self.db),1)
        job=self.db.execute('SELECT state,unit FROM acquisition_job WHERE request_id=?',(identity,)).fetchone()
        self.assertEqual(job['state'],'manual');self.assertEqual(__import__('json').loads(job['unit'])['_edition']['isbn'],['9780441172719'])

    def test_deleted_saved_request_is_not_revived_by_a_stale_batch(self):
        identity,_=self.save();self.jobs.set_enabled(True);enqueue=self.engine.enqueue
        def deleted(request_id,*args,**kwargs):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('DELETE FROM request WHERE id=?',(request_id,))
            return enqueue(request_id,*args,**kwargs)
        with patch.object(self.engine,'enqueue',side_effect=deleted):self.assertEqual(self.engine.enqueue_saved_requests(self.db),0)
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_job').fetchone());self.assertFalse(self.db.execute('SELECT 1 FROM request WHERE id=?',(identity,)).fetchone())


class FictionalOperationsDemoTests(unittest.TestCase):
    def test_new_operation_views_have_read_only_fictional_data_without_backend_calls(self):
        with patch('sqlite3.connect',side_effect=AssertionError('Demo must not open a database')),patch('requests.sessions.Session.request',side_effect=AssertionError('Demo must not use a network')):
            client=create_demo().test_client()
            for page in ('calendar','wanted','backups','lists'):
                with client.get('/'+page) as response:self.assertEqual(response.status_code,200)
            for path in ('/api/calendar?start=2026-01-01&days=14','/api/wanted/missing','/api/wanted/cutoff','/api/admin/lists','/api/admin/backups'):
                response=client.get(path);self.assertEqual(response.status_code,200,path);self.assertTrue(response.json['readOnly'])
            rows=client.get('/api/wanted/missing?kind=tv').json;self.assertEqual(rows['total'],1);self.assertEqual(rows['items'][0]['kind'],'tv')
            self.assertFalse(client.get('/api/admin/backups').json['settings']['enabled']);self.assertEqual(client.get('/api/admin/backups').json['items'],[])
            for method,path in (('post','/api/wanted/search'),('post','/api/admin/manual-import'),('post','/api/admin/lists/1/sync'),('delete','/api/admin/lists/1'),('post','/api/admin/backups'),('post','/api/admin/backups/settings')):self.assertEqual(getattr(client,method)(path,json={}).status_code,403,path)
            self.assertEqual(client.get('/api/admin/backups/storiesonhand-20260101-000000.tar.gz').status_code,404)

    def test_operation_pagination_and_calendar_inputs_are_bounded(self):
        client=create_demo().test_client()
        for path in ('/api/wanted/missing?page=0','/api/wanted/missing?per_page=10000','/api/wanted/cutoff?kind=unknown','/api/calendar?days=10000','/api/calendar?start=9999-12-31','/api/calendar?start=invalid'):self.assertEqual(client.get(path).status_code,400,path)
        self.assertTrue(client.get('/api/wanted/missing?per_page=1').json['hasMore']);self.assertEqual(client.get('/api/wanted/missing?page=2&per_page=1').json['items'][0]['kind'],'tv')
