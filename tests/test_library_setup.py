"""Folder setup against fictional temporary libraries; no real media or network."""
from pathlib import Path
from contextlib import closing
import hashlib,json,os,sqlite3,tempfile,threading,time,unittest
from unittest.mock import patch
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.library_setup import LibrarySetup,safe_directory
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.services import ServiceError
from storiesonhand_web.engine import Engine
import test_web as web_fixtures


class LibrarySetupHttpTests(unittest.TestCase):
    setUp=web_fixtures.WebTests.setUp
    tearDown=web_fixtures.WebTests.tearDown
    get=web_fixtures.WebTests.get
    post=web_fixtures.WebTests.post
    login=web_fixtures.WebTests.login

    def test_folder_setup_requires_admin_and_csrf(self):
        self.assertEqual(self.get('/api/admin/library/setup').status_code,401)
        self.assertEqual(self.post('/api/admin/library/move/preview',{}).status_code,401)
        self.login();self.assertEqual(self.get('/api/admin/library/setup').status_code,200)
        self.assertEqual(self.client.post('/api/admin/library/setup/preview',json={},base_url='https://gather.test').status_code,403)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.get('/api/admin/library/setup').status_code,403)
        self.assertEqual(self.post('/api/admin/library/setup/apply',{}).status_code,403)

    def test_malformed_setup_requests_are_safe_errors(self):
        self.login()
        for endpoint in ['preview','apply']:
            self.assertEqual(self.post('/api/admin/library/setup/'+endpoint,[]).status_code,400)
        self.assertEqual(self.client.put('/api/admin/library/storage',json={},base_url='https://gather.test',headers={'X-CSRF-Token':self.csrf}).status_code,400)

    def test_status_rechecks_permission_after_filesystem_probe(self):
        self.login();manager=self.app.extensions['library_setup'];original=manager.describe
        def revoke():
            result=original()
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET disabled=1 WHERE id=1')
            return result
        with patch.object(manager,'describe',side_effect=revoke):self.assertEqual(self.get('/api/admin/library/setup').status_code,403)

    @unittest.skipUnless(os.name=='posix','Folder delivery uses Linux container paths')
    def test_complete_http_setup_keeps_existing_media(self):
        root=Path(self.temp.name)/'library';root.mkdir();(root/'Books').mkdir()
        fixture=root/'Books'/'fictional.epub';fixture.write_bytes(b'preserved fixture')
        self.config.update(disable_background=True,engine={'library_root':str(root),'existing_root':str(root),'downloads_root':str(Path(self.temp.name)/'downloads'),'import_mode':'isolated'})
        self.app=web_fixtures.create_app(self.config,catalog=web_fixtures.FakeCatalog());self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf'];self.login()
        result=self.client.put('/api/admin/library/storage',json={'mode':'shared-library','allowLibraryWrites':True},base_url='https://gather.test',headers={'X-CSRF-Token':self.csrf})
        self.assertEqual(result.status_code,200)
        existing=self.post('/api/admin/library/setup/preview',{'root':str(root),'mode':'existing'});self.assertEqual(existing.status_code,200)
        self.assertEqual(self.post('/api/admin/library/setup/apply',{'planId':existing.json['id'],'selected':[0]}).status_code,200)
        new=self.post('/api/admin/library/setup/preview',{'root':str(root),'mode':'new','kinds':['movie','tv']});self.assertEqual(new.status_code,200)
        self.assertFalse((root/'Movies').exists())
        self.assertEqual(self.post('/api/admin/library/setup/apply',{'planId':new.json['id'],'selected':[0,1]}).status_code,200)
        self.assertTrue((root/'Movies').is_dir());self.assertEqual(fixture.read_bytes(),b'preserved fixture')


class LibraryMovePreviewTests(unittest.TestCase):
    def test_counts_conflicts_and_bytes_without_writing(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory)
            source,destination=root/'source',root/'destination'
            for folder in (source,destination):
                (folder/'Fictional Title').mkdir(parents=True)
            (source/'Fictional Title'/'movie.mkv').write_bytes(b'fictional movie')
            (source/'Fictional Title'/'sub.srt').write_bytes(b'fictional subtitles')
            existing=destination/'Fictional Title'/'movie.mkv'
            existing.write_bytes(b'different fictional movie')
            plan=LibrarySetup._inspect_move(source,destination)
            self.assertEqual(plan['files'],2)
            self.assertEqual(plan['bytes'],len(b'fictional moviefictional subtitles'))
            self.assertEqual(plan['conflicts'],1)
            self.assertEqual(plan['examples'],['Fictional Title/movie.mkv'])
            self.assertFalse(plan['limited'])
            self.assertTrue(plan['sameFilesystem'])
            self.assertEqual(existing.read_bytes(),b'different fictional movie')
            self.assertFalse((destination/'Fictional Title'/'sub.srt').exists())
            self.assertTrue(LibrarySetup._inspect_move(source,destination,entry_limit=1)['limited'])


@unittest.skipUnless(os.name=='posix','Folder delivery uses Linux container paths')
class LibrarySetupTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.base=Path(self.temp.name)
        self.root=self.base/'library';self.root.mkdir();self.source=self.base/'existing';self.source.mkdir()
        self.downloads=self.base/'downloads';self.downloads.mkdir()
        self.config={'data_dir':str(self.base),'engine':{'library_root':str(self.root),'existing_root':str(self.source),'downloads_root':str(self.downloads),'import_mode':'isolated'}}
        self.manager=LibrarySetup(self.config);self.db=sqlite3.connect(self.base/'gather.sqlite3');self.db.row_factory=sqlite3.Row
        Library(self.db);Profiles(self.db);Jobs(self.db)
        self.db.execute('CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER)')
        self.db.execute('INSERT INTO gather_user VALUES(1,1,0,NULL)');self.db.commit();self.actor=Principal(1,is_admin=True)

    def tearDown(self):self.db.close();self.temp.cleanup()
    def allow(self):return self.manager.save_storage(self.db,self.actor,{'mode':'shared-library','allowLibraryWrites':True})
    def preview(self,mode='new',kinds=None,root=None):return self.manager.preview(self.db,self.actor,{'root':str(root or self.root),'mode':mode,'kinds':kinds or ['movie','book']})
    def apply(self,plan,selected=None,allow_imports=False):return self.manager.apply(self.db,self.actor,{'planId':plan['id'],'selected':selected if selected is not None else list(range(len(plan['items']))),'allowImports':allow_imports})

    def test_existing_configuration_is_not_changed_on_upgrade(self):
        self.config['engine'].update(import_mode='shared-library',library_write_roots=[str(self.root/'video')]);before=json.dumps(self.config,sort_keys=True)
        LibrarySetup(self.config);self.assertEqual(json.dumps(self.config,sort_keys=True),before)

    def test_preview_makes_no_directories_and_apply_needs_write_consent(self):
        plan=self.preview();self.assertEqual(list(self.root.iterdir()),[])
        with self.assertRaises(ServiceError):self.apply(plan)
        self.assertEqual(Profiles(self.db).folders(),[])
        self.allow();self.apply(plan);self.assertTrue((self.root/'Movies').is_dir());self.assertTrue((self.root/'Books').is_dir())

    def test_recognized_existing_aliases_deliver_without_renaming_media(self):
        self.allow()
        for folder in ['films','ebooks','tv','Kids/Movies','Music/Unknown']:(self.root/folder).mkdir(parents=True)
        media=self.root/'films'/'fictional.mkv';media.write_bytes(b'unchanged fixture')
        plan=self.preview('existing');self.assertEqual({r['kind'] for r in plan['items']},{'movie','book','tv'})
        self.apply(plan,allow_imports=True)
        delivery=LibraryDelivery(self.config)
        self.assertEqual(delivery.folder({'kind':'book','destination':'Books'}),self.root/'ebooks')
        self.assertEqual(delivery.folder({'kind':'tv','destination':'Asian TV'}),self.root/'tv')
        self.assertEqual(media.read_bytes(),b'unchanged fixture')
        self.assertEqual(delivery.folder({'kind':'movie','destination':'Kids Movies'}),self.root/'Kids'/'Movies')
        with self.assertRaises(ServiceError):delivery.folder({'kind':'movie','destination':'Asian Movies'})

    def test_single_movie_folder_is_default_but_explicit_invalid_override_fails(self):
        self.allow();(self.root/'films').mkdir();self.apply(self.preview('existing'),allow_imports=True)
        delivery=LibraryDelivery(self.config)
        self.assertEqual(delivery.folder({'kind':'movie','destination':'Kids Movies'}),self.root/'films')
        with self.assertRaises(ServiceError):delivery.folder({'kind':'movie','destination':'Movies','_requestOptions':{'folderId':999}})

    def test_resolved_folder_keeps_quality_override_and_tracks_path_changes(self):
        self.allow();(self.root/'films').mkdir();self.apply(self.preview('existing'),allow_imports=True)
        self.db.execute("INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES('fixture','Fixture','','[\"movie\"]','{\"preferredResolution\":720}')")
        profile=self.db.execute("SELECT id FROM quality_profile WHERE source_key='fixture'").fetchone()[0]
        self.db.execute('UPDATE library_folder SET profile_id=?',(profile,));self.db.commit()
        engine=Engine(self.config,object());item={'kind':'movie','destination':'Movies'}
        self.assertEqual(engine.with_profile(self.db,item)['_quality']['preferredResolution'],720)
        before=engine.profile_signature(self.db,item)
        self.db.execute('UPDATE library_folder SET path=?',(str(self.root/'new films'),));self.db.commit()
        self.assertNotEqual(engine.profile_signature(self.db,item),before)

    def test_exact_folder_submission_fingerprint_is_backward_compatible(self):
        self.allow();self.apply(self.preview())
        selected=Profiles(self.db).defaults()['movie'];definition=self.db.execute('SELECT definition FROM quality_profile WHERE id=?',(selected,)).fetchone()[0]
        folder=self.db.execute("SELECT id,path,profile_id FROM library_folder WHERE kind='movie'").fetchone()
        previous=hashlib.sha256(json.dumps([selected,definition,list(folder)],sort_keys=True).encode()).hexdigest()
        self.assertEqual(Engine.profile_signature(self.db,{'kind':'movie','destination':'Movies'}),previous)
        from storiesonhand_core.reading_identity import ReadingProfiles
        definition=ReadingProfiles(self.db).all()['book'];folder=self.db.execute("SELECT id,path FROM library_folder WHERE kind='book'").fetchone()
        previous=hashlib.sha256(json.dumps([definition,list(folder)],sort_keys=True).encode()).hexdigest()
        self.assertEqual(Engine.profile_signature(self.db,{'kind':'book','destination':'Books'}),previous)

    def test_folder_io_does_not_hold_database_writer(self):
        self.allow();original=self.manager.prepare
        def check_writer(path,**kwargs):
            with closing(sqlite3.connect(self.base/'gather.sqlite3',timeout=.1)) as other,other:
                other.execute("INSERT OR REPLACE INTO engine_setting VALUES('fixture-write','ok')")
            return original(path,**kwargs)
        with patch.object(self.manager,'prepare',side_effect=check_writer):self.apply(self.preview())
        with patch.object(self.manager,'prepare',side_effect=check_writer):self.manager.save_folder(self.db,self.actor,{'name':'Manga','kind':'manga','path':str(self.root/'Manga')})

    def test_repeat_preview_reuses_existing_mapping_and_overrides(self):
        self.allow();self.apply(self.preview());folder=Profiles(self.db).folders()[0]
        self.db.execute('UPDATE library_folder SET name=? WHERE id=?',('My Movies',folder['id']));self.db.commit()
        self.apply(self.preview());self.assertEqual(len(Profiles(self.db).folders()),2)
        self.assertEqual(Profiles(self.db).folders()[0]['name'],'My Movies')

    def test_storage_is_persistent_and_changed_root_fails_closed(self):
        self.allow();configuration=json.loads(json.dumps(self.config));configuration['engine']['import_mode']='isolated'
        LibrarySetup(configuration);self.assertEqual(configuration['engine']['import_mode'],'shared-library')
        configuration['engine']['library_root']=str(self.base/'different');LibrarySetup(configuration)
        self.assertEqual(configuration['engine']['import_mode'],'isolated');self.assertEqual(configuration['engine']['library_write_roots'],[])

    def test_storage_requires_consent_paused_requests_and_no_active_jobs(self):
        with self.assertRaises(ValueError):self.manager.save_storage(self.db,self.actor,{'mode':'shared-library'})
        Jobs(self.db).set_enabled(True)
        with self.assertRaises(ValueError):self.allow()
        Jobs(self.db).set_enabled(False)
        self.db.execute("INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,updated) VALUES(1,'title','{}','uncertain','now')");self.db.commit()
        with self.assertRaises(ValueError):self.allow()
        self.assertEqual(self.config['engine']['import_mode'],'isolated')

    def test_storage_final_role_check_and_transaction_are_real(self):
        original=os.access
        def revoke(path,mode):
            self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1');self.db.commit();return original(path,mode)
        with patch('storiesonhand_web.library_setup.os.access',side_effect=revoke),self.assertRaises(PermissionError):self.allow()
        self.assertIsNone(self.db.execute('SELECT * FROM library_storage').fetchone())

    def test_worker_busy_rejects_without_waiting(self):
        class Engine:worker_lock=threading.Lock();video_library_lock=threading.Lock()
        self.manager.engine=Engine();Engine.worker_lock.acquire()
        try:
            with self.assertRaises(ValueError):self.allow()
        finally:Engine.worker_lock.release()

    def test_non_admin_disabled_or_merged_cannot_apply(self):
        plan=self.preview();self.allow()
        for field in ['is_admin=0','is_admin=1,disabled=1','disabled=0,merged_into=2']:
            self.db.execute('UPDATE gather_user SET '+field+' WHERE id=1');self.db.commit()
            with self.assertRaises(PermissionError):self.apply(plan)
        self.assertEqual(list(self.root.iterdir()),[])

    def test_plan_owner_expiry_selection_and_single_use(self):
        self.allow();plan=self.preview()
        for selected in [[True],[-1],[0,0],[99],['0']]:
            with self.assertRaises(ValueError):self.apply(plan,selected)
        self.db.execute('UPDATE library_setup_plan SET actor_id=2');self.db.commit()
        with self.assertRaises(ValueError):self.apply(plan)
        self.db.execute('UPDATE library_setup_plan SET actor_id=1,expires=?',(time.time()-1,));self.db.commit()
        with self.assertRaises(ValueError):self.apply(plan)
        plan=self.preview();self.apply(plan)
        with self.assertRaises(ValueError):self.apply(plan)

    def test_parent_and_category_replacement_invalidates_plan(self):
        self.allow();(self.root/'Movies').mkdir();plan=self.preview('existing')
        (self.root/'Movies').rename(self.root/'Old Movies');(self.root/'Movies').mkdir()
        with self.assertRaises(ValueError):self.apply(plan)
        plan=self.preview('existing');self.root.rename(self.base/'old library');self.root.mkdir()
        with self.assertRaises(ValueError):self.apply(plan)

    def test_symlinks_traversal_and_download_destinations_rejected(self):
        self.allow();outside=self.base/'outside';outside.mkdir();(self.root/'Movies').symlink_to(outside,target_is_directory=True)
        self.assertEqual(self.preview('existing')['items'],[])
        with self.assertRaises(ServiceError):self.apply(self.preview(kinds=['movie']))
        with self.assertRaises(ServiceError):safe_directory(self.root,self.root/'..'/'escape',create=True)
        self.config['engine']['downloads_root']=str(self.root/'Downloads')
        with self.assertRaises(ServiceError):self.manager.prepare(self.root/'Downloads'/'Movies')
        self.assertEqual(list(outside.iterdir()),[])

    def test_wrong_category_conflict_does_not_partially_commit(self):
        self.allow();Profiles(self.db).save_folder(self.actor,name='Existing',kind='tv',path=str(self.root/'Books'))
        before=[tuple(r) for r in self.db.execute('SELECT * FROM library_folder')];plan=self.preview()
        with self.assertRaises(ValueError):self.apply(plan)
        self.assertEqual([tuple(r) for r in self.db.execute('SELECT * FROM library_folder')],before)
        self.assertIsNotNone(self.db.execute('SELECT * FROM library_setup_plan WHERE id=?',(plan['id'],)).fetchone())

    def test_role_revocation_during_prepare_prevents_mappings(self):
        self.allow();plan=self.preview();original=self.manager.prepare
        def revoke(path,**kwargs):
            value=original(path,**kwargs);self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1');return value
        with patch.object(self.manager,'prepare',side_effect=revoke),self.assertRaises(PermissionError):self.apply(plan)
        self.assertEqual(Profiles(self.db).folders(),[])

    def test_manual_folder_save_prepares_and_rechecks_role(self):
        self.allow();body={'name':'Manga','path':str(self.root/'Manga'),'kind':'manga'}
        saved=self.manager.save_folder(self.db,self.actor,body);self.assertTrue(saved['prepared']);self.assertTrue((self.root/'Manga').is_dir())
        original=self.manager.prepare
        def revoke(path,**kwargs):
            value=original(path,**kwargs);self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=1');return value
        with patch.object(self.manager,'prepare',side_effect=revoke),self.assertRaises(PermissionError):self.manager.save_folder(self.db,self.actor,dict(body,name='Comics',path=str(self.root/'Comics'),kind='comic'))
        self.assertEqual(len(Profiles(self.db).folders()),1)

    def test_read_only_existing_view_does_not_require_a_writable_copy(self):
        (self.source/'Books').mkdir();plan=self.preview('existing',root=self.source)
        with patch.object(self.manager,'prepare',side_effect=AssertionError('A scan must not prepare writable folders')):self.apply(plan)
        self.assertEqual(Profiles(self.db).folders()[0]['path'],str(self.source/'Books'))
        self.assertEqual(self.config['engine']['import_mode'],'isolated');self.assertEqual(self.manager.approved(),[])
        self.assertEqual(list(self.root.iterdir()),[])

    def test_existing_video_and_reading_folders_register_without_write_approval_or_creation(self):
        for name in ('Movies','TV Shows','Books'):(self.root/name).mkdir()
        file=self.root/'Movies'/'Fictional.mkv';file.write_bytes(b'unchanged fictional media')
        plan=self.preview('existing')
        with patch.object(self.manager,'prepare',side_effect=AssertionError('Unexpected writable preparation')):self.apply(plan)
        self.assertEqual({f['kind'] for f in Profiles(self.db).folders()},{'movie','tv','book'})
        self.assertEqual(file.read_bytes(),b'unchanged fictional media');self.assertEqual(self.manager.approved(),[])
        self.assertIsNone(self.db.execute('SELECT * FROM library_storage').fetchone())
        self.assertFalse(Jobs(self.db).enabled())
        with self.assertRaises(ServiceError):self.apply(self.preview('new',['manga']))
        self.assertFalse((self.root/'Manga').exists())

    def test_manual_existing_folder_is_read_only_when_creation_is_enabled_elsewhere(self):
        self.allow();folder=self.source/'Comics';folder.mkdir()
        with patch.object(self.manager,'prepare',side_effect=AssertionError('Read-only source was prepared for writes')):
            result=self.manager.save_folder(self.db,self.actor,{'name':'Comics','kind':'comic','path':str(folder)})
        self.assertFalse(result['prepared']);self.assertEqual(Profiles(self.db).folders()[0]['path'],str(folder))

    def test_unknown_parent_and_malformed_bodies_fail(self):
        for value in [None,[],{}, {'root':str(self.base),'mode':'existing'}, {'root':str(self.root),'mode':'new','kinds':['unknown']}]:
            with self.assertRaises(ValueError):self.manager.preview(self.db,self.actor,value)
        for value in [None,[],{}, {'planId':{},'selected':[0]}]:
            with self.assertRaises(ValueError):self.manager.apply(self.db,self.actor,value)

    def test_discovery_stays_bounded_and_keeps_queued_known_categories(self):
        for i in range(1050):(self.root/('unknown%04d'%i)).mkdir()
        (self.root/'Books').mkdir();plan=self.preview('existing')
        self.assertTrue(plan['limited']);self.assertLessEqual(len(plan['items']),60)
        self.assertEqual(list(self.source.iterdir()),[])
