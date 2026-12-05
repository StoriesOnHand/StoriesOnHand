"""Smoke-test only the disposable fresh volumes supplied by the release job."""
import os
from pathlib import Path
import stat

from storiesonhand_web.app import create_app

data, testing = Path('/data'), Path('/testing')
assert os.getuid() == 1000 and os.getgid() == 1000
for folder in (data, testing):
    info = folder.stat()
    assert info.st_uid == 1000 and info.st_gid == 1000
    assert stat.S_IMODE(info.st_mode) == 0o700
    assert sorted(p.name for p in folder.iterdir()) == ['.volume-ready']
app = create_app()
assert app.setup.test_client().get('/health').get_json()['setupRequired'] is True
assert stat.S_IMODE((data / 'setup-code.txt').stat().st_mode) == 0o600
with (testing / '.starter-write-test').open('x', encoding='utf-8') as proof:
    proof.write('ok')
print('One-service starter can initialize private storage as a non-root user.')
