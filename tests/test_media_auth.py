import secrets
import unittest
from storiesonhand_web.media_auth import MediaAuth,MediaAuthError


class MediaAuthTests(unittest.TestCase):
    def setUp(self):
        self.auth=MediaAuth({'public_url':'https://gather.test','media_providers':{
            'emby':{'url':'https://emby.test','server_id':'expected'},
            'jellyfin':{'url':'https://jellyfin.test','server_id':'expected'},
            'plex':{'server_id':'expected'}},'plex_client_id':'test-client'})

    def test_wrong_server_identity_is_rejected_before_transmitting_password(self):
        calls=[]
        def fake(url,**options):calls.append((url,options));return {'Id':'different'}
        self.auth.call=fake
        with self.assertRaises(MediaAuthError):self.auth.authenticate('emby','reader',secrets.token_urlsafe(24))
        self.assertEqual(len(calls),1)
        self.assertNotIn('body',calls[0][1])

    def test_disabled_media_account_is_rejected(self):
        def fake(url,**options):
            if url.endswith('/System/Info/Public'):return {'Id':'expected'}
            return {'ServerId':'expected','User':{'Id':'user','Name':'Reader','Policy':{'IsDisabled':True}},'AccessToken':secrets.token_urlsafe(24)}
        self.auth.call=fake
        with self.assertRaises(MediaAuthError):self.auth.authenticate('emby','reader',secrets.token_urlsafe(24))

    def test_plex_account_must_have_access_to_configured_server(self):
        def fake(url,**options):
            if '/pins/' in url:return {'authToken':secrets.token_urlsafe(24)}
            if url.endswith('/resources'):return [{'clientIdentifier':'other-server','provides':'server'}]
            raise AssertionError('The account should have been rejected before requesting user details')
        self.auth.call=fake
        with self.assertRaises(MediaAuthError):self.auth.finish_plex(1)

    def test_emby_and_jellyfin_use_the_selected_servers_account(self):
        for provider in ('emby','jellyfin'):
            with self.subTest(provider=provider):
                password=secrets.token_urlsafe(24);token=secrets.token_urlsafe(24);calls=[]
                def fake(url,**options):
                    calls.append((url,options))
                    if url.endswith('/System/Info/Public'):return {'Id':'expected'}
                    return {'ServerId':'expected','AccessToken':token,'User':{'Id':'reader-id','Name':'Reader','Policy':{'IsDisabled':False,'EnableRemoteAccess':True}}}
                self.auth.call=fake
                identity=self.auth.authenticate(provider,'Reader',password)
                self.assertEqual(identity['provider'],provider)
                self.assertTrue(all(url.startswith('https://'+provider+'.test/') for url,_ in calls))
                self.assertTrue(calls[1][1]['body']['Pw']==password)
                self.assertEqual(calls[1][1]['body']['Username'],'Reader')
                self.assertEqual(identity['remote_id'],'reader-id')
                self.assertTrue(identity['token']==token)
