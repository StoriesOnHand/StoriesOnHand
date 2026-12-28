"""Exercise the built video UI only against a disposable real application."""
import secrets
import tempfile
import unittest
from pathlib import Path

from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app


class VideoHub(unittest.TestCase):
    def test_authenticated_routes(self):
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
            self.assertNotIn(b'/assets/hub/', get('/').data)
            csrf = get('/api/session').json['csrf']
            login = client.post('/api/login', base_url=origin, json=dict(username='fixture', password=password),
                                headers={'Origin': origin, 'X-CSRF-Token': csrf})
            self.assertEqual(login.status_code, 200)
            session = get('/api/session').json
            self.assertTrue(session['user']['admin'])
            self.assertTrue(Path(root, 'gather.sqlite3').is_file())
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
            self.assertTrue(session['user']['canRequest'])
            self.assertEqual(client.post('/api/logout', base_url=origin, json={}, headers={
                'Origin': origin, 'X-CSRF-Token': session['csrf']}).status_code, 200)
            self.assertNotIn(b'/assets/hub/', get('/').data)
