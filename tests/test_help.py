"""Public help is packaged content, never a view into an operator's data."""
from html.parser import HTMLParser
from pathlib import Path
import re,unittest
from unittest.mock import patch

from flask import Flask
from storiesonhand_web.help_pages import guide,inline,register,render_body
from storiesonhand_web.demo import create_demo
from storiesonhand_web.public_site import create_site


class HelpTests(unittest.TestCase):
    def client(self):
        app=Flask(__name__);register(app);return app.test_client()

    def test_topics_and_internal_links_are_complete_and_unique(self):
        data=guide();ids={row['id'] for row in data['sections']}
        self.assertGreaterEqual(len(ids),25);self.assertEqual(len(ids),len(data['sections']))
        for identity in ('sign-in','connections','folders-and-existing-library-matching','quality-profiles-hd-and-4k','deletion-and-blocking','request-status-and-troubleshooting'):
            self.assertIn(identity,ids)
        links=re.findall(r'href="/help#([^"]+)"',''.join(row['html'] for row in data['sections']))
        self.assertTrue(set(links)<=ids)

    def test_video_guide_and_illustrations(self):
        client=create_site().test_client()
        page=client.get('/help').get_data(as_text=True)
        for label in ('Find a setting','SOH-FEED-DIRECT','Beacon Index','Choose release','Force download','Retry cooldown','Recycle bin','Torrent seeding'):
            self.assertIn(label,page)
        self.assertNotIn('reader accounts',page)
        for target in re.findall(r'href="#([a-z0-9-]+)"',page):
            self.assertIn('id="'+target+'"',page)
        for name in ('discover.jpg','requests.jpg','options.jpg','center.css','body.ttf','heading.ttf'):
            with client.get('/help-assets/'+name) as asset:
                self.assertEqual(asset.status_code,200)
        self.assertEqual(client.get('/help-assets/other.jpg').status_code,404)

    def test_renderer_escapes_html_and_rejects_non_help_links(self):
        text=render_body('<img src=x onerror=bad>\n\n[unsafe](javascript:bad) [remote](https://example.invalid) [files](../private)')
        self.assertNotIn('<img',text);self.assertNotIn('href=',text)
        self.assertIn('&lt;img',text)
        self.assertIn('<strong>Safe</strong>',inline('**Safe**'))

    def test_code_blocks_remain_text_and_lists_close(self):
        text=render_body('1. First\n2. Second\n\n```sh\n<script>bad</script>\n```\n\nDone')
        self.assertIn('<ol><li>First</li><li>Second</li></ol>',text)
        self.assertIn('&lt;script&gt;',text);self.assertNotIn('<script>',text)
        self.assertTrue(text.endswith('<p>Done</p>'))

    def test_public_help_serves_static_guide_without_network_or_database(self):
        with patch('sqlite3.connect',side_effect=AssertionError('No database')),patch('requests.sessions.Session.request',side_effect=AssertionError('No network')):
            client=self.client();data=client.get('/api/help');page=client.get('/help')
            self.assertEqual(data.status_code,200);self.assertEqual(page.status_code,200)
            self.assertIn(b'help-page-search',page.data);self.assertNotIn(b'<script>',page.data)
            self.assertIn('sections',data.json)

    def test_help_download_is_only_the_packaged_markdown(self):
        with self.client().get('/help/guide.md?file=../settings.json') as response:
            self.assertEqual(response.status_code,200)
            self.assertIn('attachment',response.headers['Content-Disposition'])
            self.assertEqual(response.data,(Path(__file__).resolve().parents[1]/'docs/HELP.md').read_bytes())

    def test_asset_allowlist_and_methods_cannot_expose_files_or_change_state(self):
        client=self.client()
        for name in ('help.css','help-ui.js'):
            with client.get('/help-assets/'+name) as response:self.assertEqual(response.status_code,200)
        for name in ('settings.json','app.py','..%2fapp.py'):
            self.assertEqual(client.get('/help-assets/'+name).status_code,404)
        self.assertEqual(client.post('/api/help',json={}).status_code,405)

    def test_demo_and_project_site_include_the_same_help_without_a_backend(self):
        with patch('sqlite3.connect',side_effect=AssertionError('No database')),patch('requests.sessions.Session.request',side_effect=AssertionError('No network')):
            for factory in (create_demo,create_site):
                client=factory().test_client()
                self.assertEqual(client.get('/api/help').json,guide())
                self.assertEqual(client.get('/help').status_code,200)
                self.assertIn("script-src 'self'",client.get('/help').headers['Content-Security-Policy'])
        home=create_site().test_client().get('/').data
        self.assertIn(b'href="/help"',home)

    def test_context_targets_exist_and_app_has_help_on_login_and_all_views(self):
        root=Path(__file__).resolve().parents[1]/'storiesonhand_web/static'
        script=(root/'help-ui.js').read_text(encoding='utf-8')
        targets=re.findall(r"'/(?:[^']*)':'([^']+)'",script)
        self.assertTrue(targets);self.assertTrue(set(targets)<={row['id'] for row in guide()['sections']})
        index=(root/'index.html').read_text(encoding='utf-8')
        self.assertEqual(index.count('id="help-dialog"'),1);self.assertEqual(index.count('id="help-open"'),1)
        self.assertIn('aria-haspopup="dialog"',index)
