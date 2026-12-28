"""Only synthetic private stores. Check bytes, including the sidecar set."""
from contextlib import closing
from pathlib import Path
import os
import secrets
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from storiesonhand_web.app import create_app


class Boundary(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.path = self.root / 'gather.sqlite3'
        self.config = dict(data_dir=tmp.name, public_url='http://127.0.0.1',
                           session_secret=secrets.token_hex(32), disable_background=True,
                           owner=dict(username='fixture', password_hash=secrets.token_hex(32)),
                           engine=dict(test_library=tmp.name))

    def sql(self, script):
        with closing(sqlite3.connect(self.path)) as db:
            db.executescript(script)

    def files(self):
        return {f.name: (f.stat().st_mtime_ns, f.read_bytes()) for f in self.root.iterdir() if f.is_file()}

    def reject(self):
        before = self.files()
        with self.assertRaisesRegex(RuntimeError, 'state:'):
            create_app(self.config)
        self.assertEqual(before, self.files())

    def test_foreign_schema_before_writable_connect(self):
        create_app(self.config)
        for marker in (15, 14, 99, 0):
            self.sql(f'UPDATE schema_version SET version={marker}')
            self.reject()
        self.sql('UPDATE schema_version SET version=13; ALTER TABLE catalog ADD COLUMN release_date TEXT')
        self.reject()

    def test_unknown_and_unconfigured(self):
        self.sql('CREATE TABLE unrelated(id INTEGER)')
        self.reject()
        with patch.dict(os.environ, STORIESONHAND_DATA_DIR=str(self.root),
                        STORIESONHAND_CONFIG=str(self.root / 'missing')):
            before = self.files()
            with self.assertRaisesRegex(RuntimeError, 'state:'):
                create_app()
            self.assertEqual(before, self.files())

    def test_sidecar_and_busy(self):
        create_app(self.config)
        with closing(sqlite3.connect(self.path)) as db:
            db.execute('BEGIN IMMEDIATE')
            self.reject()
        Path(str(self.path) + '-wal').write_bytes(b'unsettled')
        self.reject()

    def test_video_only(self):
        from storiesonhand_core.media_types import MediaTypes
        with patch.dict(os.environ, STORIESONHAND_VIDEO_ONLY='1'), closing(sqlite3.connect(':memory:')) as db:
            db.execute('CREATE TABLE engine_setting(key,value)')
            self.assertEqual(MediaTypes(db).get(), ['movie', 'tv', 'anime'])

    def test_restart_and_shape(self):
        for _ in range(3):
            self.assertTrue(create_app(self.config).test_client().get('/health').json['ok'])
        self.sql('CREATE TRIGGER unexpected AFTER DELETE ON owner_session BEGIN DELETE FROM local_session; END;')
        self.reject()
        self.sql('DROP TRIGGER unexpected; DROP TABLE owner_session')
        self.reject()
