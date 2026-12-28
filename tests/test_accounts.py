import json
import secrets
import sqlite3
import unittest
from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.acquisition import Jobs


class AccountTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');Library(self.db)
        self.users=Accounts(self.db,{'username':'owner'})

    def tearDown(self):self.db.close()

    def test_same_display_name_does_not_merge_accounts(self):
        first=self.users.external('emby','server','one','Sam')
        second=self.users.external('jellyfin','server','two','Sam')
        self.assertNotEqual(first['id'],second['id'])

    def test_repeat_login_keeps_identity(self):
        first=self.users.external('emby','server','one','Sam')
        self.assertEqual(first['id'],self.users.external('emby','server','one','Sam')['id'])

    def test_media_users_do_not_inherit_administrator(self):
        self.assertFalse(self.users.external('emby','server','one','Administrator')['is_admin'])

    def test_verified_owner_binding_is_exact(self):
        binding=[{'provider':'plex','server_id':'server','remote_id':'one'}]
        self.assertEqual(self.users.external('plex','server','one','Owner',owner_bindings=binding)['id'],1)
        self.assertNotEqual(self.users.external('plex','other-server','one','Owner',owner_bindings=binding)['id'],1)

    def test_media_tokens_are_encrypted_and_survive_a_store_restart(self):
        secret=secrets.token_urlsafe(48);credential=secrets.token_urlsafe(32)
        store=AuthSessions(self.db,secret)
        proof=store.create(1,{'token':credential,'provider':'plex'})
        raw=self.db.execute('SELECT payload FROM media_auth_session').fetchone()[0]
        self.assertFalse(credential.encode() in raw)
        reopened=AuthSessions(self.db,secret)
        self.assertTrue(reopened.get(proof,1)['identity']['token']==credential)
        self.assertIsNone(reopened.get(proof,2))

    def test_sign_out_deletes_only_its_media_session(self):
        store=AuthSessions(self.db,secrets.token_urlsafe(48))
        first=store.create(1,{'provider':'plex'});second=store.create(1,{'provider':'plex'})
        store.delete(first)
        self.assertIsNone(store.get(first,1));self.assertIsNotNone(store.get(second,1))

    def member(self,provider,remote,name='Sam',**values):
        return self.users.provision({'provider':provider,'server_id':'server','remote_id':remote,'name':name,**values})

    def test_roster_import_is_idempotent_before_first_login(self):
        user=self.member('emby','one')
        self.assertEqual(user,self.member('emby','one'))
        self.assertEqual(user,self.users.external('emby','server','one','Sam')['id'])

    def test_equal_roster_emails_do_not_silently_merge_users(self):
        first=self.member('emby','one',email='same@example.invalid')
        second=self.member('jellyfin','two',email='same@example.invalid')
        self.assertNotEqual(first,second)

    def test_imported_server_admin_does_not_gain_gather_administration(self):
        identity=self.member('jellyfin','one',admin=True)
        self.assertFalse(self.users.get(identity)['is_admin'])

    def test_confirmed_merge_preserves_requests_jobs_and_both_signins(self):
        target=self.member('plex','one');source=self.member('emby','two')
        catalog=Library(self.db).catalog(kind='book',provider='test',provider_id='one',title='Book')
        a=Library(self.db).request(Principal(target,True),catalog);b=Library(self.db).request(Principal(source,True),catalog)
        jobs=Jobs(self.db);job=jobs.enqueue(b,catalog);jobs.enqueue(a,catalog)
        self.users.merge(Principal(1,is_admin=True),target_id=target,source_ids=[source])
        self.assertEqual(len(Library(self.db).requests(Principal(target,True))),1)
        self.assertEqual(jobs.summary(a)['state'],'queued')
        self.assertEqual(self.users.external('emby','server','two','Sam')['id'],target)
        self.assertEqual(self.users.external('plex','server','one','Sam')['id'],target)
        self.assertIsNone(self.users.get(source))

    def test_merge_revokes_old_source_sessions_and_keeps_primary_session(self):
        target=self.member('plex','one');source=self.member('emby','two')
        sessions=AuthSessions(self.db,secrets.token_urlsafe(48))
        first=sessions.create(target,{'provider':'plex'});second=sessions.create(source,{'provider':'emby'})
        self.users.merge(Principal(1,is_admin=True),target_id=target,source_ids=[source])
        self.assertIsNotNone(sessions.get(first,target));self.assertIsNone(sessions.get(second,source))

    def test_members_cannot_merge_accounts_or_absorb_owner(self):
        user=self.member('emby','one')
        with self.assertRaises(PermissionError):self.users.merge(Principal(user,True),target_id=user,source_ids=[1])
        with self.assertRaises(ValueError):self.users.merge(Principal(1,is_admin=True),target_id=user,source_ids=[1])

    def test_primary_permissions_are_not_changed_by_merge(self):
        target=self.member('plex','one');source=self.member('emby','two')
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(source,))
        self.users.merge(Principal(1,is_admin=True),target_id=target,source_ids=[source])
        self.assertFalse(self.users.get(target)['is_admin'])
