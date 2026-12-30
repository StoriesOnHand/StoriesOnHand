"""Fictional failures only. Never reads system logs or runtime credentials."""
from pathlib import Path
from contextlib import closing
import json,secrets,sqlite3,tempfile,time,unittest
from unittest.mock import patch
from storiesonhand_web.diagnostics import Diagnostics
import test_web as fixtures

class ProblemHistoryTests(unittest.TestCase):
 def test_stable_codes_and_incident_search(self):
  from storiesonhand_web.diagnostics import CODES, PROBLEMS
  self.assertEqual(set(CODES),set(PROBLEMS))
  self.assertEqual(len(set(CODES.values())),len(CODES))
  guide=(Path(__file__).resolve().parents[1]/'docs/ERROR_CODES.md').read_text(encoding='utf8')
  for code in CODES.values():
   self.assertRegex(code,r'^SOH-[A-Z0-9]+(?:-[A-Z0-9]+)+$')
   self.assertIn('| '+code+' |',guide)
  with self.assertLogs('storiesonhand.problems') as logs:
   refs={self.events.record('inventory.failed',FileNotFoundError(),job_id=i) for i in (1,2)}
   self.events.record('engine.failed',RuntimeError())
  self.assertIn('SOH-INVENTORY-FAILED',logs.output[0])
  rows=self.events.listing(self.db,query='soh-inventory-failed')['items']
  self.assertEqual(len(rows),2)
  self.assertEqual({r['reference'] for r in rows},refs)
  self.assertEqual(self.events.listing(self.db,query=rows[0]['reference'])['total'],1)
 def test_demo_uses_fictional_read_only_reports(self):
  from storiesonhand_web.demo import create_demo
  client=create_demo().test_client();result=client.get('/api/admin/problems?component=sabnzbd').json
  self.assertTrue(result['fictional']);self.assertTrue(result['readOnly']);self.assertEqual(result['total'],1)
  self.assertEqual(client.post('/api/admin/problems/SOH-0000000000000001/review',json={'confirm':True}).status_code,403)
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.root=Path(self.temp.name);self.events=Diagnostics(self.root/'fixture.sqlite3');self.db=sqlite3.connect(self.events.database);self.db.row_factory=sqlite3.Row
 def tearDown(self):self.db.close();self.temp.cleanup()
 def test_messages_credentials_paths_and_unknown_context_are_never_collected(self):
  private=secrets.token_urlsafe(40)
  with self.assertLogs('storiesonhand.problems') as logs:reference=self.events.record('app.failed',RuntimeError('https://private.invalid/?token='+private),component=private,action=private)
  result=self.events.listing(self.db);self.assertEqual(result['items'][0]['reference'],reference)
  self.assertTrue(private not in json.dumps(result));self.assertTrue(private not in '\n'.join(logs.output));self.assertTrue(private.encode() not in self.events.database.read_bytes())
  self.assertEqual(result['items'][0]['details']['errorType'],'RuntimeError');self.assertEqual(result['items'][0]['details']['locations'],[])
 def test_repeated_failures_are_grouped_and_a_new_occurrence_reopens_review(self):
  with self.assertLogs('storiesonhand.problems'):
   reference=self.events.record('engine.failed',RuntimeError(),job_id=17)
   self.assertEqual(self.events.record('engine.failed',RuntimeError(),job_id=17),reference)
  result=self.events.listing(self.db);self.assertEqual(result['total'],1);self.assertEqual(result['items'][0]['occurrences'],2)
  with self.db:self.events.review(self.db,reference)
  self.assertEqual(self.events.listing(self.db)['total'],0)
  self.events.record('engine.failed',RuntimeError(),job_id=17);self.assertEqual(self.events.listing(self.db)['total'],1)
 def test_newer_status_does_not_erase_the_incident(self):
  self.events.record('engine.waiting',job_id=17)
  self.events.record('inventory.failed')
  self.db.executescript('''CREATE TABLE acquisition_job(id,state,detached);
   INSERT INTO acquisition_job VALUES(17,'available',0);
   CREATE TABLE inventory_status(ok,checked_at);
   INSERT INTO inventory_status VALUES(1,'2999-01-01');''')
  result=self.events.listing(self.db)['items']
  self.assertEqual(len(result),2)
  self.assertTrue(any('available' in r.get('current','') for r in result))
  self.assertTrue(any('successfully' in r.get('current','') for r in result))
  self.db.execute('UPDATE inventory_status SET ok=0')
  self.assertFalse(any('successfully' in r.get('current','') for r in self.events.listing(self.db)['items']))
 def test_refresh_recovery_is_specific_to_the_failing_source(self):
  self.db.executescript("""CREATE TABLE inventory_status(source,ok,checked_at);
   INSERT INTO inventory_status VALUES('jellyfin',1,'2999-01-01'),('emby',0,'2999-01-01'),('plex',1,'2000-01-01');""")
  for name in ('jellyfin','emby','plex','inventory'):
   self.events.record('inventory.failed',component=name)
  recovered=[i['component'] for i in self.events.listing(self.db)['items'] if i.get('current')]
  self.assertEqual(recovered,['jellyfin'])
 def test_history_is_bounded_and_filters_do_not_change_records(self):
  with patch('storiesonhand_web.diagnostics.LIMIT',5),self.assertLogs('storiesonhand.problems'):
   for index in range(9):self.events.record('engine.failed',RuntimeError(),job_id=index+1)
  self.assertEqual(self.events.listing(self.db)['total'],5)
  self.assertEqual(self.events.listing(self.db,level='warning')['total'],0)
  self.assertEqual(self.events.listing(self.db,component='engine',query='jobId')['total'],5)
  self.assertEqual(self.events.listing(self.db,query='not-a-match')['total'],0)
  with self.db:self.db.execute('UPDATE diagnostic_problem SET last_at=?',(time.time()-31*86400,))
  self.assertEqual(self.events.listing(self.db)['total'],0)
  self.assertEqual(self.db.execute('SELECT count(*) FROM diagnostic_problem').fetchone()[0],0)
 def test_information_is_history_instead_of_an_open_problem(self):
  self.events.record('service.saved',component='sabnzbd',action='save_connection')
  self.assertEqual(self.events.listing(self.db)['total'],0);self.assertEqual(self.events.listing(self.db)['open'],0)
  self.assertEqual(self.events.listing(self.db,status='all',level='info')['total'],1)
 def test_last_page_review_returns_the_remaining_open_problems(self):
  with self.assertLogs('storiesonhand.problems'):
   for index in range(21):self.events.record('engine.failed',RuntimeError(),job_id=index+1)
  result=self.events.listing(self.db,page=2);self.assertEqual(len(result['items']),1)
  with self.db:self.events.review(self.db,result['items'][0]['reference'])
  result=self.events.listing(self.db,page=2);self.assertEqual(result['page'],1);self.assertEqual(result['totalPages'],1);self.assertEqual(len(result['items']),20)
 def test_caller_transaction_is_never_committed_by_telemetry(self):
  self.db.execute('CREATE TABLE marker(value TEXT)');self.db.execute('INSERT INTO marker VALUES(?)',('fixture',))
  with self.assertLogs('storiesonhand.problems'):self.events.record('engine.failed',RuntimeError(),db=self.db)
  self.assertTrue(self.db.in_transaction);self.db.rollback()
  self.assertEqual(self.db.execute('SELECT count(*) FROM marker').fetchone()[0],0)
 def test_busy_database_does_not_break_the_original_action(self):
  self.events.initialize(self.db);self.db.commit();self.db.execute('BEGIN IMMEDIATE');started=time.monotonic()
  with self.assertLogs('storiesonhand.problems'):self.assertIsNone(self.events.record('app.failed',RuntimeError()))
  self.assertLess(time.monotonic()-started,1);self.db.rollback()
 def test_first_fallback_logs_during_early_boot_then_throttles_repeats(self):
  self.events.initialize(self.db);self.db.commit();self.db.execute('BEGIN IMMEDIATE')
  with patch('storiesonhand_web.diagnostics.time.monotonic',side_effect=(5,6,66)),self.assertLogs('storiesonhand.problems') as logs:
   for _ in range(3):self.assertIsNone(self.events.record('app.failed',RuntimeError()))
  self.assertEqual(len(logs.output),2);self.db.rollback()

class ProblemAccessTests(unittest.TestCase):
 setUp=fixtures.WebTests.setUp
 tearDown=fixtures.WebTests.tearDown
 get=fixtures.WebTests.get
 post=fixtures.WebTests.post
 login=fixtures.WebTests.login
 def test_history_requires_current_admin_and_review_requires_csrf(self):
  self.assertEqual(self.get('/api/admin/problems').status_code,401);self.login()
  with self.assertLogs('storiesonhand.problems'):reference=self.app.extensions['engine'].events.record('import.failed',OSError(),job_id=3)
  self.assertEqual(self.get('/api/admin/problems').json['items'][0]['reference'],reference)
  self.assertEqual(self.client.post('/api/admin/problems/'+reference+'/review',json={'confirm':True},base_url='https://gather.test').status_code,403)
  self.assertEqual(self.post('/api/admin/problems/'+reference+'/review',{'confirm':True}).status_code,200)
  self.assertEqual(self.get('/api/admin/problems').json['total'],0)
  with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
  self.assertEqual(self.get('/api/admin/problems?status=all').status_code,403)
 def test_permissions_are_rechecked_after_listing(self):
  self.login();original=Diagnostics.listing
  def revoked(events,database,**options):
   result=original(events,database,**options)
   with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as other,other:other.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
   return result
  with patch.object(Diagnostics,'listing',revoked):self.assertEqual(self.get('/api/admin/problems').status_code,403)
 def test_filters_reject_invalid_values(self):
  self.login()
  for query in ['page=-1','page=1001','level=private','component=private','status=unknown']:self.assertEqual(self.get('/api/admin/problems?'+query).status_code,400)
 def test_unexpected_api_error_has_a_matching_private_reference(self):
  self.login();private=secrets.token_urlsafe(40)
  def failure():raise RuntimeError(private)
  self.app.view_functions['search']=failure
  with self.assertLogs():response=self.get('/api/search?q=fixture')
  self.assertEqual(response.status_code,500);self.assertTrue(private not in response.text)
  items=self.get('/api/admin/problems').json['items'];self.assertEqual(items[0]['reference'],response.json['reference']);self.assertTrue(private not in json.dumps(items))
 def test_folder_access_failure_gives_folder_guidance_instead_of_api_key_advice(self):
  from storiesonhand_web.services import ServiceError
  self.login()
  def failure():raise ServiceError('The folder could not be opened. Check its mount and permissions.')
  self.app.view_functions['create_folder']=failure
  with self.assertLogs('storiesonhand.problems'):self.assertEqual(self.post('/api/admin/folders',{}).status_code,422)
  result=self.get('/api/admin/problems').json['items'][0]
  self.assertEqual(result['title'],'The app could not access a required file or folder.');self.assertTrue('API key' not in result['nextStep'])
