from pathlib import Path
from contextlib import closing
from zipfile import ZipFile
import json,secrets,sqlite3,tempfile,unittest,tarfile,importlib.util
from unittest.mock import patch
from storiesonhand_web.inventory import LibraryInventory,bibliographic
from storiesonhand_web.bootstrap import settings
from storiesonhand_web.app import create_app

class InventoryTests(unittest.TestCase):
 def setUp(self):
  self.temp=tempfile.TemporaryDirectory();self.root=Path(self.temp.name);self.library=self.root/'library';(self.library/'video').mkdir(parents=True)
  self.config={'public_url':'https://app.example.invalid','data_dir':self.temp.name,'engine':{'library_root':str(self.library)},'library_inventory':{'path_mappings':{'jellyfin':{'/media':str(self.library/'video')}},'reading_roots':[]}}
  self.inventory=LibraryInventory(self.config)
 def tearDown(self):self.temp.cleanup()
 def test_live_video_file_requires_an_approved_root(self):
  from storiesonhand_web.availability import live_video_file
  existing=self.root/'existing'
  existing.mkdir()
  file=self.library/'video'/'fixture.mp4'
  outside=self.root/'outside.mp4'
  for sample in (file,outside):sample.write_bytes(b'fictional')
  self.assertTrue(live_video_file(existing,self.library,str(file)))
  self.assertTrue(live_video_file(existing,self.library,'video/fixture.mp4'))
  self.assertFalse(live_video_file(existing,self.library,str(outside)))
  self.assertFalse(live_video_file(existing,self.library,'../outside.mp4'))

 def test_episode_lookup_refreshes_without_caching_file_or_access_results(self):
  from storiesonhand_web.availability import Availability,episode_keys
  item=dict(title='Fictional',kind='tv',ref='tmdb:tv:1',seasonList=[dict(number=1,episodeCount=2)])
  files=[self.library/'video'/f'episode{i}.mp4' for i in (1,2)]
  with closing(self.inventory.connection()) as db:
   db.execute('CREATE TABLE request(catalog_id INTEGER)')
   for i,file in enumerate(files,1):
    file.write_bytes(b'fictional')
    payload=dict(kind='tv',refs=[item['ref']+f':s01e{i:02}'],paths=[str(file)])
    with db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('fixture',str(i),json.dumps(payload)))
    self.inventory.reload()
    with patch('storiesonhand_web.availability.episode_keys',wraps=episode_keys) as build:
     status=Availability(self.config,db,self.inventory)
     self.assertTrue(all(not c.args[0] for c in build.call_args_list))
    self.assertEqual(status.get(item,1)['availability'],'partial' if i==1 else 'available')
   files[0].write_bytes(b'')
   self.assertEqual(status.get(item,1)['availability'],'partial')
   with db:db.execute("DELETE FROM inventory_item WHERE identity='2'")
   self.inventory.reload()
   self.assertEqual(Availability(self.config,db,self.inventory).get(item,1)['availability'],'missing')

 def test_multi_episode_path_is_checked_once_per_title_and_never_reused_later(self):
  from storiesonhand_web.availability import Availability,live_video_file
  item=dict(title='Paired',kind='tv',ref='tmdb:tv:12',seasonList=[dict(number=1,episodeCount=2)])
  file=self.library/'video'/'paired.mkv'
  file.write_bytes(b'fictional')
  with closing(self.inventory.connection()) as db:
   db.execute('CREATE TABLE request(catalog_id INTEGER)')
   payload=dict(kind='tv',refs=['tmdb:tv:12:s01e01','tmdb:tv:12:s01e02'],paths=[str(file)])
   with db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('fixture','paired',json.dumps(payload)))
   self.inventory.reload()
   status=Availability(self.config,db,self.inventory)
   with patch('storiesonhand_web.availability.live_video_file',wraps=live_video_file) as probe:
    self.assertEqual(status.get(item,12)['availability'],'available')
    self.assertEqual(probe.call_count,1)
    file.write_bytes(b'')
    self.assertEqual(status.get(item,12)['availability'],'missing')
    self.assertEqual(probe.call_count,2)

 def test_shared_episode_checks_are_scoped_by_root_manifest_and_lookup(self):
  from storiesonhand_web.availability import Availability,video_file
  existing=self.root/'existing'
  existing.mkdir()
  self.config['engine']['existing_root']=str(existing)
  name='fixture.mkv'
  sample=self.library/name
  sample.write_bytes(b'fictional')
  self.config['existing_inventory']={'tmdb:tv:1:s01e01':[name],'tmdb:tv:1:s01e02':[name]}
  item=dict(kind='tv',ref='tmdb:tv:1')
  with closing(self.inventory.connection()) as db:
   db.execute('CREATE TABLE request(catalog_id INTEGER)')
   status=Availability(self.config,db)
   manifest=json.dumps(dict(root='library',files=[name]))
   status.native[1]=[('s02e01','available',manifest),('s02e02','available',manifest),
                     ('s03e01','available',json.dumps(dict(existing=True,files=[name]))),
                     ('s04e01','monitoring',manifest)]
   with patch('storiesonhand_web.availability.video_file',wraps=video_file) as probe:
    self.assertEqual(status.video_units(item,1),{'s02e01','s02e02'})
    self.assertEqual(probe.call_count,3)
    sample.write_bytes(b'')
    (existing/name).write_bytes(b'fictional')
    self.assertEqual(status.video_units(item,1),{'s01e01','s01e02','s03e01'})
    self.assertEqual(probe.call_count,6)

 def test_job_history_loads_only_selected_titles_and_keeps_import_rules(self):
  from storiesonhand_web.availability import Availability
  with closing(sqlite3.connect(':memory:')) as db:
   db.executescript('''
   CREATE TABLE request(catalog_id INTEGER);
   CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT);
   CREATE TABLE acquisition_job(catalog_id INTEGER,unit_key TEXT,state TEXT,imported TEXT,detached INTEGER);
   INSERT INTO catalog VALUES(1,'tv'),(2,'movie');
   INSERT INTO request VALUES(2);
   INSERT INTO acquisition_job VALUES(1,'s01e01','available','first',1),
     (1,'s01e02','monitoring',NULL,1),(1,'season-pack:1','available','pack',0),
     (2,'title','available','other',0);
   ''')
   a=Availability(self.config,db)
   self.assertEqual(a.native,{})
   self.assertEqual(a.requested,{2})
   self.assertEqual(a.job_ids,{1,2})
   self.assertEqual(a.native_rows(1),[('s01e01','available','first')])
   self.assertNotIn(2,a.native)
   self.assertIs(a.native_rows(1),a.native_rows(1))
   self.assertEqual(Availability(self.config,db).native,{})

 def test_path_mapping_requires_a_real_file_inside_approved_mount(self):
  path=self.library/'video/film.mkv';path.write_bytes(b'fixture')
  self.assertEqual(self.inventory.local_path('jellyfin','/media/film.mkv'),str(path))
  self.assertIsNone(self.inventory.local_path('jellyfin','/media/missing.mkv'))
  self.assertIsNone(self.inventory.local_path('jellyfin','/media/../../outside.mkv'))
 def test_provider_ids_and_episode_paths_match_without_title_guessing(self):
  movie=self.library/'video/film.mkv';movie.write_bytes(b'fixture');series=self.library/'video/Series';series.mkdir();episode=series/'Series.S01E02.mkv';episode.write_bytes(b'fixture')
  self.config.update(media_providers={'jellyfin':{'url':'https://server.example.invalid'}},user_directory={'jellyfin':{'api_key':secrets.token_urlsafe(20)}})
  parents=[{'Id':'m','Type':'Movie','Path':'/media/film.mkv','ProviderIds':{'Tmdb':'12'}},{'Id':'s','Type':'Series','Path':'/media/Series','ProviderIds':{'Tmdb':'34'}}]
  episodes=[{'Id':'e','Path':'/media/Series/Series.S01E02.mkv','ProviderIds':{}}]
  class Response:
   status_code=200;content=b'fixture'
   def __init__(self,items):self.items=items
   def json(self):return {'Items':self.items,'TotalRecordCount':len(self.items)}
  with patch('storiesonhand_web.inventory.requests.get',side_effect=[Response(parents),Response(episodes)]):rows=self.inventory.media('jellyfin')
  self.assertEqual(len(rows),2);self.assertIn('tmdb:movie:12',rows[0][1]['refs']);self.assertIn('tmdb:anime:34:s01e02',rows[1][1]['refs'])
 def test_unreadable_reading_subfolder_preserves_only_its_snapshot(self):
  import os
  books=self.library/'Reading'
  locked=books/'Locked'
  locked.mkdir(parents=True)
  new=books/'New.cbz'
  with ZipFile(new,'w') as archive:archive.writestr('ComicInfo.xml','<ComicInfo><Title>New fixture</Title></ComicInfo>')
  self.config['library_inventory'].update(path_mappings={},reading_roots=[{'kind':'comic','path':str(books)}])
  unavailable=locked/'Unavailable.cbz'
  deleted=books/'Deleted.cbz'
  with closing(self.inventory.connection()) as db,db:
   for path in (unavailable,deleted):
    report={'kind':'comic','title':path.stem,'authors':[],'paths':[str(path)],'refs':[]}
    db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('reading',str(path),json.dumps(report)))
  original=os.scandir
  def scandir(path):
   if Path(path)==locked:raise PermissionError('Fictional permission error')
   return original(path)
  with patch('storiesonhand_web.inventory.os.scandir',side_effect=scandir):self.assertTrue(self.inventory.sync())
  with closing(self.inventory.connection()) as db:
   self.assertEqual({row[0] for row in db.execute("SELECT identity FROM inventory_item WHERE source='reading'")},{str(new),str(unavailable)})
   self.assertEqual(db.execute("SELECT ok,count FROM inventory_status WHERE source='reading'").fetchone(),(0,2))
   self.assertIsNotNone(db.execute("SELECT 1 FROM diagnostic_problem WHERE code='inventory.reading_partial'").fetchone())
  self.assertTrue(self.inventory.sync())
  with closing(self.inventory.connection()) as db:
   self.assertEqual(db.execute("SELECT identity FROM inventory_item WHERE source='reading'").fetchall(),[(str(new),)])
   self.assertEqual(db.execute("SELECT ok,count FROM inventory_status WHERE source='reading'").fetchone(),(1,1))

 def test_unused_legacy_manifest_only_skipped_after_successful_media_sync(self):
  self.config['library_inventory']['manifest_file']='/config/library-manifest.json'
  with patch.object(self.inventory,'media',return_value=[]),closing(sqlite3.connect(self.inventory.database)) as db:
   self.inventory.sync()
   self.assertIsNone(db.execute("SELECT ok FROM inventory_status WHERE source='manifest'").fetchone())
   with db:db.execute("INSERT INTO inventory_status VALUES('manifest',1,'earlier',0)")
   for _ in range(2):
    self.inventory.sync()
    self.assertEqual(db.execute("SELECT ok FROM inventory_status WHERE source='manifest'").fetchone(),(0,))
 def test_failed_refresh_retains_previous_snapshot_without_diagnostics(self):
  with closing(sqlite3.connect(self.inventory.database)) as db,db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('jellyfin','old',json.dumps({'kind':'movie','refs':['tmdb:movie:1'],'paths':[]})))
  with patch.object(self.inventory,'media',side_effect=ValueError('Private diagnostic')):self.inventory.sync()
  with closing(sqlite3.connect(self.inventory.database)) as db,db:
   self.assertEqual(db.execute('SELECT count(*) FROM inventory_item').fetchone()[0],1);self.assertEqual(db.execute('SELECT ok FROM inventory_status').fetchone()[0],0)
 def test_episode_directory_fallback_uses_server_case_rules_and_requires_one_series(self):
  self.config.update(media_providers={'emby':{'url':'https://server.example.invalid'}},user_directory={'emby':{'api_key':'fictional'}})
  roots=['/media/Alpha','/media/Alpha/Nested','/media/Twins','/media/Twins',r'V:\Series\Pilot']
  parents=[{'Id':str(i),'Type':'Series','Path':root,'ProviderIds':{'Tmdb':str(i+10)}} for i,root in enumerate(roots)]
  paths=['/media/alpha/ep.mkv','/media/Alpha/Nested/ep.mkv','/media/Twins/ep.mkv',r'v:\SERIES\pilot\season 1\ep.mkv','/media/Alpha/Season 01/ep.mkv']
  episodes=[{'Id':str(i),'Path':path,'IndexNumber':1,'ParentIndexNumber':1} for i,path in enumerate(paths)]
  class Page:
   status_code=200;content=b'fixture'
   def __init__(self,items):self.items=items
   def json(self):return {'Items':self.items,'TotalRecordCount':len(self.items)}
  with patch('storiesonhand_web.inventory.requests.get',side_effect=[Page(parents),Page(episodes)]),patch.object(self.inventory,'local_path',side_effect=lambda provider,path:path):
   rows=self.inventory.media('emby')
  self.assertEqual([r[0] for r in rows],['3','4'])
  self.assertIn('tmdb:tv:14:s01e01',rows[0][1]['refs'])
  self.assertIn('tmdb:tv:10:s01e01',rows[1][1]['refs'])
 def test_overlapping_inventory_matches_stat_each_path_once_per_lookup(self):
  path=self.library/'fictional.cbz';path.touch()
  self.inventory.index={'fictional':[{'paths':[str(path),str(path)]},{'paths':[str(path)]}]}
  item={'ref':'fictional','kind':'manga','title':'Fictional'}
  with patch.object(Path,'is_file',autospec=True,side_effect=Path.is_file) as check:
   self.assertEqual(self.inventory.matches(item),[str(path)])
   self.assertEqual(check.call_count,1)
   path.unlink()
   self.assertEqual(self.inventory.matches(item),[])
   self.assertEqual(check.call_count,2)
 def test_manifest_rejects_outside_files_and_discards_owner_fields(self):
  inside=self.library/'book.epub';inside.write_bytes(b'fixture');outside=self.root/'outside.epub';outside.write_bytes(b'fixture')
  manifest=self.root/'manifest.json';self.config['library_inventory']['manifest_file']=str(manifest)
  manifest.write_text(json.dumps([{'kind':'book','title':'Sample','authors':['Example Author'],'owner':'Private user','paths':[str(inside),str(outside)]}]),encoding='utf-8')
  rows=self.inventory.manifest();self.assertEqual(rows[0][1]['paths'],[str(inside)]);self.assertNotIn('owner',rows[0][1])
 def test_reading_match_requires_isbn_or_title_and_author(self):
  p=self.library/'sample.epub';p.write_bytes(b'fixture')
  entry={'kind':'book','title':'Sample Book','authors':['Example Author'],'isbn':['9780000000002'],'refs':[],'paths':[str(p)]}
  with closing(sqlite3.connect(self.inventory.database)) as db,db:db.execute('INSERT INTO inventory_item VALUES(?,?,?)',('reading','1',json.dumps(entry)))
  self.inventory.reload();base={'ref':'hardcover:book:1','kind':'book','title':'Sample Book','authors':['Different Author']}
  self.assertFalse(self.inventory.matches(base));self.assertEqual(self.inventory.matches(dict(base,authors=['Example Author'])),[str(p)])
  self.assertEqual(self.inventory.matches(dict(base,title='Another edition',isbn=['9780000000002'])),[str(p)])
  p.unlink();self.assertFalse(self.inventory.matches(dict(base,isbn=['9780000000002'])))
 def test_epub_series_metadata_is_used_for_illustrated_series(self):
  p=self.library/'volume.epub'
  with ZipFile(p,'w') as z:
   z.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
   z.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Sample Series, Vol. 1</dc:title><dc:creator>Example Author</dc:creator><meta name="calibre:series" content="Sample Series"/></metadata></package>')
  self.assertEqual(bibliographic(p,'manga')['title'],'Sample Series')
 def test_registered_reading_folder_is_scanned_automatically(self):
  category=self.library/'Books';category.mkdir();book=category/'sample.epub'
  with ZipFile(book,'w') as archive:
   archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
   archive.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>A Fixture Book</dc:title><dc:creator>A Fixture Author</dc:creator></metadata></package>')
  original=book.read_bytes()
  with closing(sqlite3.connect(self.inventory.database)) as db,db:
   db.execute('CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT,profile_id INTEGER)')
   db.execute('INSERT INTO library_folder VALUES(1,?,?,?,NULL)',('Books',str(category),'book'))
  self.assertTrue(self.inventory.sync());self.assertEqual(book.read_bytes(),original)
  with closing(sqlite3.connect(self.inventory.database)) as db:
   rows=db.execute("SELECT payload FROM inventory_item WHERE source='reading'").fetchall()
  self.assertEqual(len(rows),1);self.assertEqual(json.loads(rows[0][0])['title'],'A Fixture Book')

 def test_registered_existing_read_only_parent_is_scanned_without_import_permission(self):
  source=self.root/'existing';category=source/'Books';category.mkdir(parents=True);book=category/'fictional.epub'
  with ZipFile(book,'w') as archive:
   archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
   archive.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Fictional Read Only Book</dc:title></metadata></package>')
  self.config['engine'].update(existing_root=str(source),import_mode='isolated',library_write_roots=[])
  original=book.read_bytes()
  with closing(sqlite3.connect(self.inventory.database)) as db,db:
   db.execute('CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT,profile_id INTEGER)')
   db.execute('INSERT INTO library_folder VALUES(1,?,?,?,NULL)',('Books',str(category),'book'))
  rows=self.inventory.books();self.assertEqual(len(rows),1);self.assertEqual(rows[0][1]['title'],'Fictional Read Only Book')
  self.assertEqual(book.read_bytes(),original);self.assertEqual(self.config['engine']['library_write_roots'],[])

class BootstrapTests(unittest.TestCase):
 def test_initializer_hashes_password_and_pauses_downloads(self):
  password=secrets.token_urlsafe(24);config=settings('owner',password,'http://localhost:18187')
  self.assertNotEqual(config['owner']['password_hash'],password);self.assertNotIn(password,json.dumps(config));self.assertTrue(config['engine']['configured']);self.assertEqual(config['download_clients'],{})
 def test_initializer_rejects_remote_plain_http_and_secret_bearing_urls(self):
  for url in ('http://host.example.invalid','https://user:pass@example.invalid','https://example.invalid/?key=value'):
   with self.assertRaises(ValueError):settings('owner',secrets.token_urlsafe(24),url)
 def test_loopback_http_cookie_is_local_only(self):
  with tempfile.TemporaryDirectory() as folder:
   config=settings('owner',secrets.token_urlsafe(24),'http://localhost:18187');config['data_dir']=folder;config['library_inventory']['enabled']=False;config['engine']['configured']=False
   self.assertFalse(create_app(config).config['SESSION_COOKIE_SECURE'])
   config['public_url']='https://app.example.invalid';self.assertTrue(create_app(config).config['SESSION_COOKIE_SECURE'])
 def test_bootstrap_refuses_existing_configuration(self):
  from storiesonhand_web.bootstrap import main
  with tempfile.TemporaryDirectory() as folder:
   p=Path(folder)/'settings.json';p.write_text('Existing settings',encoding='utf-8')
   with patch.dict('os.environ',{'STORIESONHAND_CONFIG':str(p)}),self.assertRaises(SystemExit):main()
   self.assertEqual(p.read_text(encoding='utf-8'),'Existing settings')
 def test_source_offer_excludes_runtime_git_keys_and_environment(self):
  source=Path(__file__).resolve().parents[1]/'scripts/package_source.py'
  spec=importlib.util.spec_from_file_location('source_packager',source);module=importlib.util.module_from_spec(spec);spec.loader.exec_module(module)
  with tempfile.TemporaryDirectory() as folder:
   root=Path(folder);module.ROOT=root
   for name in ('compose.build.yaml','storiesonhand_core/a.py','storiesonhand_web/app.py','scripts/start.py','tests/test_app.py','docs/example.md','runtime/settings.json','.env','private.key','.git/config'):
    p=root/name;p.parent.mkdir(parents=True,exist_ok=True);p.write_text('fictional sample',encoding='utf-8')
   out=root/'source.tar.gz';module.package(out)
   with tarfile.open(out) as archive:
    names=archive.getnames();self.assertEqual(len(names),6);self.assertIn('storiesonhand/compose.build.yaml',names)
    self.assertFalse(any(name.endswith(('.key','.env','.json')) or '/.git/' in name or '/runtime/' in name for name in names))
