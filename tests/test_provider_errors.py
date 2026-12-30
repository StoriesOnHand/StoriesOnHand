import tempfile
import unittest
from unittest.mock import Mock, patch

from flask import Flask
import requests

from storiesonhand_web import provider_engine as providers


class ProviderErrors(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.engine = providers.Engine({'data_dir':folder.name})
        self.engine.proc = Mock()
        self.engine.proc.poll.return_value = None
        self.engine.secret = 'fixture'
        self.app = Flask(__name__)
        with patch.object(providers, 'Engine', return_value=self.engine):
            providers.register(self.app, {}, lambda fn:fn)
        self.client = self.app.test_client()
        self.path = '/api/admin/provider-catalog/saved-1'
        self.body = dict(name='Test',priority=1,enabled=True,values={'apiKey':''})
        self.row = dict(id=1,priority=1,name='Test',enable=True,fields=[
            dict(name=k,type='textbox',value='private-field') for k in
            ('username','cookie','apiKey','captcha','password')])

    @patch('requests.Session')
    def test_sanitized_feedback(self, session):
        request = session.return_value.__enter__.return_value.request
        for code, body, hint in [(400,b'Cloudflare','security check'), (429,b'','limit'),
                                 (401,b'','Access denied'), (400,b'Invalid API Key','Access denied'),
                                 (504,b'','timed out'), (400,b'','required fields')]:
            request.side_effect = [Mock(status_code=200,content=b'{}',json=lambda:self.row),
                                   Mock(status_code=code,content=body+b' secret-upstream')]
            reply = self.client.post(self.path+'/save',json=self.body)
            self.assertEqual(reply.status_code,422)
            self.assertIn(hint,reply.json['message'])
            self.assertNotIn(b'secret-upstream',reply.data)
            self.assertTrue(request.call_args.args[1].endswith('/test'))
        request.side_effect = requests.Timeout('secret-upstream')
        reply = self.client.get(self.path)
        self.assertEqual(reply.status_code,422)
        self.assertNotIn(b'secret-upstream',reply.data)

    def test_blank_preserves_credentials(self):
        with patch.object(self.engine,'call',return_value=self.row) as call:
            reply = self.client.get(self.path)
            self.assertNotIn(b'private-field',reply.data)
            self.assertTrue(reply.json['fields'][3]['challenge'])
            reply = self.client.post(self.path+'/test',json=self.body)
            self.assertTrue(reply.json['ok'])
            self.assertEqual(call.call_args.args,('/test','POST',self.row))
            self.assertEqual(call.call_count,3)

    def test_refresh_failure_does_not_repeat_save(self):
        with patch.object(self.engine,'call',side_effect=[self.row,{}, {},providers.ProviderError()]) as call:
            reply = self.client.post(self.path+'/save',json=self.body)
            self.assertTrue(reply.json['ok'])
            self.assertIn('Reload', reply.json['message'])
            self.assertEqual(sum(c.args[1:2]==('PUT',) for c in call.call_args_list),1)

class DirectIndexerErrors(unittest.TestCase):
    @patch('storiesonhand_web.video_indexers.requests.get')
    def test_admin_test_and_save(self, fetch):
        from storiesonhand_web import video_indexers as direct
        app = Flask(__name__)
        app.testing = True
        with tempfile.TemporaryDirectory() as folder:
            config = dict(data_dir=folder, session_secret='fixture')
            direct.register(app, config, lambda fn:fn)
            client = app.test_client()
            body = dict(name='Fixture', type='newznab', url='https://example.org/api', credential='private-value')
            upstream = fetch.return_value.__enter__.return_value
            for code, headers, hint in [
                (403, {'cf-mitigated':'challenge'}, 'browser security check'),
                (200, {'Content-Type':'text/html; charset=utf-8'}, 'web page'),
                (403, {}, 'access denied'),
                (429, {}, 'rate limit'),
            ]:
                upstream.status_code, upstream.headers = code, headers
                upstream.content = b'private-value'
                for action in ('test', 'save'):
                    reply = client.post('/api/admin/video-indexers/'+action, json=body)
                    self.assertEqual(reply.status_code, 400)
                    self.assertIn(hint, reply.json['message'])
                    self.assertNotIn(b'private-value', reply.data)
                    self.assertFalse(config['_direct'])
            upstream.status_code, upstream.headers = 200, {}
            upstream.iter_content.return_value = [b"<caps><search available='yes'/></caps>"]
            self.assertTrue(client.post('/api/admin/video-indexers/test', json=body).json['ok'])
