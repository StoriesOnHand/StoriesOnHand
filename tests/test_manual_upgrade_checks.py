"""Explicit Wanted upgrade checks bypass only automatic RSS search suppression."""
import json,time,unittest
from unittest.mock import patch
from storiesonhand_core.acquisition import assess
from storiesonhand_core.library import Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web.engine import JobChanged
from storiesonhand_web.upgrades import UpgradeMonitor
import test_saved_resume_demo as fixtures


class ManualUpgradeCheckTests(unittest.TestCase):
    post=fixtures.SavedRequestBackfillTests.post
    catalog=fixtures.SavedRequestBackfillTests.catalog
    save=fixtures.SavedRequestBackfillTests.save

    def setUp(self):
        fixtures.SavedRequestBackfillTests.setUp(self)
        request,catalog=self.save();self.jobs.set_enabled(True);self.jobs.set_feed_enabled(True)
        self.identity=self.engine.enqueue(request,{'catalogId':catalog,'kind':'movie'})
        Profiles(self.db)
        quality={'source':'TRaSH-Guides/Guides','application':'radarr','profile':{'items':[{'name':'Bluray-1080p','allowed':True},{'name':'WEBDL-1080p','allowed':True}],
            'cutoff':'Bluray-1080p','upgradeAllowed':True,'cutoffFormatScore':0,'minUpgradeFormatScore':1},'formats':[],'maxSizeGB':20,
            'acquisitionReady':True,'implementationStatus':'custom-formats-v1','videoPolicy':{'upgrades':True,'sizes':[]}}
        with self.db:self.db.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(quality),))
        self.release={'title':'Fictional.Film.1.1080p.WEB-DL','protocol':'usenet','provider':'Fictional provider','guid':'baseline','size':2*1024**3,'fetched':time.time()}
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        item=self.engine.with_profile(self.db,self.engine.item(self.db,job))
        self.jobs.releases(self.identity,[dict(self.release,assessment=assess(self.release,item,json.loads(job['unit'])))])
        baseline=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(self.identity,)).fetchone()[0]
        folder=self.root/'testing';folder.mkdir();(folder/'fictional.mkv').write_bytes(b'fictional video')
        self.jobs.update(self.identity,state='available',selected_release=baseline,imported=json.dumps({'root':'test','files':['fictional.mkv']}))
        feed=self.engine.release_feed;feed.sources=[{'id':1}];feed.cache={1:[]};feed.checked={1:time.time()}
        with self.db:self.db.execute("INSERT INTO engine_setting VALUES('upgrade-fallback-next',?)",(str(time.time()+3600),))
        self.monitor=UpgradeMonitor(self.engine)

    def queue(self):
        response=self.post('/api/wanted/search',{'jobIds':[self.identity,self.identity],'upgrades':True})
        self.assertEqual(response.status_code,200);self.assertEqual(response.json['count'],1)

    def test_feed_cannot_replace_baseline_or_stage_a_newly_blocked_candidate(self):
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        candidate=dict(self.release,title='Fictional.Film.1.1080p.Bluray')
        with patch.object(self.monitor,'verify_baseline',return_value=True) as verify:
            self.assertFalse(self.monitor.queue_feed(self.db,job,[candidate]))
            verify.assert_not_called()
            with patch('storiesonhand_web.upgrades.release_management.is_blocked',side_effect=[False,True]):
                self.assertFalse(self.monitor.queue_feed(self.db,job,[dict(candidate,guid='changed')]))
            verify.assert_called_once()
        rows=self.db.execute('SELECT payload FROM acquisition_release').fetchall()
        self.assertEqual(len(rows),1)
        self.assertEqual(json.loads(rows[0][0])['title'],self.release['title'])
        self.assertIsNone(self.monitor.previous(self.db,self.identity))

    def test_feed_upgrade_respects_manual_selection_during_verification(self):
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        candidate=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
        def choose(*args):
            with self.db:
                self.db.execute('INSERT INTO release_selection(job_id,release_id) VALUES(?,?)',
                                (self.identity,job['selected_release']))
            return True
        with patch.object(self.monitor,'verify_baseline',side_effect=choose) as verify:
            self.assertFalse(self.monitor.queue_feed(self.db,job,[candidate]))
            verify.assert_called_once()
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_release').fetchone()[0],1)
        self.assertEqual(self.db.execute('SELECT release_id FROM release_selection').fetchone()[0],job['selected_release'])
        self.assertIsNone(self.monitor.previous(self.db,self.identity))

    def test_feed_upgrade_does_not_stage_after_a_manual_job_change(self):
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        candidate=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
        def change(*args):
            with self.db:self.db.execute("UPDATE acquisition_job SET unit=? WHERE id=?",(json.dumps({'manual':True}),self.identity))
            return True
        with patch.object(self.monitor,'verify_baseline',side_effect=change):
            self.assertFalse(self.monitor.queue_feed(self.db,job,[candidate]))
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_release').fetchone()[0],1)

    def test_video_feed_upgrade_rechecks_window_and_failure_cooldown(self):
        from storiesonhand_web import video_guard
        self.engine.config['_video_only']=True
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        candidate=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
        with patch.object(self.monitor,'verify_baseline',return_value=True):
            self.assertFalse(self.monitor.queue_feed(self.db,job,[candidate]))
        def fail(*args):
            with self.db:video_guard.mark(self.db,job,'failure')
            return True
        with patch.object(video_guard,'waiting',return_value=None),patch.object(self.monitor,'verify_baseline',side_effect=fail) as verify:
            self.assertFalse(self.monitor.queue_feed(self.db,job,[candidate]))
            verify.assert_called_once()
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_release').fetchone()[0],1)
        self.assertIsNone(self.monitor.previous(self.db,self.identity))

    def test_automatic_upgrade_observes_unconfirmed_home_window(self):
        self.jobs.set_feed_enabled(False)
        with patch.object(self.engine.services,'search',return_value=([],[])) as search, \
                patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db)
            search.assert_not_called()
        self.assertIsNone(self.monitor.previous(self.db,self.identity))

    def test_healthy_rss_manual_check_searches_once_and_automatic_checks_stay_on_feed(self):
        with patch.object(self.engine.services,'search',return_value=([],[])) as search,patch.object(self.engine.services,'submit') as submit,patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db);search.assert_not_called()
            self.queue();self.queue()
            self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_upgrade_check').fetchone()[0],1)
            self.monitor.refresh_one(self.db);search.assert_called_once();submit.assert_not_called()
            self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_upgrade_check').fetchone()[0],0)
            self.monitor.refresh_one(self.db);search.assert_called_once()

    def test_queued_check_obeys_pause_and_live_requesting_actor_permission(self):
        self.queue();self.jobs.set_enabled(False)
        with patch.object(self.engine.services,'search') as search:
            self.monitor.refresh_one(self.db);search.assert_not_called()
            self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_upgrade_check').fetchone()[0],1)
            self.jobs.set_enabled(True)
            with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            self.monitor.refresh_one(self.db);search.assert_not_called()
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_upgrade_check').fetchone()[0],0)

    def test_permission_revocation_during_manual_search_prevents_dispatch(self):
        self.queue()
        def revoked(item,unit):
            with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            release=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
            return [dict(release,assessment=assess(release,item,unit))],[]
        with patch.object(self.engine.services,'search',side_effect=revoked) as search,patch.object(self.engine,'dispatch') as dispatch,patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db);search.assert_called_once();dispatch.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()[0],'available')

    def scheduled_upgrade(self,change,guid='better'):
        from storiesonhand_core import movie_availability
        self.jobs.set_feed_enabled(False)
        def provider(item,unit):
            change()
            release=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid=guid)
            return [dict(release,assessment=assess(release,item,unit))],[]
        with patch.object(movie_availability,'waiting',return_value=None),patch.object(self.engine.services,'search',side_effect=provider) as search,patch.object(self.engine,'dispatch') as dispatch,patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db)
            search.assert_called_once()
            dispatch.assert_not_called()
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_release').fetchone()[0],1)
        self.assertIsNone(self.monitor.previous(self.db,self.identity))

    def test_scheduled_search_leaves_manual_selection_untouched(self):
        def select():
            with self.db:self.db.execute('INSERT INTO release_selection(job_id,release_id) SELECT id,selected_release FROM acquisition_job WHERE id=?',(self.identity,))
        self.scheduled_upgrade(select)
        self.assertEqual(self.db.execute('SELECT count(*) FROM release_selection').fetchone()[0],1)

    def test_scheduled_search_rejects_baseline_guid_reuse(self):
        self.scheduled_upgrade(lambda:None,guid=self.release['guid'])
        self.assertEqual(json.loads(self.db.execute('SELECT payload FROM acquisition_release').fetchone()[0])['title'],self.release['title'])

    def test_scheduled_search_rechecks_failure_during_search(self):
        from storiesonhand_web import video_guard
        self.engine.config['_video_only']=True
        def fail():
            row=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
            with self.db:video_guard.mark(self.db,row,'failure')
        self.scheduled_upgrade(fail)

    def test_scheduled_search_discards_a_newly_blocked_result(self):
        with patch('storiesonhand_web.upgrades.release_management.is_blocked',return_value=True):
            self.scheduled_upgrade(lambda:None)

    def test_scheduled_upgrade_uses_current_results_and_ignores_own_search_timer(self):
        from storiesonhand_core import movie_availability
        self.jobs.set_feed_enabled(False)
        self.engine.config['_video_only']=True
        def provider(item,unit):
            release=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='fresh')
            fresh=dict(release,assessment=assess(release,item,unit))
            self.jobs.releases(self.identity,[dict(fresh,guid='cached')])
            return [fresh],[]
        with patch.object(movie_availability,'waiting',return_value=None),patch.object(self.engine.services,'search',side_effect=provider),patch.object(self.engine,'dispatch') as dispatch,patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db)
            dispatch.assert_called_once()
            selected=dispatch.call_args.args[2]
            payload=self.db.execute('SELECT payload FROM acquisition_release WHERE id=?',(selected,)).fetchone()[0]
            self.assertEqual(json.loads(payload)['guid'],'fresh')

    def test_verified_manual_upgrade_uses_normal_dispatch_and_keeps_existing_file(self):
        self.queue()
        def better_copy(item,unit):
            release=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
            return [dict(release,assessment=assess(release,item,unit))],[]
        with patch.object(self.engine.services,'search',side_effect=better_copy),patch.object(self.engine,'dispatch') as dispatch,patch.object(self.engine,'validate_file',return_value={}):
            self.monitor.refresh_one(self.db);dispatch.assert_called_once()
        self.assertTrue((self.root/'testing'/'fictional.mkv').exists())
        self.assertIsNotNone(self.monitor.previous(self.db,self.identity))

    def test_missing_retained_copy_does_not_block_another_upgrade_check(self):
        self.jobs.update(self.identity,imported=json.dumps({
            'root':'test','files':['fictional.mkv','removed previous copy.mkv'],
            'currentFiles':['fictional.mkv']}))
        self.queue()
        with patch.object(self.engine.services,'search',return_value=([],[])) as search,patch.object(self.engine,'validate_file',return_value={}) as probe:
            self.monitor.refresh_one(self.db)
            search.assert_called_once()
            self.assertEqual([call.args[0].name for call in probe.call_args_list],['fictional.mkv'])

    def test_upgrade_checks_do_not_cross_delivery_roots(self):
        baseline={'root':'test','files':['fictional.mkv']}
        # Same filename in a different root must never prove the recorded copy.
        self.engine.config['engine'].update(import_mode='shared-library',library_root=str(self.root/'testing'))
        self.queue()
        with patch.object(self.engine,'validate_file') as probe,patch.object(self.engine.services,'search') as search:
            self.monitor.refresh_one(self.db)
            search.assert_not_called()
            self.assertFalse(self.monitor.verify_baseline(baseline,{'kind':'movie'},{}))
            probe.assert_not_called()

    def test_invalid_or_missing_current_paths_cannot_prove_a_baseline(self):
        filename='fictional.mkv'
        with patch.object(self.engine,'validate_file') as probe:
            for current in ([], [None], ['not owned.mkv'], ['../fictional.mkv'], [str(self.root/'testing'/filename)]):
                with self.subTest(current=current):
                    imported={'root':'test','files':[filename,*current], 'currentFiles':current}
                    self.assertFalse(self.monitor.verify_baseline(imported,{'kind':'movie'},{}))
            probe.assert_not_called()

    def test_pause_during_file_validation_prevents_provider_search(self):
        self.queue()
        def pause(*args,**kwargs):self.jobs.set_enabled(False);return {}
        with patch.object(self.engine,'validate_file',side_effect=pause),patch.object(self.engine.services,'search') as search:
            self.monitor.refresh_one(self.db);search.assert_not_called()

    def test_explicit_check_does_not_enable_profile_upgrades(self):
        self.queue()
        with self.db:
            definition=json.loads(self.db.execute('SELECT definition FROM quality_profile WHERE id=1').fetchone()[0]);definition['videoPolicy']['upgrades']=False
            self.db.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(definition),))
        with patch.object(self.engine.services,'search') as search:self.monitor.refresh_one(self.db);search.assert_not_called()

    def test_queue_is_globally_bounded_before_any_invalid_ids_are_inserted(self):
        with self.assertRaises(ValueError),self.db:UpgradeMonitor.request_checks(self.db,Principal(1,True,True),range(1,502))
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_upgrade_check').fetchone())

    def test_queued_delegate_content_restriction_prevents_search_for_other_owners_request(self):
        delegate=Accounts(self.db,self.config['owner']).external('emby','fictional','delegate','Fictional delegate')['id']
        with self.db:
            self.db.execute("INSERT INTO user_privilege VALUES(?,'requests.manage')",(delegate,))
            self.monitor.request_checks(self.db,Principal(delegate,True,False),[self.identity])
        ContentPolicies(self.db).save(delegate,{'allowedKinds':['book']})
        with patch.object(self.engine.services,'search') as search:self.monitor.refresh_one(self.db);search.assert_not_called()

    def final_dispatch_revocation(self,stage,content=False,rating=False):
        self.engine.config['engine'].update(import_mode='shared-library',library_root=str(self.root/'testing'),library_write_roots=[str(self.root/'testing')])
        with self.db:self.db.execute("INSERT INTO library_folder(name,path,kind) VALUES(?,?,'movie')",('Movies',str(self.root/'testing')))
        self.jobs.update(self.identity,imported=json.dumps({'root':'library','files':['fictional.mkv']}))
        if rating:
            actor=Accounts(self.db,self.config['owner']).external('emby','fictional','rating-delegate','Fictional delegate')['id']
            ContentPolicies(self.db).save(actor,{'movieRating':'PG'})
            with self.db:
                self.db.execute("INSERT INTO user_privilege VALUES(?,'requests.manage')",(actor,))
                catalog=self.db.execute('SELECT catalog_id FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()[0]
                metadata=json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog,)).fetchone()[0]);metadata['usRatings']=['PG']
                self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(metadata),catalog))
                self.monitor.request_checks(self.db,Principal(actor,True,False),[self.identity])
        else:self.queue()
        def better_copy(item,unit):
            release=dict(self.release,title='Fictional.Film.1.1080p.Bluray',guid='better')
            return [dict(release,assessment=assess(release,item,unit))],[]
        def revoke(*args,**kwargs):
            if rating:
                metadata['usRatings']=['R']
                with self.db:self.db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(metadata),catalog))
            elif content:ContentPolicies(self.db).save(1,{'allowedKinds':['book']})
            else:
                with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
            return 'fictional-digest' if stage=='digest' else None
        with patch.object(self.engine.services,'search',side_effect=better_copy),patch.object(self.engine,'validate_file',return_value={}),patch('storiesonhand_web.storage.require_free'),patch('storiesonhand_web.video_library_actions.VideoLibraryActions.policy',return_value={'replaceUpgrades':True}),patch('storiesonhand_web.video_library_actions.'+('digest' if stage=='digest' else 'VideoLibraryActions._idle'),side_effect=revoke) as delayed,patch.object(self.engine.services,'submit',return_value='qb:fictional') as submit:
            with self.assertRaises(JobChanged):self.monitor.refresh_one(self.db)
            delayed.assert_called_once();submit.assert_not_called()
        self.assertTrue((self.root/'testing'/'fictional.mkv').exists())
        job=self.db.execute('SELECT state,client_id FROM acquisition_job WHERE id=?',(self.identity,)).fetchone()
        self.assertEqual(job['state'],'available');self.assertIsNone(job['client_id'])

    def test_actor_demotion_during_playback_check_prevents_final_submission(self):
        self.final_dispatch_revocation('idle')

    def test_actor_demotion_during_hash_prevents_final_submission(self):
        with patch('storiesonhand_web.video_library_actions.VideoLibraryActions._idle'):
            self.final_dispatch_revocation('digest')

    def test_actor_content_restriction_during_playback_check_prevents_final_submission(self):
        self.final_dispatch_revocation('idle',content=True)

    def test_current_catalog_rating_is_used_after_playback_verification(self):
        self.final_dispatch_revocation('idle',rating=True)
