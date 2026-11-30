import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest

from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Principal
from storiesonhand_web.reader_accounts import ReaderAccounts
from storiesonhand_web.services import ServiceError


class NativeFixture:
    accounts = {}
    created = []
    uncertain = False

    def __init__(self, provider, settings):
        self.provider = provider

    def libraries(self):
        return [{'id': 1, 'name': 'All ages'}, {'id': 2, 'name': 'Adult books'}]

    def create(self, username, secret, libraries, checkpoint):
        key = (self.provider, username)
        if key in self.accounts:
            raise ServiceError('Existing account; never reset.')
        self.created.append(key)
        self.accounts[key] = (len(self.accounts) + 1, secret['password'], libraries)
        if self.uncertain:
            raise ServiceError('Submission result unavailable.')

    def identify(self, username, password, **kwargs):
        row = self.accounts.get((self.provider, username))
        if not row or row[1] != password:
            raise ServiceError('Sign-in rejected.')
        return str(row[0]), row[2]

    def assign_libraries(self, remote_id, username, libraries):
        row=self.accounts.get((self.provider,username))
        if not row or str(row[0])!=str(remote_id):raise ServiceError('Unverified native account.')
        self.accounts[(self.provider,username)]=(row[0],row[1],libraries)


class ReaderAccountTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.db = sqlite3.connect(Path(self.temp.name) / 'accounts.sqlite3')
        self.db.row_factory = sqlite3.Row
        self.config = {'session_secret': secrets.token_urlsafe(40), 'owner': {'username': 'owner'},
                       'services': {key: {'url': 'http://reader.example.invalid',
                                         'public_url': 'https://reader.example.invalid'}
                                    for key in ('kavita', 'grimmory')}}
        self.users = Accounts(self.db, self.config['owner'])
        self.member = self.users.external('plex', 'fictional-server', 'fictional-user', 'Member')['id']
        self.admin = Principal(1, True, True)
        self.user = Principal(self.member, True)
        NativeFixture.accounts = {}; NativeFixture.created = []; NativeFixture.uncertain = False
        self.readers = ReaderAccounts(self.config, self.db, NativeFixture)

    def tearDown(self):
        self.db.close(); self.temp.cleanup()

    def test_default_grants_create_both_readers_once_without_adopting_owner(self):
        for provider in ('kavita', 'grimmory'):
            self.readers.default(self.admin, provider, [1])
            self.readers.provision(self.member, provider)
            self.readers.provision(self.member, provider)
            self.assertEqual(self.readers.summary(self.member, provider)['state'], 'ready')
            password=self.readers.credentials(self.user,provider)['password']
            self.assertGreaterEqual(len(password),40)
            self.assertTrue(all(any(test(c) for c in password) for test in (str.isupper,str.islower,str.isdigit)))
            self.assertTrue(any(c in '!@#%' for c in password))
            with self.assertRaises(ValueError):
                self.readers.provision(1, provider)
        self.assertEqual(len(NativeFixture.created), 2)

    def test_restricted_accounts_need_current_explicit_admin_grant(self):
        self.readers.default(self.admin, 'grimmory', [2])
        ContentPolicies(self.db).save(self.member, {'age': 12})
        with self.assertRaises(ValueError):
            self.readers.provision(self.member, 'grimmory')
        self.readers.grant(self.admin, self.member, 'grimmory', [1])
        self.readers.provision(self.member, 'grimmory')
        self.assertEqual(next(iter(NativeFixture.accounts.values()))[2], [1])
        ContentPolicies(self.db).save(self.member, {'age': 10})
        with self.assertRaises(ValueError):
            self.readers.provision(self.member, 'grimmory')

    def test_member_cannot_grant_or_change_default_library_access(self):
        for operation in (lambda: self.readers.grant(self.user, self.member, 'kavita', [1]),
                          lambda: self.readers.default(self.user, 'kavita', [1])):
            with self.assertRaises(PermissionError): operation()
        for value in ([True], [0], [-1], [999], [], '1'):
            with self.assertRaises(ValueError): self.readers.default(self.admin, 'kavita', value)

    def test_uncertain_native_creation_recovers_by_credential_proof_without_duplicate(self):
        self.readers.default(self.admin, 'grimmory', [1]); NativeFixture.uncertain = True
        with self.assertRaises(ServiceError): self.readers.provision(self.member, 'grimmory')
        NativeFixture.uncertain = False
        self.assertEqual(self.readers.provision(self.member, 'grimmory')['state'], 'ready')
        self.assertEqual(len(NativeFixture.created), 1)

    def test_credentials_encrypted_and_only_owned_account_is_retrievable(self):
        self.readers.default(self.admin, 'kavita', [1]); self.readers.provision(self.member, 'kavita')
        value = self.readers.credentials(self.user, 'kavita')
        self.assertNotIn(value['password'].encode(), self.db.execute('SELECT secret FROM reader_account').fetchone()[0])
        self.assertNotIn('password', json.dumps(self.readers.summary(self.member, 'kavita')))
        with self.assertRaises(ValueError): self.readers.credentials(self.admin, 'kavita')
        with self.db: self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?', (self.member,))
        with self.assertRaises(PermissionError): self.readers.credentials(self.user, 'kavita')

    def test_native_identity_cannot_be_claimed_twice_or_by_matching_display_name(self):
        NativeFixture.accounts[('grimmory', 'existing-member')] = (42, 'fictional-password', [1])
        self.readers.link(self.user, 'grimmory', 'existing-member', 'fictional-password')
        with self.assertRaises(ValueError):
            self.readers.link(self.admin, 'grimmory', 'existing-member', 'fictional-password')
        with self.assertRaises(ServiceError):
            self.readers.link(self.user, 'grimmory', 'existing-member', 'replacement')
        self.assertEqual(NativeFixture.created, [])

    def test_changed_reader_password_can_be_reverified_without_reset_or_identity_swap(self):
        self.readers.default(self.admin,'grimmory',[1]);self.readers.provision(self.member,'grimmory')
        summary=self.readers.summary(self.member,'grimmory');key=('grimmory',summary['username'])
        row=NativeFixture.accounts[key];new_password=secrets.token_urlsafe(30)
        NativeFixture.accounts[key]=(row[0],new_password,row[2])
        self.readers.link(self.user,'grimmory',summary['username'],new_password)
        self.assertEqual(self.readers.credentials(self.user,'grimmory')['password'],new_password)
        NativeFixture.accounts[('grimmory','other-native')]=(999,'fixture-only',[1])
        with self.assertRaises(ValueError):self.readers.link(self.user,'grimmory','other-native','fixture-only')
        self.assertEqual(len(NativeFixture.created),1)

    def test_member_password_change_does_not_prevent_admin_library_restrictions(self):
        self.readers.default(self.admin,'grimmory',[2]);self.readers.provision(self.member,'grimmory')
        key=('grimmory',self.readers.summary(self.member,'grimmory')['username']);row=NativeFixture.accounts[key]
        NativeFixture.accounts[key]=(row[0],secrets.token_urlsafe(30),row[2])
        self.readers.update_policy(self.admin,self.member,{'age':12},{'grimmory':[1]})
        self.assertEqual(NativeFixture.accounts[key][2],[1])

    def test_existing_native_admin_remains_explicitly_independent_for_story_admin(self):
        class AdminFixture(NativeFixture):
            def identify(self,username,password,**kwargs):
                if not kwargs.get('allow_admin'):raise ServiceError('Native administrator.')
                self.identified_admin=True
                return super().identify(username,password,**kwargs)
            def verify_admin(self,remote_id,username):return None
        self.readers.adapter=AdminFixture
        NativeFixture.accounts[('grimmory','existing-admin')]=(100,'fixture-admin-password',[1,2])
        ContentPolicies(self.db).save(1,{'movieRating':'NC-17','tvRating':'TV-MA'})
        self.readers.link(self.admin,'grimmory','existing-admin','fixture-admin-password')
        self.assertTrue(self.readers.summary(1,'grimmory')['nativeAdministrator'])
        self.readers.update_policy(self.admin,1,{'movieRating':'NC-17','tvRating':'TV-MA','matureSources':True})
        self.assertEqual(NativeFixture.accounts[('grimmory','existing-admin')][2],[1,2])
        with self.assertRaises(ServiceError):self.readers.link(self.user,'grimmory','existing-admin','fixture-admin-password')

    def test_changed_server_never_reuses_the_old_native_secret(self):
        self.readers.default(self.admin, 'grimmory', [1]); self.readers.provision(self.member, 'grimmory')
        self.config['services']['grimmory']['url'] = 'http://other-reader.example.invalid'
        with self.assertRaises(ValueError): self.readers.credentials(self.user, 'grimmory')
        self.assertEqual(self.readers.summary(self.member, 'grimmory')['state'], 'not-created')
        self.readers.default(self.admin,'grimmory',[1])
        with self.assertRaises(ValueError):self.readers.provision(self.member,'grimmory')
        self.assertEqual(len(NativeFixture.created),1)

    def test_active_provisioning_lease_prevents_a_second_native_create(self):
        self.readers.default(self.admin,'grimmory',[1])
        other_db=sqlite3.connect(Path(self.temp.name)/'accounts.sqlite3');other_db.row_factory=sqlite3.Row
        try:
            other=ReaderAccounts(self.config,other_db,NativeFixture)
            with self.readers.lease(self.member,'grimmory'):
                with self.assertRaises(ServiceError):other.provision(self.member,'grimmory')
            other.provision(self.member,'grimmory')
            self.assertEqual(len(NativeFixture.created),1)
        finally:other_db.close()

    def test_policy_change_requires_explicit_verified_libraries_in_both_readers(self):
        for provider in ('kavita','grimmory'):
            self.readers.default(self.admin,provider,[2]);self.readers.provision(self.member,provider)
        with self.assertRaises(ValueError):self.readers.update_policy(self.admin,self.member,{'age':12})
        self.assertIsNone(ContentPolicies(self.db).get(self.member)['age'])
        with self.assertRaises(ValueError):self.readers.update_policy(self.admin,self.member,{'age':12},{'kavita':[1]})
        policy=self.readers.update_policy(self.admin,self.member,{'age':12},{'kavita':[1],'grimmory':[1]})
        self.assertEqual(policy['age'],12)
        self.assertTrue(all(row[2]==[1] for row in NativeFixture.accounts.values()))
        for provider in ('kavita','grimmory'):self.assertEqual(self.readers.provision(self.member,provider)['state'],'ready')

    def test_disabled_account_cannot_link_existing_native_credentials(self):
        with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=?',(self.member,))
        with self.assertRaises(PermissionError):self.readers.link(self.user,'grimmory','existing','fictional')

    def test_profile_merge_keeps_each_native_signin_and_scopes_alternatives_to_owner(self):
        other=self.users.external('emby','fictional-server','another-user','Other member')['id']
        self.readers.default(self.admin,'grimmory',[1])
        self.readers.provision(self.member,'grimmory');self.readers.provision(other,'grimmory')
        primary=self.readers.credentials(self.user,'grimmory')
        secondary=self.readers.credentials(Principal(other,True),'grimmory')
        self.users.merge(self.admin,target_id=self.member,source_ids=[other])
        accounts=self.readers.own(self.user);alternative=next(x for x in accounts if x.get('accountId'))
        self.assertEqual(self.readers.credentials(self.user,'grimmory'),primary)
        self.assertEqual(self.readers.credentials(self.user,'grimmory',alternative['accountId']),secondary)
        row=NativeFixture.accounts[('grimmory',secondary['username'])];replacement=secrets.token_urlsafe(27)
        NativeFixture.accounts[('grimmory',secondary['username'])]=(row[0],replacement,row[2])
        self.readers.link(self.user,'grimmory',secondary['username'],replacement,alternative['accountId'])
        self.assertEqual(self.readers.credentials(self.user,'grimmory',alternative['accountId'])['password'],replacement)
        with self.assertRaises(ValueError):self.readers.credentials(self.admin,'grimmory',alternative['accountId'])
        with self.assertRaises(PermissionError):self.readers.credentials(Principal(other,True),'grimmory')
        with self.assertRaises(ValueError):self.readers.link(self.admin,'grimmory',secondary['username'],replacement,alternative['accountId'])
        self.assertEqual(len(NativeFixture.created),2)
        self.readers.update_policy(self.admin,self.member,{'age':12},{'grimmory':[2]})
        self.assertTrue(all(row[2]==[2] for row in NativeFixture.accounts.values()))

    def test_merge_with_stricter_policy_rolls_back_until_reader_libraries_are_reviewed(self):
        other=self.users.external('emby','fictional-server','another-user','Other member')['id']
        self.readers.default(self.admin,'grimmory',[2]);self.readers.provision(self.member,'grimmory')
        ContentPolicies(self.db).save(other,{'age':12})
        with self.assertRaises(ValueError):self.users.merge(self.admin,target_id=self.member,source_ids=[other])
        self.assertIsNotNone(self.users.get(other))
        self.assertIsNone(ContentPolicies(self.db).get(self.member)['age'])
        self.assertEqual(len(self.readers.own(self.user)),2)

    def test_merge_during_provisioning_is_refused_without_losing_source_profile(self):
        other=self.users.external('emby','fictional-server','another-user','Other member')['id']
        with self.readers.lease(other,'grimmory'):
            with self.assertRaises(ValueError):self.users.merge(self.admin,target_id=self.member,source_ids=[other])
        self.assertIsNotNone(self.users.get(other))

    def test_inactive_server_members_do_not_receive_new_reader_accounts(self):
        self.readers.default(self.admin,'grimmory',[1])
        with self.db:
            self.db.execute('INSERT INTO media_membership VALUES(?,?,?,?,?,0,0,?)',('plex','fictional-server','fictional-user','Member','','2026-01-01T00:00:00Z'))
        with self.assertRaises(PermissionError):self.readers.provision(self.member,'grimmory')
        self.assertEqual(NativeFixture.created,[])


if __name__ == '__main__': unittest.main()
