from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch,MagicMock
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.library import Library
from storiesonhand_web.directory import UserDirectory,DirectoryError

class DirectoryTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.config={'data_dir':self.temp.name,'public_url':'https://gather.test','owner':{'username':'owner'},
            'media_providers':{'emby':{'url':'https://emby.test','server_id':'server'},'plex':{'server_id':'plex-server'}},
            'owner_bindings':[{'provider':'plex','server_id':'plex-server','remote_id':'owner'}],
            'user_directory':{'emby':{'api_key':'fixture-not-a-live-credential'}}}
        self.directory=UserDirectory(self.config)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:Library(db);Accounts(db,self.config['owner'])
    def tearDown(self):self.temp.cleanup()
    def read(self):
        db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');db.row_factory=sqlite3.Row;return db
    def entry(self,identity):return {'provider':'emby','server_id':'server','remote_id':identity,'name':identity,'active':True}
    def test_disabled_group_is_skipped_without_stopping_other_groups(self):
        def identity(name):return dict(provider='emby',server_id='server',remote_id=name)
        rows=[self.entry(name) for name in ('a','b','c','d')]
        with patch.object(self.directory,'fetch',return_value=rows):
            self.directory.sync()
            with closing(self.read()) as db,db:
                db.execute("UPDATE gather_user SET disabled=1 WHERE display_name='b'")
            self.config['verified_account_groups']=[dict(primary=identity(a),accounts=[identity(b)]) for a,b in [('a','b'),('c','d')]]
            self.assertTrue(self.directory.sync())
        with closing(self.read()) as db:
            ids=dict(db.execute('SELECT remote_id,user_id FROM media_identity'))
            self.assertNotEqual(ids['a'],ids['b'])
            self.assertEqual(ids['c'],ids['d'])

    def test_new_server_user_is_provisioned_without_a_login(self):
        with patch.object(self.directory,'fetch',return_value=[self.entry('Reader')]):self.directory.sync()
        with closing(self.read()) as db:
            users=Accounts(db,self.config['owner']).directory()
            self.assertEqual(len(users),2);self.assertEqual(users[1]['accounts'][0]['provider'],'emby')
    def test_failed_sync_keeps_existing_account_access_and_history(self):
        with patch.object(self.directory,'fetch',return_value=[self.entry('Reader')]):self.directory.sync()
        with patch.object(self.directory,'fetch',side_effect=DirectoryError()):self.directory.sync()
        with closing(self.read()) as db:
            self.assertEqual(db.execute('SELECT active FROM media_membership').fetchone()[0],1)
            self.assertEqual(db.execute('SELECT ok FROM directory_status').fetchone()[0],0)
    def test_removed_membership_is_marked_inactive_not_deleted(self):
        with patch.object(self.directory,'fetch',return_value=[self.entry('Reader')]):self.directory.sync()
        with patch.object(self.directory,'fetch',return_value=[]):self.directory.sync()
        with closing(self.read()) as db:
            self.assertEqual(db.execute('SELECT active FROM media_membership').fetchone()[0],0)
            self.assertEqual(db.execute('SELECT count(*) FROM gather_user').fetchone()[0],2)
    def test_wrong_server_is_rejected_before_sending_roster_key(self):
        response=MagicMock();response.json.return_value={'Id':'wrong-server'}
        with patch.object(self.directory,'read',return_value=response) as read:
            with self.assertRaises(DirectoryError):self.directory.fetch('emby')
            self.assertEqual(read.call_count,1);self.assertEqual(read.call_args.args[1],{})

    def test_only_explicit_exact_id_groups_are_linked_idempotently(self):
        primary={'provider':'plex','server_id':'plex-server','remote_id':'owner'}
        with closing(self.read()) as db:
            Accounts(db,self.config['owner']).provision(dict(primary,name='Owner'),target_id=1)
        self.config['verified_account_groups']=[{'primary':primary,'accounts':[{'provider':'emby','server_id':'server','remote_id':'Reader'}]}]
        with patch.object(self.directory,'fetch',return_value=[self.entry('Reader')]):
            self.directory.sync();self.directory.sync()
        with closing(self.read()) as db:
            accounts=Accounts(db,self.config['owner'])
            self.assertEqual(len(accounts.directory()),1)
            self.assertEqual(len(accounts.directory()[0]['accounts']),2)
            self.assertEqual(accounts.external('emby','server','Reader','Reader')['id'],1)
