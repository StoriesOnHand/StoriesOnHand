import json,secrets,tempfile,unittest
from unittest.mock import Mock,patch
from storiesonhand_web.catalog import Catalog,CatalogUnavailable
from storiesonhand_web.connections import ConnectionSettings
from storiesonhand_web.services import ServiceError
from storiesonhand_web.tmdb_auth import authentication
import test_web as fixtures


class TmdbAuthenticationTests(unittest.TestCase):
    def test_key_and_bearer_token_are_sent_using_the_correct_transports(self):
        for value,bearer in [('fictional-key',False),('fictional.header.signature',True),('Bearer fictional-token',True)]:
            with self.subTest(kind='token' if bearer else 'key'),patch('storiesonhand_web.catalog.requests.Session') as make:
                session=make.return_value.__enter__.return_value;session.headers={}
                session.get.return_value=Mock(status_code=200,content=b'{}',json=Mock(return_value={'results':[]}))
                self.assertEqual(Catalog({'tmdb_key':value}).tmdb('discover/movie'),{'results':[]})
                self.assertFalse(session.get.call_args.kwargs['allow_redirects'])
                params=session.get.call_args.kwargs['params']
                self.assertEqual('api_key' not in params,bearer);self.assertEqual('Authorization' in session.headers,bearer)
                if bearer:self.assertNotIn(value,json.dumps(params))

    def test_missing_rejected_throttled_and_unreachable_have_safe_distinct_reasons(self):
        with self.assertRaises(CatalogUnavailable) as missing:Catalog({}).tmdb('discover/tv')
        self.assertEqual(missing.exception.reason,'tmdb_missing')
        for status,wanted in [(401,'tmdb_rejected'),(403,'tmdb_rejected'),(429,'tmdb_busy'),(503,'tmdb_unreachable')]:
            with self.subTest(status=status),patch('storiesonhand_web.catalog.requests.Session') as make,patch('time.sleep'):
                session=make.return_value.__enter__.return_value;session.headers={};session.get.return_value=Mock(status_code=status)
                with self.assertRaises(CatalogUnavailable) as result:Catalog({'tmdb_key':'fictional-key'}).tmdb('discover/movie')
                self.assertEqual(result.exception.reason,wanted);self.assertNotIn('fictional-key',str(result.exception))
                self.assertEqual(session.get.call_count,1 if status in (401,403) else 3)

    def test_connection_probe_accepts_both_credential_types_without_saving_failed_keys(self):
        with tempfile.TemporaryDirectory() as folder:
            settings=ConnectionSettings({'session_secret':secrets.token_urlsafe(40)},folder)
            for value in ('fictional-key','fictional.header.signature'):
                with patch('storiesonhand_web.connections.requests.get',return_value=Mock(status_code=200,json=Mock(return_value={'images':{}}))) as get:
                    self.assertEqual(settings.probe('tmdb',{'api_key':value}),{})
                    args=get.call_args.kwargs;self.assertEqual('api_key' in args['params'],value=='fictional-key')
            with patch('storiesonhand_web.connections.requests.get',return_value=Mock(status_code=401)):
                with self.assertRaises(ServiceError) as result:settings.save('tmdb',{'credential':'fictional.header.signature'})
                self.assertIn('API Read Access Token',str(result.exception));self.assertNotIn('fictional.header.signature',str(result.exception))
            self.assertFalse(settings.path.exists())


class TmdbErrorScreenTests(unittest.TestCase):
    setUp=fixtures.WebTests.setUp
    tearDown=fixtures.WebTests.tearDown
    get=fixtures.WebTests.get
    post=fixtures.WebTests.post
    login=fixtures.WebTests.login

    def test_missing_key_points_to_settings_and_records_configuration_problem_not_outage(self):
        self.login()
        with patch.object(self.app.extensions['engine'].catalog,'discover',side_effect=CatalogUnavailable('tmdb_missing')):
            response=self.get('/api/discover?kind=movie')
        self.assertEqual(response.status_code,503);self.assertIn('Settings',response.json['message']);self.assertIn('TMDB',response.json['message'])
        self.assertNotIn('temporarily',response.json['message']);self.assertTrue(response.json['reference'].startswith('SOH-'))
