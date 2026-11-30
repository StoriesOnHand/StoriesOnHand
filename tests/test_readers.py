from pathlib import Path
import json,sqlite3,tempfile,unittest
from storiesonhand_web.readers import public_readers,reading_targets
from storiesonhand_web.inventory import LibraryInventory
import test_request_visibility as fixture


class ReaderLinksTests(unittest.TestCase):
 def test_only_public_credential_free_reader_addresses_are_exposed(self):
  config={'services':{'kavita':{'url':'http://reader.example.invalid','public_url':'https://reader.example.invalid/','api_key':'private fixture'},'grimmory':{'url':'http://reader.example.invalid','public_url':'https://user:private@example.invalid'},'audiobookshelf':{'url':'http://reader.example.invalid','public_url':'https://example.invalid/?token=private'}}}
  self.assertEqual(public_readers(config),[{'provider':'kavita','name':'Kavita','url':'https://reader.example.invalid'}])
  for url in ('javascript:alert(1)','https://example.invalid/#private','https://example.invalid/\npath','https://example.invalid:invalid'):
   self.assertEqual(public_readers({'services':{'kavita':{'public_url':url}}}),[])
  self.assertEqual(public_readers({'services':{'kavita':{'public_url':'https://reader.example.invalid'}}}),[])

 def test_chapters_are_ordered_and_missing_files_or_untrusted_reader_ids_are_ignored(self):
  with tempfile.TemporaryDirectory() as folder:
   root=Path(folder);path=root/'chapter.cbz';path.write_bytes(b'fixture')
   config={'data_dir':folder,'engine':{'library_root':folder},'services':{'grimmory':{'url':'http://reader.example.invalid','public_url':'https://books.example.invalid'}}}
   inventory=LibraryInventory(config);item={'ref':'fixture:webtoon:1','kind':'webtoon','title':'Sample series'}
   def row(identity,position,paths=None):return {'kind':'webtoon','title':item['title'],'refs':[item['ref']],'paths':paths or [str(path)],'reader':{'provider':'grimmory','bookId':identity,'position':position}}
   inventory.index={item['ref']:[row(2,2),row(1,1),row(3,3,[str(root/'missing.cbz')]),row('4',4),row(-1,5)]}
   targets=reading_targets(config,inventory,item)
   self.assertEqual([r['label'] for r in targets],['Chapter 1','Chapter 2'])
   self.assertEqual(targets[0]['url'],'https://books.example.invalid/cbx-reader/book/1')
   self.assertNotIn(str(root),json.dumps(targets));self.assertEqual(reading_targets(config,inventory,dict(item,kind='movie')),[])
   path.unlink();self.assertEqual(reading_targets(config,inventory,item),[])

 def test_manifest_retains_only_valid_reader_identifiers_and_finite_positions(self):
  with tempfile.TemporaryDirectory() as folder:
   root=Path(folder);path=root/'book.epub';path.write_bytes(b'fixture');manifest=root/'manifest.json'
   config={'data_dir':folder,'engine':{'library_root':folder},'library_inventory':{'manifest_file':str(manifest)}}
   manifest.write_text(json.dumps([{'kind':'book','paths':[str(path)],'reader':{'provider':'grimmory','bookId':7,'position':float('nan'),'url':'https://private.invalid/?token=private','owner':'private'}}]))
   metadata=LibraryInventory(config).manifest()[0][1]['reader']
   self.assertEqual(metadata,{'provider':'grimmory','bookId':7,'title':'','position':None})


class ReaderAccessTests(unittest.TestCase):
 setUp=fixture.VisibilityTests.setUp
 tearDown=fixture.VisibilityTests.tearDown
 get=fixture.VisibilityTests.get

 def test_reader_endpoint_requires_login_and_respects_administrator_title_blocks(self):
  url=f'/api/catalog/{self.identity}/readers'
  self.assertEqual(self.app.test_client().get(url,base_url='https://gather.test').status_code,401)
  self.assertEqual(self.get(url).json,{'items':[],'libraries':[]})
  self.admin.post(f'/api/admin/catalog/{self.identity}/block',json={'enabled':True},base_url='https://gather.test',headers={'X-CSRF-Token':'fixture'})
  self.assertEqual(self.get(url).status_code,403)

 def test_no_public_signup_route_is_available(self):
  client=self.app.test_client()
  for route in ('/api/signup','/api/register','/api/auth/register'):
   self.assertNotIn(client.post(route,json={},base_url='https://gather.test').status_code,(200,201))
  self.assertEqual(self.db.execute('SELECT count(*) FROM gather_user').fetchone()[0],2)

