"""Fictional Python-origin database upgraded by the additive v14/v15 DDL.
Not a claim that every installation has this lineage.
"""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import secrets
import sqlite3
import tempfile
import time
import unittest
from unittest.mock import patch

from werkzeug.security import generate_password_hash
from storiesonhand_core.library import Principal, Library
from storiesonhand_web.app import create_app, owner_token_hash
from storiesonhand_core.local_accounts import digest as local_digest
from storiesonhand_web.connections import ConnectionSettings
from storiesonhand_web.instance_settings import InstanceSettings, DEFAULTS

DB = 'gather.sqlite3'
# a0d2054d crates/soh-core/src/{schema,release_dates}.rs
UPGRADE = """
CREATE TABLE IF NOT EXISTS release_profile(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL COLLATE NOCASE UNIQUE,
  must_contain TEXT NOT NULL DEFAULT '[]',
  must_not_contain TEXT NOT NULL DEFAULT '[]',
  preferred TEXT NOT NULL DEFAULT '[]',
  indexers TEXT NOT NULL DEFAULT '[]',
  tags TEXT NOT NULL DEFAULT '[]',
  created REAL NOT NULL,
  updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS quality_definition(
  quality TEXT PRIMARY KEY COLLATE NOCASE,
  minimum REAL NOT NULL,
  preferred REAL NOT NULL,
  maximum REAL NOT NULL,
  updated REAL NOT NULL
);


CREATE TABLE IF NOT EXISTS catalog_release_override(
 catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE,
 window TEXT NOT NULL DEFAULT '',
 date TEXT,
 note TEXT NOT NULL DEFAULT '',
 updated TEXT NOT NULL DEFAULT '');

ALTER TABLE catalog ADD COLUMN release_date TEXT;
ALTER TABLE catalog ADD COLUMN release_state TEXT NOT NULL DEFAULT '';
ALTER TABLE catalog ADD COLUMN release_kind TEXT NOT NULL DEFAULT '';
ALTER TABLE catalog ADD COLUMN release_country TEXT NOT NULL DEFAULT '';
CREATE INDEX catalog_release_date ON catalog(release_date);
CREATE INDEX acquisition_job_release_state ON acquisition_job(state, detached);
UPDATE schema_version SET version=15;
"""


def snapshot(root):
    return {p.name: (p.stat().st_mtime_ns, hashlib.sha256(p.read_bytes()).hexdigest())
            for p in root.iterdir()}


def schema(db):
    return hashlib.sha256(repr(db.execute("SELECT type,name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND name!='python_bridge' ORDER BY type,name").fetchall()).encode()).hexdigest()


def rows(root):
    with closing(sqlite3.connect((root/DB).as_uri()+'?mode=ro&immutable=1', uri=True)) as db:
        return {name: sorted(db.execute(f'SELECT * FROM "{name}"'), key=repr)
                for name, in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name!='python_bridge'")}


def fixture(root, proofs=None):
    if proofs is None:proofs={}
    proofs.update({n:secrets.token_urlsafe(32) for n in (1,2,3)})
    root.mkdir(mode=0o700)
    cfg = dict(data_dir=str(root), public_url='http://127.0.0.1',
               session_secret=secrets.token_hex(32), disable_background=True,
               owner=dict(username='owner', password_hash=generate_password_hash(secrets.token_urlsafe())),
               engine=dict(test_library=str(root.parent/'fictional-library')))
    # The offline bundle names the container mount, never a host fixture path.
    (root/'settings.json').write_text(json.dumps(dict(cfg,data_dir='/data')))
    create_app(cfg)
    sentinel = {'tmdb_key':secrets.token_hex(16)}
    (root/'connections.enc').write_bytes(ConnectionSettings(cfg, root).cipher.encrypt(json.dumps(sentinel).encode()))
    (root/'instance.enc').write_bytes(InstanceSettings(cfg).cipher.encrypt(json.dumps(DEFAULTS).encode()))
    with closing(sqlite3.connect(root/DB)) as db, db:
        db.executescript(UPGRADE)
        db.execute('INSERT INTO owner_session VALUES(?,?,?)',(owner_token_hash(proofs[1]),time.time(),time.time()))
        for user in (2,3):
            name = 'viewer'+str(user)
            db.execute('INSERT INTO gather_user(id,username,display_name) VALUES(?,?,?)',(user,name,name))
            db.execute('INSERT INTO local_identity VALUES(?,?,?)',(name,user,generate_password_hash(secrets.token_urlsafe())))
            db.execute('INSERT INTO local_session VALUES(?,?,?)',(local_digest(proofs[user]),user,time.time()+3600))
            db.execute('INSERT INTO user_preferences VALUES(?,?)',(user,'{}'))
        for item in (1,2,3):
            db.execute("INSERT INTO catalog(id,kind,provider,provider_id,title) VALUES(?,'movie','tmdb',?,?)",(item,str(item),'Film '+str(item)))
        for n, (user,item) in enumerate(((2,1),(3,1),(2,2),(3,3)),1):
            db.execute("INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(?,?,?,'2026-01-01')",(n,user,item))
            db.execute("INSERT INTO request_approval(request_id,state) VALUES(?,'approved')",(n,))
            db.execute("INSERT INTO history_import VALUES('fixture',?,?,1,1,'2026-01-01','2026-01-01','[]','{}',0)",(str(n),n))
        for n,item in ((1,1),(3,2),(4,3)):
            db.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,updated,state,client_id) VALUES(?,?,?,'movie','{}','2026-01-01',?,?)",(n,n,item,'queued' if n==1 else 'imported',None if n==1 else 'receipt-'+str(n)))
            db.execute('INSERT INTO job_subscription VALUES(?,?)',(n,n))
        db.execute('INSERT INTO job_subscription VALUES(2,1)')
        print('Fixture schema:',schema(db),flush=True)
    return cfg


class Bridge(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.a,self.b,self.c = [Path(tmp.name)/n for n in 'ABC']
        self.proofs = {}
        self.cfg = fixture(self.a,self.proofs)
        from storiesonhand_web.state_bridge import convert
        self.convert = convert

    def isolated(self,root):
        with closing(sqlite3.connect(root/DB)) as db:
            lib = Library(db)
            for user,want in ((2,[3,1]),(3,[4,2])):
                self.assertEqual([r['id'] for r in lib.requests(Principal(user))],want)
                with self.assertRaises(PermissionError):
                    lib.requests(Principal(user),owner_id=5-user)

    def test_sealed_inventory(self):
        from storiesonhand_web.state_bridge import inventory
        self.assertEqual(set(inventory(self.a)),set(snapshot(self.a)))

    def test_history_triggers_are_exact_and_old_stores_still_open(self):
        from storiesonhand_web.state_bridge import inspect, ADDITIVE, ADDITIVE_HISTORY, ADDITIVE_SUBTITLE_HISTORY
        with inspect(self.a) as db:
            self.assertEqual(schema(db), ADDITIVE_SUBTITLE_HISTORY)
        with closing(sqlite3.connect(self.a/DB)) as db:
            db.executescript('''
                DROP TRIGGER subtitle_changed;
                CREATE TRIGGER subtitle_changed AFTER UPDATE ON subtitle_job
                BEGIN SELECT 1; END;
            ''')
        with self.assertRaises(RuntimeError), inspect(self.a):
            pass
        with closing(sqlite3.connect(self.a/DB)) as db:
            db.executescript('''
                DROP TRIGGER subtitle_changed;
                DROP TRIGGER subtitle_created;
                DROP TABLE subtitle_transition;
            ''')
        with inspect(self.a) as db:
            self.assertEqual(schema(db), ADDITIVE_HISTORY)
        with closing(sqlite3.connect(self.a/DB)) as db:
            db.executescript('''
                DROP TRIGGER video_event_delete;
                CREATE TRIGGER video_event_delete AFTER DELETE ON acquisition_job
                BEGIN SELECT 1; END;
            ''')
        with self.assertRaises(RuntimeError), inspect(self.a):
            pass
        with closing(sqlite3.connect(self.a/DB)) as db:
            db.executescript('''
                DROP TRIGGER video_event_delete;
                DROP TRIGGER video_event_INSERT;
                DROP TRIGGER video_event_UPDATE;
                DROP TABLE video_job_event;
            ''')
        with inspect(self.a) as db:
            self.assertEqual(schema(db), ADDITIVE)

    def test_exact_additive_schema(self):
        from storiesonhand_web.state_bridge import check_dir, inventory, BRIDGE, digest
        inventory(self.a)
        check_dir(self.a,'additive')
        with closing(sqlite3.connect(self.a/DB)) as db, db:
            db.execute(BRIDGE)
            db.execute('INSERT INTO python_bridge VALUES(?,?)',('a'*64,digest(self.a/'settings.json')))
        check_dir(self.a,'converted')

    def test_return_all_committed_changes(self):
        before = snapshot(self.a)
        self.convert(self.a,self.b)
        self.assertEqual(rows(self.a),rows(self.b))
        for f in ('settings.json','connections.enc','instance.enc'):
            self.assertEqual((self.a/f).read_bytes(),(self.b/f).read_bytes())
        cfg = json.loads((self.b/'settings.json').read_bytes())
        cfg['data_dir'] = str(self.b)
        with self.assertRaisesRegex(RuntimeError,'state:'):
            create_app(cfg)
        with patch.dict(os.environ,STORIESONHAND_STATE_MODE='converted'):
            app = create_app(cfg)
            self.assertTrue(app.test_client().get('/health').json['ok'])
            for user,proof in self.proofs.items():
                client=app.test_client()
                with client.session_transaction(base_url=cfg['public_url']) as session:
                    session['user_id']=user
                    session['owner_session' if user==1 else 'local_session']=proof
                info=client.get('/api/session',base_url=cfg['public_url']).json
                self.assertEqual(info['user']['id'],user)
                self.assertFalse(info['downloadsEnabled'] or info['setupRequired'])
        self.isolated(self.b)
        with closing(sqlite3.connect(self.b/DB)) as db, db:
            db.execute("INSERT INTO catalog(id,kind,provider,provider_id,title) VALUES(4,'movie','tmdb','4','Added')")
            db.execute("UPDATE catalog SET title='Edited' WHERE id=2")
            db.execute('DELETE FROM user_preferences WHERE user_id=2')
            db.execute('DELETE FROM local_session WHERE user_id=3')
            db.execute('DELETE FROM owner_session')
            db.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,updated,state,client_id) VALUES(5,3,2,'extra','{}','2026-01-02','imported','receipt-5')")
            db.execute('INSERT INTO job_subscription VALUES(3,5)')
        committed = rows(self.b)
        self.assertNotEqual(committed, rows(self.a))
        sealed = snapshot(self.b)
        self.convert(self.b,self.c,reverse=True)
        self.assertEqual(sealed,snapshot(self.b))
        self.assertEqual(before,snapshot(self.a))
        self.assertEqual(committed,rows(self.c))
        self.assertEqual([r[1] for r in committed['local_session']],[2])
        self.assertEqual(committed['owner_session'],[])
        self.assertEqual([r[0] for r in committed['user_preferences']],[3])
        self.assertEqual([r[4] for r in committed['catalog']],['Film 1','Edited','Film 3','Added'])
        self.assertEqual([(r[0],r[5],r[8]) for r in committed['acquisition_job']],[(1,'queued',None),(3,'imported','receipt-3'),(4,'imported','receipt-4'),(5,'imported','receipt-5')])
        self.isolated(self.c)
        with self.assertRaisesRegex(RuntimeError,'state:'):
            self.convert(self.b,self.c,reverse=True)

    def test_disabled_workers_do_not_authorize_a_different_mount(self):
        settings = self.a/'settings.json'
        cfg = json.loads(settings.read_bytes())
        cfg['data_dir'] = '/other-volume'
        settings.write_text(json.dumps(cfg))
        before = snapshot(self.a)
        with self.assertRaisesRegex(RuntimeError, 'state:'):
            self.convert(self.a,self.b)
        self.assertFalse(self.b.exists())
        self.assertEqual(before,snapshot(self.a))

    def test_worker_lock(self):
        import fcntl
        with (self.a/'bulk-library-operations.lock').open('rb') as handle:
            fcntl.flock(handle,fcntl.LOCK_EX | fcntl.LOCK_NB)
            before=snapshot(self.a)
            with self.assertRaisesRegex(RuntimeError,'state:'):self.convert(self.a,self.b)
            self.assertEqual(before,snapshot(self.a))
            self.assertFalse(self.b.exists())

    def test_failure_after_staging(self):
        before=snapshot(self.a)
        with patch('storiesonhand_web.state_bridge.publish', side_effect=OSError) as commit:
            with self.assertRaisesRegex(RuntimeError,'state:'):self.convert(self.a,self.b)
            commit.assert_called_once()
        self.assertEqual(before,snapshot(self.a))
        self.assertEqual(list(self.a.parent.iterdir()),[self.a])

    def test_reject_before_writing(self):
        for sql in ("UPDATE schema_version SET version=16", "DROP TABLE release_profile",
                    "ALTER TABLE acquisition_transfer_estimate ADD COLUMN extra TEXT",
                    "UPDATE gather_user SET username='owner' WHERE id=2",
                    "UPDATE acquisition_job SET state='importing' WHERE id=1",
                    "INSERT INTO engine_setting VALUES('enabled','true')",
                    "UPDATE engine_setting SET value='mismatch' WHERE key='owner-password-fingerprint'",
                    "INSERT INTO request_policy VALUES(0,'{}')",
                    "UPDATE acquisition_job SET client_id='receipt-3' WHERE id=4"):
            with self.subTest(sql=sql), tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp)
                for f in self.a.iterdir():(root/f.name).write_bytes(f.read_bytes())
                with closing(sqlite3.connect(root/DB)) as db, db:db.execute(sql)
                before=snapshot(root)
                with self.assertRaisesRegex(RuntimeError,'state:'):self.convert(root,self.b)
                self.assertEqual(before,snapshot(root))
                self.assertFalse(self.b.exists())
