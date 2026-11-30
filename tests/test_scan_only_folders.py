"""Real temporary folders exercise scanning versus explicit import permissions."""
from pathlib import Path
from types import SimpleNamespace
import json,os,unittest
from storiesonhand_core.profiles import Profiles,library_folder,scan_only_path
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.library_removal import LibraryRemoval
from storiesonhand_web.public_imports import import_state_signature
from storiesonhand_web.services import ServiceError
import test_library_setup as fixtures


@unittest.skipUnless(os.name=='posix','Production paths run in Linux')
class ScanOnlyFoldersTests(unittest.TestCase):
    setUp=fixtures.LibrarySetupTests.setUp
    tearDown=fixtures.LibrarySetupTests.tearDown
    allow=fixtures.LibrarySetupTests.allow
    preview=fixtures.LibrarySetupTests.preview
    apply=fixtures.LibrarySetupTests.apply

    def test_approval_alone_does_not_enable_existing_folder_or_deletion(self):
        folder=self.root/'Movies';folder.mkdir();file=folder/'Fixture.mkv';file.write_bytes(b'fixture')
        self.apply(self.preview('existing'));self.allow()
        self.assertTrue(Profiles(self.db).folders()[0]['scanOnly'])
        self.assertIsNone(library_folder(self.db,{'kind':'movie','destination':'Movies'}))
        guard=LibraryRemoval(self.config,self.db,None)
        with self.assertRaises(ServiceError):guard.safe(file)
        self.apply(self.preview('existing'),allow_imports=True)
        self.assertFalse(Profiles(self.db).folders()[0]['scanOnly'])
        self.assertEqual(guard.safe(file),file);self.assertEqual(file.read_bytes(),b'fixture')

    def test_separate_scan_and_import_folders_do_not_collide(self):
        (self.source/'Books').mkdir();self.apply(self.preview('existing',root=self.source))
        self.allow();self.apply(self.preview('new',['book']))
        self.assertEqual(LibraryDelivery(self.config).folder({'kind':'book','destination':'Books'}),self.root/'Books')
        self.assertEqual(len(Profiles(self.db).folders()),2)
        self.assertTrue(Profiles(self.db).folders()[0]['scanOnly'])

    def test_existing_only_mount_cannot_be_promoted(self):
        (self.source/'Books').mkdir();self.allow()
        with self.assertRaises(ServiceError):self.apply(self.preview('existing',root=self.source),allow_imports=True)
        self.assertEqual(Profiles(self.db).folders(),[])

    def test_metadata_edits_preserve_import_role_with_creation_off_and_imports_isolated(self):
        from storiesonhand_core.naming import Naming
        self.allow();self.apply(self.preview('new',['movie']))
        folder=Profiles(self.db).folders()[0]
        naming=Naming(self.db);naming.save(self.actor,dict(naming.get(),createMissingFolders=False))
        body={'name':'Cinema','kind':'movie','path':folder['path']}
        self.manager.save_folder(self.db,self.actor,body,folder['id'])
        self.assertFalse(Profiles(self.db).folders()[0]['scanOnly'])
        self.manager.save_storage(self.db,self.actor,{'mode':'isolated'})
        self.manager.save_folder(self.db,self.actor,body,folder['id'])
        self.assertFalse(Profiles(self.db).folders()[0]['scanOnly'])

    def test_writable_ancestor_cannot_import_into_nested_scan_only_destination(self):
        self.allow();folder=self.root/'Protected';folder.mkdir()
        profiles=Profiles(self.db);profiles.save_folder(self.actor,name='All books',path=str(self.root),kind='book')
        identity=profiles.save_folder(self.actor,name='Protected',path=str(folder),kind='book')
        with self.db:self.db.execute('INSERT INTO library_scan_only VALUES(?)',(identity,))
        with self.assertRaises(ServiceError):LibraryDelivery(self.config).destination({'kind':'book','title':'Protected','destination':'All books'},{'catalog_id':1,'selected_release':1,'unit':'{}'})
        self.assertEqual(list(folder.iterdir()),[])

    def test_role_changes_invalidate_slow_import_and_aliases_stay_protected(self):
        self.allow();folder=self.root/'Books';folder.mkdir()
        self.apply(self.preview('existing'),allow_imports=True)
        before=import_state_signature(SimpleNamespace(config=self.config),self.db,1)
        with self.db:self.db.execute('INSERT INTO library_scan_only VALUES(?)',(Profiles(self.db).folders()[0]['id'],))
        self.assertNotEqual(before,import_state_signature(SimpleNamespace(config=self.config),self.db,1))
        alias=self.root/'other-view';alias.symlink_to(folder,target_is_directory=True)
        self.assertTrue(scan_only_path(self.db,alias/'New file.epub'))
