from pathlib import Path
import json,secrets,sqlite3,tempfile,unittest
from unittest.mock import patch
from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.app import create_app
from storiesonhand_web.availability import Availability
from test_web import FakeCatalog,FakeMedia
from owner_fixture import owner_proof

class VisibilityTests(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.config={'data_dir':self.temp.name,'public_url':'https://gather.test','session_secret':secrets.token_urlsafe(40),'owner':{'username':'owner'}}
  self.app=create_app(self.config,catalog=FakeCatalog(),media_auth=FakeMedia());self.app.config['TESTING']=True
  self.admin=self.app.test_client();self.member=self.app.test_client();self.db=sqlite3.connect(Path(self.temp.name)/'gather.sqlite3');self.db.row_factory=sqlite3.Row
  users=Accounts(self.db,self.config['owner']);self.member_id=users.external('emby','server','member','Member')['id']
  proof=AuthSessions(self.db,self.config['session_secret']).create(self.member_id,{'provider':'emby','server_id':'server','remote_id':'member'})
  with self.admin.session_transaction(base_url='https://gather.test') as session:session.update(owner_session=owner_proof(self.config),user_id=1,csrf='fixture')
  with self.member.session_transaction(base_url='https://gather.test') as session:session.update(user_id=self.member_id,media_session=proof,csrf='fixture')
  catalog=FakeCatalog().item;self.identity=Library(self.db).catalog(kind='book',provider=catalog['provider'],provider_id=catalog['providerId'],title=catalog['title'],metadata=catalog)
  self.owner_request=Library(self.db).request(Principal(1,True),self.identity);self.member_request=Library(self.db).request(Principal(self.member_id,True),self.identity)
 def tearDown(self):self.db.close();self.temp.cleanup()
 def get(self,path,admin=False):return (self.admin if admin else self.member).get(path,base_url='https://gather.test')
 def test_watchlist_filters_before_pages_and_searches_beyond_first_page(self):
  import time
  ContentPolicies(self.db).save(self.member_id,{'age':10})
  for n in range(114):
   item=dict(kind='movie',provider='tmdb',providerId=str(n+1),ref=f'tmdb:movie:{n+1}',
             title="Wolf’s Trail" if n==0 else f'Fixture {n}',genres=[dict(name='Adventure')],
             certification='PG' if n<49 else 'R',usRatingChecked=True,usRatingCheckedAt=time.time())
   cid=Library(self.db).catalog(kind='movie',provider='tmdb',provider_id=str(n+1),title=item['title'],metadata=item)
   with self.db:self.db.execute("INSERT INTO watchlist VALUES(?,?,'same')",(self.member_id,cid))
  first=self.get('/api/watchlist').json
  self.assertTrue(first['hasMore'])
  self.assertEqual([r['title'] for r in first['items']],[f'Fixture {n}' for n in range(48,0,-1)])
  for path in ('?page=2','?q=wolf%27s&kind=movie','?q=Adventure&page=2'):
   result=self.get('/api/watchlist'+path).json
   self.assertFalse(result['hasMore'])
   self.assertEqual([r['title'] for r in result['items']],["Wolf’s Trail"])
  for path in ('?q=Fixture','?kind=tv','?q=Fixture+113'):
   result=self.get('/api/watchlist'+path).json
   self.assertFalse(result['hasMore'])
   self.assertEqual(len(result['items']),48 if path=='?q=Fixture' else 0)
  self.assertFalse(self.get('/api/watchlist',True).json['items'])
  for suffix in ('','/cover'):
   self.assertEqual(self.get(f'/api/catalog/{cid}'+suffix).status_code,403)
  with patch.object(FakeCatalog,'discover',return_value=[item]):
   discovered=self.get('/api/discover?kind=movie')
   self.assertEqual(discovered.status_code,200)
   self.assertNotIn('Fixture 113',discovered.text)

 def test_request_disappears_while_loading(self):
  stale=Library(self.db).requests(Principal(self.member_id,False))
  self.assertTrue(stale)
  with self.db:self.db.execute('DELETE FROM request WHERE id=?',(self.member_request,))
  with patch.object(Library,'requests',return_value=stale):
   for path in ('/api/requests','/api/requests?page=1'):
    response=self.get(path)
    self.assertEqual(response.status_code,200)
    self.assertEqual(response.json['items'],[])
 def test_member_payload_has_no_other_names_or_requester_roster(self):
  data=self.get('/api/requests?scope=all').json
  self.assertEqual([v['id'] for v in data['items']],[self.member_request]);self.assertNotIn('requesters',data)
  self.assertNotIn('owner',data['items'][0]);self.assertNotIn('owner_id',data['items'][0])
 def test_status_before_pagination_and_after_visibility(self):
  with self.db:
   self.db.execute("UPDATE request SET created_at='2001-01-01' WHERE id=?",(self.owner_request,))
   for unit,state in [('s01e01','waiting'),('s01e02','importing'),('s01e03','blocked'),('s01e04','searching'),('s01e05','queued')]:
    job=self.db.execute("INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,updated) VALUES(?,?,'{}',?,'now')",
                        (self.identity,unit,state)).lastrowid
    self.db.execute('INSERT INTO job_subscription(request_id,job_id) VALUES(?,?)',(self.owner_request,job))
  path='/api/requests?scope=all&page=1&per_page=1'
  self.assertEqual(self.get(path,True).json['items'][0]['id'],self.member_request)
  for status in ('waiting','importing','attention','searching'):
   url=path+'&status='+status
   self.assertEqual(self.get(url).json['total'],0)
   self.assertEqual([r['id'] for r in self.get(url,True).json['items']],[self.owner_request])
  self.assertEqual(self.get(path+'&status=saved',True).json['total'],1)
  self.assertEqual(self.get(path+'&status=unknown',True).status_code,400)
  with self.db:
   self.db.execute("INSERT OR REPLACE INTO request_approval(request_id,state) VALUES(?,'pending')",(self.owner_request,))
  self.assertEqual(self.get(path+'&status=waiting',True).json['total'],0)
  self.assertEqual(self.get(path+'&status=pending',True).json['total'],1)

 def test_owner_filter_is_admin_only_and_effective(self):
  self.assertEqual(self.get('/api/requests?owner=1').status_code,403)
  data=self.get('/api/requests?scope=all&owner='+str(self.member_id),True).json
  self.assertEqual([v['id'] for v in data['items']],[self.member_request]);self.assertEqual(data['items'][0]['owner'],'Member')
  self.assertEqual(len(data['requesters']),2)
 def test_automatic_browser_language_is_returned_and_saved_per_account(self):
  data=self.member.get('/api/preferences',base_url='https://gather.test',headers={'Accept-Language':'fr-CA,en;q=0.8'}).json
  self.assertEqual(data['requestLanguage']['language'],'fr');self.assertEqual(self.get('/api/preferences',True).json['requestLanguage']['language'],'en')
 def test_manhwa_hidden_below_thirteen_and_reviewed_at_thirteen(self):
  p=ContentPolicies(self.db);p.save(self.member_id,{'age':12})
  self.assertNotIn('manhwa',self.get('/api/session').json['contentPolicy']['visibleKinds'])
  item={'kind':'webtoon','categories':['webtoon','manhwa'],'ref':'anilist:manhwa:1'}
  p.audience(item['ref'],0);self.assertFalse(p.permits(p.get(self.member_id),item))
  p.save(self.member_id,{'age':13});self.assertIn('manhwa',self.get('/api/session').json['contentPolicy']['visibleKinds']);self.assertTrue(p.permits(p.get(self.member_id),item))
 def test_pg_cap_without_age_also_hides_manhwa(self):
  p=ContentPolicies(self.db);p.save(self.member_id,{'movieRating':'PG'})
  self.assertNotIn('manhwa',p.get(self.member_id)['visibleKinds'])
 def test_pg13_without_age_never_exposes_adult_or_unreviewed_manhwa(self):
  p=ContentPolicies(self.db);p.save(self.member_id,{'movieRating':'PG-13','matureSources':True});policy=p.get(self.member_id)
  item={'kind':'manhwa','ref':'anilist:manhwa:42'}
  self.assertFalse(policy['matureSources']);self.assertFalse(p.permits(policy,item))
  p.audience(item['ref'],18);self.assertFalse(p.permits(policy,item))
  p.audience(item['ref'],13);self.assertTrue(p.permits(policy,item))
 def test_video_badges_recheck_file_presence_within_a_page(self):
  item={'kind':'movie','ref':'tmdb:movie:9'}
  file=Path(self.temp.name)/'sample.mp4'
  config=dict(engine={'existing_root':self.temp.name},existing_inventory={item['ref']:[file.name]})
  badges=Availability(config,self.db)
  for content,expected in [(b'',False),(b'fictional',True),(b'',False)]:
   file.write_bytes(content)
   self.assertEqual(badges.get(item,self.identity)['inLibrary'],expected)

 def test_inventory_checkmark_requires_a_real_file(self):
  root=Path(self.temp.name)/'library';root.mkdir();item=FakeCatalog().item
  config={'engine':{'existing_root':str(root)},'existing_inventory':{item['ref']:['missing.epub']}}
  self.assertFalse(Availability(config,self.db).get(item,self.identity)['inLibrary'])
  (root/'missing.epub').write_bytes(b'existing test file')
  self.assertEqual(Availability(config,self.db).get(item,self.identity),{'inLibrary':True,'availability':'available','requestedGlobally':True})
 def test_global_request_marker_has_no_requester_identity(self):
  data=self.get('/api/search?q=book').json['items'][0]
  self.assertTrue(data['requestedGlobally']);self.assertNotIn('owner',data);self.assertNotIn('owner_id',data)
  stored=json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(self.identity,)).fetchone()[0]);self.assertNotIn('requestedGlobally',stored)
 def test_shared_feed_exposes_status_but_not_other_request_ids(self):
  with self.db:self.db.execute('DELETE FROM request WHERE id=?',(self.member_request,))
  data=self.get('/api/requests/shared').json
  self.assertEqual(len(data['items']),1);row=data['items'][0]
  self.assertIsNone(row['id']);self.assertFalse(row['canManage']);self.assertTrue(row['requestedGlobally'])
  for key in ('owner','owner_id','requesters','username','email'):self.assertNotIn(key,row)
  details=self.get('/api/catalog/'+str(self.identity)).json
  self.assertFalse(details['requested']);self.assertIsNone(details['requestId']);self.assertIsNone(details['requestSummary'])
 def test_shared_feed_keeps_own_manageable_request(self):
  row=self.get('/api/requests/shared').json['items'][0]
  self.assertTrue(row['canManage']);self.assertEqual(row['id'],self.member_request)
 def test_shared_status_does_not_bypass_age_controls(self):
  ContentPolicies(self.db).save(self.member_id,{'age':12})
  self.assertEqual(self.get('/api/requests/shared').json['items'],[])
 def test_shared_page_counts_exclude_titles_hidden_by_content_policy(self):
  ContentPolicies(self.db).save(self.member_id,{'age':12})
  data=self.get('/api/requests/shared?page=1').json
  self.assertEqual((data['total'],data['totalPages'],data['items']),(0,1,[]))
 def test_source_offer_requires_signin_and_is_available_to_members(self):
  source=Path(self.temp.name)/'source-offer.tar.gz';source.write_bytes(b'Fictional source archive')
  with patch('storiesonhand_web.app.ROOT',Path(self.temp.name)/'storiesonhand_web'):
   self.assertEqual(self.app.test_client().get('/api/source',base_url='https://gather.test').status_code,401)
   for admin in (False,True):
    response=self.get('/api/source',admin);self.assertEqual(response.status_code,200);self.assertEqual(response.data,b'Fictional source archive');response.close()

 def test_discovery_and_detail_separate_viewer_from_household(self):
  with self.db:self.db.execute('DELETE FROM request WHERE id=?',(self.member_request,))
  for admin in (True,False,True):
   for path in ('/api/search?q=book','/api/discover?kind=book','/api/catalog/'+str(self.identity)):
    data=self.get(path,admin).json
    card=data['item'] if 'item' in data else data['items'][0]
    self.assertTrue(card['requestedGlobally'])
    self.assertIs(card.get('requestedByYou'),admin)
  self.assertNotIn('requestedByYou',json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(self.identity,)).fetchone()[0]))

 def test_library_admin_scope_does_not_claim_another_viewers_movie(self):
  item=dict(kind='movie',provider='tmdb',providerId='93',ref='tmdb:movie:93',title='A Movie',destination='Movies')
  library=Library(self.db)
  identity=library.catalog(kind='movie',provider='tmdb',provider_id='93',title=item['title'],metadata=item)
  library.request(Principal(self.member_id,True),identity)
  card=self.get('/api/library?scope=all&kind=movie',True).json['items'][0]
  self.assertIs(card['requestedByYou'],False)
