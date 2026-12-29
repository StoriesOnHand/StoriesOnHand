"""Exercise the built video UI only against a disposable real application."""
import os
import secrets
import tempfile
import unittest
from pathlib import Path

from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app


class VideoHub(unittest.TestCase):
    def test_original_logo(self):
        from storiesonhand_web.public_site import create_site
        static = Path(__file__).resolve().parents[1]/'storiesonhand_web'/'static'
        client = create_site().test_client()
        self.assertEqual(client.get('/').data.count(b'/site-assets/stories-mark.png'), 2)
        with client.get('/site-assets/stories-mark.png') as logo:
            self.assertEqual(logo.data, (static/'stories-mark.png').read_bytes())
        self.assertIn('/assets/stories-mark.png', (static/'hub/index.html').read_text(encoding='utf8'))

    def test_authenticated_routes(self):
        from unittest.mock import patch
        for mode in ('0', '1'):
            with self.subTest(video_only=mode), patch.dict(os.environ, STORIESONHAND_VIDEO_ONLY=mode):
                self.check_routes(mode == '1')

    def check_routes(self, video_only):
        with tempfile.TemporaryDirectory() as root:
            origin = 'http://127.0.0.1'
            password = secrets.token_urlsafe(24)
            config = dict(data_dir=root, public_url=origin, session_secret=secrets.token_urlsafe(40),
                          owner=dict(username='fixture', password_hash=generate_password_hash(password)),
                          disable_background=True, engine=dict(test_library=root))
            client = create_app(config).test_client()
            def get(path):
                response = client.get(path, base_url=origin)
                self.addCleanup(response.close)
                self.assertEqual(response.status_code, 200, path)
                return response
            def check_login():
                login_page = get('/').data
                mark = b'/assets/stories-mark.png'
                if video_only:
                    self.assertIn(mark, login_page)
                    self.assertEqual(login_page.count(mark), 2)
                    self.assertEqual(get(mark.decode()).mimetype, 'image/png')
                self.assertNotIn(b'/assets/hub/', login_page.replace(mark, b''))
            check_login()
            self.assertEqual(get('/assets/hub/hub-mark.svg').mimetype, 'image/svg+xml')
            wordmark = get('/assets/stories-wordmark.png')
            self.assertEqual(wordmark.mimetype, 'image/png')
            self.assertTrue(wordmark.data.startswith(b'\x89PNG'))
            if video_only:
                with client.get('/assets/brand.css', base_url=origin) as unrelated:
                    self.assertEqual(unrelated.status_code, 404)
            csrf = get('/api/session').json['csrf']
            login = client.post('/api/login', base_url=origin, json=dict(username='fixture', password=password),
                                headers={'Origin': origin, 'X-CSRF-Token': csrf})
            self.assertEqual(login.status_code, 200)
            session = get('/api/session').json
            self.assertTrue(session['user']['admin'])
            self.assertTrue(Path(root, 'gather.sqlite3').is_file())
            expected = ({'movies':True, 'tv':True, 'anime':True} if video_only else
                        {'movies':False, 'books':True, 'illustrated':True})
            self.assertEqual(get('/api/admin/settings').json['catalogs'], expected)
            prefs = get('/api/preferences').json
            def save_mode(mode):
                return client.post('/api/preferences', base_url=origin, headers={
                    'Origin': origin, 'X-CSRF-Token': session['csrf']}, json=dict(
                        interfaceMode=mode, recommendationsEnabled=prefs['recommendationsEnabled'],
                        hideRequested=prefs['hideRequested']))
            self.assertEqual(save_mode('simple').status_code, 200)
            self.assertEqual(get('/api/preferences').json.get('interfaceMode'), 'simple')
            self.assertEqual(save_mode('invalid').status_code, 400)
            self.assertEqual(get('/api/preferences').json['interfaceMode'], 'simple')
            for route in ('/', '/search?q=fixture', '/discover', '/library', '/watchlist', '/requests', '/calendar', '/wanted', '/releases', '/issues', '/settings'):
                page = get(route)
                self.assertIn(b'/assets/hub/static/', page.data, route)
                self.assertTrue(page.cache_control.no_store)
                self.assertTrue(page.cache_control.private)
            # A missing build must not turn browser navigation into a loop.
            from unittest.mock import patch
            with patch.object(client.application, '_static_folder', root):
                for route in ('/', '/watchlist', '/library'):
                    for method in (client.get, client.head):
                        response = method(route, base_url=origin, headers={'Accept': 'text/html'})
                        self.assertEqual(response.status_code, 503)
                        self.assertIsNone(response.location)
                        self.assertTrue(response.cache_control.no_store)
                        if method == client.get:
                            self.assertIn(b'npm run build', response.data)
            self.assertTrue(session['user']['canRequest'])
            self.assertEqual(client.post('/api/logout', base_url=origin, json={}, headers={
                'Origin': origin, 'X-CSRF-Token': session['csrf']}).status_code, 200)
            check_login()

    def test_einstein_and_regional_movie_dates(self):
        from storiesonhand_web.catalog import Catalog
        from storiesonhand_core.movie_availability import card_timing
        from datetime import date
        tv = Catalog.video(None, dict(media_type='tv', id=42, name='Einstein', first_air_date='2027-02-12'))
        settings = dict(window='announced', country='US')
        today = date(2027, 1, 1)
        self.assertEqual(card_timing(tv, settings, today)['message'], 'Premieres 2027-02-12')
        self.assertEqual(card_timing(tv, settings, date(2027, 2, 12))['message'], 'Premiered 2027-02-12')
        movie = dict(kind='movie', regionalReleaseDates={'US': {'cinema':'2026-11-12', 'home':'2027-01-15'},
                                                         'GB': {'home':'2026-12-01'}})
        self.assertIn('US home release 2027-01-15', card_timing(movie, settings, today)['message'])
        self.assertNotIn('Waiting', card_timing(movie, settings, today)['message'])
        settings['window']='home'
        self.assertIn('Waiting', card_timing(movie, settings, today)['message'])
        self.assertNotIn('Waiting', card_timing(movie, settings, date(2027, 1, 15))['message'])
        self.assertIn('confirmed', card_timing(dict(kind='movie'), settings, today)['message'])
