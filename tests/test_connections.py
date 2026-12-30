import io
import json
from pathlib import Path
import secrets
import tempfile
import unittest
from unittest.mock import patch,MagicMock

from storiesonhand_web.connections import ConnectionSettings,valid_url
from storiesonhand_web.services import ServiceError


class ConnectionSettingsTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.secret=secrets.token_urlsafe(32)
        self.config={'session_secret':secrets.token_urlsafe(40),'indexer_connector':{'url':'http://prowlarr.test:9696','api_key':self.secret},
                     'services':{},'download_clients':{},'public_url':'https://storiesonhand.test'}
        self.settings=ConnectionSettings(self.config,self.temp.name)

    def tearDown(self):self.temp.cleanup()

    def test_server_secret_is_not_copied_and_can_rotate(self):
        base=dict(self.config)
        with patch.object(Path,'open',return_value=io.StringIO(self.secret+'\n')):
            settings=ConnectionSettings(dict(base),self.temp.name)
        self.assertEqual(settings.current('tmdb')['api_key'],self.secret)
        self.assertNotIn(self.secret,json.dumps(settings.describe()))
        with patch.object(settings,'probe',return_value={}):
            settings.save('prowlarr',{'url':'http://prowlarr.test:9696','credential':secrets.token_urlsafe(32)})
        self.assertNotIn('tmdb_key',settings.overrides)
        rotated=secrets.token_urlsafe(32)
        original=Path.open
        def read_file(path,*args,**kwargs):
            if path==Path('/run/secrets/soh_tmdb'):return io.StringIO(rotated)
            return original(path,*args,**kwargs)
        with patch.object(Path,'open',read_file):
            self.assertEqual(ConnectionSettings(dict(base),self.temp.name).current('tmdb')['api_key'],rotated)
        self.assertEqual(ConnectionSettings(dict(base,tmdb_key='explicit'),self.temp.name).current('tmdb')['api_key'],'explicit')

    def test_secret_is_write_only_and_saved_encrypted_across_restart(self):
        replacement=secrets.token_urlsafe(32)
        with patch.object(self.settings,'probe',return_value={}):
            self.settings.save('prowlarr',{'url':'http://prowlarr.test:9696','credential':replacement})
        self.assertNotIn(replacement,json.dumps(self.settings.describe()))
        self.assertNotIn(replacement.encode(),self.settings.path.read_bytes())
        config=dict(self.config,indexer_connector={})
        ConnectionSettings(config,self.temp.name)
        self.assertTrue(config['indexer_connector']['api_key']==replacement)

    def test_blank_credential_keeps_existing_only_at_same_address(self):
        self.assertTrue(self.settings.candidate('prowlarr',{'url':'http://prowlarr.test:9696','credential':''})['api_key']==self.secret)
        with self.assertRaises(ValueError):self.settings.candidate('prowlarr',{'url':'https://another.test','credential':''})

    def test_reader_admin_credentials_stay_encrypted_and_separate_from_public_shortcuts(self):
        for key,extra in [('kavita',{'invitation_logging_safe':True}),('grimmory',{'username':'administrator'})]:
            credential=secrets.token_urlsafe(32)
            body=dict(extra,url='http://reader.example.invalid',public_url='https://reader.example.invalid',credential=credential)
            with patch.object(self.settings,'probe',return_value={}):self.settings.save(key,body)
            self.assertNotIn(credential,json.dumps(self.settings.describe()))
            self.assertNotIn(credential.encode(),self.settings.path.read_bytes())
            fresh=dict(self.config,services={});ConnectionSettings(fresh,self.temp.name)
            field='api_key' if key=='kavita' else 'password'
            self.assertEqual(fresh['services'][key][field],credential)
            with self.assertRaises(ValueError):self.settings.candidate(key,dict(extra,url='http://different.example.invalid',credential=''))

    def test_failed_test_never_saves_or_mutates_settings(self):
        with patch.object(self.settings,'probe',side_effect=ServiceError('Unavailable')):
            with self.assertRaises(ServiceError):self.settings.save('prowlarr',{'credential':secrets.token_urlsafe(24)})
        self.assertFalse(self.settings.path.exists());self.assertTrue(self.config['indexer_connector']['api_key']==self.secret)

    def test_test_button_has_no_persistence_side_effect(self):
        with patch.object(self.settings,'probe',return_value={}):self.settings.test('prowlarr',{'credential':''})
        self.assertFalse(self.settings.path.exists())

    def test_kavita_probe_uses_public_boolean_health_without_sharing_reader_credentials(self):
        response=MagicMock(status_code=200);response.json.return_value=True
        with patch('storiesonhand_web.connections.requests.get',return_value=response) as remote:
            self.assertEqual(self.settings.probe('kavita',{'url':'https://reader.example.invalid'}),{})
            self.assertNotIn('headers',remote.call_args.kwargs)
            response.json.return_value={'unexpected':'payload'}
            with self.assertRaises(ServiceError):self.settings.probe('kavita',{'url':'https://reader.example.invalid'})

    def test_secret_in_url_and_unknown_service_are_rejected(self):
        for value in ['https://user:password@test.invalid','https://test.invalid?apikey=value','file:///etc/passwd','https://test.invalid/#fragment']:
            with self.assertRaises(ValueError):valid_url(value)
        with self.assertRaises(ValueError):self.settings.candidate('droppedneedle',{})

    def test_new_client_requires_credential_and_username(self):
        with self.assertRaises(ValueError):self.settings.candidate('qbittorrent',{'url':'http://torrent.test','credential':secrets.token_urlsafe(24)})
        value=self.settings.candidate('qbittorrent',{'url':'http://torrent.test','username':'reader','credential':secrets.token_urlsafe(24)})
        self.assertEqual(value['save_path'],'/data/downloads/gather')
        with self.assertRaises(ValueError):self.settings.candidate('qbittorrent',dict(value,credential=value['password'],save_path='/etc'))

    def test_media_server_identity_is_checked_before_sending_key(self):
        self.config['media_providers']={'emby':{'server_id':'expected'}}
        value={'url':'http://emby.test','api_key':secrets.token_urlsafe(24)}
        response=MagicMock(status_code=200);response.json.return_value={'Id':'different'}
        with patch('storiesonhand_web.connections.requests.get',return_value=response) as remote:
            with self.assertRaises(ValueError):self.settings.probe('emby',value)
            self.assertEqual(remote.call_count,1)
            self.assertNotIn('headers',remote.call_args.kwargs)

    def test_media_directory_key_remains_separate_from_browser_login(self):
        value={'url':'https://emby.test','credential':secrets.token_urlsafe(24)}
        with patch.object(self.settings,'probe',return_value={'server_id':'verified'}):self.settings.save('emby',value)
        self.assertNotIn('api_key',self.config['services']['emby'])
        self.assertTrue(self.config['user_directory']['emby']['api_key']==value['credential'])
        self.assertEqual(self.config['media_providers']['emby']['server_id'],'verified')

    def test_jellyfin_probe_uses_its_supported_media_authorization_header(self):
        self.config['media_providers']={'jellyfin':{'server_id':'verified','url':'http://jellyfin.test'}}
        public=MagicMock(status_code=200);public.json.return_value={'Id':'verified'}
        users=MagicMock(status_code=200);users.json.return_value=[]
        with patch('storiesonhand_web.connections.requests.get',side_effect=[public,users]) as remote:
            self.settings.probe('jellyfin',{'url':'http://jellyfin.test','api_key':self.secret})
        headers=remote.call_args.kwargs['headers']
        self.assertTrue(headers['Authorization'].startswith('MediaBrowser '))
        self.assertTrue(headers['X-Emby-Token']==self.secret)

    def test_wrong_encryption_key_fails_closed(self):
        with patch.object(self.settings,'probe',return_value={}):self.settings.save('prowlarr',{'credential':''})
        with self.assertRaises(Exception):ConnectionSettings(dict(self.config,session_secret=secrets.token_urlsafe(40)),self.temp.name)

    def test_probe_does_not_return_upstream_error_body_or_credential(self):
        response=MagicMock(status_code=401,text=self.secret)
        with patch('storiesonhand_web.connections.requests.get',return_value=response):
            with self.assertRaises(ServiceError) as error:self.settings.probe('prowlarr',self.settings.current('prowlarr'))
        self.assertNotIn(self.secret,str(error.exception))
