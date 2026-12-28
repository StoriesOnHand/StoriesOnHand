"""Fictional completed downloads and temporary libraries; no provider calls."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch
from zipfile import ZipFile
import json,secrets,shutil,sqlite3,subprocess,tempfile,unittest

from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_web.app import create_app
from storiesonhand_web.engine import Engine
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.season_packs import SeasonPacks
from storiesonhand_web.services import Services,InvalidDownload
from test_web import FakeCatalog,FakeMedia


def epub(path,title):
    with ZipFile(path,'w') as archive:
        archive.writestr('mimetype','application/epub+zip')
        archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
        archive.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>'+title+'</dc:title><dc:language>en</dc:language></metadata></package>')


class ImportRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.library=self.root/'library';self.downloads=self.root/'downloads';self.downloads.mkdir()
        self.config={'data_dir':str(self.root),'disable_background':True,'public_url':'https://gather.test',
            'session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional owner'},
            'engine':{'configured':True,'import_mode':'shared-library','library_root':str(self.library),
                'library_write_roots':[str(self.library)],'downloads_root':str(self.downloads)}}
        self.catalog=FakeCatalog();self.app=create_app(self.config,catalog=self.catalog,media_auth=FakeMedia());self.app.config['TESTING']=True
        self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
        account=Accounts(self.db,self.config['owner']);self.member=account.external('emby','fixture','member','Fictional member')['id']
        self.other=account.external('emby','fixture','other','Other fictional member')['id']
        self.clients={}
        for user in (1,self.member,self.other):
            client=self.app.test_client();proof=AuthSessions(self.db,self.config['session_secret']).create(user,{'provider':'emby','server_id':'fixture','remote_id':str(user)})
            with client.session_transaction(base_url='https://gather.test') as session:session.update(user_id=user,media_session=proof,csrf='fictional-csrf')
            self.clients[user]=client
        item=self.catalog.item;lib=Library(self.db)
        self.catalog_id=lib.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
        self.owner_request=lib.request(Principal(1,True,True),self.catalog_id)
        self.member_request=lib.request(Principal(self.member,True),self.catalog_id)
        self.jobs=Jobs(self.db);self.job_id=self.jobs.enqueue(self.owner_request,self.catalog_id)
        self.assertEqual(self.jobs.enqueue(self.member_request,self.catalog_id),self.job_id);self.jobs.set_enabled(True)
        self.jobs.releases(self.job_id,[{'provider':'Fictional provider','guid':'fictional-copy','assessment':{}}])
        self.release=self.db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(self.job_id,)).fetchone()[0]
        self.jobs.update(self.job_id,state='downloading',selected_release=self.release,client_id='sabnzbd:fictional-completed')
        Profiles(self.db).save_folder(Principal(1,is_admin=True),name='Books',path='/placeholder',kind='book')
        with self.db:self.db.execute('UPDATE library_folder SET path=?',(str(self.library/'Books'),))
        self.source=self.downloads/'Sampleton.epub';epub(self.source,item['title']);self.original=self.source.read_bytes()
        self.engine=Engine(self.config,self.catalog)

    def job(self):return self.db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.job_id,)).fetchone()
    def progress(self,*args):return {'state':'importing','progress':100,'path':'/data/downloads/Sampleton.epub','message':'Completed fictional download'}
    def post(self,user,identity):return self.clients[user].post(f'/api/requests/{identity}/start',json={},base_url='https://gather.test',headers={'X-CSRF-Token':'fictional-csrf'})
    def block_import(self):
        with patch.object(Services,'progress',self.progress):self.engine.poll(self.db,self.job())
        self.assertEqual(self.job()['state'],'blocked');self.assertEqual(self.job()['client_id'],'sabnzbd:fictional-completed')

    def shared_pack(self,combined=False):
        from storiesonhand_core.seasons import SeasonRequests
        db=self.db;lib=Library(db);jobs=self.jobs
        item=dict(kind='tv',provider='tmdb',providerId='765',title='Sampleton',ref='tmdb:tv:765',destination='TV Shows')
        cid=lib.catalog(kind='tv',provider='tmdb',provider_id='765',title=item['title'],metadata=item)
        full=lib.request(Principal(1,True,True),cid);partial=lib.request(Principal(self.member,True),cid)
        episodes=[dict(key=f's01e{n:02}',season=1,episode=n) for n in (1,2)]
        for request_id in (full,partial):
            ids=[jobs.enqueue(request_id,cid,unit.copy()) for unit in episodes]
            pack=jobs.enqueue(request_id,cid,dict(key='season-pack:1',season=1,_pack=episodes))
        with db:SeasonRequests(db).unmonitor(partial,1,1)
        jobs.releases(pack,[dict(provider='fixture',guid='pack',title='Sampleton.S01.720p.WEB-DL',protocol='usenet',size=2000000)])
        release=db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(pack,)).fetchone()[0]
        jobs.update(pack,state='importing',selected_release=release,client_id='sabnzbd:pack')
        def row(jid):return db.execute('SELECT * FROM acquisition_job WHERE id=?',(jid,)).fetchone()
        folder=self.downloads/'pack';folder.mkdir()
        if combined:(folder/'Sampleton.S01E01-E02.mp4').write_bytes(b'range'*1024)
        else:
            for n in (1,2):(folder/f'Sampleton.S01E{n:02}.mp4').write_bytes(bytes([n])*1024)
        engine=self.engine;source='/data/downloads/pack'
        def copy(job,_,item,**kw):
            path=kw['local_source'];target=self.library/path.name
            with kw['publication_guard']():
                with target.open('xb') as file:file.write(path.read_bytes())
            return [path.name]
        self.library.mkdir()
        with patch.object(Engine,'validate_file'),patch.object(Engine,'import_files',side_effect=copy):
            SeasonPacks(engine).import_pack(db,row(pack),source,item)
        return db,engine,ids,pack,release,full,partial,row,folder,source,copy

    def test_range_recovery_needs_every_episode_but_only_one_slot(self):
        db,engine,ids,pack,release,full,partial,row,folder,source,copy=self.shared_pack(combined=True)
        target=self.library/json.loads(row(ids[0])['imported'])['files'][0]
        target.unlink()
        parent=dict(row(pack));baselines=[row(i)['selected_release'] for i in ids]
        with patch.object(Services,'progress',return_value=dict(state='importing',path=source)) as progress:
            self.assertFalse(engine.import_retry_jobs(db,partial))
            self.assertEqual(engine.retry_import(db,partial),0)
            progress.assert_not_called()
            self.assertEqual([j['id'] for j in engine.import_retry_jobs(db,full)],ids[:1])
            self.assertEqual(engine.retry_import(db,full),1)
            self.assertEqual(engine.retry_import(db,full),0)
            with patch.object(Engine,'validate_file'),patch.object(Engine,'import_files',side_effect=copy) as publish:
                Engine(self.config,self.catalog).poll(db,row(ids[0]))
                self.assertEqual(publish.call_count,1)
            self.assertEqual([call.args[:2] for call in progress.call_args_list],[('sabnzbd:pack',f'{pack}-{release}')]*2)
        self.assertEqual(target.read_bytes(),(folder/target.name).read_bytes())
        self.assertEqual(dict(row(pack)),parent)
        self.assertEqual([row(i)['selected_release'] for i in ids],baselines)
        self.assertEqual([row(i)['state'] for i in ids],['available','available'])
        self.assertEqual(row(ids[0])['imported'],row(ids[1])['imported'])
        self.assertFalse(engine.import_retry_jobs(db,full))

    def test_range_retry_rejects_changed_follower_baseline_after_restart(self):
        db,engine,ids,pack,_,full,_,row,_,source,copy=self.shared_pack(combined=True)
        target=self.library/json.loads(row(ids[0])['imported'])['files'][0]
        target.unlink()
        with patch.object(Services,'progress',return_value=dict(state='importing',path=source)):
            self.assertEqual(engine.retry_import(db,full),1)
            with db:
                replacement=self.jobs.record_release(ids[1],dict(provider='fixture',guid='replacement',title='Sampleton.S01E02.720p',protocol='usenet'))
                self.jobs.update_in_transaction(ids[1],selected_release=replacement)
            follower=dict(row(ids[1]));parent=dict(row(pack))
            with patch.object(Engine,'validate_file'),patch.object(Engine,'import_files',side_effect=copy) as publish:
                Engine(self.config,self.catalog).poll(db,row(ids[0]))
                publish.assert_not_called()
            self.assertFalse(target.exists())
            self.assertEqual(dict(row(ids[1])),follower)
            self.assertEqual(dict(row(pack)),parent)
            self.assertEqual(row(ids[0])['state'],'blocked')
            self.assertFalse(engine.import_retry_jobs(db,full))

    def test_range_rechecks_follower_monitoring_at_publication(self):
        from storiesonhand_core.seasons import SeasonRequests
        db,engine,ids,_,_,full,_,row,_,source,copy=self.shared_pack(combined=True)
        target=self.library/json.loads(row(ids[0])['imported'])['files'][0]
        target.unlink();follower=dict(row(ids[1]))
        def exclude_before_copy(*args,**kwargs):
            with db:SeasonRequests(db).unmonitor(full,1,2)
            return copy(*args,**kwargs)
        with patch.object(Services,'progress',return_value=dict(state='importing',path=source)):
            self.assertEqual(engine.retry_import(db,full),1)
            with patch.object(Engine,'validate_file'),patch.object(Engine,'import_files',side_effect=exclude_before_copy) as publish:
                engine.poll(db,row(ids[0]))
                publish.assert_called_once()
        self.assertFalse(target.exists())
        self.assertEqual(row(ids[0])['state'],'blocked')
        self.assertEqual(dict(row(ids[1])),follower)
        self.assertFalse(engine.import_retry_jobs(db,full))

    def test_shared_pack_retry_only_restores_the_selected_missing_episode(self):
        db,engine,ids,pack,release,full,partial,row,folder,source,copy=self.shared_pack()
        jobs=self.jobs
        with patch.object(Engine,'validate_file'),patch.object(Engine,'import_files',side_effect=copy) as publish:
            first,second=[self.library/json.loads(row(j)['imported'])['files'][0] for j in ids]
            first.unlink()
            self.assertFalse(engine.import_retry_jobs(db,partial))
            second.unlink();publish.reset_mock()
            self.assertEqual([j['id'] for j in engine.import_retry_jobs(db,partial)],ids[1:])
            before=dict(row(ids[0]));receipt=dict(row(pack))
            with patch.object(Services,'progress',return_value=dict(state='importing',path=source)) as progress:
                self.assertEqual(engine.retry_import(db,partial),1)
                self.assertEqual(engine.retry_import(db,partial),0)
                Engine(self.config,self.catalog).poll(db,row(ids[1]))
                self.assertEqual([call.args[:2] for call in progress.call_args_list],[('sabnzbd:pack',f'{pack}-{release}')]*2)
            self.assertEqual(publish.call_count,1)
            self.assertEqual(dict(row(pack)),receipt);self.assertEqual(dict(row(ids[0])),before)
            self.assertFalse(first.exists());self.assertEqual(second.read_bytes(),(folder/second.name).read_bytes())
            self.assertEqual(row(ids[1])['state'],'available');self.assertIsNone(row(ids[1])['client_id'])
            self.assertFalse(engine.import_retry_jobs(db,partial))
            second.unlink();publish.reset_mock()
            with patch.object(Services,'progress',return_value=dict(state='importing',path=source)):
                self.assertEqual(engine.retry_import(db,partial),1)
                with db:db.execute('DELETE FROM job_subscription WHERE job_id=? AND request_id=?',(ids[1],partial))
                Engine(self.config,self.catalog).poll(db,row(ids[1]))
                publish.assert_not_called();self.assertFalse(second.exists())
                self.assertEqual(row(ids[1])['state'],'blocked')
                jobs.update(self.job_id,state='available')  # Release the unrelated fixture's worker slot.
                self.assertEqual(engine.retry_import(db,full),2)
                jobs.update(pack,client_id='sabnzbd:changed')
                Engine(self.config,self.catalog).poll(db,row(ids[1]))
                publish.assert_not_called();self.assertFalse(second.exists())
                self.assertEqual(row(ids[1])['state'],'blocked')
                jobs.update(pack,client_id='sabnzbd:pack')
                (folder/first.name).write_bytes(b'changed')
                Engine(self.config,self.catalog).poll(db,row(ids[0]))
                publish.assert_not_called();self.assertFalse(first.exists())
                self.assertEqual(row(ids[0])['state'],'blocked')

    def test_restored_mount_retries_shared_completed_copy_without_search_or_submission(self):
        self.block_import();self.library.mkdir()
        with patch.object(Services,'progress',self.progress),patch.object(Services,'search') as search,patch.object(Services,'submit') as submit,patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4
            summary=self.clients[self.member].get('/api/requests',base_url='https://gather.test').json['items'][0]
            self.assertTrue(summary['retryImport'])
            self.assertEqual(self.post(self.member,self.member_request).status_code,200)
            self.assertEqual(self.job()['state'],'importing');self.engine.poll(self.db,self.job());self.engine.tick()
            search.assert_not_called();submit.assert_not_called()
        row=self.job();self.assertEqual(row['state'],'available');self.assertEqual(row['selected_release'],self.release)
        self.assertEqual(row['client_id'],'sabnzbd:fictional-completed');self.assertEqual(self.source.read_bytes(),self.original)
        target=self.library/json.loads(row['imported'])['files'][0];self.assertEqual(target.name,LibraryDelivery(self.config).filename(self.source,self.catalog.item,dict(self.job())));self.assertEqual(target.read_bytes(),self.original)
        self.assertEqual(self.jobs.summary(self.owner_request)['state'],'available');self.assertEqual(self.jobs.summary(self.member_request)['state'],'available')
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],1)

    def test_owner_and_admin_can_retry_but_other_members_cannot(self):
        self.block_import()
        with patch.object(Services,'progress',self.progress) as progress:
            self.assertEqual(self.post(self.other,self.member_request).status_code,403)
            self.assertEqual(self.post(self.member,self.owner_request).status_code,403)
            self.assertEqual(self.post(1,self.member_request).status_code,200)

    def test_pending_approval_content_block_and_paused_engine_prevent_import_retry(self):
        self.block_import()
        with patch.object(Services,'progress') as progress:
            with self.db:self.db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(self.member_request,))
            self.assertEqual(self.post(self.member,self.member_request).status_code,403)
            with self.db:self.db.execute("UPDATE request_approval SET state='approved' WHERE request_id=?",(self.member_request,))
            ContentPolicies(self.db).save(self.member,{'age':12})
            self.assertEqual(self.post(self.member,self.member_request).status_code,403)
            ContentPolicies(self.db).save(self.member,{'age':None})
            with self.db:self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)',(self.catalog.item['ref'],self.catalog_id,'fictional'))
            self.assertEqual(self.post(self.member,self.member_request).status_code,403)
            with self.db:self.db.execute('DELETE FROM blocked_title')
            self.jobs.set_enabled(False);self.assertEqual(self.post(self.member,self.member_request).status_code,400)
            progress.assert_not_called()
        self.assertEqual(self.job()['state'],'blocked')

    def test_unconfirmed_client_completion_never_requeues_search(self):
        self.block_import()
        for progress in ({'state':'downloading','progress':50},{'state':'importing','progress':100},{'state':'failed','progress':0}):
            with patch.object(Services,'progress',return_value=progress),patch.object(Services,'submit') as submit,patch.object(Services,'search') as search:
                self.assertEqual(self.post(self.member,self.member_request).status_code,400)
                self.assertEqual(self.job()['state'],'blocked');self.assertEqual(self.job()['selected_release'],self.release)
                submit.assert_not_called();search.assert_not_called()

    def test_detached_shared_subscription_during_client_check_cannot_resume_import(self):
        self.block_import()
        def progress(*args):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote:
                Jobs(remote).detach(self.member_request)
            return self.progress()
        with patch.object(Services,'progress',side_effect=progress),patch.object(Services,'submit') as submit:
            self.assertEqual(self.post(self.member,self.member_request).status_code,400);submit.assert_not_called()
        self.assertEqual(self.job()['state'],'blocked');self.assertEqual(self.job()['detached'],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM job_subscription WHERE job_id=?',(self.job_id,)).fetchone()[0],1)

    def test_actor_content_change_during_client_check_cannot_use_another_subscribers_grant(self):
        self.block_import()
        def progress(*args):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote:ContentPolicies(remote).save(self.member,{'age':12})
            return self.progress()
        with patch.object(Services,'progress',side_effect=progress):self.assertEqual(self.post(self.member,self.member_request).status_code,403)
        self.assertEqual(self.job()['state'],'blocked')

    def test_worker_lease_or_capacity_change_during_client_check_cannot_claim_import(self):
        self.block_import()
        for change in ('lease','capacity'):
            with self.subTest(change=change):
                def progress(*args):
                    with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote:
                        jobs=Jobs(remote)
                        if change=='lease':
                            import time
                            with remote:remote.execute("INSERT INTO engine_setting VALUES('worker-lease',?)",(str(time.time()+60),))
                        else:
                            for n in (1,2):jobs.update(jobs.enqueue(self.owner_request,self.catalog_id,{'key':f'fixture:{n}'}),state='downloading')
                    return self.progress()
                with patch.object(Services,'progress',side_effect=progress):self.assertEqual(self.post(self.member,self.member_request).status_code,400)
                self.assertEqual(self.job()['state'],'blocked')
                with self.db:self.db.execute("DELETE FROM engine_setting WHERE key='worker-lease'")

    def test_retry_import_validation_failure_stays_blocked_without_automatic_fallback(self):
        self.block_import();self.library.mkdir();self.source.write_bytes(b'fictional corrupt archive')
        with patch.object(Services,'progress',self.progress),patch.object(Services,'submit') as submit,patch.object(Services,'search') as search:
            self.assertEqual(self.post(self.member,self.member_request).status_code,200)
            self.engine.poll(self.db,self.job());self.engine.tick();submit.assert_not_called();search.assert_not_called()
        self.assertEqual(self.job()['state'],'blocked');self.assertEqual(self.job()['client_id'],'sabnzbd:fictional-completed')
        self.assertEqual(self.job()['selected_release'],self.release);self.assertEqual(self.db.execute('SELECT sum(rejected) FROM acquisition_release').fetchone()[0],0)

    def test_approval_revoked_during_client_progress_read_prevents_file_import(self):
        self.block_import();self.library.mkdir()
        with patch.object(Services,'progress',self.progress):self.assertEqual(self.post(self.member,self.member_request).status_code,200)
        def progress(*args):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote,remote:
                remote.execute("UPDATE request_approval SET state='declined'")
            return self.progress()
        with patch.object(Services,'progress',side_effect=progress),patch.object(self.engine,'import_files') as copy:
            self.engine.poll(self.db,self.job());copy.assert_not_called()
        self.assertEqual(self.job()['state'],'blocked');self.assertEqual(list(self.library.rglob('*.epub')),[])
        self.assertEqual(self.source.read_bytes(),self.original)

    def test_detached_job_during_client_progress_read_is_not_imported_or_reactivated(self):
        self.block_import();self.library.mkdir()
        with patch.object(Services,'progress',self.progress):self.assertEqual(self.post(self.member,self.member_request).status_code,200)
        def progress(*args):
            with closing(sqlite3.connect(self.root/'gather.sqlite3')) as remote:
                jobs=Jobs(remote);jobs.detach(self.member_request);jobs.detach(self.owner_request)
            return self.progress()
        with patch.object(Services,'progress',side_effect=progress),patch.object(self.engine,'import_files') as copy:
            self.engine.poll(self.db,self.job());copy.assert_not_called()
        self.assertEqual(self.job()['detached'],1);self.assertEqual(list(self.library.rglob('*.epub')),[])

    def test_retry_import_preserves_a_conflicting_library_file(self):
        self.block_import();self.library.mkdir()
        delivery=LibraryDelivery(self.config);target=delivery.destination(self.catalog.item,dict(self.job()))/delivery.filename(self.source,self.catalog.item,dict(self.job()));target.parent.mkdir(parents=True)
        target.write_bytes(b'protected fictional copy')
        with patch.object(Services,'progress',self.progress),patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4;self.assertEqual(self.post(self.member,self.member_request).status_code,200);self.engine.poll(self.db,self.job())
        self.assertEqual(self.job()['state'],'blocked');self.assertEqual(target.read_bytes(),b'protected fictional copy');self.assertEqual(self.source.read_bytes(),self.original)


@unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'),'Generated video checks require ffmpeg and ffprobe')
class SampleExtrasTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
        self.downloads=self.root/'downloads';self.downloads.mkdir();self.target=self.root/'library';self.target.mkdir()
        self.config={'data_dir':str(self.root),'engine':{'downloads_root':str(self.downloads),'test_library':str(self.target)}}
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:Library(db)
        self.engine=Engine(self.config,None);self.full=self.downloads/'generated.mp4'
        subprocess.run(['ffmpeg','-v','error','-f','lavfi','-i','color=c=blue:s=64x64:r=1','-t','31','-c:v','mpeg4','-an',str(self.full)],check=True,capture_output=True,timeout=30)

    def test_sample_extra_is_skipped_but_sampleton_and_catalog_sample_titles_import(self):
        self.assertFalse(Engine.sample_extra(Path('sample.mp4'),{'kind':'movie','title':'Sample'}))
        folder=self.downloads/'pack';folder.mkdir();main=folder/'Sampleton.2024.mp4';shutil.copyfile(self.full,main)
        extra=folder/'Sampleton.2024-sample.mp4';shutil.copyfile(self.full,extra)
        original=extra.read_bytes();job={'catalog_id':1,'selected_release':1,'unit':'{}'}
        with patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free=1024**4
            imported=self.engine.import_files(job,'/data/downloads/pack',{'title':'Sampleton','kind':'movie','destination':'Movies'})
            self.assertEqual(len(imported),1);self.assertEqual((self.target/imported[0]).name,main.name)
            named=self.downloads/'named';named.mkdir()
            for name in ('The.Sample.2024.mp4','sample.mp4','The.Sample.2024-sample.mp4'):shutil.copyfile(self.full,named/name)
            copied=self.engine.import_files(dict(job,catalog_id=2),'/data/downloads/named',{'title':'The Sample','kind':'movie','destination':'Movies'})
            self.assertEqual(len(copied),1);self.assertEqual((self.target/copied[0]).name,'The.Sample.2024.mp4')
        self.assertEqual(extra.read_bytes(),original)

    def test_episode_coordinates_do_not_override_a_different_series(self):
        item = {'title': 'Sampleton', 'year': 2024, 'kind': 'tv', 'destination': 'TV Shows',
                'aliases': ['Example Town']}
        job = {'catalog_id': 1, 'selected_release': 1, 'unit': json.dumps({'season': 1, 'episode': 2})}
        with patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
            disk.return_value.free = 1024**4
            for title in ('Another.Show.S01E02', 'Sampleton.2017.1x02', 'Sampleton.Files.S01E02'):
                source = self.downloads / (title + '.mp4')
                shutil.copyfile(self.full, source)
                with self.subTest(title=title), self.assertRaises(InvalidDownload):
                    self.engine.import_files(job, '/data/downloads/' + source.name, item)
                self.assertEqual(source.read_bytes(), self.full.read_bytes())
            self.assertFalse(list(self.target.rglob('*.mp4')))
            alias = self.downloads / 'Example.Town.2024.S01E02.mp4'
            shutil.copyfile(self.full, alias)
            self.assertEqual(len(self.engine.import_files(job, '/data/downloads/' + alias.name, item)), 1)

    def test_combined_pack_video_is_verified_and_published_once(self):
        source=self.downloads/'Sampleton.S01E01-E02.mp4'
        self.full.rename(source)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;library=Library(db);jobs=Jobs(db)
            item={'title':'Sampleton','kind':'tv','provider':'tmdb','providerId':'123','ref':'tmdb:tv:123','destination':'TV Shows'}
            identity=library.catalog(kind='tv',provider='tmdb',provider_id='123',title=item['title'],metadata=item)
            request=library.request(Principal(1,True),identity)
            episodes=[{'episode':n,'season':1,'key':f's01e{n:02}'} for n in (1,2)]
            pack=jobs.enqueue(request,identity,{'key':'season-pack:1','season':1,'_pack':episodes})
            jobs.update(pack,state='importing')
            for episode in episodes:jobs.enqueue(request,identity,episode)
            with patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
                disk.return_value.free=1024**4
                SeasonPacks(self.engine).import_pack(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(pack,)).fetchone(),'/data/downloads/'+source.name,item)
            self.assertEqual(jobs.summary(request)['ready'],2)
            outputs=list(self.target.rglob('*.mp4'))
            self.assertEqual(len(outputs),1)
            self.assertEqual(outputs[0].read_bytes(),source.read_bytes())

    def test_season_pack_preserves_sampleton_episode_names_and_skips_sample_extras(self):
        folder=self.downloads/'season';folder.mkdir()
        for name in ('Sampleton.S01E01.mp4','Sampleton.S01E02.mp4','Sampleton.S01E01-sample.mp4'):shutil.copyfile(self.full,folder/name)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;lib=Library(db);jobs=Jobs(db)
            item={'title':'Sampleton','kind':'tv','provider':'tmdb','providerId':'123','ref':'tmdb:tv:123','destination':'TV Shows'}
            identity=lib.catalog(kind='tv',provider='tmdb',provider_id='123',title=item['title'],metadata=item);request=lib.request(Principal(1,True),identity)
            episodes=[{'episode':n} for n in (1,2)];pack=jobs.enqueue(request,identity,{'key':'season-pack:1','season':1,'_pack':episodes})
            jobs.update(pack,state='importing')
            for n in (1,2):jobs.enqueue(request,identity,{'key':f's01e{n:02}','season':1,'episode':n})
            with patch('storiesonhand_web.engine.shutil.disk_usage') as disk:
                disk.return_value.free=1024**4;SeasonPacks(self.engine).import_pack(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(pack,)).fetchone(),'/data/downloads/season',item)
            self.assertEqual(db.execute("SELECT count(*) FROM acquisition_job WHERE state='available'").fetchone()[0],2)
            self.assertEqual(len(list(self.target.rglob('*.mp4'))),2);self.assertTrue((folder/'Sampleton.S01E01-sample.mp4').is_file())
