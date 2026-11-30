from contextlib import closing
import json,secrets,sqlite3,tempfile,unittest
from pathlib import Path
from unittest.mock import patch
from werkzeug.security import generate_password_hash
from storiesonhand_web.app import create_app
from storiesonhand_web.reader_accounts import ReaderAccounts
from storiesonhand_core.library import Principal
from test_reader_accounts import NativeFixture


class MediaFixture:
    def enabled(self):return ['emby']
    def authenticate(self,provider,username,password):
        return {'provider':provider,'server_id':'fictional-server','remote_id':username,'name':username,'token':secrets.token_urlsafe(24),'device_id':'fixture-device'}
    def validate(self,identity):return True


class ReaderAPITests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.password=secrets.token_urlsafe(24)
        self.config={'data_dir':self.temp.name,'public_url':'https://stories.example.invalid','session_secret':secrets.token_urlsafe(40),'disable_background':True,
                     'owner':{'username':'owner','password_hash':generate_password_hash(self.password,method='pbkdf2:sha256:1000')},
                     'services':{'grimmory':{'url':'http://reader.example.invalid','public_url':'https://reader.example.invalid'}}}
        NativeFixture.accounts={};NativeFixture.created=[];NativeFixture.uncertain=False
        self.patch=patch('storiesonhand_web.app.ReaderAccounts',side_effect=lambda config,db:ReaderAccounts(config,db,NativeFixture));self.patch.start()
        self.app=create_app(self.config,media_auth=MediaFixture());self.client=self.app.test_client();self.csrf=self.get('/api/session').json['csrf']

    def tearDown(self):self.patch.stop();self.temp.cleanup()
    def get(self,path):return self.client.get(path,base_url=self.config['public_url'])
    def post(self,path,body,csrf=True):
        return self.client.post(path,json=body,headers={'X-CSRF-Token':self.csrf} if csrf else {},base_url=self.config['public_url'])
    def owner(self):
        r=self.post('/api/login',{'username':'owner','password':self.password});self.assertEqual(r.status_code,200);self.csrf=r.json['csrf']
    def member(self):
        r=self.post('/api/auth/media/emby',{'username':'Fictional Member','password':'fixture-only'});self.assertEqual(r.status_code,200);self.csrf=r.json['csrf']

    def test_reader_credentials_require_authentication_csrf_and_own_binding(self):
        self.assertEqual(self.get('/api/account/readers').status_code,401)
        self.assertEqual(self.post('/api/account/readers/grimmory/credentials',{}).status_code,401)
        self.member()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;readers=ReaderAccounts(self.config,db,NativeFixture);readers.default(Principal(1,True,True),'grimmory',[1])
        self.assertEqual(self.post('/api/account/readers/grimmory/create',{}).status_code,200)
        status=self.get('/api/account/readers');self.assertEqual(status.status_code,200)
        self.assertNotIn('password',json.dumps(status.json))
        self.assertEqual(self.post('/api/account/readers/grimmory/credentials',{},csrf=False).status_code,403)
        credentials=self.post('/api/account/readers/grimmory/credentials',{})
        self.assertEqual(credentials.status_code,200);self.assertIn('no-store',credentials.headers['Cache-Control'])
        self.assertEqual(self.post('/api/account/readers/grimmory/credentials',{'accountId':999}).status_code,400)
        self.assertEqual(self.get('/api/account/readers/grimmory/credentials').status_code,405)
        self.assertEqual(self.post('/api/admin/readers/grimmory/defaults',{'libraries':[2]}).status_code,403)

    def test_admin_defaults_create_only_selected_libraries_and_can_pause_future_accounts(self):
        self.owner();self.assertEqual(self.get('/api/admin/readers').status_code,200)
        self.assertEqual(self.get('/api/admin/settings').status_code,200)
        self.assertEqual(self.get('/api/admin/settings').json['serviceLinks'][0]['name'],'Grimmory')
        self.assertEqual(self.post('/api/admin/readers/grimmory/defaults',{'libraries':[1]}).status_code,200)
        self.assertEqual(self.get('/api/admin/readers').json['items'][0]['defaultLibraries'],[1])
        self.assertEqual(self.post('/api/admin/readers/grimmory/defaults',{'libraries':[]}).status_code,200)
        self.assertEqual(self.get('/api/admin/readers').json['items'][0]['defaultLibraries'],[])
        self.assertFalse(NativeFixture.created)

    def test_reader_link_proof_cannot_be_used_for_unbounded_password_spraying(self):
        self.member()
        for _ in range(10):self.assertNotEqual(self.post('/api/account/readers/grimmory/link',{'username':'fictional','password':'incorrect'}).status_code,429)
        self.assertEqual(self.post('/api/account/readers/grimmory/link',{'username':'fictional','password':'incorrect'}).status_code,429)

    def test_content_policy_api_cannot_silently_leave_adult_reader_access(self):
        self.member();user_id=self.get('/api/session').json['user']['id']
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;readers=ReaderAccounts(self.config,db,NativeFixture);readers.default(Principal(1,True,True),'grimmory',[2]);readers.provision(user_id,'grimmory')
        self.post('/api/logout',{});self.csrf=self.get('/api/session').json['csrf'];self.owner()
        self.assertEqual(self.post(f'/api/admin/users/{user_id}/content-policy',{'age':12}).status_code,400)
        result=self.post(f'/api/admin/users/{user_id}/content-policy',{'age':12,'readerLibraries':{'grimmory':[1]}})
        self.assertEqual(result.status_code,200);self.assertEqual(next(iter(NativeFixture.accounts.values()))[2],[1])


if __name__=='__main__':unittest.main()
