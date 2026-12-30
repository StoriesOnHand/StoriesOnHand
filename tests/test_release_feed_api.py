import secrets,tempfile,unittest
from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app
from test_web import FakeCatalog,FakeMedia


class ReleaseFeedAPITests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.password=secrets.token_urlsafe(24);self.url='https://stories.example.invalid'
        self.app=create_app({'data_dir':self.temp.name,'public_url':self.url,'session_secret':secrets.token_urlsafe(40),
            'disable_background':True,'owner':{'username':'owner','password_hash':generate_password_hash(self.password,method='pbkdf2:sha256:1000')}},catalog=FakeCatalog(),media_auth=FakeMedia())
        self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']
    def tearDown(self):self.temp.cleanup()
    def get(self,path):return self.client.get(path,base_url=self.url)
    def post(self,body,csrf=True,path='/api/admin/release-feed'):
        return self.client.post(path,json=body,base_url=self.url,headers={'X-CSRF-Token':self.csrf} if csrf else {})
    def login(self):
        self.csrf=self.post({'username':'owner','password':self.password},path='/api/login').json['csrf']

    def test_anonymous_and_member_cannot_control_monitoring(self):
        self.assertEqual(self.post({'enabled':True}).status_code,401)
        self.csrf=self.post({'username':'Fictional Member','password':'fixture-only'},path='/api/auth/media/emby').json['csrf']
        self.assertEqual(self.post({'enabled':True}).status_code,403)
        self.assertEqual(self.get('/api/admin/settings').status_code,403)

    def test_feed_checks_map_only_enabled_local_names(self):
        import json
        from contextlib import closing
        self.login()
        engine=self.app.extensions['engine']
        engine.config['_direct']=[dict(id='private-id',enabled=True,name='Beacon',type='newznab')]
        checks=[dict(direct='private-id',state='responding',checked=42),
                dict(direct='removed-id',state='failed',checked=40),
                dict(id=9,state='pending',checked=None)]
        with closing(engine.connection()) as db,db:
            db.execute("INSERT OR REPLACE INTO engine_setting VALUES('release-feed-status',?)",
                       (json.dumps({'sourceChecks':checks}),))
        result=self.get('/api/admin/settings').json['releaseFeedStatus']
        self.assertEqual(result,{'checks':[dict(label='Beacon',state='responding',checked=42),
                                           dict(label='Prowlarr #9',state='pending',checked=None)]})

    def test_admin_toggle_requires_csrf_boolean_and_does_not_enable_downloads(self):
        self.login();self.assertFalse(self.get('/api/admin/settings').json['releaseFeedEnabled'])
        self.assertEqual(self.post({'enabled':True},csrf=False).status_code,403)
        for invalid in [{},{'enabled':1},{'enabled':'true'},{'enabled':True,'url':'https://outside.invalid'}]:
            self.assertEqual(self.post(invalid).status_code,400)
        self.assertEqual(self.post({'enabled':True}).status_code,200)
        settings=self.get('/api/admin/settings').json
        self.assertTrue(settings['releaseFeedEnabled']);self.assertFalse(settings['downloadsEnabled'])
        self.assertEqual(settings['releaseFeedStatus'],{})
        self.assertEqual(self.post({'enabled':False}).status_code,200)
        self.assertFalse(self.get('/api/admin/settings').json['releaseFeedEnabled'])
