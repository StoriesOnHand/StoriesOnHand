"""Regression tests for the 2026-11 security review. Fictional accounts only."""
import secrets
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from werkzeug.security import generate_password_hash

from storiesonhand_web.app import create_app
from storiesonhand_web.instance_settings import InstanceSettings
from storiesonhand_web.engine import Engine, InvalidDownload
from test_web import FakeCatalog

BASE = 'https://gather.test'


class OwnerSessionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.password = secrets.token_urlsafe(20)
        self.config = {'data_dir': self.temp.name, 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40),
                       'owner': {'username': 'owner', 'password_hash': generate_password_hash(self.password, method='pbkdf2:sha256:1000')}}

    def tearDown(self):
        self.temp.cleanup()

    def client(self, config=None):
        client = create_app(config or self.config, catalog=FakeCatalog()).test_client()
        csrf = client.get('/api/session', base_url=BASE).json['csrf']
        return client, csrf

    def login(self, client, csrf, username='owner', password=None, **headers):
        return client.post('/api/login', json={'username': username, 'password': password or self.password},
                           base_url=BASE, headers={'X-CSRF-Token': csrf, **headers})

    def test_logout_revokes_a_copied_owner_cookie(self):
        client, csrf = self.client()
        csrf = self.login(client, csrf).json['csrf']
        cookie = client.get_cookie('gather_session', domain='gather.test').value
        thief = client.application.test_client()
        thief.set_cookie('gather_session', cookie, domain='gather.test')
        self.assertEqual(thief.get('/api/admin/settings', base_url=BASE).status_code, 200)
        self.assertEqual(client.post('/api/logout', json={}, base_url=BASE, headers={'X-CSRF-Token': csrf}).status_code, 200)
        self.assertEqual(thief.get('/api/admin/settings', base_url=BASE).status_code, 401)

    def test_signed_cookie_without_server_session_is_rejected(self):
        client, _ = self.client()
        with client.session_transaction(base_url=BASE) as session:
            session['user_id'] = 1
        self.assertEqual(client.get('/api/admin/settings', base_url=BASE).status_code, 401)

    def test_changing_the_owner_password_signs_out_existing_sessions(self):
        client, csrf = self.client()
        self.login(client, csrf)
        cookie = client.get_cookie('gather_session', domain='gather.test').value
        changed = dict(self.config, owner={'username': 'owner', 'password_hash': generate_password_hash('a-new-fictional-password', method='pbkdf2:sha256:1000')})
        restarted = create_app(changed, catalog=FakeCatalog()).test_client()
        restarted.set_cookie('gather_session', cookie, domain='gather.test')
        self.assertEqual(restarted.get('/api/admin/settings', base_url=BASE).status_code, 401)

    def test_failed_logins_for_another_name_do_not_lock_out_the_owner(self):
        client, csrf = self.client()
        for _ in range(12):
            self.assertIn(self.login(client, csrf, username='someone-else', password='wrong').status_code, (401, 429))
        self.assertEqual(self.login(client, csrf).status_code, 200)

    def test_repeated_failures_for_one_name_are_limited(self):
        client, csrf = self.client()
        codes = [self.login(client, csrf, password='wrong').status_code for _ in range(11)]
        self.assertEqual(codes[:10], [401] * 10)
        self.assertEqual(codes[10], 429)

    def test_trusted_proxy_setting_separates_clients_behind_one_proxy(self):
        client, csrf = self.client()
        csrf = self.login(client, csrf).json['csrf']
        value = dict(InstanceSettings(self.config).value, proxyHops=1, trustedProxyCidrs=['127.0.0.0/8'])
        saved = client.post('/api/admin/instance', json=value, base_url=BASE, headers={'X-CSRF-Token': csrf})
        self.assertEqual(saved.status_code, 200)
        client, csrf = self.client()
        for _ in range(10):
            self.login(client, csrf, password='wrong', **{'X-Forwarded-For': '198.51.100.7'})
        self.assertEqual(self.login(client, csrf, password='wrong', **{'X-Forwarded-For': '198.51.100.7'}).status_code, 429)
        self.assertEqual(self.login(client, csrf, **{'X-Forwarded-For': '203.0.113.9'}).status_code, 200)

    def test_forwarded_header_is_ignored_without_trusted_proxies(self):
        client, csrf = self.client()
        for index in range(10):
            self.login(client, csrf, password='wrong', **{'X-Forwarded-For': f'198.51.100.{index}'})
        self.assertEqual(self.login(client, csrf, password='wrong', **{'X-Forwarded-For': '203.0.113.9'}).status_code, 429)

    def test_owner_without_local_password_still_starts(self):
        config = dict(self.config, owner={'username': 'owner'})
        self.assertEqual(create_app(config, catalog=FakeCatalog()).test_client().get('/health', base_url=BASE).status_code, 200)

    def test_hsts_only_for_https_deployments(self):
        client, _ = self.client()
        self.assertEqual(client.get('/health', base_url=BASE).headers.get('Strict-Transport-Security'), 'max-age=31536000')
        local = dict(self.config, public_url='http://localhost:18187')
        response = create_app(local, catalog=FakeCatalog()).test_client().get('/health', base_url='http://localhost:18187')
        self.assertIsNone(response.headers.get('Strict-Transport-Security'))


class ImportLimitTests(unittest.TestCase):
    def test_archive_total_uncompressed_size_is_capped(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / 'fictional.cbz'
            path.write_bytes(b'PK' + b'\0' * 200)
            entries = [SimpleNamespace(filename=f'{index:03}.jpg', file_size=200 * 1024**2) for index in range(50)]
            archive = SimpleNamespace(infolist=lambda: entries)
            with patch('storiesonhand_web.engine.ZipFile') as opened:
                opened.return_value.__enter__.return_value = archive
                with self.assertRaisesRegex(InvalidDownload, 'validation limits'):
                    Engine.validate_file(path, 'comic')


if __name__ == '__main__':
    unittest.main()


class RequestDeletionTests(unittest.TestCase):
    """Deleting one person's request never stops a download another person still wants."""

    def test_shared_download_survives_one_members_delete_and_only_owner_or_admin_may_delete(self):
        import sqlite3
        from contextlib import closing
        from storiesonhand_core.acquisition import Jobs
        from test_web import FakeMedia
        with tempfile.TemporaryDirectory() as temp:
            password = secrets.token_urlsafe(20)
            config = {'data_dir': temp, 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40),
                      'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
            app = create_app(config, catalog=FakeCatalog(), media_auth=FakeMedia())

            def sign_in(path, body):
                client = app.test_client(); csrf = client.get('/api/session', base_url=BASE).json['csrf']
                return client, client.post(path, json=body, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']

            def call(client, csrf, method, path, body=None):
                return client.open(path, method=method, json=body or {}, base_url=BASE, headers={'X-CSRF-Token': csrf})

            admin, admin_csrf = sign_in('/api/login', {'username': 'owner', 'password': password})
            alice, alice_csrf = sign_in('/api/auth/media/emby', {'username': 'Alice', 'password': 'fictional'})
            bob, bob_csrf = sign_in('/api/auth/media/emby', {'username': 'Bob', 'password': 'fictional'})
            catalog = admin.get('/api/search?q=test', base_url=BASE).json['items'][0]['catalogId']
            mine = call(admin, admin_csrf, 'POST', '/api/requests', {'catalogId': catalog}).json['id']
            hers = call(alice, alice_csrf, 'POST', '/api/requests', {'catalogId': catalog}).json['id']
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                jobs = Jobs(db); job = jobs.enqueue(mine, catalog); self.assertEqual(jobs.enqueue(hers, catalog), job)
            self.assertEqual(call(bob, bob_csrf, 'DELETE', f'/api/requests/{hers}').status_code, 403)
            self.assertEqual(call(alice, alice_csrf, 'DELETE', f'/api/requests/{mine}').status_code, 403)
            self.assertEqual(call(alice, alice_csrf, 'DELETE', f'/api/requests/{hers}').status_code, 200)
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                self.assertEqual(db.execute('SELECT detached FROM acquisition_job WHERE id=?', (job,)).fetchone()[0], 0)
            self.assertEqual(call(admin, admin_csrf, 'DELETE', f'/api/requests/{mine}').status_code, 200)
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                self.assertEqual(db.execute('SELECT detached FROM acquisition_job WHERE id=?', (job,)).fetchone()[0], 1)


class MovieProfileTests(unittest.TestCase):
    """The default movie profile must not strand HD-only titles."""

    def release(self, title, gb):
        import time
        return {'title': title, 'protocol': 'usenet', 'provider': 'Fictional', 'guid': title, 'size': int(gb * 1024**3), 'fetched': time.time()}

    def item(self, **extra):
        from storiesonhand_core.profiles import DEFAULTS
        movie = next(row for row in DEFAULTS if row[0] == 'gather:movie-balanced')[4]
        return dict({'kind': 'movie', 'title': 'Fictional Harbor', 'year': 2021, 'ref': 'tmdb:movie:1', '_quality': movie}, **extra)

    def test_1080p_is_a_fallback_and_4k_is_preferred(self):
        from storiesonhand_core.acquisition import assess
        hd = assess(self.release('Fictional.Harbor.2021.1080p.WEB-DL.H.264-GRP', 8), self.item(), {})
        uhd = assess(self.release('Fictional.Harbor.2021.2160p.WEB-DL.H.265-GRP', 19), self.item(), {})
        self.assertTrue(hd['eligible'], hd['reasons']); self.assertTrue(uhd['eligible'], uhd['reasons'])
        self.assertGreater(uhd['score'], hd['score'])

    def test_explicit_variants_are_respected(self):
        from storiesonhand_core.acquisition import assess
        hd, uhd = self.release('Fictional.Harbor.2021.1080p.WEB-DL.H.264-GRP', 8), self.release('Fictional.Harbor.2021.2160p.WEB-DL.H.265-GRP', 19)
        self.assertFalse(assess(uhd, self.item(_variant='standard'), {})['eligible'])
        self.assertTrue(assess(hd, self.item(_variant='standard'), {})['eligible'])
        self.assertFalse(assess(hd, self.item(_variant='4k'), {})['eligible'])

    def test_unedited_old_default_is_upgraded_but_edits_are_kept(self):
        import json, sqlite3
        from storiesonhand_core.profiles import Profiles
        old = {'preferredResolution': 2160, 'targetSizeGB': [18, 20], 'acquisitionReady': False}
        for stored, upgraded in ((old, True), (dict(old, targetSizeGB=[30, 40]), False)):
            db = sqlite3.connect(':memory:')
            Profiles(db)
            db.execute("UPDATE quality_profile SET definition=? WHERE source_key='gather:movie-balanced'", (json.dumps(stored),)); db.commit()
            Profiles(db)
            definition = json.loads(db.execute("SELECT definition FROM quality_profile WHERE source_key='gather:movie-balanced'").fetchone()[0])
            self.assertEqual('allowedResolutions' in definition, upgraded)


class ResumeStartsSavedRequestsTests(unittest.TestCase):
    def test_resume_starts_native_saved_requests_but_not_imported_history(self):
        import sqlite3
        from contextlib import closing
        from storiesonhand_web.engine import Engine
        with tempfile.TemporaryDirectory() as temp:
            password = secrets.token_urlsafe(20)
            config = {'data_dir': temp, 'public_url': BASE, 'session_secret': secrets.token_urlsafe(40), 'disable_background':True,'engine': {'configured': True},
                      'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
            app=create_app(config, catalog=FakeCatalog());client=app.test_client()
            csrf = client.get('/api/session', base_url=BASE).json['csrf']
            csrf = client.post('/api/login', json={'username': 'owner', 'password': password}, base_url=BASE, headers={'X-CSRF-Token': csrf}).json['csrf']
            post = lambda path, body: client.post(path, json=body, base_url=BASE, headers={'X-CSRF-Token': csrf})
            catalog = client.get('/api/search?q=test', base_url=BASE).json['items'][0]['catalogId']
            saved = post('/api/requests', {'catalogId': catalog}).json
            self.assertFalse(saved['downloadsEnabled'])
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                db.execute("UPDATE request_state SET state='imported',origin='seerr-history' WHERE request_id=?", (saved['id'],)); db.commit()
            with patch.object(Engine, 'enqueue') as enqueue:
                self.assertEqual(post('/api/admin/engine', {'enabled': True}).json['started'], 0); enqueue.assert_not_called()
                post('/api/admin/engine', {'enabled': False})
                with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                    db.execute("UPDATE request_state SET state='saved',origin='gather-test' WHERE request_id=?", (saved['id'],)); db.commit()
                result = post('/api/admin/engine', {'enabled': True}).json
                self.assertEqual(result['started'],0);self.assertTrue(result['backfillPending']);enqueue.assert_not_called()
                with closing(app.extensions['engine'].connection()) as db:self.assertEqual(app.extensions['engine'].enqueue_saved_requests(db),1)
            self.assertEqual(enqueue.call_args.args[0], saved['id'])


class BookNamingTests(unittest.TestCase):
    def test_books_are_renamed_title_author_unless_disabled(self):
        import json, sqlite3
        from contextlib import closing
        from storiesonhand_core.naming import Naming
        from storiesonhand_web.library_delivery import LibraryDelivery
        with tempfile.TemporaryDirectory() as temp:
            config = {'data_dir': temp, 'engine': {'import_mode': 'shared-library', 'library_root': temp}}
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:Naming(db)
            item = {'kind': 'book', 'title': 'The Fictional Lighthouse', 'authors': ['Ada Example']}
            job = {'unit': '{}', 'catalog_id': 1, 'selected_release': 1}
            self.assertEqual(LibraryDelivery(config).filename(Path('a8f3k2x9q.epub'), item, job), 'The Fictional Lighthouse - Ada Example.epub')
            self.assertEqual(LibraryDelivery(config).filename(Path('track01.mp3'), dict(item, kind='audiobook'), job), 'track01.mp3')
            with closing(sqlite3.connect(Path(temp) / 'gather.sqlite3')) as db:
                from storiesonhand_core.naming import DEFAULTS
                db.execute('INSERT INTO media_naming VALUES(1,?)', (json.dumps(dict(DEFAULTS, renameBooks=False)),)); db.commit()
            self.assertEqual(LibraryDelivery(config).filename(Path('a8f3k2x9q.epub'), item, job), 'a8f3k2x9q.epub')
