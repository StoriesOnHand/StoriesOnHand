"""Fictional read-only reconciliation; recovery must never send another add."""
import json,secrets,sqlite3,tempfile,time,unittest
from pathlib import Path
from unittest.mock import Mock,MagicMock,patch
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import Services,ServiceError
from owner_fixture import owner_proof


class ClientRecoveryTests(unittest.TestCase):
    def test_video_sab_preflight_outage_and_duplicate_receipt(self):
        service = Services({'_video_only':True, 'indexer_connector':{'url':'https://fixture.invalid'},
                            'download_clients':{'sabnzbd':{'url':'https://fixture.invalid','api_key':'fixture'}}})
        release = dict(protocol='usenet', providerId=1, url='https://fixture.invalid/release')
        empty = {'queue':{'slots':[], 'noofslots':'0'}}
        receipt = {'name':'Stories on Hand-1-2','category':'gather','nzo_id':'fixture'}
        with patch.object(service,'safe_link',return_value=True), patch.object(service,'payload') as fetch, patch.object(service,'call') as add:
            from storiesonhand_web.services import SubmissionUncertain
            for failure in (ServiceError('offline'), {'history':{'slots':[], 'noofslots':1}},
                            {'history':{'slots':[]},'status':False}, {'history':{'slots':[], 'error':'partial'}}):
                with patch.object(service,'sab',side_effect=[empty, failure]), self.assertRaises(SubmissionUncertain):
                    service.submit(release,'1-2')
            with patch.object(service,'sab',side_effect=[empty,{'history':{'slots':[receipt]}}]):
                self.assertEqual(service.submit(release,'1-2'),'sabnzbd:fixture')
            fetch.assert_not_called()
            add.assert_not_called()
            fetch.return_value = b'<nzb/>'
            add.return_value.json.return_value = {'status':True, 'nzo_ids':['new']}
            with patch.object(service,'sab',side_effect=[empty,{'history':{'slots':[]}}]):
                self.assertEqual(service.submit(release,'1-2'),'sabnzbd:new')
            add.assert_called_once()

    def test_lost_tag_does_not_clear_existing_hash_or_claim_ownership(self):
        service = Services({})
        session = MagicMock()
        session.__enter__.return_value = session
        session.get.return_value.status_code = 200
        session.get.return_value.json.side_effect = [[], [{'hash':'a'*40,'category':'personal'}]]
        with patch.object(service,'qb',return_value=(session,'https://fixture.invalid')), self.assertRaises(ServiceError):
            service.recover_submission({'protocol':'torrent','infoHash':'a'*40},'1-2')
        self.assertEqual(session.get.call_args.kwargs['params'], {'hashes':'a'*40})
        session.post.assert_not_called()

    def test_sab_queue_and_history_are_checked_by_exact_owned_name(self):
        service=Services({})
        with patch.object(service,'sab',side_effect=[{'queue':{'slots':[]}},{'history':{'slots':[{'name':'Stories on Hand-1-2','category':'gather','nzo_id':'fixture'}]}}]) as read:
            self.assertEqual(service.recover_submission({'protocol':'usenet'},'1-2'),'sabnzbd:fixture')
        self.assertEqual([c.args[0] for c in read.call_args_list],['queue','history'])
        self.assertTrue(all(c.kwargs=={'search':'Stories on Hand-1-2','limit':1000} for c in read.call_args_list))

    def test_sab_absence_requires_two_valid_empty_reads(self):
        service=Services({})
        with patch.object(service,'sab',side_effect=[{'queue':{'slots':[]}},{'history':{'slots':[]}}]):
            self.assertIsNone(service.recover_submission({'protocol':'usenet'},'1-2'))
        for reply in ({},{'queue':{}},{'queue':{'slots':None}},{'queue':{'slots':[{}]}},{'queue':{'slots':[{}]*1000}}):
            with self.subTest(replyType=type(reply).__name__),patch.object(service,'sab',return_value=reply),self.assertRaises(ServiceError):service.recover_submission({'protocol':'usenet'},'1-2')

    def test_sab_wrong_category_duplicate_or_missing_identity_stays_uncertain(self):
        good={'name':'Stories on Hand-1-2','category':'gather','nzo_id':'fixture'}
        for rows in ([dict(good,category='other')],[dict(good,nzo_id=None)],[good,dict(good,nzo_id='second')]):
            with self.subTest(rows=rows),patch.object(Services,'sab',side_effect=[{'queue':{'slots':[]}},{'history':{'slots':rows}}]),self.assertRaises(ServiceError):Services({}).recover_submission({'protocol':'usenet'},'1-2')

    def qb(self,rows,status=200):
        session=MagicMock();session.__enter__.return_value=session;session.get.return_value=Mock(status_code=status);session.get.return_value.json.return_value=rows
        service=Services({})
        with patch.object(service,'qb',return_value=(session,'https://fictional.invalid')):
            result=service.recover_submission({'protocol':'torrent','infoHash':'a'*40},'1-2')
        session.post.assert_not_called();return result

    def test_qb_recovery_requires_owned_unique_tag_category_and_hash(self):
        good={'category':'gather','tags':'gather-1-2','hash':'a'*40}
        self.assertEqual(self.qb([good]),'qbittorrent:gather-1-2');self.assertIsNone(self.qb([]))
        for rows in ([dict(good,category='other')],[dict(good,tags='gather-11-2')],[dict(good,hash='b'*40)],[good,good],None,{}):
            with self.subTest(rows=rows),self.assertRaises(ServiceError):self.qb(rows)
        with self.assertRaises(ServiceError):self.qb([],503)
        service=Services({});session=MagicMock();session.__enter__.return_value=session;session.get.return_value.status_code=200;session.get.return_value.json.return_value=[{'category':'gather','tags':'gather-1-2'}]
        with patch.object(service,'qb',return_value=(session,'https://fictional.invalid')),self.assertRaises(ServiceError):service.recover_submission({'protocol':'torrent'},'1-2')

    def test_chapter_recovery_reads_queue_or_completed_chapter(self):
        service=Services({});release={'protocol':'chapters','chapterId':7}
        for complete,queue,expected in ((True,[],'suwayomi:7'),(False,[{'chapter':{'id':7}}],'suwayomi:7'),(False,[],None)):
            with patch.object(service,'illustrated_graphql',return_value={'chapter':{'id':7,'isDownloaded':complete},'downloadStatus':{'queue':queue}}):self.assertEqual(service.recover_submission(release,'1-2'),expected)
        for stored,queue in (({'id':7},[]),({'id':7,'isDownloaded':'false'},[]),({'id':7,'isDownloaded':False},[{}])):
            with patch.object(service,'illustrated_graphql',return_value={'chapter':stored,'downloadStatus':{'queue':queue}}),self.assertRaises(ServiceError):service.recover_submission(release,'1-2')


class JobFixture:
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.config={'data_dir':self.temp.name,'engine':{'test_library':self.temp.name}}
        self.seed_jobs()

    def seed_jobs(self):
        self.engine=Engine(self.config,None);self.db=self.engine.connection();self.item={'kind':'movie','title':'Fictional Film','year':'2024','provider':'tmdb','providerId':'1','ref':'tmdb:movie:1','destination':'Movies'}
        lib=Library(self.db);cid=lib.catalog(kind='movie',provider='tmdb',provider_id='1',title=self.item['title'],metadata=self.item);self.request=lib.request(Principal(1,True,True),cid);self.jobs=Jobs(self.db);self.job=self.jobs.enqueue(self.request,cid)
        release={'protocol':'usenet','provider':'Fixture','providerId':1,'guid':'fictional','title':'Fictional.Film.2024.2160p','size':19*1024**3,'fetched':time.time()};release['assessment']=assess(release,self.item,{})
        self.jobs.releases(self.job,[release]);self.selected=self.jobs.choices(self.job)[0]['id'];self.jobs.update(self.job,state='uncertain',selected_release=self.selected)

    def tearDown(self):self.db.close();self.temp.cleanup()
    def state(self):return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job,)).fetchone()

class JobRecoveryTests(JobFixture,unittest.TestCase):
    def year_choice(self):
        from storiesonhand_core.accounts import Accounts
        Accounts(self.db,{'username':'owner'})
        self.engine.config['_video_only']=True
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free=1024**4
        self.enterContext(patch.object(self.engine.services,'download_protocols',return_value=['usenet']))
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='waiting',selected_release=None)
        rel=json.loads(self.db.execute('SELECT payload FROM acquisition_release').fetchone()[0])
        rel['title']='Fictional.Film.2023.2160p'
        rel['assessment']=assess(rel,self.engine.with_profile(self.db,self.item),{})
        self.assertFalse(rel['assessment']['eligible'])
        self.assertFalse(rel['assessment']['selectable'])
        with self.db:self.db.execute('UPDATE acquisition_release SET payload=?',(json.dumps(rel),))
        return self.jobs.choices(self.job)[0]['assessment']['yearReview']['token']

    def test_reviewed_year_is_once_and_bound_to_selected_copy(self):
        token=self.year_choice()
        def choose(actor=1,proof=token):
            self.engine.select(self.job,self.selected,actor=actor,year_review=proof)
        with self.assertRaises(ServiceError):choose()
        self.item['regionalReleaseDates']={'US':{'home':'2000-01-01'}}
        with self.db:self.db.execute('UPDATE catalog SET metadata=?',(json.dumps(self.item),))
        with self.assertRaises(ServiceError):choose(999)
        with self.assertRaises(PermissionError):choose(None)
        with self.assertRaises(ValueError):choose(proof='a'*64)
        with self.assertRaises(ValueError):choose(proof=None)
        choose()
        with patch.object(self.engine.services,'submit',return_value='sabnzbd:fixture') as submit,patch.object(self.engine,'poll'):
            self.engine.tick()
            submit.assert_called_once()
            self.assertEqual(self.db.execute("SELECT count(*) FROM engine_setting WHERE key GLOB 'video-force:*'").fetchone()[0],0)
        self.assertEqual(json.loads(self.db.execute('SELECT metadata FROM catalog').fetchone()[0])['year'],'2024')
        self.assertFalse(self.jobs.choices(self.job)[0]['assessment']['selectable'])

    def test_changed_copy_loses_year_approval(self):
        token=self.year_choice()
        self.item['regionalReleaseDates']={'US':{'home':'2000-01-01'}}
        with self.db:self.db.execute('UPDATE catalog SET metadata=?',(json.dumps(self.item),))
        self.engine.select(self.job,self.selected,actor=1,year_review=token)
        with self.db:self.db.execute("UPDATE acquisition_release SET payload=json_set(payload,'$.title','Fictional.Film.2023.1080p')")
        with patch.object(self.engine.services,'submit') as submit:
            self.engine.tick()
            submit.assert_not_called()

    def test_force_is_one_admin_choice_and_never_skips_dates(self):
        from storiesonhand_web import video_guard
        from storiesonhand_core.accounts import Accounts
        Accounts(self.db,{'username':'owner'})
        self.config['_video_only']=True
        self.engine.config['_video_only']=True
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free=1024**4
        self.enterContext(patch.object(self.engine.services,'download_protocols',return_value=['usenet']))
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='waiting',selected_release=None)
        with self.db:
            video_guard.mark(self.db,self.state(),'failure')
        def force(actor=1):
            self.engine.select(self.job,self.selected,actor=actor)
        with self.assertRaises(ServiceError):force()
        self.item['regionalReleaseDates']={'US':{'home':'2000-01-01'}}
        with self.db:self.db.execute('UPDATE catalog SET metadata=?',(json.dumps(self.item),))
        with self.assertRaises(ServiceError):force(999)
        with self.assertRaises(ServiceError):self.engine.search(self.job)
        with patch.object(self.engine.services,'search',return_value=([],1)):
            self.engine.search(self.job,actor=1)
        force()
        with self.assertRaises(ValueError):force()
        with patch.object(self.engine.services,'submit',return_value='sabnzbd:fixture') as submit,patch.object(self.engine,'poll'):
            self.engine.tick()
            submit.assert_called_once()
            self.assertEqual(self.db.execute('SELECT count(*) FROM engine_setting WHERE key GLOB "video-force:*"').fetchone()[0],0)
            with self.assertRaises(ValueError):force()
            with self.assertRaises(ServiceError):video_guard.reserve(self.db,self.state(),self.item,'submit')

    def test_pending_protocol_survives_refresh_and_worker_restart(self):
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free = 1024**4
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='manual',selected_release=None)
        self.engine.select(self.job,self.selected)
        payload=json.loads(self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(self.selected,)).fetchone()[0])
        self.jobs.releases(self.job,[dict(payload,protocol='torrent',infoHash='a'*40)])
        restarted=Engine(self.config,None)
        with patch.object(restarted.services,'submit',return_value='sabnzbd:fixture') as submit,patch.object(restarted,'poll'):
            restarted.tick()
        submit.assert_called_once()
        self.assertEqual(submit.call_args.args[0]['protocol'],'usenet')


    def second_job(self):
        lib=Library(self.db)
        item=dict(self.item,providerId='2',ref='tmdb:movie:2')
        cid=lib.catalog(kind='movie',provider='tmdb',provider_id='2',title=item['title'],metadata=item)
        request=lib.request(Principal(2,True,True),cid)
        return self.jobs.enqueue(request,cid)

    def test_busy_title_does_not_starve_another_users_pending_choice(self):
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free = 1024**4
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='manual',selected_release=None)
        other=self.second_job()
        self.jobs.update(other,state='manual')
        payload=json.loads(self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(self.selected,)).fetchone()[0])
        with self.db:
            second=self.jobs.record_release(other,dict(payload,protocol='torrent',seeders=20))
        self.engine.select(self.job,self.selected)
        self.engine.select(other,second)
        held=self.state()['catalog_id']
        with patch.object(self.engine,'video_operation_busy',side_effect=lambda db,cid:cid==held),patch.object(self.engine.services,'submit',return_value='qbittorrent:fixture') as submit,patch.object(self.engine,'poll'):
            self.engine.tick()
        submit.assert_called_once()
        self.assertEqual(submit.call_args.args[1],f'{other}-{second}')
        self.assertEqual([tuple(row) for row in self.db.execute('SELECT job_id,release_id FROM release_selection')],[(self.job,self.selected)])

    def test_sab_receipt_cannot_be_claimed_from_another_users_job(self):
        other=self.second_job()
        self.jobs.update(other,state='downloading',client_id='sabnzbd:fixture')
        with patch.object(self.engine.services,'recover_submission',return_value='sabnzbd:fixture'),self.assertRaises(ServiceError):
            self.engine.recover_submission(self.job,True)
        self.assertEqual(self.state()['state'],'uncertain')
        self.assertIsNone(self.state()['client_id'])

    def test_disconnected_protocol_does_not_stop_a_working_download(self):
        with self.db:
            payload=json.loads(self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(self.selected,)).fetchone()[0])
            new=self.jobs.record_release(self.job,dict(payload,guid='torrent',protocol='torrent',seeders=10))
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='downloading',client_id='sabnzbd:existing')
        self.engine.select(self.job,new,replace=True)
        with patch.object(self.engine.services,'stop_owned') as stop,patch.object(self.engine,'poll'):
            self.engine.tick()
            stop.assert_not_called()
        self.assertEqual(self.state()['client_id'],'sabnzbd:existing')

    def test_second_queued_selection_is_not_searched_automatically(self):
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='manual',selected_release=None)
        other=self.second_job()
        payload=json.loads(self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(self.selected,)).fetchone()[0])
        with self.db:
            second=self.jobs.record_release(other,payload)
        self.engine.select(self.job,self.selected)
        self.engine.select(other,second)
        with patch.object(self.engine,'process') as automatic,patch.object(self.engine.services,'submit',return_value='sabnzbd:first'),patch.object(self.engine,'poll'):
            self.engine.tick()
            automatic.assert_not_called()

    def test_expired_manual_selection_never_falls_through_to_auto(self):
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='queued',selected_release=None)
        self.engine.select(self.job,self.selected)
        with self.db:
            self.db.execute("UPDATE acquisition_release SET payload=json_set(payload,'$.fetched',1)")
        with patch.object(self.engine,'process') as automatic:
            self.engine.tick()
            automatic.assert_not_called()
        self.assertEqual(self.state()['state'],'manual')

    def test_restart_does_not_replay_interrupted_selection_after_absence_review(self):
        with self.db:
            self.db.execute('INSERT INTO release_selection VALUES(?,?,0)',(self.job,self.selected))
        with patch.object(self.engine.services,'recover_submission',return_value=None):
            self.engine.recover_submission(self.job,True)
        self.jobs.set_enabled(True)
        with patch.object(self.engine,'perform_selection') as replay:
            self.engine.tick()
            replay.assert_not_called()
        self.assertEqual(self.state()['state'],'manual')

    def test_indexer_refresh_cannot_retarget_an_unconfirmed_receipt(self):
        def payload():
            return json.loads(self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(self.selected,)).fetchone()[0])
        original=payload()
        self.jobs.releases(self.job,[dict(original,protocol='torrent',infoHash='b'*40)])
        self.assertEqual(payload()['protocol'],original['protocol'])

    def test_late_selection_during_dispatch_is_not_queued(self):
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='manual',selected_release=None)
        def race(*args):
            self.jobs.update(self.job,state='submitting',selected_release=self.selected)
            return assess(*args)
        with patch('storiesonhand_core.acquisition.assess',side_effect=race),self.assertRaises(ValueError):
            self.engine.select(self.job,self.selected)
        self.assertIsNone(self.db.execute('SELECT * FROM release_selection').fetchone())

    def test_dispatch_consumes_selection_before_client_call(self):
        self.enterContext(patch('storiesonhand_web.storage.shutil.disk_usage')).return_value.free = 1024**4
        self.jobs.set_enabled(True)
        self.jobs.update(self.job,state='manual',selected_release=None)
        self.engine.select(self.job,self.selected)
        with patch.object(self.engine.services,'submit',side_effect=SystemExit), self.assertRaises(SystemExit):
            self.engine.dispatch(self.db,self.state(),self.selected,manual=True)
        self.assertEqual(self.state()['state'],'submitting')
        self.assertIsNone(self.db.execute('SELECT * FROM release_selection').fetchone())

    def test_found_download_is_tracked_without_submit_even_with_downloads_paused(self):
        with patch.object(self.engine.services,'recover_submission',return_value='sabnzbd:fixture') as read,patch.object(self.engine.services,'submit') as submit:
            self.assertTrue(self.engine.recover_submission(self.job)['recovered']);submit.assert_not_called()
        self.assertEqual(self.state()['state'],'downloading');self.assertEqual(self.state()['client_id'],'sabnzbd:fixture');self.assertEqual(self.state()['selected_release'],self.selected)

    def test_absence_does_not_release_slot_until_admin_explicitly_confirms(self):
        with patch.object(self.engine.services,'recover_submission',return_value=None),patch.object(self.engine.services,'submit') as submit:
            self.assertTrue(self.engine.recover_submission(self.job)['needsConfirmation']);self.assertEqual(self.state()['state'],'uncertain')
            self.engine.recover_submission(self.job,True);submit.assert_not_called()
        self.assertEqual(self.state()['state'],'manual');self.assertIsNone(self.state()['selected_release']);self.assertIsNone(self.state()['client_id'])

    def test_client_failure_detach_and_content_revocation_cannot_clear_submission(self):
        with patch.object(self.engine.services,'recover_submission',side_effect=ServiceError()),self.assertRaises(ServiceError):self.engine.recover_submission(self.job,True)
        self.assertEqual(self.state()['state'],'uncertain')
        with patch.object(self.engine,'permitted',return_value=False),patch.object(self.engine.services,'recover_submission') as read,self.assertRaises(ValueError):self.engine.recover_submission(self.job,True)
        read.assert_not_called();self.assertEqual(self.state()['state'],'uncertain')
        self.jobs.update(self.job,detached=1)
        with self.assertRaises(ValueError):self.engine.recover_submission(self.job,True)

    def test_changed_request_during_client_read_cannot_resume(self):
        def changed(*args):
            other=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')
            with other:other.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(self.job,))
            other.close();return 'sabnzbd:fixture'
        with patch.object(self.engine.services,'recover_submission',side_effect=changed),self.assertRaises(ValueError):self.engine.recover_submission(self.job,True)
        self.assertEqual(self.state()['state'],'uncertain')

    def test_worker_overlap_during_client_read_keeps_submission_quarantined(self):
        def busy(*args):
            other=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')
            with other:other.execute("INSERT INTO engine_setting VALUES('worker-lease',?)",(str(time.time()+300),))
            other.close();return 'sabnzbd:fixture'
        with patch.object(self.engine.services,'recover_submission',side_effect=busy),self.assertRaises(ValueError):self.engine.recover_submission(self.job,True)
        self.assertEqual(self.state()['state'],'uncertain');self.assertIsNone(self.state()['client_id'])

    def test_clearing_an_uncertain_season_pack_holds_episode_fallback(self):
        self.jobs.set_enabled(True);item=dict(self.item,kind='tv',ref='tmdb:tv:1',destination='TV Shows')
        with self.db:
            self.db.execute('UPDATE catalog SET kind=?,metadata=?',(item['kind'],json.dumps(item)))
            self.db.execute("UPDATE acquisition_job SET unit_key='season-pack:1',unit=? WHERE id=?",(json.dumps({'season':1,'_pack':[{'episode':1},{'episode':2}]}),self.job))
        self.jobs.enqueue(self.request,self.state()['catalog_id'],{'key':'s01e01','season':1,'episode':1})
        with patch.object(self.engine.services,'recover_submission',return_value=None):self.engine.recover_submission(self.job,True)
        self.assertEqual(self.state()['state'],'manual');self.assertTrue(json.loads(self.state()['unit'])['_submissionReviewHold'])
        with patch.object(self.engine,'process') as process,patch.object(self.engine.services,'submit') as submit:
            self.engine.tick();process.assert_not_called();submit.assert_not_called()


class RecoveryApiTests(JobFixture,unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.config={'data_dir':self.temp.name,'engine':{'test_library':self.temp.name}}
        from storiesonhand_web.app import create_app
        from storiesonhand_core.accounts import Accounts,AuthSessions
        self.config.update(public_url='https://fictional.invalid',session_secret=secrets.token_urlsafe(40),disable_background=True,owner={'username':'owner'})
        class Catalog:
            def cached(self,key,operation,**kwargs):return operation()
            def details(self,item):return item
        self.app=create_app(self.config,catalog=Catalog());self.app.config['TESTING']=True
        self.seed_jobs()
        self.admin=self.app.test_client();self.member=self.app.test_client()
        users=Accounts(self.db,self.config['owner']);member=users.external('emby','fixture-server','member','Member')['id']
        proof=AuthSessions(self.db,self.config['session_secret']).create(member,{'provider':'emby','server_id':'fixture-server','remote_id':'member'})
        with self.admin.session_transaction(base_url=self.config['public_url']) as session:session.update(owner_session=owner_proof(self.config),user_id=1,csrf='fixture')
        with self.member.session_transaction(base_url=self.config['public_url']) as session:session.update(user_id=member,media_session=proof,csrf='fixture')

    def post(self,client,body,csrf=True):
        return client.post('/api/admin/jobs/'+str(self.job)+'/recover',base_url=self.config['public_url'],json=body,headers={'X-CSRF-Token':'fixture'} if csrf else {})

    def test_recovery_api_is_admin_only_csrf_protected_and_confirmation_is_typed(self):
        with patch.object(Services,'recover_submission') as read:
            self.assertEqual(self.post(self.member,{}).status_code,403)
            self.assertEqual(self.post(self.admin,{},False).status_code,403)
            self.assertEqual(self.post(self.admin,{'confirmAbsent':'true'}).status_code,400)
            read.assert_not_called()
        self.assertEqual(self.state()['state'],'uncertain')

    def test_stale_confirmation_cannot_clear_another_selection(self):
        with patch.object(Services,'recover_submission',return_value=None) as read:
            response=self.post(self.admin,{'confirmAbsent':True,'releaseId':self.selected+1})
            self.assertEqual(response.status_code,400)
            read.assert_not_called()
        self.assertEqual(self.state()['state'],'uncertain')

    def test_video_confirmation_requires_original_release(self):
        self.config['_video_only'] = True
        with patch.object(Services,'recover_submission',return_value=None) as read:
            self.assertEqual(self.post(self.admin,{'confirmAbsent':True}).status_code,400)
            read.assert_not_called()
            self.assertEqual(self.state()['state'],'uncertain')
            self.assertEqual(self.post(self.admin,{'confirmAbsent':True,'releaseId':self.selected}).status_code,200)
            self.assertEqual(self.state()['state'],'manual')

    def test_recovery_api_requires_explicit_absence_review_and_never_adds(self):
        with patch.object(Services,'recover_submission',return_value=None),patch.object(Services,'submit') as submit:
            response=self.post(self.admin,{});self.assertEqual(response.status_code,200);self.assertTrue(response.json['needsConfirmation']);self.assertEqual(self.state()['state'],'uncertain')
            response=self.post(self.admin,{'confirmAbsent':True});self.assertEqual(response.status_code,200);self.assertEqual(self.state()['state'],'manual');submit.assert_not_called()


class YearApprovalApiTests(JobFixture,unittest.TestCase):
    def setUp(self):
        with patch.dict('os.environ',STORIESONHAND_VIDEO_ONLY='1'):
            RecoveryApiTests.setUp(self)

    def test_year_review_requires_video_admin_csrf_and_explicit_force(self):
        app=self.app
        body=dict(force=True,yearReview='b'*64,releaseId=self.selected)
        def post(source,values,csrf=True):
            client=app.test_client()
            with source.session_transaction(base_url=self.config['public_url']) as original:
                with client.session_transaction(base_url=self.config['public_url']) as target:
                    target.update(original)
            return client.post(f'/api/admin/jobs/{self.job}/select',base_url=self.config['public_url'],
                               json=values,headers={'X-CSRF-Token':'fixture'} if csrf else {})
        with patch.object(Engine,'select') as select:
            self.assertEqual(post(self.member,body).status_code,403)
            self.assertEqual(post(self.admin,body,False).status_code,403)
            self.assertEqual(post(self.admin,dict(body,force=False)).status_code,400)
            select.assert_not_called()
            self.assertEqual(post(self.admin,body).status_code,200)
            select.assert_called_once_with(self.job,self.selected,replace=False,actor=1,year_review=body['yearReview'])

if __name__=='__main__':unittest.main()
