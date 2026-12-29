import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile
import unittest

from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app
from storiesonhand_web.state_bridge import DB, inspect, preflight


@unittest.skipUnless(os.name == 'posix', 'Linux service restart')
class NativeRestart(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.cfg = dict(data_dir=folder.name, public_url='http://127.0.0.1',
                        session_secret=secrets.token_urlsafe(40), disable_background=True,
                        owner=dict(username='fixture', password_hash=generate_password_hash(secrets.token_hex())),
                        engine=dict(test_library=folder.name))
        create_app(self.cfg.copy())
        self.path = self.root / DB
        self.path.chmod(0o600)
        subprocess.run([sys.executable, '-c', """
import sqlite3, os, sys
db=sqlite3.connect(sys.argv[1])
assert db.execute('pragma journal_mode=wal').fetchone()==('wal',)
db.execute('select * from gather_user').fetchall()
assert db.execute('pragma wal_checkpoint(truncate)').fetchone()==(0,0,0)
os._exit(0)
""", str(self.path)], check=True)
        self.wal = self.root / (DB+'-wal')
        self.shm = self.root / (DB+'-shm')
        self.assertEqual(self.wal.stat().st_size, 0)
        self.assertEqual(self.shm.stat().st_size, 32768)

    def test_clean_restart(self):
        def snapshot():
            return {p.name:p.read_bytes() for p in self.root.glob(DB+'*')}
        before = snapshot()
        with self.assertRaises(RuntimeError), inspect(self.root):
            pass
        preflight(self.root, self.cfg)
        self.assertEqual(before, snapshot())
        create_app(self.cfg.copy())

    def test_refuse_unsafe_sidecars_and_wrong_owner(self):
        def denied(cfg=None):
            with self.assertRaises(RuntimeError):
                preflight(self.root, cfg or self.cfg)
        denied(dict(self.cfg, owner=dict(username='other')))
        with subprocess.Popen([sys.executable, '-c', '''
import sqlite3, sys
db=sqlite3.connect(sys.argv[1])
db.execute("begin")
db.execute("select * from gather_user").fetchall()
print("locked", flush=True)
sys.stdin.readline()
import os
os._exit(0)
''', str(self.path)], stdin=subprocess.PIPE, stdout=subprocess.PIPE) as reader:
            try:
                self.assertEqual(reader.stdout.readline().strip(), b'locked')
                denied()
            finally:
                reader.stdin.close()
        self.wal.write_bytes(b'frames')
        denied()
        self.wal.write_bytes(b'')
        self.wal.chmod(0o644)
        denied()
        self.wal.chmod(0o600)
        extra = self.root / (DB+'-journal')
        extra.touch()
        denied()
        extra.unlink()
        link = self.root / 'extra'
        os.link(self.shm, link)
        denied()
        self.shm.unlink()
        self.shm.symlink_to(link)
        denied()
