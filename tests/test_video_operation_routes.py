"""Asynchronous library checks must remain responsive, bounded and owner scoped."""
from pathlib import Path
from unittest.mock import patch
import secrets,sqlite3,tempfile,threading,time,unittest
from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.library import Library
from storiesonhand_web.app import create_app


class Catalog:
 def details(self,item):return item
 def cached(self,key,operation,**kwargs):return operation()


class VideoOperationRouteTests(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup);self.root=Path(self.temp.name)
  self.url='https://app.example.invalid';self.config={'public_url':self.url,'data_dir':str(self.root),'session_secret':secrets.token_urlsafe(40),'owner':{'username':'Fictional owner'},'disable_background':True,'engine':{'configured':False,'library_root':str(self.root/'library'),'test_library':str(self.root/'testing')}}
  self.app=create_app(self.config,catalog=Catalog());self.work=self.app.extensions['video_library_work'];self.gate=threading.Event()
  self.addCleanup(lambda:(self.gate.set(),self.work.executor.shutdown(wait=True)))
  self.db=sqlite3.connect(self.root/'gather.sqlite3');self.db.row_factory=sqlite3.Row;self.addCleanup(self.db.close)
  users=Accounts(self.db,self.config['owner']);member=users.external('emby','fictional','member','Fictional member')['id'];other=users.external('emby','fictional','other','Fictional administrator')['id']
  with self.db:self.db.execute('UPDATE gather_user SET is_admin=1 WHERE id=?',(other,))
  self.member=member;self.other=other;self.clients={}
  for identity in (1,member,other):
   client=self.app.test_client();proof=AuthSessions(self.db,self.config['session_secret']).create(identity,{'provider':'emby','server_id':'fictional','remote_id':str(identity)})
   with client.session_transaction(base_url=self.url) as session:session.update(user_id=identity,media_session=proof,csrf='fictional-proof')
   self.clients[identity]=client
  item={'kind':'movie','title':'Fictional Adventure','provider':'tmdb','providerId':'12','ref':'tmdb:movie:12','destination':'Movies'}
  self.catalog=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='12',title=item['title'],metadata=item)
  self.route=f'/api/admin/catalog/{self.catalog}/organize-preview'

 def post(self,who,path,body=None,proof=True):
  return self.clients[who].post(path,base_url=self.url,json=body or {},headers={'X-CSRF-Token':'fictional-proof'} if proof else {})

 def get(self,who,path):return self.clients[who].get(path,base_url=self.url)

 def terminal(self,identity,who=1):
  deadline=time.monotonic()+3
  while time.monotonic()<deadline:
   response=self.get(who,'/api/admin/library/operations/'+identity)
   if response.status_code!=200 or response.json['state'] not in ('queued','running'):return response
   time.sleep(.01)
  self.fail('A small fictional background task did not finish.')

 def test_organizer_search_admin_only_and_no_writes(self):
  url='/api/admin/library/organize?q=fictional'
  self.assertEqual(self.get(self.member,url).status_code,403)
  with self.db:
   self.db.execute("INSERT INTO library_folder(id,name,kind,path) VALUES(4001,'Archive','movie','/library/archive')")
   self.db.execute("INSERT INTO library_scan_only VALUES(4001)")
  data=self.get(1,url).json
  self.assertEqual([i['id'] for i in data['items']],[self.catalog])
  self.assertNotIn(4001,[i['id'] for i in data['folders']])
  self.assertEqual(self.get(1,url+'%25').json['items'],[])
  self.assertEqual(self.db.execute('SELECT count(*) FROM video_operation').fetchone()[0],0)

 def test_hashing_work_does_not_block_web_requests_and_status_is_actor_scoped(self):
  def slow(*args):self.gate.wait(3);return {'planId':'1'*32,'title':'Fictional Adventure','files':[],'canApply':False}
  with patch('storiesonhand_web.video_library_action_routes.VideoLibraryActions') as actions:
   actions.return_value.preview.side_effect=slow
   stamp=time.monotonic();queued=self.post(1,self.route);self.assertEqual(queued.status_code,202)
   self.assertLess(time.monotonic()-stamp,.5)
   self.assertEqual(self.get(1,'/api/session').status_code,200)
   status='/api/admin/library/operations/'+queued.json['taskId']
   self.assertEqual(self.get(self.member,status).status_code,403)
   self.assertEqual(self.get(self.other,status).status_code,400)
   self.gate.set();self.assertEqual(self.terminal(queued.json['taskId']).json['state'],'complete')

 def test_slow_preview_does_not_block_adding_an_unrelated_request(self):
  started=threading.Event();finished=threading.Event();responses=[]
  item={'kind':'movie','title':'Another Fictional Film','provider':'tmdb','providerId':'99','ref':'tmdb:movie:99','destination':'Movies'}
  catalog=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id='99',title=item['title'],metadata=item)
  def slow(*args):started.set();self.gate.wait(3);return {'files':[]}
  def add():
   responses.append(self.post(1,'/api/requests',{'catalogId':catalog}));finished.set()
  with patch('storiesonhand_web.video_library_action_routes.VideoLibraryActions') as actions:
   actions.return_value.preview.side_effect=slow;queued=self.post(1,self.route)
   self.assertTrue(started.wait(1))
   thread=threading.Thread(target=add);thread.start()
   completed_while_preview_active=finished.wait(.7)
   self.gate.set();thread.join(2)
   self.assertTrue(completed_while_preview_active,'A slow file preview blocked an unrelated Add request.')
   self.assertEqual(responses[0].status_code,201);self.terminal(queued.json['taskId'])

 def test_nonadmins_and_missing_csrf_cannot_queue_or_change_policy(self):
  self.assertEqual(self.post(self.member,self.route).status_code,403)
  self.assertEqual(self.post(1,self.route,proof=False).status_code,403)
  self.assertEqual(self.post(self.member,'/api/admin/library/video-policy',{'replaceUpgrades':True}).status_code,403)
  self.assertEqual(self.db.execute('SELECT count(*) FROM video_operation').fetchone()[0],0)

 def test_invalid_plan_and_missing_title_are_rejected_before_queueing(self):
  path=f'/api/admin/catalog/{self.catalog}/organize-apply'
  for body in ({'planId':'../private','confirmation':'Fictional Adventure'},{'planId':'a'*32},{'planId':'a'*32,'confirmation':[]},{'planId':'a'*32,'confirmation':'Fictional Adventure','extra':True}):
   with self.subTest(keys=list(body)):self.assertEqual(self.post(1,path,body).status_code,400)
  self.assertEqual(self.db.execute('SELECT count(*) FROM video_operation').fetchone()[0],0)

 def test_global_queue_is_bounded_to_four_operations(self):
  def slow(*args):self.gate.wait(3);return {'files':[]}
  with patch('storiesonhand_web.video_library_action_routes.VideoLibraryActions') as actions:
   actions.return_value.preview.side_effect=slow
   queued=[self.post(1,self.route) for _ in range(4)];self.assertTrue(all(row.status_code==202 for row in queued))
   self.assertEqual(self.post(1,self.route).status_code,400)
   self.gate.set()
   for row in queued:self.assertEqual(self.terminal(row.json['taskId']).json['state'],'complete')

 def test_queued_operation_rechecks_administrator_role_before_running(self):
  def slow(*args):self.gate.wait(3);return {'files':[]}
  with patch('storiesonhand_web.video_library_action_routes.VideoLibraryActions') as actions:
   actions.return_value.preview.side_effect=slow
   first=self.post(1,self.route);second=self.post(self.other,self.route)
   self.assertEqual(first.status_code,202);self.assertEqual(second.status_code,202)
   with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=?',(self.other,))
   self.gate.set();self.terminal(first.json['taskId'])
   deadline=time.monotonic()+3
   while time.monotonic()<deadline:
    row=self.db.execute('SELECT state FROM video_operation WHERE id=?',(second.json['taskId'],)).fetchone()
    if row[0]=='failed':break
    time.sleep(.01)
   self.assertEqual(row[0],'failed');self.assertEqual(actions.return_value.preview.call_count,1)

 def test_unexpected_exception_text_does_not_enter_task_diagnostics(self):
  with patch('storiesonhand_web.video_library_action_routes.VideoLibraryActions') as actions:
   actions.return_value.preview.side_effect=RuntimeError('Sensitive fictional transport diagnostic')
   response=self.post(1,self.route);result=self.terminal(response.json['taskId'])
   self.assertEqual(result.json['state'],'failed');self.assertNotIn('Sensitive fictional',result.get_data(as_text=True))
