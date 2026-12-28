"""Branding stays packaged and public without exposing instance files or data."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from flask import Flask
from storiesonhand_web import branding
from storiesonhand_web.demo import create_demo
from storiesonhand_web.help_pages import register as register_help
from storiesonhand_web.public_site import create_site
from storiesonhand_web.first_run import FirstRun


class BrandingTests(unittest.TestCase):
    def test_help_brand_assets_work_in_both_public_modes_without_a_backend(self):
        with patch('sqlite3.connect', side_effect=AssertionError('No database')), patch(
            'requests.sessions.Session.request', side_effect=AssertionError('No network')
        ):
            for factory in (create_demo, create_site):
                with self.subTest(factory=factory.__name__):
                    client = factory().test_client()
                    page = client.get('/help')
                    self.assertIn(b'/brand-assets/stories-wordmark.png', page.data)
                    self.assertIn(b'/brand-assets/stories-icon.png', page.data)
                    for name in branding.ASSETS:
                        with client.get('/brand-assets/' + name) as asset:
                            self.assertEqual(asset.status_code, 200)
                            if name.endswith('.png'):
                                self.assertEqual(asset.mimetype, 'image/png')
                                self.assertTrue(asset.data.startswith(b'\x89PNG\r\n\x1a\n'))
                    for name in ('settings.json', 'app.py', '..%2fapp.py', 'unlisted.png'):
                        self.assertEqual(client.get('/brand-assets/' + name).status_code, 404)

    def test_shared_registration_is_safe_for_help_and_already_registered_apps(self):
        app = Flask(__name__)
        branding.register(app)
        register_help(app)
        client = app.test_client()
        self.assertEqual(client.get('/help').status_code, 200)
        with client.get('/brand-assets/stories-mark.png') as response:
            self.assertEqual(response.status_code, 200)
        self.assertEqual(client.post('/brand-assets/stories-mark.png').status_code, 405)

    def test_public_legal_pages_keep_exact_plain_text_documents_available(self):
        root = Path(__file__).resolve().parents[1]
        for factory in (create_demo, create_site):
            client = factory().test_client()
            for slug, (filename, _) in branding.DOCUMENTS.items():
                with self.subTest(factory=factory.__name__, document=slug):
                    page = client.get('/' + slug)
                    self.assertEqual(page.status_code, 200)
                    self.assertEqual(page.mimetype, 'text/html')
                    self.assertIn('Accept', page.vary)
                    self.assertIn(b'/brand-assets/stories-wordmark.png', page.data)
                    self.assertIn(('href="/' + slug + '?format=text"').encode(), page.data)
                    for options in ({'query_string': {'format': 'text'}},
                                    {'headers': {'Accept': 'text/plain'}}):
                        with client.get('/' + slug, **options) as raw:
                            self.assertEqual(raw.mimetype, 'text/plain')
                            self.assertIn('Accept', raw.vary)
                            self.assertEqual(raw.data, (root / filename).read_bytes())

    def test_document_markup_is_escaped_but_raw_copy_remains_unchanged(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / 'web').mkdir()
            (root / 'LICENSE').write_text('<script>fictional markup</script>', encoding='utf-8')
            (root / 'web/legal.html').write_bytes((branding.ROOT / 'legal.html').read_bytes())
            app = Flask(__name__)
            app.add_url_rule('/license', view_func=lambda: branding.legal_page('license'))
            with patch.object(branding, 'ROOT', root / 'web'):
                client = app.test_client()
                page = client.get('/license')
                self.assertNotIn(b'<script>', page.data)
                self.assertIn(b'&lt;script&gt;fictional markup&lt;/script&gt;', page.data)
                with client.get('/license?format=text') as raw:
                    self.assertEqual(raw.data, b'<script>fictional markup</script>')

    def test_first_run_can_serve_its_branding_without_claiming_an_account(self):
        with tempfile.TemporaryDirectory() as folder:
            setup = FirstRun(Path(folder), lambda _: self.fail('Setup was claimed'))
            client = setup.setup.test_client()
            with client.get('/') as page:
                self.assertIn(b'/brand-assets/stories-wordmark.png', page.data)
            for name in branding.ASSETS:
                with client.get('/brand-assets/' + name) as response:
                    self.assertEqual(response.status_code, 200)
            self.assertFalse((Path(folder) / 'settings.json').exists())
            self.assertEqual(client.get('/brand-assets/settings.json').status_code, 404)
