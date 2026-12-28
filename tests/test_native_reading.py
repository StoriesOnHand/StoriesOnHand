"""Original fictional HTML/images only. No live chapter is fetched for testing."""
from contextlib import closing
from io import BytesIO
from pathlib import Path
from zipfile import ZipFile
import json,secrets,sqlite3,tempfile,unittest
from unittest.mock import patch,Mock,MagicMock
from storiesonhand_web.raster import Image
import test_web
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web.native_reading import NativeReading,Document,series_url,series_key
from storiesonhand_web.native_chapters import NativeChapters
from storiesonhand_web.services import ServiceError
from storiesonhand_web.engine import Engine

SERIES='https://www.webtoons.com/en/fantasy/fictional-story/list?title_no=123'
CHAPTER='https://www.webtoons.com/en/fantasy/fictional-story/example-chapter/viewer?title_no=123&episode_no=1'
TITLE='<meta property="og:title" content="Fictional Story"><meta property="og:url" content="'+SERIES+'"><meta property="og:description" content="A fictional series used only for tests.">'
LIST='<ul class="detail_list"><li class="_episodeItem"><a class="detail_list_link" href="'+CHAPTER+'"><span class="subj">Example chapter</span></a></li></ul>'


def picture(format='PNG'):
    output=BytesIO()
    with Image.new('RGB',(100,300),'#84a8d0') as image:image.save(output,format=format)
    return output.getvalue()


class NativeReadingTests(unittest.TestCase):
    def setUp(self):self.reader=NativeReading({'native_reading_sources':['webtoon','toonily']})

    def test_canonical_urls_exclude_arbitrary_hosts_credentials_and_changed_parent(self):
        self.assertEqual(series_url(CHAPTER),('webtoon',SERIES))
        self.assertEqual(series_url('https://toonily.com/serie/fictional/chapter-2.5/'),('toonily','https://toonily.com/serie/fictional/'))
        for value in ('https://127.0.0.1/serie/example/','https://toonily.com.evil.invalid/serie/example/','https://user:pass@toonily.com/serie/example/','http://toonily.com/serie/example/','https://www.webtoons.com/en/fantasy/x/list?title_no=1&title_no=2'):
            with self.assertRaises(ServiceError):series_url(value)
        with self.assertRaises(ServiceError):self.reader.chapter_identity('webtoon',SERIES,CHAPTER.replace('title_no=123','title_no=321'))

    def test_mature_grant_before_any_source_request_and_canonical_series_check(self):
        with patch.object(self.reader,'fetch',return_value=TITLE) as fetch:
            with self.assertRaises(PermissionError):self.reader.resolve('https://toonily.com/serie/fictional/')
            fetch.assert_not_called()
            item=self.reader.resolve(SERIES);self.assertEqual(item['nativeSource']['key'],series_key('webtoon',SERIES))
        with patch.object(self.reader,'fetch',return_value=TITLE.replace('title_no=123','title_no=321')):
            with self.assertRaises(ServiceError):self.reader.resolve(SERIES)

    def test_source_search_ignores_advertisements_and_footer_recommendations(self):
        html='<ul class="webtoon_list"><li><a class="link _card_item" href="'+SERIES+'"><span class="subj">Fictional Story</span></a></li></ul><a href="'+SERIES.replace('123','124')+'">Fictional Story ad</a>'
        with patch.object(self.reader,'fetch',return_value=html):
            items=self.reader.search('fictional st','webtoon');self.assertEqual(len(items),1);self.assertEqual(items[0]['title'],'Fictional Story')
            self.assertEqual(self.reader.search('unrelated','webtoon'),[])

    def test_chapter_pagination_and_identity_are_bound_to_series(self):
        item={'nativeSource':{'source':'webtoon','url':SERIES,'key':series_key('webtoon',SERIES)}}
        with patch.object(self.reader,'fetch',return_value=LIST+'<a class="pg_page" href="'+SERIES+'&page=2">2</a>'):
            result=self.reader.chapters(item);self.assertTrue(result['hasMore']);self.assertEqual(result['items'][0]['number'],1)
        with patch.object(self.reader,'fetch',return_value=LIST.replace('title_no=123','title_no=999')):
            with self.assertRaises(ServiceError):self.reader.chapters(item)

    def test_paywall_and_unapproved_images_fail_without_publishing_partial_chapter(self):
        chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER)
        for html in ('<div class="episode_paywall">Restricted</div>','<div id="_imageList"><img data-url="https://private.invalid/a.png"></div>','<div>No pages</div>'):
            with patch.object(self.reader,'fetch',return_value=html),self.assertRaises(ServiceError):self.reader.images(chapter)
        with patch.object(self.reader,'fetch',return_value='<div id="_imageList"><img data-url="https://webtoon-phinf.pstatic.net/fictional.jpg"></div>'):
            self.assertEqual(len(self.reader.images(chapter)),1)

    def test_http_access_denial_and_redirects_are_not_bypassed(self):
        for response in (MagicMock(status_code=403),MagicMock(status_code=302,headers={'Location':'https://127.0.0.1/file'})):
            response.__enter__.return_value=response
            with patch('storiesonhand_web.native_reading.requests.get',return_value=response) as get,self.assertRaises(ServiceError):self.reader.fetch(SERIES,['www.webtoons.com'])
            self.assertFalse(get.call_args.kwargs['allow_redirects']);self.assertNotIn('Cookie',get.call_args.kwargs['headers'])

    def test_toonily_preference_is_explicit_per_request_and_never_sent_to_other_origins(self):
        response=MagicMock(status_code=200);response.__enter__.return_value=response;response.iter_content.side_effect=lambda size:iter([b'fictional'])
        for url,hosts,grant,expected in [('https://toonily.com/search/example/',['toonily.com'],True,'toonily-mature=1'),('https://toonily.com/search/example/',['toonily.com'],False,None),('https://www.webtoons.com/en/',['www.webtoons.com'],True,None),('https://data.tnlycdn.com/example.jpg',['data.tnlycdn.com'],True,None)]:
            with patch('storiesonhand_web.native_reading.requests.get',return_value=response) as get:self.reader.fetch(url,hosts,allow_mature=grant)
            self.assertEqual(get.call_args.kwargs['headers'].get('Cookie'),expected)

    def test_webtoon_search_preserves_non_latin_queries(self):
        from urllib.parse import parse_qs,urlsplit
        with patch.object(self.reader,'fetch',return_value='<div>No matches</div>') as fetch:
            self.assertEqual(self.reader.search('\uacf5\ubd80','webtoon'),[])
        self.assertEqual(parse_qs(urlsplit(fetch.call_args.args[0]).query)['keyword'],['\uacf5\ubd80'])

    def test_toonily_search_and_public_ajax_chapter_list_keep_the_user_grant(self):
        url='https://toonily.com/serie/fictional/';binding={'source':'toonily','url':url,'key':series_key('toonily',url)}
        html='<div class="page-item-detail"><div class="post-title"><a href="'+url+'">Fictional Story</a></div></div>'
        with patch.object(self.reader,'fetch',return_value=html) as fetch:
            self.assertEqual(len(self.reader.search('Fictional Story','toonily',True)),1);self.assertEqual(fetch.call_args.args[0],'https://toonily.com/search/fictional-story/');self.assertTrue(fetch.call_args.kwargs['allow_mature'])
        chapters='<ul><li class="wp-manga-chapter"><a href="'+url+'chapter-1/">Chapter one</a></li></ul>'
        with patch.object(self.reader,'fetch',side_effect=['<div>Public list loads separately</div>',chapters]) as fetch:
            result=self.reader.chapters({'nativeSource':binding},1,True);self.assertEqual(len(result['items']),1)
            self.assertEqual(fetch.call_args.args[0],url+'ajax/chapters/');self.assertTrue(fetch.call_args.kwargs['post']);self.assertTrue(fetch.call_args.kwargs['allow_mature'])
        with patch.object(self.reader,'fetch') as fetch,self.assertRaises(PermissionError):self.reader.chapters({'nativeSource':binding},1,False)
        fetch.assert_not_called()

    def test_archive_uses_jpeg_and_chapter_metadata_with_preserved_original_jpeg(self):
        chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER);jpeg=picture('JPEG')
        reader=Mock();reader.fetch.side_effect=[jpeg,picture()]
        with tempfile.TemporaryDirectory() as directory:
            file=Path(directory)/'chapter.cbz';NativeChapters.archive(reader,chapter,['a','b'],file,{'title':'Fictional Story'},lambda:False,lambda n:None)
            with ZipFile(file) as archive:
                self.assertEqual(archive.read('00001.jpg'),jpeg)
                with Image.open(BytesIO(archive.read('00002.jpg'))) as image:self.assertEqual(image.format,'JPEG')
                self.assertIn(b'<Series>Fictional Story</Series>',archive.read('ComicInfo.xml'))

    def test_mature_metadata_is_hidden_even_through_direct_catalog_links(self):
        with closing(sqlite3.connect(':memory:')) as db:
            Library(db);policies=ContentPolicies(db);policy=policies.get(2)
            item={'kind':'manhwa','ref':'native-reading:manhwa:fictional','requiresMature':True}
            self.assertFalse(policies.permits(policy,item));policy['matureSources']=True;self.assertTrue(policies.permits(policy,item))

    def test_restriction_metadata_is_not_itself_a_source_access_grant(self):
        from storiesonhand_web.catalog import Catalog,CatalogUnavailable
        item={'provider':'native-reading','providerId':'fictional','kind':'manhwa','requiresMature':True,'nativeSource':{'source':'toonily','url':'https://toonily.com/serie/fictional/'}}
        with patch('storiesonhand_web.native_reading.NativeReading.resolve') as resolve:
            with self.assertRaises(CatalogUnavailable):Catalog({'native_reading_sources':['toonily']}).details(item)
            resolve.assert_not_called()

    def test_truncated_original_jpeg_is_rejected_before_manga_archive_publication(self):
        chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER);reader=Mock();reader.fetch.return_value=picture('JPEG')[:-30]
        with tempfile.TemporaryDirectory() as directory:
            file=Path(directory)/'chapter.cbz'
            with self.assertRaises(OSError):NativeChapters.archive(reader,chapter,['fictional'],file,{'title':'Fictional manga','kind':'manga'},lambda:False,lambda n:None)
            with ZipFile(file) as archive:self.assertNotIn('00001.jpg',archive.namelist())

    def test_native_download_publishes_one_validated_chapter_without_a_connector(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);library=root/'library';library.mkdir();db=sqlite3.connect(root/'gather.sqlite3');lib=Library(db);jobs=Jobs(db)
            with patch.object(self.reader,'fetch',return_value=TITLE):item=self.reader.resolve(SERIES)
            identity=lib.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
            request=lib.request(Principal(1,True),identity);chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER)
            unit={'key':'chapter:'+chapter['id'],'chapterId':chapter['id'],'name':'Example chapter','number':1,'_native':chapter}
            job=jobs.enqueue(request,identity,unit);engine=Engine({'data_dir':directory,'native_reading_sources':['webtoon'],'engine':{'test_library':str(library)}},None)
            with patch('storiesonhand_web.native_reading.NativeReading.images',return_value=['https://webtoon-phinf.pstatic.net/fictional.png']),patch('storiesonhand_web.native_reading.NativeReading.fetch',return_value=picture()),patch('shutil.disk_usage') as disk:
                disk.return_value.free=1024**4;engine.native_chapters.run(job)
            row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone();self.assertEqual(row['state'],'available',row['message'])
            files=list(library.rglob('*.cbz'));self.assertEqual(len(files),1)
            engine.validate_file(files[0],'comic');self.assertEqual(list((root/'native-chapters').iterdir()),[])
            with patch('storiesonhand_web.native_reading.NativeReading.fetch') as fetch:
                self.assertTrue(engine.native_chapters.existing(db,row,item));fetch.assert_not_called()
            db.close()

    def test_all_native_publishers_recover_an_interrupted_two_page_download(self):
        from test_mangadex import SERIES as manga_id, CH1 as chapter_id
        cases=(
            ('webtoon','webtoon',SERIES,CHAPTER,'https://webtoon-phinf.pstatic.net/'),
            ('toonily','manhwa','https://toonily.com/serie/fictional/',
             'https://toonily.com/serie/fictional/chapter-1/','https://data.tnlycdn.com/'),
            ('mangadex','manga','https://mangadex.org/title/'+manga_id,
             'https://mangadex.org/chapter/'+chapter_id,'https://abc123.def.mangadex.network/data/'+'a'*32+'/'),
        )
        first=picture('JPEG')
        with BytesIO() as buffer:
            with Image.new('RGB',(40,200),'maroon') as image:image.save(buffer,format='JPEG')
            second=buffer.getvalue()
        for source,kind,series,url,prefix in cases:
            with self.subTest(source=source),tempfile.TemporaryDirectory() as directory:
                root=Path(directory);library=root/'library';library.mkdir()
                config={'data_dir':directory,'native_reading_sources':[source],'engine':{'test_library':str(library)}}
                chapter=NativeReading.chapter_identity(source,series,url)
                chapter['number']=1.0
                key=series_key(source,series)
                item={'kind':kind,'title':'Fictional Source Test','provider':'native-reading',
                      'providerId':key,'ref':'native-reading:'+kind+':'+key,'requiresMature':source=='toonily',
                      'destination':{'webtoon':'Webtoons','manhwa':'Manhwa','manga':'Manga'}[kind],
                      'nativeSource':{'source':source,'key':key,'url':series}}
                with closing(sqlite3.connect(root/'gather.sqlite3')) as db:
                    db.row_factory=sqlite3.Row
                    lib=Library(db);jobs=Jobs(db)
                    cid=lib.catalog(kind=kind,provider='native-reading',provider_id=key,title=item['title'],metadata=item)
                    if source=='toonily':ContentPolicies(db).save(1,{'matureSources':True})
                    request=lib.request(Principal(1,True),cid)
                    job=jobs.enqueue(request,cid,{'key':'chapter:'+chapter['id'],'chapterId':chapter['id'],
                                                'name':'Fixture chapter','number':1.0,'_native':chapter})
                    interrupted=True
                    def transport(address,*_,**__):
                        if address==prefix+'1.jpg':return first
                        if address==prefix+'2.jpg':
                            if interrupted:raise ServiceError('Fictional interrupted transfer')
                            return second
                        if address==url:
                            return ('<div class="reading-content"><img src="'+prefix+'1.jpg">'
                                    '<img src="'+prefix+'2.jpg"></div>')
                        if address.startswith('https://api.mangadex.org/chapter/'+chapter_id+'?'):
                            return json.dumps({'result':'ok','data':{'id':chapter_id,
                                'attributes':{'chapter':'1','pages':2,'translatedLanguage':'en'},
                                'relationships':[{'id':manga_id,'type':'manga','attributes':{'contentRating':'safe'}}]}})
                        if address.startswith('https://api.mangadex.org/at-home/server/'+chapter_id+'?'):
                            return json.dumps({'result':'ok','baseUrl':'https://abc123.def.mangadex.network',
                                'chapter':{'hash':'a'*32,'data':['1.jpg','2.jpg']}})
                        raise AssertionError('Unexpected fixture URL')
                    with patch.object(NativeReading,'fetch',side_effect=transport) as fetch,patch('shutil.disk_usage') as disk:
                        disk.return_value.free=1024**4
                        Engine(config,None).native_chapters.run(job)
                        self.assertIn(prefix+'2.jpg',[call.args[0] for call in fetch.call_args_list])
                        self.assertEqual(db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'waiting')
                        self.assertEqual(list(library.rglob('*.cbz')),[])
                        self.assertEqual(list((root/'native-chapters').iterdir()),[])
                        interrupted=False
                        jobs.update(job,state='queued')
                        worker=Engine(config,None)
                        worker.native_chapters.run(job)
                        row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone()
                        self.assertEqual(row['state'],'available',row['message'])
                        [file]=list(library.rglob('*.cbz'))
                        with ZipFile(file) as archive:
                            if source=='mangadex':
                                self.assertEqual(archive.read('00001.jpg'),first)
                                self.assertEqual(archive.read('00002.jpg'),second)
                            else:
                                from hashlib import sha256
                                from storiesonhand_web import comic_pages
                                self.assertTrue(comic_pages.verify(file))
                                source_images=json.loads(archive.read(comic_pages.MARKER))['sourceImages']
                                for index,raw in enumerate((first,second)):
                                    with Image.open(BytesIO(raw)) as page:
                                        self.assertEqual(source_images[index]['sha256'],sha256(page.tobytes()).hexdigest())
                                self.assertEqual(len(source_images),2)
                        fetch.reset_mock()
                        self.assertTrue(worker.native_chapters.existing(db,row,item))
                        fetch.assert_not_called()
                    self.assertEqual(list((root/'native-chapters').iterdir()),[])

    def test_engine_expands_every_source_page_without_duplicate_children(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(Path(directory)/'gather.sqlite3');library=Library(db);jobs=Jobs(db)
            with patch.object(self.reader,'fetch',return_value=TITLE):item=self.reader.resolve(SERIES)
            identity=library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
            request=library.request(Principal(1,True),identity);job=jobs.enqueue(request,identity);engine=Engine({'data_dir':directory,'native_reading_sources':['webtoon'],'engine':{'test_library':directory}},None)
            chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER)
            row=dict(chapter,chapterNumber=1,name='Example',_mangaId=item['nativeSource']['key'],_native=chapter,_nativeHasMore=True)
            with patch.object(engine.services,'illustrated_chapters',side_effect=[[row],[dict(row,_nativeHasMore=False)]]) as chapters:
                for _ in range(2):engine.process(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone())
                self.assertEqual(chapters.call_args.args[0]['_nativePage'],2)
            self.assertEqual(db.execute("SELECT count(*) FROM acquisition_job WHERE unit_key<>'title'").fetchone()[0],1)
            self.assertEqual(db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'monitoring');db.close()

    def test_corrupt_existing_native_target_is_preserved_and_never_marked_ready(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(Path(directory)/'gather.sqlite3');library=Library(db);jobs=Jobs(db)
            with patch.object(self.reader,'fetch',return_value=TITLE):item=self.reader.resolve(SERIES)
            identity=library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
            request=library.request(Principal(1,True),identity);chapter=self.reader.chapter_identity('webtoon',SERIES,CHAPTER)
            unit={'key':'chapter:'+chapter['id'],'chapterId':chapter['id'],'name':'Example chapter','number':1,'_native':chapter};job=jobs.enqueue(request,identity,unit)
            root=Path(directory)/'library';root.mkdir();engine=Engine({'data_dir':directory,'native_reading_sources':['webtoon'],'engine':{'test_library':str(root)}},None)
            from storiesonhand_web.library_delivery import LibraryDelivery
            row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone();folder=LibraryDelivery(engine.config).destination(item,dict(row),chapter=True);folder.mkdir(parents=True)
            target=folder/('Chapter 000001 - '+chapter['id']+'.cbz');target.write_bytes(b'corrupt fictional file')
            with patch('storiesonhand_web.native_reading.NativeReading.fetch') as fetch:engine.native_chapters.run(job);fetch.assert_not_called()
            self.assertEqual(target.read_bytes(),b'corrupt fictional file');self.assertNotEqual(db.execute('SELECT state FROM acquisition_job WHERE id=?',(job,)).fetchone()[0],'available');db.close()

    def test_restart_scavenges_only_identified_private_staging_and_import_candidates(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);library=root/'library';library.mkdir();engine=Engine({'data_dir':directory,'engine':{'test_library':str(library)}},None)
            folder=root/'native-chapters'/('7-'+'a'*32);folder.mkdir(parents=True);(folder/'chapter.cbz').write_bytes(b'orphan')
            candidate=library/('.stories-chapter-7-'+'b'*32+'.cbz');candidate.write_bytes(b'orphan');paged=candidate.with_name(candidate.stem+'-pages.cbz');paged.write_bytes(b'orphan')
            (folder/'import-candidate.json').write_text(json.dumps({'candidate':str(candidate)}))
            unrelated=root/'native-chapters'/'keep';unrelated.mkdir();(unrelated/'chapter.cbz').write_bytes(b'keep')
            engine.native_chapters.recover_staging();self.assertFalse(folder.exists());self.assertFalse(candidate.exists());self.assertFalse(paged.exists());self.assertTrue((unrelated/'chapter.cbz').exists())

    def test_catalog_refresh_preserves_verified_native_source_binding(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            item={'kind':'webtoon','provider':'anilist','providerId':'123','title':'Fictional Story','ref':'anilist:webtoon:123','nativeSource':{'source':'webtoon','url':SERIES,'key':series_key('webtoon',SERIES)}}
            identity=library.catalog(kind='webtoon',provider='anilist',provider_id='123',title=item['title'],metadata=item)
            library.catalog(kind='webtoon',provider='anilist',provider_id='123',title=item['title'],metadata={k:v for k,v in item.items() if k!='nativeSource'})
            self.assertEqual(json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])['nativeSource'],item['nativeSource'])


class NativeReadingApiTests(unittest.TestCase):
    setUp=test_web.WebTests.setUp;tearDown=test_web.WebTests.tearDown;get=test_web.WebTests.get;post=test_web.WebTests.post;login=test_web.WebTests.login
    def test_admin_source_settings_persist_and_do_not_fetch_media(self):
        self.assertEqual(self.get('/api/admin/native-reading').status_code,401);self.login()
        self.assertEqual(self.post('/api/admin/native-reading',{'sources':['private.invalid']}).status_code,400)
        with patch('storiesonhand_web.native_reading.requests.get') as get:
            self.assertEqual(self.post('/api/admin/native-reading',{'sources':['webtoon']}).status_code,200);get.assert_not_called()
        self.assertTrue(next(s for s in self.get('/api/admin/native-reading').json['sources'] if s['id']=='webtoon')['enabled'])
    def test_mangadex_quality_persists_and_older_settings_clients_preserve_it(self):
        self.login()
        endpoint='/api/admin/native-reading'
        self.assertFalse(self.get(endpoint).json['mangadexDataSaver'])
        self.assertEqual(self.post(endpoint,{'sources':['mangadex'],'mangadexDataSaver':True}).status_code,200)
        self.assertEqual(self.post(endpoint,{'sources':['webtoon']}).status_code,200)
        self.assertEqual(self.post(endpoint,{'sources':[],'mangadexDataSaver':'yes'}).status_code,400)
        result=self.get(endpoint).json
        self.assertTrue(result['mangadexDataSaver'])
        self.assertEqual([row['id'] for row in result['sources'] if row['enabled']],['webtoon'])
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(db.execute("SELECT value FROM engine_setting WHERE key='mangadex-data-saver'").fetchone()[0],'true')

    def test_direct_mature_source_link_is_forbidden_without_individual_grant(self):
        self.login();self.post('/api/admin/native-reading',{'sources':['toonily']})
        with patch('storiesonhand_web.native_reading.requests.get') as get:
            self.assertEqual(self.post('/api/reading-source/resolve',{'url':'https://toonily.com/serie/fictional/'}).status_code,403);get.assert_not_called()

    def test_persisted_mature_record_cannot_bypass_the_grant_through_http(self):
        self.login()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            identity=Library(db).catalog(kind='manhwa',provider='native-reading',provider_id='fictional',title='Fictional restricted series',metadata={'kind':'manhwa','provider':'native-reading','providerId':'fictional','title':'Fictional restricted series','ref':'native-reading:manhwa:fictional','destination':'Manhwa','requiresMature':True})
        with patch('test_web.FakeCatalog.details',side_effect=AssertionError('Forbidden enrichment')) as details:
            for route in ('','/readers','/cover','/chapters'):
                self.assertEqual(self.get(f'/api/catalog/{identity}'+route).status_code,403)
            details.assert_not_called()
