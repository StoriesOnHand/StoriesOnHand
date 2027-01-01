"""Variant, exact pack, and reversible file workflows use fictional temp media."""
from contextlib import closing
from pathlib import Path
from unittest.mock import Mock,patch
import copy,errno,json,os,shutil,sqlite3,stat,subprocess,tempfile,time,threading,unittest
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.request_options import RequestOptions
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.season_packs import pack_identity,reconcile
from storiesonhand_web.engine import Engine
from storiesonhand_web.season_packs import SeasonPacks
from storiesonhand_web.services import InvalidDownload,ServiceError
from storiesonhand_web.video_library_actions import VideoLibraryActions,digest
from storiesonhand_web.library_removal import fingerprint


class VideoWorkflowTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        self.lib=Library(self.db);self.jobs=Jobs(self.db);self.profiles=Profiles(self.db);self.admin=Principal(1,True,True)
        self.item={'kind':'movie','title':'Fictional Movie','provider':'tmdb','providerId':'123','ref':'tmdb:movie:123','destination':'Movies','year':2024,
                   'regionalReleaseDates':{'US':{'home':'2024-01-01'}}}
        self.identity=self.lib.catalog(kind='movie',provider='tmdb',provider_id='123',title=self.item['title'],metadata=self.item)
        self.library=self.root/'library';self.movies=self.library/'Movies';self.movies.mkdir(parents=True);self.downloads=self.root/'downloads';self.downloads.mkdir()
        folder=self.profiles.save_folder(self.admin,name='Movies',path='/fixture',kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(self.movies),folder))
        self.config={'data_dir':str(self.root),'engine':{'import_mode':'shared-library','library_root':str(self.library),'library_write_roots':[str(self.library)],'downloads_root':str(self.downloads)}}
        self.inventory=Mock();self.inventory.entries.return_value=[];self.inventory.active_paths.return_value=set()
        self.engine=Engine(self.config,None,self.inventory)
        self.record={'streams':[{'codec_type':'video','codec_name':'h264','width':1920,'height':1080}],'format':{'duration':'120'}}

    def test_managed_seed_client_submission(self):
        from unittest.mock import MagicMock
        services=self.engine.services
        self.config.update(_managed_seeds=True,_seed_minutes=43200,
                           indexer_connector={'url':'https://fixture.invalid'},
                           download_clients={'qbittorrent':{'save_path':'/data/downloads/gather'}})
        client=MagicMock()
        self.enterContext(patch.object(services,'qb',return_value=(client,'https://fixture.invalid')))
        self.enterContext(patch.object(services,'download_protocols',return_value=['torrent']))
        self.enterContext(patch.object(services,'safe_link',return_value=True))
        self.enterContext(patch.object(services,'qb_submission_lookup',return_value=[]))
        self.enterContext(patch.object(services,'confirm_qb_add'))
        services.submit(dict(protocol='torrent',providerId=1,url='magnet:fixture'),'1-2')
        data=client.post.call_args.kwargs['data']
        self.assertEqual(data['savepath'],'/data/downloads/gather/gather-1-2')
        self.assertEqual(data['ratioLimit'],'-1')
        self.assertEqual(data['inactiveSeedingTimeLimit'],'-1')
        self.assertEqual(data['shareLimitAction'],'Stop')
        self.assertEqual(data['seedingTimeLimit'],'43200')

    def test_seed_poll_indexes_once_and_refuses_ambiguous_tags(self):
        from storiesonhand_web.seeding import unique_seed_slots
        slots=[dict(tags=f'gather-{i}-1') for i in range(5000)]
        indexed=unique_seed_slots(iter(slots+[dict(tags='other, gather-2-1'),dict(tags=None)]))
        self.assertEqual(len(indexed),5000)
        self.assertIsNone(indexed['gather-2-1'])
        self.assertIs(indexed['gather-4999-1'],slots[-1])

    def test_elapsed_time_and_client_minimum_must_both_be_met_after_restart(self):
        from storiesonhand_web.seeding import ready
        policy=dict(hash='a'*40,minutes=1)
        slot=dict(category='gather',tags='fixture',hash=policy['hash'],state='stoppedUP',
                  progress=1,completion_on=1000,seeding_time=60,seeding_time_limit=1)
        with patch('storiesonhand_web.seeding.time.time',return_value=1120):
            self.assertTrue(ready(slot,'fixture',policy))
            for limit in (2,True,None,'1',-3):
                self.assertFalse(ready(dict(slot,seeding_time_limit=limit),'fixture',policy))
            self.assertTrue(ready(dict(slot,seeding_time=120,seeding_time_limit=2),'fixture',policy))
            self.assertFalse(ready(dict(slot,seeding_time=120,seeding_time_limit=2,completion_on=1001),'fixture',policy))
            self.assertFalse(ready(dict(slot,seeding_time=29),'fixture',policy))
            self.assertFalse(ready(dict(slot,state='stalledUP'),'fixture',policy))
            self.assertFalse(ready(dict(slot,seeding_time_limit=-1),'fixture',dict(policy,minutes=2)))

    def test_immediate_link_and_verified_seed_retirement(self):
        self.seed_retirement()

    def test_uncertain_seed_cleanup_is_never_replayed(self):
        import requests
        for failure in (requests.Timeout('fixture'),Mock(status_code=503),Mock(status_code=200,content=b'Fails.')):
            with self.subTest(failure=type(failure).__name__):
                case=type(self)('test_immediate_link_and_verified_seed_retirement')
                try:
                    case.setUp()
                    case.seed_retirement(failure)
                finally:
                    case.doCleanups()

    def seed_retirement(self,failure=None):
        from unittest.mock import MagicMock

        self.config.update(_video_only=True, _torrent_hold=0,_managed_seeds=True,_seed_minutes=43200, download_clients={'qbittorrent':{'url':'https://fixture.invalid','save_path':'/data/downloads'}})
        self.inventory.matches.return_value = []
        request = self.request()
        jid = self.jobs.enqueue(request, self.identity)
        self.jobs.set_enabled(True)
        def current():
            return self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (jid,)).fetchone()
        release = dict(title='Fictional.Movie.2024.1080p.WEB-DL.x264', protocol='torrent',
                       size=6*1024**3, seeders=20, provider='Fixture', providerId=1,
                       guid='fictional', fetched=time.time(), url='https://fixture.invalid/video')
        release['assessment'] = assess(release, self.item, {})
        self.jobs.releases(jid, [release])
        rid = self.jobs.choices(jid)[0]['id']
        tag = f'gather-{jid}-{rid}'
        disk = self.enterContext(patch('storiesonhand_web.engine.shutil.disk_usage'))
        disk.return_value.free = 1024**4
        submit = self.enterContext(patch.object(self.engine.services,'submit',return_value='qbittorrent:'+tag))
        self.engine.dispatch(self.db,current(),rid)
        self.assertEqual(current()['state'],'downloading',current()['message'])
        (self.downloads/tag).mkdir()
        source = self.downloads / tag / 'native.mkv'
        payload = b'fictional movie' * 1000
        source.write_bytes(payload)
        session = MagicMock()
        session.get.return_value.status_code = 200
        slot = dict(hash='a'*40, tags=tag, category='gather', state='uploading',
                    progress=1, completion_on=int(time.time()), save_path='/data/downloads/'+tag,content_path='/data/downloads/'+tag+'/native.mkv')
        session.get.return_value.json.return_value = [slot]
        self.enterContext(patch.object(self.engine.services,'qb',return_value=(session,'https://fixture.invalid')))
        self.enterContext(patch.object(self.engine,'validate_file',return_value=self.record))
        self.engine.poll(self.db,current())
        self.assertEqual(current()['state'],'available',current()['message'])
        target, = self.movies.rglob('*.mkv')
        self.assertEqual(target.read_bytes(),payload)

        from storiesonhand_web.seeding import finish_seeds
        self.assertTrue(source.samefile(target))
        slot.update(state='stoppedUP',seeding_time=2591999,completion_on=int(time.time())-2592002)
        files=[dict(name='native.mkv',size=len(payload),progress=1)]
        def get(url,**kwargs):
            result=Mock(status_code=200)
            result.json.return_value=files if url.endswith('/files') else [slot]
            return result
        session.get.side_effect=get
        session.post.return_value=Mock(status_code=200,content=b'')
        def check():
            # Reopen the persisted job with a fresh worker and a shorter new default.
            worker=Engine(dict(self.config,_seed_minutes=1),None,self.inventory)
            with closing(worker.connection()) as db, patch.object(worker.services,'qb',return_value=(session,'https://fixture.invalid')):
                finish_seeds(worker,db)
        check()
        session.post.assert_not_called()
        slot.update(seeding_time=2592001,state='uploading')
        check()
        slot.update(state='stoppedUP',seeding_time_limit=43201)
        check()
        session.post.assert_not_called()
        slot.update(seeding_time_limit=43200)
        def extend_during_manifest(url,**kwargs):
            if url.endswith('/files'):slot.update(seeding_time_limit=43201)
            return get(url,**kwargs)
        session.get.side_effect=extend_during_manifest
        check()
        self.assertEqual(slot['seeding_time_limit'],43201)
        session.post.assert_not_called()
        session.get.side_effect=get
        slot.update(state='stoppedUP',tags=tag+',other',seeding_time_limit=43200)
        check()
        slot.update(tags=tag)
        extra=source.with_name('extra')
        extra.write_bytes(b'unrelated')
        files.append(dict(name='extra',size=9,progress=1))
        check()
        files.pop()
        target.unlink()
        check()
        session.post.assert_not_called()
        os.link(source,target)
        check()
        session.post.assert_not_called()
        extra.rename(self.root/'unrelated')
        with self.db:self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(jid,))
        check()
        session.post.assert_not_called()
        with self.db:self.db.execute('UPDATE acquisition_job SET detached=0 WHERE id=?',(jid,))
        def share_during_manifest(url,**kwargs):
            if url.endswith('/files'):
                with self.db:
                    self.db.execute('''INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,client_id,updated)
                        VALUES(?, 'shared','{}','downloading',?, 'fixture')''',(self.identity,'qbittorrent-shared:'+'A'*40))
            return get(url,**kwargs)
        session.get.side_effect=share_during_manifest
        check()
        session.get.side_effect=get
        session.post.assert_not_called()
        with self.db:self.db.execute("UPDATE acquisition_job SET detached=1 WHERE unit_key='shared'")
        check()
        session.post.assert_not_called()
        with self.db:self.db.execute("DELETE FROM acquisition_job WHERE unit_key='shared'")
        from storiesonhand_core.job_history import history,install
        install(self.db)
        def send(*args,**kwargs):
            self.assertIn('cleanupAttempt',json.loads(current()['unit'])['_managedSeed'])
            if isinstance(failure,Exception):raise failure
            return failure or session.post.return_value
        session.post.side_effect=send
        check()
        check()
        session.post.assert_called_once()
        row=history(self.db,{'q':f'#{jid}'})['items'][0]
        self.assertEqual(row['state'],'available')
        self.assertEqual(row['seedReview'],failure is not None)
        self.assertEqual(row['seedMinimumMinutes'],43200)
        self.assertNotIn('a'*40,json.dumps(row))
        if failure is not None:
            self.assertEqual(history(self.db,{'status':'attention'})['total'],1)
            self.assertNotIn('removed',json.loads(current()['unit'])['_managedSeed'])
            self.assertTrue(source.samefile(target))
            return
        self.assertIn('removed',json.loads(current()['unit'])['_managedSeed'])
        self.assertEqual(session.post.call_args.kwargs['data'],{'hashes':'a'*40,'deleteFiles':'true'})
        source.unlink()
        self.assertEqual(target.read_bytes(),payload)
        self.assertEqual((self.root/'unrelated').read_bytes(),b'unrelated')

    def test_request_hold_import_recycle_restore(self):
        from unittest.mock import MagicMock
        from storiesonhand_web.library_removal import LibraryRemoval
        from storiesonhand_web.recycle_bin import RecycleBin

        self.config.update(_video_only=True, _torrent_hold=30, download_clients={'qbittorrent':{'url':'https://fixture.invalid'}})
        self.inventory.matches.return_value = []
        request = self.request()
        jid = self.jobs.enqueue(request, self.identity)
        self.jobs.set_enabled(True)
        def current():
            return self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (jid,)).fetchone()
        release = dict(title='Fictional.Movie.2024.1080p.WEB-DL.x264', protocol='torrent',
                       size=6*1024**3, seeders=20, provider='Fixture', providerId=1,
                       guid='fictional', fetched=time.time(), url='https://fixture.invalid/video')
        release['assessment'] = assess(release, self.item, {})
        self.jobs.releases(jid, [release])
        rid = self.jobs.choices(jid)[0]['id']
        tag = f'gather-{jid}-{rid}'
        disk = self.enterContext(patch('storiesonhand_web.engine.shutil.disk_usage'))
        disk.return_value.free = 1024**4
        submit = self.enterContext(patch.object(self.engine.services,'submit',return_value='qbittorrent:'+tag))
        self.engine.dispatch(self.db,current(),rid)
        self.assertEqual(current()['state'],'downloading',current()['message'])
        source = self.downloads / 'native.mkv'
        payload = b'fictional movie' * 1000
        source.write_bytes(payload)
        session = MagicMock()
        session.get.return_value.status_code = 200
        slot = dict(hash='a'*40, tags=tag, category='gather', state='uploading',
                    progress=1, completion_on=int(time.time()), content_path='/data/downloads/native.mkv')
        session.get.return_value.json.return_value = [slot]
        self.enterContext(patch.object(self.engine.services,'qb',return_value=(session,'https://fixture.invalid')))
        self.enterContext(patch.object(self.engine,'validate_file',return_value=self.record))
        self.engine.poll(self.db,current())
        self.assertEqual(current()['state'],'downloading',current()['message'])
        self.assertEqual(current()['progress'],100)
        self.assertFalse(list(self.movies.rglob('*.mkv')))
        slot['completion_on'] -= 1801
        self.engine.poll(self.db,current())
        self.assertEqual(current()['state'],'available',current()['message'])
        target, = self.movies.rglob('*.mkv')
        self.assertEqual(target.read_bytes(),payload)
        self.inventory.matches.side_effect = lambda item: [str(target)] if target.exists() else []
        removal = LibraryRemoval(self.config,self.db,self.inventory)
        recycle = RecycleBin(removal)
        recycle.set_policy(self.admin,{'retentionDays':7})
        plan = removal.preview(self.admin,self.identity,self.item)
        result = removal.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertFalse(target.exists())
        self.assertEqual(source.read_bytes(),payload)
        self.assertEqual(self.jobs.summary(request)['state'],'removed')
        with self.assertRaises(PermissionError):
            recycle.restore(Principal(2),result['recycleId'],self.item['title'])
        recycle.restore(self.admin,result['recycleId'],self.item['title'])
        self.assertEqual(target.read_bytes(),payload)
        self.assertEqual(source.read_bytes(),payload)
        self.assertEqual(self.jobs.summary(request)['state'],'available')
        submit.assert_called_once()
        session.post.assert_not_called()

    def request(self,variant='standard'):
        return self.lib.request(self.admin,self.identity,variant=variant)

    def test_two_variants_and_overrides_have_distinct_root_and_child_jobs(self):
        hd=self.request();uhd=self.request('4k');self.assertNotEqual(hd,uhd)
        RequestOptions(self.db).save(self.admin,hd,{'variant':'standard','profileId':None,'folderId':None})
        a=self.jobs.enqueue(hd,self.identity);b=self.jobs.enqueue(uhd,self.identity);self.assertNotEqual(a,b)
        c=self.jobs.enqueue(hd,self.identity,{'key':'s01e01','season':1,'episode':1});d=self.jobs.enqueue(uhd,self.identity,{'key':'s01e01','season':1,'episode':1});self.assertNotEqual(c,d)
        self.assertNotEqual(self.db.execute('SELECT scope_key FROM acquisition_job WHERE id=?',(a,)).fetchone()[0],self.db.execute('SELECT scope_key FROM acquisition_job WHERE id=?',(b,)).fetchone()[0])
        release={'title':'Fictional.Movie.2024.2160p.WEB-DL','protocol':'usenet','size':10*1024**3}
        for identity,expected in ((a,False),(b,True)):
            job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone();item=self.engine.with_profile(self.db,self.engine.item(self.db,job))
            self.assertEqual(assess(release,item,json.loads(job['unit']))['eligible'],expected)
        self.assertEqual(self.lib.request(self.admin,self.identity,variant='4k'),uhd)

    def test_profile_and_destination_overrides_are_validated_and_used(self):
        request=self.request('4k');target=self.library/'UHD';target.mkdir()
        folder=self.profiles.save_folder(self.admin,name='UHD',path='/uhd-fixture',kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
        options=RequestOptions(self.db);options.save(self.admin,request,{'variant':'4k','profileId':1,'folderId':folder})
        job=self.jobs.enqueue(request,self.identity);row=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone();item=self.engine.item(self.db,row)
        from storiesonhand_web.library_delivery import LibraryDelivery
        self.assertTrue(LibraryDelivery(self.config).destination(item,dict(row)).is_relative_to(target))
        self.jobs.update(job,state='downloading',client_id='fictional:active')
        with self.assertRaises(ValueError):options.save(self.admin,request,{'variant':'4k','folderId':None})

    def test_actual_hd_stream_cannot_satisfy_4k_even_with_a_4k_filename(self):
        path=self.movies/'Fictional.2160p.mkv';path.write_bytes(b'fictional media'*20)
        with patch('storiesonhand_web.engine.subprocess.run',return_value=Mock(returncode=0,stdout=json.dumps(self.record))):
            with self.assertRaises(InvalidDownload):self.engine.validate_file(path,'movie',dict(self.item,_variant='4k'))
            self.engine.validate_file(path,'movie',dict(self.item,_variant='standard'))

    def native_file(self,name='Old.Name.mkv'):
        path=self.movies/name;path.write_bytes(b'fictional video payload'*20)
        request=self.request();job=self.jobs.enqueue(request,self.identity)
        self.jobs.update(job,state='available',imported=json.dumps({'root':'library','existing':False,'files':[str(path.relative_to(self.library))]}))
        return path,job

    def test_rename_preview_is_read_only_and_execute_updates_native_tracking(self):
        source,job=self.native_file();subtitle=source.with_suffix('.en.srt');subtitle.write_text('1\n00:00:01,000 --> 00:00:02,000\nFictional\n')
        unrelated=self.movies/'unrelated.txt';unrelated.write_text('kept')
        actions=VideoLibraryActions(self.engine,self.db);before={str(p):p.read_bytes() for p in self.library.rglob('*') if p.is_file()}
        with patch.object(self.engine,'validate_file',return_value=self.record):
            plan=actions.preview(self.admin,self.identity,self.item)
            self.assertEqual(before,{str(p):p.read_bytes() for p in self.library.rglob('*') if p.is_file()})
            self.assertEqual(plan['fileCount'],2);self.assertTrue(plan['canApply'])
            result=actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertEqual(result['renamedFiles'],2);self.assertFalse(source.exists());self.assertFalse(subtitle.exists());self.assertEqual(unrelated.read_text(),'kept')
        stored=json.loads(self.db.execute('SELECT imported FROM acquisition_job WHERE id=?',(job,)).fetchone()[0]);self.assertTrue(all((self.library/p).is_file() for p in stored['files']))
        self.assertFalse(list(self.library.rglob('.stories-file-*')))

    def test_move_preserves_names_and_moves_subtitles_and_nfo_with_the_video(self):
        source,job=self.native_file()
        subtitle=source.with_suffix('.en.srt')
        subtitle.write_text('1\n00:00:01,000 --> 00:00:02,000\nFictional\n')
        metadata=source.with_suffix('.nfo')
        metadata.write_text('<movie><title>Fictional</title></movie>')
        unrelated=self.movies/'unrelated.txt'
        unrelated.write_text('kept')
        target=self.library/'Archive'
        target.mkdir()
        folder=self.profiles.save_folder(self.admin,name='Archive',path='/archive-fixture',kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
        actions=VideoLibraryActions(self.engine,self.db)
        plan=actions.move_preview(self.admin,self.identity,self.item,folder)
        self.assertTrue(source.exists())
        self.assertEqual(list(target.iterdir()),[])
        self.assertEqual(plan['fileCount'],3)
        result=actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertEqual(result['movedFiles'],3)
        self.assertEqual({path.name for path in target.iterdir()},{source.name,subtitle.name,metadata.name})
        self.assertEqual(list(self.movies.iterdir()),[unrelated])
        stored=json.loads(self.db.execute('SELECT imported FROM acquisition_job WHERE id=?',(job,)).fetchone()[0])
        self.assertEqual(stored['files'],[str((target/source.name).relative_to(self.library))])

    def transfer_fixture(self):
        source,job=self.native_file()
        target=self.library/'Archive';target.mkdir()
        folder=self.profiles.save_folder(self.admin,name='Archive',path='/transfer-fixture',kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
        actions=VideoLibraryActions(self.engine,self.db)
        plan=actions.move_preview(self.admin,self.identity,self.item,folder)
        entry=json.loads(self.db.execute('SELECT manifest FROM video_file_plan WHERE id=?',(plan['planId'],)).fetchone()[0])[0]
        return source,target/source.name,job,actions,plan['planId'],entry

    def test_distinct_mount_link_failure_falls_back_to_verified_transfer(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes();original_link=actions._link
        def separate_binds(old,new):
            if old==row['stage'] and new==row['target']:raise OSError(errno.EXDEV,'fixture mount boundary')
            return original_link(old,new)
        with patch.object(actions,'_link',side_effect=separate_binds):
            result=actions.execute(self.admin,self.identity,self.item,plan,self.item['title'])
        self.assertEqual(result['movedFiles'],1)
        self.assertEqual(target.read_bytes(),expected)
        self.assertFalse(source.exists())
        self.assertFalse(list(self.library.rglob('.stories-*')))
        stored=json.loads(self.db.execute('SELECT imported FROM acquisition_job WHERE id=?',(job,)).fetchone()[0])
        self.assertEqual(stored['files'],[row['target']])

    def test_incomplete_cross_mount_transfer_restores_original(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes();row['crossDevice']=True
        with self.db:self.db.execute('UPDATE video_file_plan SET manifest=? WHERE id=?',(json.dumps([row]),plan))
        fsync=os.fsync
        def failed_transfer(fd):
            if stat.S_ISREG(os.fstat(fd).st_mode):raise OSError(errno.EIO,'fixture failed sync')
            return fsync(fd)
        with patch('storiesonhand_web.video_library_actions.os.fsync',side_effect=failed_transfer) as sync:
            with self.assertRaises(ServiceError):actions.execute(self.admin,self.identity,self.item,plan,self.item['title'])
        sync.assert_called()
        journal=json.loads(self.db.execute('SELECT manifest FROM video_file_plan WHERE id=?',(plan,)).fetchone()[0])
        self.assertIn('copyIdentity',journal[0])
        self.assertEqual(source.read_bytes(),expected)
        self.assertFalse(target.exists())
        self.assertFalse(list(self.library.rglob('.stories-*')))

    def test_cross_mount_transfer_with_insufficient_space_leaves_original(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes();row['crossDevice']=True
        with self.db:self.db.execute('UPDATE video_file_plan SET manifest=? WHERE id=?',(json.dumps([row]),plan))
        with patch('storiesonhand_web.video_library_actions.shutil.disk_usage',return_value=Mock(free=0)):
            with self.assertRaisesRegex(ServiceError,'not have enough free space'):
                actions.execute(self.admin,self.identity,self.item,plan,self.item['title'])
        self.assertEqual(source.read_bytes(),expected)
        self.assertFalse(target.exists())
        self.assertFalse(list(self.library.rglob('.stories-*')))

    def test_recovery_of_interrupted_transfer_restores_original_after_unlink(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes()
        with self.db:self.db.execute("UPDATE video_file_plan SET state='executing' WHERE id=?",(plan,))
        actions._link(row['source'],row['stage'])
        actions._copy_target(plan,[row],row,None)
        actions._unlink(row['source'])
        self.assertFalse(source.exists())
        self.assertEqual(target.read_bytes(),expected)
        VideoLibraryActions(self.engine,self.db).recover()
        self.assertEqual(source.read_bytes(),expected)
        self.assertFalse(target.exists())
        self.assertFalse(list(self.library.rglob('.stories-*')))

    def test_recovery_cannot_remove_only_remaining_transfer_copies(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes()
        with self.db:self.db.execute("UPDATE video_file_plan SET state='executing' WHERE id=?",(plan,))
        actions._link(row['source'],row['stage'])
        actions._copy_target(plan,[row],row,None)
        actions._unlink(row['source']);actions._unlink(row['stage'])
        VideoLibraryActions(self.engine,self.db).recover()
        self.assertEqual(target.read_bytes(),expected)
        self.assertEqual((self.library/row['copyStage']).read_bytes(),expected)
        self.assertEqual(self.db.execute('SELECT state FROM video_file_plan WHERE id=?',(plan,)).fetchone()[0],'executing')

    def test_completed_recovery_retains_original_stage_when_destination_is_gone(self):
        source,target,job,actions,plan,row=self.transfer_fixture()
        expected=source.read_bytes()
        with self.db:self.db.execute("UPDATE video_file_plan SET state='executing' WHERE id=?",(plan,))
        actions._link(row['source'],row['stage']);actions._copy_target(plan,[row],row,None)
        actions._unlink(row['source'])
        with self.db:self.db.execute("UPDATE video_file_plan SET state='complete' WHERE id=?",(plan,))
        actions._unlink(row['copyStage']);target.unlink()
        VideoLibraryActions(self.engine,self.db).recover()
        self.assertEqual((self.library/row['stage']).read_bytes(),expected)
        self.assertEqual(self.db.execute('SELECT state FROM video_file_plan WHERE id=?',(plan,)).fetchone()[0],'complete')

    def test_move_refuses_destination_changed_after_preview(self):
        source,_job=self.native_file()
        destination=self.library/'Destination'
        destination.mkdir()
        other=self.library/'Other'
        other.mkdir()
        folder=self.profiles.save_folder(self.admin,name='Destination',path='/destination-fixture',kind='movie')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(destination),folder))
        actions=VideoLibraryActions(self.engine,self.db)
        plan=actions.move_preview(self.admin,self.identity,self.item,folder)
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(other),folder))
        with self.assertRaisesRegex(ServiceError,'destination changed'):
            actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertTrue(source.exists())
        self.assertEqual(list(destination.iterdir()),[])

    def test_changed_file_playback_and_conflicting_targets_stop_rename(self):
        source,_=self.native_file();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(self.admin,self.identity,self.item)
        source.write_bytes(b'changed fictional video')
        with self.assertRaises(ServiceError):actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertEqual(source.read_bytes(),b'changed fictional video')
        self.inventory.active_paths.return_value={str(source)}
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(ServiceError):actions.preview(self.admin,self.identity,self.item)
        self.inventory.active_paths.return_value=set()
        with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(self.admin,self.identity,self.item)
        target=self.library/plan['files'][0]['to'];target.parent.mkdir(parents=True,exist_ok=True);target.write_bytes(b'protected existing target')
        with self.assertRaises(ServiceError):actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        self.assertEqual(target.read_bytes(),b'protected existing target');self.assertTrue(source.exists())

    def test_interrupted_rename_rolls_back_original_name_on_recovery(self):
        source,_=self.native_file();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(self.admin,self.identity,self.item)
        row=json.loads(self.db.execute('SELECT manifest FROM video_file_plan WHERE id=?',(plan['planId'],)).fetchone()[0])[0]
        actions._link(row['source'],row['stage']);actions._link(row['stage'],row['target']);actions._unlink(row['source'])
        with self.db:self.db.execute("UPDATE video_file_plan SET state='executing' WHERE id=?",(plan['planId'],))
        actions.recover();self.assertTrue(source.exists());self.assertFalse((self.library/row['target']).exists());self.assertFalse((self.library/row['stage']).exists())

    def test_replacement_is_opt_in_and_preserves_download_and_new_copy(self):
        source,job_id=self.native_file();fresh=self.movies/'New.Copy.mkv';fresh.write_bytes(b'new fictional video'*30)
        download=self.downloads/'seeding.mkv';download.write_bytes(b'download kept')
        old={'imported':json.dumps({'root':'library','existing':False,'files':[str(source.relative_to(self.library))]}),'fingerprints':{str(source.relative_to(self.library)):{'fingerprint':fingerprint(source),'sha256':digest(source)}}}
        new={'imported':json.dumps({'root':'library','existing':False,'files':[str(fresh.relative_to(self.library))]})}
        job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone();actions=VideoLibraryActions(self.engine,self.db)
        self.assertFalse(actions.replace_upgrade(job,self.item,old,new));self.assertTrue(source.exists())
        actions.set_policy(self.admin,{'replaceUpgrades':True})
        with patch.object(self.engine,'validate_file',return_value=self.record):self.assertTrue(actions.replace_upgrade(job,self.item,old,new))
        self.assertFalse(source.exists());self.assertTrue(fresh.exists());self.assertEqual(download.read_bytes(),b'download kept')

    def test_admin_demotion_after_playback_read_stops_before_staging_or_rolls_back(self):
        Accounts(self.db,{'username':'Fictional owner'})
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(2,'fictional-admin','Fictional administrator',1)")
        actor=Principal(2,True,True);source,_=self.native_file();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(actor,self.identity,self.item)
        for phase in (1,2):
            with self.subTest(phase=phase):
                with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=2')
                calls=0
                def active():
                    nonlocal calls
                    calls+=1
                    if calls==phase:
                        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote,remote:remote.execute('UPDATE gather_user SET is_admin=0 WHERE id=2')
                    return set()
                self.inventory.active_paths.side_effect=active
                if phase==2:
                    self.inventory.active_paths.side_effect=None
                    with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(actor,self.identity,self.item)
                    self.inventory.active_paths.side_effect=active
                with self.assertRaises((PermissionError,ServiceError)):actions.execute(actor,self.identity,self.item,plan['planId'],self.item['title'])
                self.assertTrue(source.exists());self.assertFalse(list(self.library.rglob('.stories-file-*')))
                self.assertFalse((self.library/plan['files'][0]['to']).exists())
        self.inventory.active_paths.side_effect=None

    def test_title_retirement_content_and_folder_changes_during_playback_read_stop_rename(self):
        source,_=self.native_file();actions=VideoLibraryActions(self.engine,self.db)
        for change in ('retire','content','folder','mount'):
            with self.subTest(change=change):
                self.inventory.active_paths.side_effect=None
                with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(self.admin,self.identity,self.item)
                def active():
                    with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote,remote:
                        if change=='retire':remote.execute('INSERT OR REPLACE INTO media_retirement VALUES(?,?,?,?)',(self.item['ref'],self.identity,1,time.time()))
                        elif change=='content':ContentPolicies(remote).save(1,{'allowedKinds':['book']})
                        elif change=='folder':remote.execute('UPDATE library_folder SET path=?',(str(self.library/'different'),))
                        else:self.config['engine']['library_write_roots']=[]
                    return set()
                self.inventory.active_paths.side_effect=active
                with self.assertRaises((PermissionError,ServiceError)):actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
                self.assertTrue(source.exists());self.assertFalse((self.library/plan['files'][0]['to']).exists())
                with self.db:
                    self.db.execute('DELETE FROM media_retirement');self.db.execute('DELETE FROM user_content_policy');self.db.execute('UPDATE library_folder SET path=?',(str(self.movies),))
                self.config['engine']['library_write_roots']=[str(self.library)]
        self.inventory.active_paths.side_effect=None

    def test_opt_in_video_hardlinks_save_copy_work_and_fall_back_without_source_mutation(self):
        actions=VideoLibraryActions(self.engine,self.db);self.assertFalse(actions.policy()['hardlinkImports']);actions.set_policy(self.admin,{'hardlinkImports':True})
        source=self.downloads/'native.mkv';source.write_bytes(b'fictional native video'*30);original=source.read_bytes()
        job={'catalog_id':self.identity,'selected_release':1,'unit':'{}'}
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.engine.shutil.disk_usage') as disk,patch('storiesonhand_web.engine.shutil.copyfileobj',wraps=__import__('shutil').copyfileobj) as copy_file:
            from storiesonhand_web.storage import reserve_bytes
            disk.return_value.free=reserve_bytes(self.config)
            files=self.engine.import_files(job,'/data/downloads/native.mkv',self.item);copy_file.assert_not_called()
        target=self.library/files[0];self.assertTrue(target.samefile(source));self.assertEqual(source.read_bytes(),original)
        real_link=os.link
        other=dict(job,catalog_id=self.identity+1,selected_release=2)
        # A different filename simulates the next immutable release, avoiding an intentional conflict.
        source2=self.downloads/'another.mkv';source2.write_bytes(original)
        def cross_device(old,new,*args,**kwargs):
            if Path(old)==source2:raise OSError(errno.EXDEV,'fictional separate filesystem')
            return real_link(old,new,*args,**kwargs)
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.engine.shutil.disk_usage') as disk,patch('storiesonhand_web.engine.os.link',side_effect=cross_device),patch('storiesonhand_web.engine.shutil.copyfileobj',wraps=__import__('shutil').copyfileobj) as copy_file:
            disk.return_value.free=reserve_bytes(self.config)
            with self.assertRaisesRegex(ServiceError,'Not enough free space'):
                self.engine.import_files(other,'/data/downloads/another.mkv',dict(self.item,title='Another Fictional Movie'))
            copy_file.assert_not_called()
            disk.return_value.free=1024**4;files=self.engine.import_files(other,'/data/downloads/another.mkv',dict(self.item,title='Another Fictional Movie'));self.assertEqual(copy_file.call_count,1)
        self.assertFalse((self.library/files[0]).samefile(source2));self.assertEqual(source2.read_bytes(),original)

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'FFmpeg and ffprobe are required')
    def test_generated_video_hardlink_upgrade_preserves_both_downloads(self):
        self.config['engine']['minimum_free_gb']=0
        actions=VideoLibraryActions(self.engine,self.db)
        actions.set_policy(self.admin,{'hardlinkImports':True,'replaceUpgrades':True})
        job_id=self.jobs.enqueue(self.request(),self.identity)
        job=dict(self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone())
        def import_video(name,size,color,quality):
            source=self.downloads/name
            subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i',f'color=c={color}:s={size}:r=1',
                            '-t','32','-c:v','mpeg4','-threads','1',str(source)],check=True,timeout=30,capture_output=True)
            files=self.engine.import_files(job,None,dict(self.item,_release={'qualityFull':quality},_expectedResolution=int(size.split('x')[1])),local_source=source)
            self.assertEqual(len(files),1)
            self.assertTrue((self.library/files[0]).samefile(source))
            return source,files[0]
        original,first=import_video('original.mkv','1280x720','black','WEBDL-720p')
        original_bytes=original.read_bytes()
        previous={'root':'library','existing':False,'files':[first]}
        self.jobs.update(job_id,state='available',imported=json.dumps(previous))
        snapshot={'imported':json.dumps(previous),'fingerprints':{first:{
            'fingerprint':fingerprint(self.library/first),'sha256':digest(self.library/first)}}}
        job.update(unit=json.dumps({'_upgrade':True}),selected_release=27)
        upgraded,second=import_video('upgrade.mkv','1920x1080','blue','Bluray-1080p')
        self.assertNotEqual(first,second)
        new={'root':'library','existing':False,'files':[second]}
        self.jobs.update(job_id,imported=json.dumps(new))
        current=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(job_id,)).fetchone()
        self.assertTrue(actions.replace_upgrade(current,self.item,snapshot,current))
        self.assertFalse((self.library/first).exists())
        self.assertEqual(original.read_bytes(),original_bytes)
        self.assertTrue(upgraded.samefile(self.library/second))
        self.assertEqual(self.engine.validate_file(self.library/second,'movie',{'_expectedResolution':1080})['streams'][0]['height'],1080)

    def test_reviewed_adoption_records_unknown_source_without_mutating_or_downloading(self):
        source,_=self.native_file('Unknown.Source.mkv');request=self.request();before=source.read_bytes();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record),patch.object(self.engine.services,'submit') as submit,patch.object(self.engine.services,'search') as search:
            plan=actions.adoption_preview(self.admin,self.identity,self.item,request)
            self.assertIsNone(plan['files'][0]['suggestedQuality']);self.assertEqual(plan['files'][0]['measuredResolution'],1080)
            self.assertIn('WEBDL-1080p',plan['files'][0]['qualityChoices'])
            result=actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],[{'fileId':0,'quality':'WEBDL-1080p'}])
            submit.assert_not_called();search.assert_not_called()
        self.assertFalse(result['monitoring']);self.assertEqual(source.read_bytes(),before)
        row=self.db.execute("SELECT j.*,r.payload FROM acquisition_job j JOIN acquisition_release r ON r.id=j.selected_release WHERE j.state='available'").fetchone()
        unit=json.loads(row['unit']);release=json.loads(row['payload']);self.assertTrue(unit['manual']);self.assertTrue(release['baselineOnly']);self.assertTrue(release['adoptedVerified'])
        self.assertEqual(release['adoptionEvidence']['measuredResolution'],1080);self.assertEqual(Jobs(self.db).choices(row['id']),[])
        self.assertEqual(list(self.movies.iterdir()),[source])

    def test_adoption_refuses_changed_file_policy_and_implicit_upgrade_monitoring(self):
        source,_=self.native_file();request=self.request();actions=VideoLibraryActions(self.engine,self.db)
        def preview():
            with patch.object(self.engine,'validate_file',return_value=self.record):return actions.adoption_preview(self.admin,self.identity,self.item,request)
        plan=preview();selection=[{'fileId':0,'quality':'WEBDL-1080p'}]
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(ValueError):actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],selection,True)
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_release').fetchone())
        source.write_bytes(b'changed fictional source')
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(ServiceError):actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],selection)
        plan=preview()
        def restrict():
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other:ContentPolicies(other).save(1,{'allowedKinds':['book']})
            return set()
        self.inventory.active_paths.side_effect=restrict
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(PermissionError):actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],selection)
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_release').fetchone());self.assertTrue(source.exists())

    def guide(self):
        definition={'source':'TRaSH-Guides/Guides','application':'radarr','profile':{'items':[{'name':'Bluray-1080p','allowed':True},{'name':'WEBDL-1080p','allowed':True}],'cutoff':'Bluray-1080p','upgradeAllowed':True,'cutoffFormatScore':0,'minUpgradeFormatScore':1},'formats':[],'maxSizeGB':20,'acquisitionReady':True,'implementationStatus':'custom-formats-v1','videoPolicy':{'upgrades':True,'sizes':[]}}
        with self.db:self.db.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(definition),))
        return definition

    def test_rss_adopted_baseline_upgrades_only_explicit_monitor_and_better_quality(self):
        from storiesonhand_web.upgrades import UpgradeMonitor
        source,_=self.native_file();request=self.request();self.guide();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):
            plan=actions.adoption_preview(self.admin,self.identity,self.item,request)
            actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],[{'fileId':0,'quality':'WEBDL-1080p'}],True)
        self.jobs.set_enabled(True);self.jobs.set_feed_enabled(True);monitor=UpgradeMonitor(self.engine)
        job=self.db.execute("SELECT * FROM acquisition_job WHERE state='available'").fetchone()
        same={'title':'Fictional.Movie.2024.1080p.WEB-DL','size':2*1024**3,'protocol':'usenet','provider':'Fictional feed','guid':'same','fetched':time.time()}
        better=dict(same,title='Fictional.Movie.2024.1080p.Bluray',guid='better')
        with patch.object(self.engine,'validate_file',return_value=self.record),patch.object(self.engine.services,'submit') as submit,patch.object(self.engine.services,'search') as search:
            self.assertFalse(monitor.queue_feed(self.db,job,[same]));self.assertTrue(monitor.queue_feed(self.db,job,[better]));submit.assert_not_called();search.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()[0],'retrying');self.assertTrue(source.exists())
        self.assertTrue(json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(job['id'],)).fetchone()[0])['_upgrade'])

    def test_rss_upgrade_rechecks_pause_and_profile_after_validation(self):
        from storiesonhand_web.upgrades import UpgradeMonitor
        source,identity=self.native_file();definition=self.guide();self.jobs.set_enabled(True);self.jobs.set_feed_enabled(True)
        release={'title':'Fictional.Movie.2024.1080p.WEB-DL','size':2*1024**3,'protocol':'usenet','provider':'Fictional feed','guid':'baseline','fetched':time.time()}
        item=self.engine.with_profile(self.db,self.item);self.jobs.releases(identity,[dict(release,assessment=assess(release,item,{}))]);release_id=self.db.execute('SELECT id FROM acquisition_release').fetchone()[0]
        self.jobs.update(identity,selected_release=release_id)
        candidate=dict(release,title='Fictional.Movie.2024.1080p.Bluray',guid='better');monitor=UpgradeMonitor(self.engine)
        for change in ('pause','profile','off'):
            with self.subTest(change=change):
                self.jobs.set_enabled(True)
                with self.db:self.db.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(definition),))
                job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
                def measured(*args,**kwargs):
                    with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:
                        if change=='pause':other.execute("UPDATE engine_setting SET value='false' WHERE key='enabled'")
                        else:
                            changed=copy.deepcopy(definition);changed['profile']['cutoff']='WEBDL-1080p'
                            if change=='off':changed['videoPolicy']['upgrades']=False
                            other.execute('UPDATE quality_profile SET definition=? WHERE id=1',(json.dumps(changed),))
                    return self.record
                with patch.object(self.engine,'validate_file',side_effect=measured),patch.object(self.engine.services,'submit') as submit:self.assertFalse(monitor.queue_feed(self.db,job,[candidate]));submit.assert_not_called()
                self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(identity,)).fetchone()[0],'available');self.assertTrue(source.exists())

    def test_source_content_mutation_during_final_playback_never_retires_copy(self):
        source,identity=self.native_file();fresh=self.movies/'Better.mkv';fresh.write_bytes(b'new verified fictional video')
        relative=str(source.relative_to(self.library));old={'imported':json.dumps({'root':'library','files':[relative]}),'fingerprints':{relative:{'fingerprint':fingerprint(source),'sha256':digest(source)}}};new={'imported':json.dumps({'root':'library','files':[str(fresh.relative_to(self.library))]})}
        actions=VideoLibraryActions(self.engine,self.db);actions.set_policy(self.admin,{'replaceUpgrades':True});calls=0
        def playing():
            nonlocal calls
            calls+=1
            if calls==2:source.write_bytes(b'externally changed fictional original')
            return set()
        self.inventory.active_paths.side_effect=playing
        with patch.object(self.engine,'validate_file',return_value=self.record),self.assertRaises(ServiceError):actions.replace_upgrade(self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone(),self.item,old,new)
        self.assertEqual(source.read_bytes(),b'externally changed fictional original');self.assertTrue(fresh.exists())

    def test_adoption_checks_actual_request_audio_and_rejects_language_change_during_playback(self):
        source,job=self.native_file();request=self.request();self.item['language']='en';actions=VideoLibraryActions(self.engine,self.db)
        french={'language':'fr','foreignAudio':'dubbed'};english={'language':'en','foreignAudio':'dubbed'}
        with self.db:self.db.execute('INSERT INTO request_language VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy',(request,json.dumps(french)))
        only_english=dict(self.record,streams=self.record['streams']+[{'codec_type':'audio','tags':{'language':'eng'}}])
        translated=dict(self.record,streams=self.record['streams']+[{'codec_type':'audio','tags':{'language':'fra'}},{'codec_type':'subtitle','tags':{'language':'fra'}}])
        with patch('storiesonhand_web.engine.subprocess.run',return_value=Mock(returncode=0,stdout=json.dumps(only_english))):
            self.assertFalse(actions.adoption_preview(self.admin,self.identity,self.item,request)['canAdopt'])
        with patch('storiesonhand_web.engine.subprocess.run',return_value=Mock(returncode=0,stdout=json.dumps(translated))):plan=actions.adoption_preview(self.admin,self.identity,self.item,request)
        selection=[{'fileId':0,'quality':'WEBDL-1080p'}]
        with patch('storiesonhand_web.engine.subprocess.run',return_value=Mock(returncode=0,stdout=json.dumps(only_english))),self.assertRaises(InvalidDownload):actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],selection)
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_release').fetchone())
        def change_language():
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:other.execute('UPDATE request_language SET policy=? WHERE request_id=?',(json.dumps(english),request))
            return set()
        self.inventory.active_paths.side_effect=change_language
        with patch('storiesonhand_web.engine.subprocess.run',return_value=Mock(returncode=0,stdout=json.dumps(translated))),self.assertRaises(ValueError):actions.adopt(self.admin,self.identity,self.item,plan['planId'],self.item['title'],selection)
        self.assertFalse(self.db.execute('SELECT 1 FROM acquisition_release').fetchone());self.assertTrue(source.exists())

    def test_file_operation_does_not_lock_unrelated_request_creation(self):
        source,_=self.native_file();actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):plan=actions.preview(self.admin,self.identity,self.item)
        acquired=threading.Event();threads=[]
        def idle():
            def unrelated():
                with self.engine.lock:acquired.set()
            thread=threading.Thread(target=unrelated);threads.append(thread);thread.start()
            self.assertTrue(acquired.wait(1),'file hashing/playback held the ordinary request lock')
            return set()
        self.inventory.active_paths.side_effect=idle
        try:actions.execute(self.admin,self.identity,self.item,plan['planId'],self.item['title'])
        finally:
            for thread in threads:thread.join(1)
        self.assertFalse(source.exists());self.assertTrue(acquired.is_set())

    def test_title_operation_hold_prevents_search_submit_and_rss_queue(self):
        from storiesonhand_web.video_library_action_routes import SCHEMA
        source,identity=self.native_file();self.db.execute(SCHEMA)
        with self.db:self.db.execute('INSERT INTO video_operation VALUES(?,?,?,?,?,?,?,?)',('fictional-operation',1,self.identity,'preview','running','{}',time.time(),time.time()))
        self.jobs.set_enabled(True);self.jobs.update(identity,state='queued');job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        with patch.object(self.engine.services,'search') as search,patch.object(self.engine.services,'submit') as submit:
            self.engine.process(self.db,job)
            with self.assertRaises(ServiceError):self.engine.dispatch(self.db,job,999)
            search.assert_not_called();submit.assert_not_called()
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(identity,)).fetchone()[0],'queued');self.assertTrue(source.exists())

    def test_multi_season_absolute_pack_import_publishes_distinct_episode_folders_and_keeps_sources(self):
        item={'kind':'anime','title':'Fictional Anime','provider':'tmdb','providerId':'44','ref':'tmdb:anime:44','destination':'Anime'}
        identity=self.lib.catalog(kind='anime',provider='tmdb',provider_id='44',title=item['title'],metadata=item);request=self.lib.request(self.admin,identity)
        target=self.library/'Anime';target.mkdir();folder=self.profiles.save_folder(self.admin,name='Anime',path='/anime-fixture',kind='anime')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
        unit={'key':'season-pack:1-2','season':1,'_anime':True,'_pack':[{'season':s,'episode':e,'absolute':(s-1)*2+e,'absoluteVerified':True,'runtime':24} for s in (1,2) for e in (1,2)]}
        pack=self.jobs.enqueue(request,identity,unit);self.jobs.update(pack,state='importing');children=[]
        for entry in unit['_pack']:children.append(self.jobs.enqueue(request,identity,dict(entry,key=f"s{entry['season']:02}e{entry['episode']:02}")))
        source=self.downloads/'absolute-pack';source.mkdir();originals={}
        for number in range(1,5):
            path=source/f'Fictional Anime - {number:02}.mkv';path.write_bytes(('fictional episode '+str(number)).encode()*30);originals[path]=path.read_bytes()
        with patch.object(self.engine,'validate_file',return_value=self.record),patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4;SeasonPacks(self.engine).import_pack(self.db,self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(pack,)).fetchone(),'/data/downloads/absolute-pack',item)
        actual=[]
        for child in children:
            row=self.db.execute('SELECT state,unit,imported FROM acquisition_job WHERE id=?',(child,)).fetchone();self.assertEqual(row['state'],'available')
            entry=json.loads(row['unit']);files=json.loads(row['imported'])['files'];self.assertEqual(len(files),1)
            published=self.library/files[0];number=(entry['season']-1)*2+entry['episode'];self.assertEqual(published.read_bytes(),originals[source/f'Fictional Anime - {number:02}.mkv']);actual.append((entry['season'],published.parent))
        self.assertEqual(len({path for _,path in actual}),2);self.assertNotEqual(actual[0][1],actual[-1][1]);self.assertEqual(originals,{p:p.read_bytes() for p in source.iterdir()})

    def test_adoption_pages_can_reach_episode_21_without_rehashing_previous_baselines(self):
        item={'kind':'tv','title':'Fictional Long Show','provider':'tmdb','providerId':'77','ref':'tmdb:tv:77','destination':'TV'}
        identity=self.lib.catalog(kind='tv',provider='tmdb',provider_id='77',title=item['title'],metadata=item);request=self.lib.request(self.admin,identity)
        folder_path=self.library/'TV';folder_path.mkdir();folder=self.profiles.save_folder(self.admin,name='TV',path='/tv-fixture',kind='tv')
        with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(folder_path),folder))
        entries=[]
        for number in range(1,22):
            path=folder_path/f'Fictional.S01E{number:02}.mkv';path.write_bytes(b'fictional video'*20);entries.append({'paths':[str(path)],'refs':[item['ref']+f':s01e{number:02}']})
        self.inventory.entries.return_value=entries;actions=VideoLibraryActions(self.engine,self.db)
        with patch.object(self.engine,'validate_file',return_value=self.record):
            first=actions.adoption_preview(self.admin,identity,item,request);self.assertTrue(first['hasMore']);self.assertEqual(len(first['files']),20)
            actions.adopt(self.admin,identity,item,first['planId'],item['title'],[{'fileId':r['fileId'],'quality':'WEBDL-1080p'} for r in first['files']])
            with patch('storiesonhand_web.video_library_actions.digest',wraps=digest) as hashes:second=actions.adoption_preview(self.admin,identity,item,request,offset=first['nextOffset'])
            self.assertEqual(hashes.call_count,1);self.assertFalse(second['hasMore']);self.assertEqual([r['unitKey'] for r in second['files']],['s01e21'])
            actions.adopt(self.admin,identity,item,second['planId'],item['title'],[{'fileId':0,'quality':'WEBDL-1080p'}])
        self.assertEqual(self.db.execute("SELECT count(*) FROM acquisition_job WHERE catalog_id=? AND state='available'",(identity,)).fetchone()[0],21);self.assertEqual(len(list(folder_path.iterdir())),21)

    def test_existing_inventory_does_not_satisfy_different_folder_or_advanced_profile(self):
        source,_=self.native_file();self.inventory.matches.return_value=[str(source)]
        for choice in ('folder','profile'):
            with self.subTest(choice=choice):
                request=self.request('4k')
                target=self.library/'Separate';target.mkdir(exist_ok=True)
                if choice=='folder':
                    folder=self.profiles.save_folder(self.admin,name='Separate',path='/separate-fixture',kind='movie')
                    with self.db:self.db.execute('UPDATE library_folder SET path=? WHERE id=?',(str(target),folder))
                    settings={'folderId':folder}
                else:settings={'profileId':1}
                options=RequestOptions(self.db);options.save(self.admin,request,settings);identity=self.jobs.enqueue(request,self.identity);self.jobs.set_enabled(True)
                job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
                with patch.object(self.engine,'validate_file',return_value=self.record),patch.object(self.engine.services,'search',return_value=([],True)) as search:self.engine.process(self.db,job)
                self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?',(identity,)).fetchone()[0],'waiting');search.assert_called_once();self.assertTrue(source.exists())
                with self.db:self.db.execute('DELETE FROM job_subscription WHERE request_id=?',(request,));self.db.execute('UPDATE acquisition_job SET detached=1 WHERE id=?',(identity,))

    def interrupted_search(self,search,error=None):
        _,identity=self.native_file();self.jobs.set_enabled(True);self.inventory.matches.return_value=[]
        self.jobs.update(identity,state='queued',selected_release=None)
        def current():return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
        with patch.object(self.engine.services,'search',side_effect=search) as lookup,patch.object(self.engine.services,'submit') as submit,patch.object(Jobs,'record_release',side_effect=error):
            self.engine.process(self.db,current())
            lookup.assert_called_once();submit.assert_not_called()
        return current()

    def test_closed_search_pool_waits_for_normal_retry(self):
        from concurrent.futures import ThreadPoolExecutor
        with ThreadPoolExecutor(1) as pool:pass
        row=self.interrupted_search(lambda *a,**kw:list(pool.map(str,[1])))
        self.assertEqual(row['state'],'waiting');self.assertIn('shutdown',row['message'])

    def test_busy_search_write_rolls_back_before_waiting(self):
        def busy(*args):
            self.db.execute("UPDATE acquisition_job SET state='manual'")
            error=sqlite3.OperationalError('fixture');error.sqlite_errorcode=sqlite3.SQLITE_BUSY_SNAPSHOT
            raise error
        row=self.interrupted_search(lambda *a,**kw:([{}],True),busy)
        self.assertEqual(row['state'],'waiting');self.assertIn('database was busy',row['message'])

    def test_unrelated_search_failure_still_blocks(self):
        self.assertEqual(self.interrupted_search(RuntimeError('unexpected'))['state'],'blocked')

    def test_unrelated_database_failure_still_blocks(self):
        row=self.interrupted_search(lambda *a,**kw:([{}],True),sqlite3.OperationalError('unrelated'))
        self.assertEqual(row['state'],'blocked')

    def test_inflight_search_does_not_undo_adoption_or_remain_stuck_during_file_hold(self):
        from storiesonhand_web.video_library_action_routes import SCHEMA
        source,identity=self.native_file();self.jobs.set_enabled(True);self.db.execute(SCHEMA);self.inventory.matches.return_value=[]
        for outcome in ('hold','adopted'):
            self.jobs.update(identity,state='queued',selected_release=None)
            def found(*args):
                with closing(sqlite3.connect(self.root/'gather.sqlite3')) as other,other:
                    if outcome=='hold':other.execute('INSERT INTO video_operation VALUES(?,?,?,?,?,?,?,?)',('fictional-hold',1,self.identity,'preview','running','{}',time.time(),time.time()))
                    else:other.execute("UPDATE acquisition_job SET state='available',selected_release=12345,message='Reviewed baseline ready' WHERE id=?",(identity,))
                return [],True
            job=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
            with patch.object(self.engine.services,'search',side_effect=found),patch.object(self.engine.services,'submit') as submit:self.engine.process(self.db,job);submit.assert_not_called()
            current=self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(identity,)).fetchone()
            self.assertEqual(current['state'],'queued' if outcome=='hold' else 'available')
            if outcome=='adopted':self.assertEqual(current['message'],'Reviewed baseline ready');self.assertEqual(current['selected_release'],12345)
            with self.db:self.db.execute('DELETE FROM video_operation')
        self.assertTrue(source.exists())


class PackWorkflowTests(unittest.TestCase):
    def test_multi_season_manifest_rejects_scope_expansion_and_absolute_duplicates(self):
        unit={'season':1,'_anime':True,'_pack':[{'season':s,'episode':e,'absolute':(s-1)*2+e,'absoluteVerified':True} for s in (1,2) for e in (1,2)]}
        self.assertTrue(pack_identity('Fictional.S01-S02.1080p',unit));self.assertFalse(pack_identity('Fictional.S01-S03.1080p',unit))
        files=[Path(f'Fictional.S{s:02}E{e:02}.mkv') for s in (1,2) for e in (1,2)]
        self.assertEqual(set(reconcile(files,unit)),{(1,1),(1,2),(2,1),(2,2)})
        self.assertTrue(pack_identity('Fictional [01-04] 1080p',unit))
        self.assertEqual(set(reconcile([Path(f'Fictional - {n:02}.mkv') for n in range(1,5)],unit)),{(1,1),(1,2),(2,1),(2,2)})
        with self.assertRaises(ValueError):reconcile([Path('01.mkv'),Path('02.mkv'),Path('03.mkv'),Path('03.mkv')],unit)

    def test_returning_series_schedules_only_verified_fully_aired_selected_packs(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(Path(directory)/'gather.sqlite3');db.row_factory=sqlite3.Row;lib=Library(db);jobs=Jobs(db);profiles=Profiles(db)
            item={'kind':'anime','title':'Fictional Anime','provider':'tmdb','providerId':'1','ref':'tmdb:anime:1','destination':'Anime'}
            identity=lib.catalog(kind='anime',provider='tmdb',provider_id='1',title=item['title'],metadata=item);request=lib.request(Principal(1,True),identity);parent=jobs.enqueue(request,identity)
            from storiesonhand_core.seasons import SeasonRequests
            with db:SeasonRequests(db).merge(request,{'mode':'selected','seasons':[1,2,3],'futureSeasons':False,'knownMax':3})
            # Parent was queued before changing scope; enqueue its selected replacement.
            engine=Engine({'data_dir':directory},None);parent=engine.enqueue(request,dict(item,catalogId=identity))
            class Catalog:
                def tmdb(self,path):
                    if path=='tv/1':return {'status':'Returning Series','seasons':[{'season_number':n,'episode_count':2,'air_date':'2020-01-01'} for n in (1,2,3)]}
                    season=int(path.rsplit('/',1)[1]);return {'season_number':season,'episodes':[{'episode_number':n,'runtime':24,'air_date':'2099-01-01' if season==3 and n==2 else '2020-01-01'} for n in (1,2)]}
            engine.catalog=Catalog()
            with patch.object(engine,'with_profile',side_effect=lambda db,item:dict(item,_quality={'videoPolicy':{'seasonPacks':True}})):
                for _ in range(3):engine.process(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone())
            packs={r[0]:json.loads(r[1]) for r in db.execute("SELECT unit_key,unit FROM acquisition_job WHERE unit_key LIKE 'season-pack:%'")}
            self.assertIn('season-pack:1-2',packs);self.assertNotIn('season-pack:3',packs)
            self.assertEqual({(e['season'],e['episode']) for e in packs['season-pack:1-2']['_pack']},{(1,1),(1,2),(2,1),(2,2)})
            self.assertTrue(all('absolute' not in e for e in packs['season-pack:1-2']['_pack']))
            db.close()


class VariantMigrationTests(unittest.TestCase):
    def test_old_request_ids_approvals_and_foreign_keys_survive_variant_migration(self):
        db=sqlite3.connect(':memory:');db.executescript("""PRAGMA foreign_keys=ON;
        CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));
        CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,UNIQUE(owner_id,catalog_id));
        INSERT INTO catalog VALUES(1,'movie','tmdb','1','Fictional','{}');INSERT INTO request VALUES(7,1,1,'2020');
        CREATE TABLE request_approval(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,state TEXT NOT NULL,decided_by INTEGER,decided_at REAL);
        INSERT INTO request_approval(request_id,state) VALUES(7,'pending');
        CREATE TABLE legacy_subscription(request_id INTEGER REFERENCES request(id),job_id INTEGER);
        INSERT INTO legacy_subscription VALUES(7,91);""")
        lib=Library(db);self.assertEqual(db.execute('SELECT variant FROM request WHERE id=7').fetchone()[0],'standard')
        self.assertEqual(db.execute('SELECT state FROM request_approval WHERE request_id=7').fetchone()[0],'pending')
        self.assertEqual(tuple(db.execute('SELECT * FROM legacy_subscription').fetchone()),(7,91));self.assertEqual(db.execute("SELECT version FROM library_schema_feature WHERE feature='request-variants'").fetchone()[0],1)
        fresh=lib.request(Principal(1,True,True),1,variant='4k');self.assertNotEqual(fresh,7);self.assertEqual(db.execute('PRAGMA foreign_key_check').fetchall(),[])
        db.close()

    def test_second_worker_rechecks_schema_after_waiting_for_migration_lock(self):
        class WaitingConnection(sqlite3.Connection):
            callback=None
            def execute(self,sql,*args,**kwargs):
                if sql=='BEGIN IMMEDIATE' and self.callback:
                    callback=self.callback;self.callback=None;callback()
                return super().execute(sql,*args,**kwargs)
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'gather.sqlite3';db=sqlite3.connect(path,factory=WaitingConnection)
            db.executescript("""CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));
            CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL REFERENCES catalog(id),created_at TEXT NOT NULL,UNIQUE(owner_id,catalog_id));
            INSERT INTO catalog VALUES(1,'movie','tmdb','1','Fictional','{}');INSERT INTO request VALUES(7,1,1,'2020');""")
            def first_worker():
                with closing(sqlite3.connect(path)) as other:Library(other).request(Principal(1,True,True),1,variant='4k')
            db.callback=first_worker;Library(db)
            self.assertEqual([tuple(row) for row in db.execute('SELECT id,variant FROM request ORDER BY id')],[(7,'standard'),(8,'4k')]);self.assertEqual(db.execute('PRAGMA foreign_key_check').fetchall(),[]);db.close()
