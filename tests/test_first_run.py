"""Private temporary first-run fixtures; no real credentials, media or network."""
from pathlib import Path
from contextlib import closing
import json,os,secrets,sqlite3,tempfile,unittest
from unittest.mock import patch
from werkzeug.test import Client
from werkzeug.wrappers import Response
from storiesonhand_web.first_run import FirstRun
from storiesonhand_web.app import create_app
import test_web as fixtures

class FirstRunTests(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.root=Path(self.temp.name);self.password=secrets.token_urlsafe(24)
  self.boot=FirstRun(self.root,lambda config:create_app(dict(config,disable_background=True),catalog=fixtures.FakeCatalog()))
  self.client=Client(self.boot,Response);self.csrf=self.client.get('/api/setup/session',base_url='https://setup.test').json['csrf'];self.code=(self.root/'setup-code.txt').read_text().strip()
 def tearDown(self):self.temp.cleanup()
 def claim(self,**changes):
  body=dict(code=self.code,username='owner',password=self.password,publicUrl='https://setup.test');body.update(changes)
  return self.client.post('/api/setup/claim',json=body,base_url='https://setup.test',headers={'X-CSRF-Token':self.csrf})
 def login(self):
  csrf=self.client.get('/api/session',base_url='https://setup.test').json['csrf']
  result=self.client.post('/api/login',json={'username':'owner','password':self.password},base_url='https://setup.test',headers={'X-CSRF-Token':csrf});self.assertEqual(result.status_code,200);self.csrf=result.json['csrf']
 def test_private_code_is_not_exposed(self):
  self.assertEqual(self.client.get('/health').status_code,200)
  for path in ['/','/api/setup/session','/assets/first-run.js']:
   with self.client.get(path) as response:self.assertEqual(response.status_code,200);self.assertTrue(self.code.encode() not in response.data)
  if os.name=='posix':self.assertEqual((self.root/'setup-code.txt').stat().st_mode&0o777,0o600)
 def test_claim_login_complete_guide_and_pause_are_end_to_end(self):
  self.assertEqual(self.claim().status_code,200);self.assertFalse((self.root/'setup-code.txt').exists());config=json.loads((self.root/'settings.json').read_text());self.assertTrue(self.password not in json.dumps(config));self.assertEqual(config['engine']['existing_root'],'/library')
  self.login();state=self.client.get('/api/session',base_url='https://setup.test').json;self.assertTrue(state['setupRequired']);self.assertFalse(state['downloadsEnabled'])
  self.assertEqual(self.client.get('/api/admin/setup',base_url='https://setup.test').status_code,200)
  for step in range(5):self.assertEqual(self.client.post('/api/admin/setup/progress',json={'step':step},base_url='https://setup.test',headers={'X-CSRF-Token':self.csrf}).status_code,200)
  self.assertEqual(self.client.post('/api/admin/setup/finish',json={'confirm':True},base_url='https://setup.test',headers={'X-CSRF-Token':self.csrf}).status_code,400)
  self.assertTrue(self.client.get('/api/session',base_url='https://setup.test').json['setupRequired'])
  self.assertEqual(self.client.post('/api/admin/setup/finish',json={'confirm':True,'skipVideoCatalog':True},base_url='https://setup.test',headers={'X-CSRF-Token':self.csrf}).status_code,200)
  self.assertTrue(self.client.get('/api/admin/setup',base_url='https://setup.test').json['videoCatalogSkipped'])
  state=self.client.get('/api/session',base_url='https://setup.test').json;self.assertFalse(state['setupRequired']);self.assertFalse(state['downloadsEnabled'])
 def test_wrong_code_csrf_and_origin_fail(self):
  self.assertEqual(self.claim(code='wrong').status_code,403)
  self.assertEqual(self.client.post('/api/setup/claim',json={},base_url='https://setup.test').status_code,403)
  self.assertEqual(self.claim(publicUrl='https://elsewhere.test').status_code,403)
  self.assertEqual(self.claim(publicUrl='http://setup.test').status_code,400);self.assertFalse((self.root/'settings.json').exists())
 def test_code_survives_restart_and_stale_claim_cannot_replace_admin(self):
  other=FirstRun(self.root,lambda config:None);self.assertTrue(other.code==self.code);self.assertEqual(self.claim().status_code,200);before=(self.root/'settings.json').read_bytes()
  stale=other.setup.test_client();csrf=stale.get('/api/setup/session',base_url='https://setup.test').json['csrf']
  response=stale.post('/api/setup/claim',json={'code':self.code,'username':'other','password':self.password,'publicUrl':'https://setup.test'},base_url='https://setup.test',headers={'X-CSRF-Token':csrf})
  self.assertEqual(response.status_code,409);self.assertTrue((self.root/'settings.json').read_bytes()==before)
 def test_orphaned_existing_data_is_protected(self):
  with tempfile.TemporaryDirectory() as directory:
   path=Path(directory)/'gather.sqlite3';path.write_bytes(b'protected fixture')
   with self.assertRaises(RuntimeError):FirstRun(directory,lambda config:None)
   self.assertTrue(path.read_bytes()==b'protected fixture');self.assertFalse((Path(directory)/'setup-code.txt').exists())
 def test_invalid_fields_do_not_initialize(self):
  for body in [{'username':''},{'password':'short'},{'publicUrl':'https://[bad'}]:self.assertGreaterEqual(self.claim(**body).status_code,400)
  self.assertFalse((self.root/'settings.json').exists())
 def test_unicode_codes_fail_without_server_error(self):
  self.assertEqual(self.claim(code='\u2603'*32).status_code,403)
  self.assertFalse((self.root/'settings.json').exists())
 @unittest.skipUnless(os.name=='posix','POSIX folder permissions')
 def test_existing_nonempty_data_folder_is_private_before_claim(self):
  with tempfile.TemporaryDirectory() as directory:
   root=Path(directory);(root/'ordinary-file').write_text('fixture');os.chmod(root,0o755)
   FirstRun(root,lambda config:None)
   self.assertEqual(root.stat().st_mode&0o777,0o700)
 def test_bad_code_attempts_are_rate_limited(self):
  for _ in range(20):self.assertEqual(self.claim(code='wrong').status_code,403)
  self.assertEqual(self.claim(code='wrong').status_code,429)
  self.assertEqual(self.claim().status_code,200)
 def test_setup_code_symlink_is_not_followed(self):
  with tempfile.TemporaryDirectory() as directory:
   outside=self.root/'other';outside.write_text('keep')
   try:(Path(directory)/'setup-code.txt').symlink_to(outside)
   except OSError:self.skipTest('Host cannot create symlinks')
   with self.assertRaises(OSError):FirstRun(directory,lambda config:None)
   self.assertEqual(outside.read_text(),'keep')

class OnboardingAccessTests(unittest.TestCase):
 setUp=fixtures.WebTests.setUp
 tearDown=fixtures.WebTests.tearDown
 get=fixtures.WebTests.get
 post=fixtures.WebTests.post
 login=fixtures.WebTests.login
 def test_settings_overview_reports_current_values_and_requires_admin(self):
  route='/api/admin/settings/overview'
  self.assertEqual(self.get(route).status_code,401)
  self.login()
  overview=self.get(route).json
  self.assertEqual(set(overview),{'configuredServices','retentionDays','libraryImports'})
  self.assertEqual(overview['retentionDays'],7)
  with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
   db.execute("INSERT OR REPLACE INTO engine_setting(key,value) VALUES('recycle-retention',?)",(json.dumps({'days':0}),))
  self.assertEqual(self.get(route).json['retentionDays'],0)
  with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
  self.assertEqual(self.get(route).status_code,403)
 def test_new_video_install_defaults_to_future_requests_only(self):
  self.login()
  config=self.app.extensions['library_setup'].config
  config.update(initial_setup_required=True,_video_only=True,disable_background=False)
  config.setdefault('engine',{})['configured']=True
  self.assertTrue(self.get('/api/admin/setup').json['automaticDefault'])
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True}).status_code,200)
  self.assertTrue(self.get('/api/admin/setup').json['downloadsEnabled'])
  with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
   self.assertEqual(int(db.execute("SELECT value FROM engine_setting WHERE key='video-first-id'").fetchone()[0]),db.execute('SELECT COALESCE(MAX(id),0)+1 FROM request').fetchone()[0])
   db.execute("UPDATE engine_setting SET value='false' WHERE key='enabled'")
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True,'automaticDownloads':True}).status_code,200)
  self.assertFalse(self.get('/api/admin/setup').json['downloadsEnabled'])
 def test_fresh_opt_out_and_invalid_setup(self):
  self.login()
  config=self.app.extensions['library_setup'].config
  config.update(initial_setup_required=True,_video_only=True,disable_background=False)
  config.setdefault('engine',{})['configured']=True
  self.assertTrue(self.get('/api/admin/setup').json['automaticDefault'])
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True,'automaticDownloads':'false'}).status_code,400)
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True,'automaticDownloads':False}).status_code,200)
  self.assertFalse(self.get('/api/admin/setup').json['downloadsEnabled'])
 def test_existing_install_is_not_forced_through_setup(self):
  self.login();self.assertFalse(self.get('/api/session').json['setupRequired']);self.assertTrue(self.get('/api/admin/setup').json['completed'])
 def test_video_setup_finishes_without_skip_when_tmdb_is_configured(self):
  self.login();self.app.extensions['library_setup'].config['tmdb_key']='fictional-configured-key'
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True}).status_code,200)
  self.assertFalse(self.get('/api/admin/setup').json['videoCatalogSkipped'])
 def test_video_skip_requires_a_boolean_and_does_not_enable_downloads(self):
  self.login();self.app.extensions['library_setup'].config.pop('tmdb_key',None)
  before=self.get('/api/session').json['downloadsEnabled']
  missing=self.post('/api/admin/setup/finish',{'confirm':True})
  self.assertEqual(missing.status_code,400);self.assertIn('TMDB',missing.json['message']);self.assertTrue(missing.json['requiresTmdb'])
  for value in (1,'true',None,False):
   self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True,'skipVideoCatalog':value}).status_code,400)
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True,'skipVideoCatalog':True}).status_code,200)
  self.assertEqual(before,self.get('/api/session').json['downloadsEnabled'])
 def test_member_and_stale_admin_cannot_change_setup(self):
  self.assertEqual(self.get('/api/admin/setup').status_code,401);self.login()
  self.assertEqual(self.post('/api/admin/setup/progress',{'step':True}).status_code,400);self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':1}).status_code,400)
  with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
  self.assertEqual(self.post('/api/admin/setup/finish',{'confirm':True}).status_code,403)
 def test_role_revocation_during_connection_probe_cannot_save_or_mutate_client(self):
  self.login()
  def revoke(*args):
   with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
   return {}
  with patch('storiesonhand_web.connections.ConnectionSettings.probe',side_effect=revoke),patch('storiesonhand_web.connections.Services.sab') as remote:
   response=self.post('/api/admin/connections/sabnzbd',{'url':'https://download.example.invalid','credential':secrets.token_urlsafe(32)})
   self.assertEqual(response.status_code,403);remote.assert_not_called()
  self.assertFalse((Path(self.temp.name)/'connections.enc').exists())
