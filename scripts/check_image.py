"""Offline published-image acceptance; emit booleans and source proof only.

Run through standard input as ``python - amd64`` or ``python - arm64``.
All generated configuration, credentials and databases exist only under /tmp.
"""
import hashlib
import io
import json
import os
from pathlib import Path, PurePosixPath
import platform
import secrets
import shutil
import subprocess
import sys
import tarfile
import tempfile


def main():
    results = {name: False for name in (
        'architectureMatches', 'rasterJpeg', 'fernetRoundtrip', 'ffprobe',
        'temporaryBootstrap', 'backgroundDisabled', 'health', 'csrfRequired',
        'administratorLogin', 'downloadsInitiallyPaused', 'sourceOfferSafe',
    )}
    source_hash = None

    try:
        expected = sys.argv[1].lower()
        actual = platform.machine().lower()
        machines = {'amd64': {'x86_64', 'amd64'}, 'arm64': {'aarch64', 'arm64'}}
        results['architectureMatches'] = actual in machines.get(expected, set())
    except Exception:
        pass

    try:
        from storiesonhand_web.raster import Image
        encoded = io.BytesIO()
        with Image.new('RGB', (24, 16), (225, 40, 25)) as generated:
            generated.save(encoded, format='JPEG', quality=85)
        encoded.seek(0)
        with Image.open(encoded) as decoded:
            decoded.load()
            results['rasterJpeg'] = (
                decoded.format == 'JPEG' and decoded.size == (24, 16)
                and decoded.mode == 'RGB' and decoded.getpixel((0, 0))[0] > 200
            )
    except Exception:
        pass

    try:
        from cryptography.fernet import Fernet
        cipher = Fernet(Fernet.generate_key())
        message = b'fictional offline runtime acceptance'
        results['fernetRoundtrip'] = cipher.decrypt(cipher.encrypt(message)) == message
    except Exception:
        pass

    try:
        executable = shutil.which('ffprobe')
        if executable:
            check = subprocess.run([executable, '-version'], capture_output=True,
                                   text=True, timeout=20, check=False)
            results['ffprobe'] = check.returncode == 0 and check.stdout.startswith('ffprobe version')
    except Exception:
        pass

    try:
        from storiesonhand_web.bootstrap import settings
        from storiesonhand_web.app import create_app
        from storiesonhand_core.acquisition import Jobs
        import sqlite3

        with tempfile.TemporaryDirectory(prefix='stories-prebuilt-smoke-', dir='/tmp') as temporary:
            root = Path(temporary)
            data = root / 'data'
            data.mkdir(mode=0o700)
            password = secrets.token_urlsafe(30)
            config = settings('FictionalRuntimeOwner', password, 'http://localhost:18187')
            config['data_dir'] = str(data)
            config['disable_background'] = True
            config['library_inventory']['enabled'] = False
            for key in ('test_library', 'existing_root', 'downloads_root', 'library_root'):
                folder = root / key
                folder.mkdir(mode=0o700)
                config['engine'][key] = str(folder)
            config_path = root / 'settings.json'
            descriptor = os.open(config_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
            with os.fdopen(descriptor, 'w', encoding='utf-8') as handle:
                json.dump(config, handle)
            del config
            loaded = json.loads(config_path.read_text(encoding='utf-8'))
            results['temporaryBootstrap'] = (
                config_path.is_file() and loaded['data_dir'] == str(data)
                and password not in config_path.read_text(encoding='utf-8')
                and loaded['owner']['username'] == 'FictionalRuntimeOwner'
            )
            app = create_app(loaded)
            app.config['TESTING'] = True
            results['backgroundDisabled'] = (
                loaded['disable_background'] is True
                and loaded['library_inventory']['enabled'] is False
                and not loaded['media_providers'] and not loaded['services']
                and not loaded['download_clients']
            )
            with app.test_client() as client:
                base = 'http://localhost:18187'
                health = client.get('/health', base_url=base)
                results['health'] = health.status_code == 200 and health.get_json().get('ok') is True
                initial = client.get('/api/session', base_url=base)
                initial_data = initial.get_json()
                csrf = initial_data['csrf']
                credentials = {'username': 'FictionalRuntimeOwner', 'password': password}
                rejected = client.post('/api/login', base_url=base, json=credentials)
                results['csrfRequired'] = rejected.status_code == 403
                login = client.post('/api/login', base_url=base, json=credentials,
                                    headers={'X-CSRF-Token': csrf})
                authenticated = client.get('/api/session', base_url=base)
                session_data = authenticated.get_json()
                admin = client.get('/api/admin/settings', base_url=base)
                results['administratorLogin'] = (
                    login.status_code == 200 and authenticated.status_code == 200
                    and session_data.get('user', {}).get('admin') is True
                    and admin.status_code == 200
                )
                with sqlite3.connect(data / 'gather.sqlite3') as database:
                    paused = not Jobs(database).enabled()
                results['downloadsInitiallyPaused'] = (
                    initial.status_code == 200 and initial_data.get('downloadsEnabled') is False
                    and session_data.get('downloadsEnabled') is False
                    and admin.get_json().get('downloadsEnabled') is False and paused
                )
            del password, credentials, csrf, loaded
    except Exception:
        pass

    try:
        entries = []
        seen = set()
        forbidden_parts = {'.git', '.venv', '__pycache__', 'runtime', 'config', 'secrets', 'private'}
        forbidden_names = {'settings.json', 'connections.enc', 'notifications.enc'}
        forbidden_suffixes = {'.pyc', '.db', '.sqlite', '.sqlite3', '.log', '.key', '.pem', '.p12', '.pfx'}
        with tarfile.open('/app/source-offer.tar.gz', 'r:gz') as archive:
            for member in archive.getmembers():
                path = PurePosixPath(member.name)
                assert member.isfile() and member.name.startswith('storiesonhand/')
                assert not path.is_absolute() and '..' not in path.parts and len(path.parts) > 1
                relative = path.relative_to('storiesonhand').as_posix()
                assert relative not in seen
                seen.add(relative)
                assert not forbidden_parts.intersection(path.parts)
                assert path.name not in forbidden_names and path.suffix not in forbidden_suffixes
                assert not path.name.startswith('.env') or path.name == '.env.example'
                stream = archive.extractfile(member)
                assert stream is not None
                with stream:
                    digest = hashlib.file_digest(stream, 'sha256').hexdigest()
                entries.append([relative, digest])
        assert {'compose.yaml', 'compose.build.yaml', 'Dockerfile', 'requirements.txt',
                'requirements-server.txt', 'scripts/package_source.py'}.issubset(seen)
        entries.sort()
        source_hash = hashlib.sha256(json.dumps(entries, separators=(',', ':')).encode('utf-8')).hexdigest()
        results['sourceOfferSafe'] = True
    except Exception:
        pass

    passed = all(results.values())
    print(json.dumps(dict(results, passed=passed, packagedSourceTreeHash=source_hash),
                     separators=(',', ':'), sort_keys=True))
    return 0 if passed else 1


if __name__ == '__main__':
    raise SystemExit(main())
