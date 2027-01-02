from contextlib import closing
import json
from pathlib import Path
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_web.app import create_app
from storiesonhand_web.python_upgrade import DB, UpgradeError, prepare


class UpgradeTests(unittest.TestCase):
    def setUp(self):
        work=tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        root=Path(work.name)
        self.data=root/'original'
        self.config=root/'config'
        self.config.mkdir()
        self.dest=root/'candidate'
        self.cfg=dict(public_url='http://127.0.0.1',session_secret=secrets.token_hex(32),disable_background=True,
                      owner=dict(username='fixture',password_hash=secrets.token_hex(32)),engine=dict(test_library=work.name))
        create_app(dict(self.cfg,data_dir=str(self.data)))
        (self.config/'settings.json').write_text(json.dumps(self.cfg))
        self.sql("INSERT OR REPLACE INTO engine_setting VALUES('enabled','true'),('video-first-id','100')")

    def sql(self,sql):
        with closing(sqlite3.connect(self.data/DB)) as db:db.executescript(sql)

    def test_copy_restart_and_rollback(self):
        original=(self.data/DB).read_bytes()
        (self.data/'fixture.enc').write_bytes(b'opaque')
        counts=prepare(self.data,self.config)
        self.assertFalse(self.dest.exists())
        self.assertEqual(prepare(self.data,self.config,self.dest),counts)
        self.assertEqual((self.dest/'data/fixture.enc').read_bytes(),b'opaque')
        with closing(sqlite3.connect(self.dest/'data'/DB)) as db:
            settings=dict(db.execute('SELECT key,value FROM engine_setting'))
            self.assertEqual(settings['enabled'],'false')
            self.assertEqual(settings['video-first-id'],'100')
        for _ in range(2):
            app=create_app(dict(self.cfg,data_dir=str(self.dest/'data')))
            self.assertEqual(app.test_client().get('/health').status_code,200)
        with self.assertRaises(UpgradeError):prepare(self.data,self.config,self.dest)
        self.assertEqual((self.data/DB).read_bytes(),original)

    def test_reject_dirty_or_foreign_store(self):
        sidecar=self.data/(DB+'-wal')
        sidecar.write_bytes(b'unsettled')
        with self.assertRaises(UpgradeError):prepare(self.data,self.config,self.dest)
        self.assertEqual(sidecar.read_bytes(),b'unsettled')
        sidecar.unlink()
        self.sql('UPDATE schema_version SET version=15')
        with self.assertRaises(UpgradeError):prepare(self.data,self.config,self.dest)
        self.assertFalse(self.dest.exists())

    def test_unfinished_transfers_or_failed_copy_leave_no_candidate(self):
        with patch('storiesonhand_web.python_upgrade.shutil.copytree',side_effect=OSError):
            with self.assertRaises(OSError):prepare(self.data,self.config,self.dest)
        self.assertFalse(self.dest.exists())
        self.sql("INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,updated) VALUES(1,'title','{}','uncertain','now')")
        with self.assertRaises(UpgradeError):prepare(self.data,self.config,self.dest)
        self.assertFalse(self.dest.exists())


    def boot(self):
        from storiesonhand_web import runtime
        self.cfg['data_dir']=str(self.data)
        settings=self.config/'settings.json'
        settings.write_text(json.dumps(self.cfg))
        with patch.dict('os.environ', STORIESONHAND_DATA_DIR=str(self.data),STORIESONHAND_CONFIG=str(settings)):
            import os
            os.environ.pop('STORIESONHAND_VIDEO_ONLY',None)
            return runtime.create_app()

    def test_existing_video_install_keeps_download_policy(self):
        self.sql("DELETE FROM engine_setting WHERE key='video-startup-v1'")
        self.sql("INSERT OR REPLACE INTO engine_setting VALUES('new-video-only','true'),('enabled','true'),('video-first-id','100')")
        self.boot()
        self.assertFalse(list(self.data.glob('before-video-*')))
        with closing(sqlite3.connect(self.data/DB)) as db:
            flags=dict(db.execute('SELECT * FROM engine_setting'))
            self.assertEqual((flags['enabled'],flags['video-first-id']),('true','100'))

    def test_legacy_startup_once(self):
        self.sql("DELETE FROM engine_setting WHERE key='video-startup-v1'")
        (self.data/'connections-test.enc').write_bytes(b'opaque')
        self.assertEqual(self.boot().test_client().get('/health').status_code,200)
        [backup]=self.data.glob('before-video-*')
        self.assertEqual((backup/'connections-test.enc').read_bytes(),b'opaque')
        with closing(sqlite3.connect(backup/DB)) as db:
            self.assertEqual(dict(db.execute('SELECT * FROM engine_setting'))['enabled'],'true')
        with closing(sqlite3.connect(self.data/DB)) as db:
            flags=dict(db.execute('SELECT * FROM engine_setting'))
            self.assertEqual(flags['enabled'],'false')
            self.assertEqual(flags['video-first-id'],'100')
        self.sql("UPDATE engine_setting SET value='true' WHERE key='enabled'")
        self.boot()
        self.assertEqual(list(self.data.glob('before-video-*')),[backup])
        with closing(sqlite3.connect(self.data/DB)) as db:
            self.assertEqual(dict(db.execute('SELECT * FROM engine_setting'))['enabled'],'true')

    def test_invalid_store_not_touched_on_boot(self):
        self.sql('UPDATE schema_version SET version=15')
        before=(self.data/DB).read_bytes()
        with self.assertRaises(RuntimeError):self.boot()
        self.assertEqual((self.data/DB).read_bytes(),before)
        self.assertFalse(list(self.data.glob('before-video-*')))
