import sqlite3
import unittest
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.profiles import Profiles


class ProfilesTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:')
        Library(self.db)
        self.profiles=Profiles(self.db)
        self.admin=Principal(1,is_admin=True)

    def test_series_resolution_choices_preserve_existing_defaults(self):
        before=self.profiles.defaults()
        for resolution,allowed in [(1080,[720,1080]),(2160,[2160])]:
            profile,=[p for p in self.profiles.all() if 'tv' in p['mediaTypes'] and p['definition'].get('preferredResolution')==resolution]
            self.assertEqual(profile['definition']['allowedResolutions'],allowed)
            self.profiles.set_default(self.admin,'tv',profile['id'])
            self.assertEqual(Profiles(self.db).defaults(),dict(before,tv=profile['id']))

    def tearDown(self):
        self.db.close()

    def test_movie_tv_and_anime_have_independent_defaults(self):
        self.assertEqual(len(set(self.profiles.defaults().values())),3)

    def test_changing_tv_default_does_not_change_anime(self):
        before=self.profiles.defaults()
        self.profiles.set_default(self.admin,'tv',before['anime'])
        after=self.profiles.defaults()
        self.assertEqual(after['movie'],before['movie'])
        self.assertEqual(after['anime'],before['anime'])

    def test_folder_inherits_type_default(self):
        self.profiles.save_folder(self.admin,name='TV',path='/media/tv',kind='tv')
        folder=self.profiles.folders()[0]
        self.assertEqual(folder['effectiveProfileId'],self.profiles.defaults()['tv'])
        self.assertEqual(folder['profileMode'],'default')

    def test_default_change_propagates_to_inherited_folder(self):
        self.profiles.save_folder(self.admin,name='TV',path='/media/tv',kind='tv')
        self.profiles.set_default(self.admin,'tv',self.profiles.defaults()['anime'])
        self.assertEqual(self.profiles.folders()[0]['effectiveProfileId'],self.profiles.defaults()['anime'])

    def test_folder_override_stays_when_default_changes(self):
        before=self.profiles.defaults()
        self.profiles.save_folder(self.admin,name='Anime',path='/media/anime',kind='anime',profile_id=before['tv'])
        self.profiles.set_default(self.admin,'anime',before['anime'])
        self.assertEqual(self.profiles.folders()[0]['effectiveProfileId'],before['tv'])
        self.assertEqual(self.profiles.folders()[0]['profileMode'],'custom')

    def test_regular_user_cannot_change_defaults(self):
        with self.assertRaises(PermissionError):self.profiles.set_default(Principal(2),'movie',1)

    def test_incompatible_profile_is_rejected(self):
        with self.assertRaises(ValueError):self.profiles.set_default(self.admin,'tv',self.profiles.defaults()['movie'])

    def test_folder_configuration_does_not_create_path(self):
        from pathlib import Path
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            absent=Path(directory)/'not-created'
            path='/'+str(absent).replace('\\','/').lstrip('/')
            self.profiles.save_folder(self.admin,name='Config only',path=path,kind='movie')
            self.assertFalse(absent.exists())

    def test_path_traversal_is_rejected(self):
        with self.assertRaises(ValueError):self.profiles.save_folder(self.admin,name='Invalid',path='/media/../private',kind='movie')
