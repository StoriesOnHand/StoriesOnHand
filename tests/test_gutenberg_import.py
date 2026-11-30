"""Fictional public metadata/mirror listings and generated EPUB bytes only."""
from copy import deepcopy
from io import BytesIO
from pathlib import Path
from unittest.mock import MagicMock,patch
from zipfile import ZipFile
import tempfile,unittest
import json,sqlite3,time

from storiesonhand_web.catalog import CatalogUnavailable
from storiesonhand_web.free_catalog import FreeCatalog,gutenberg_book,gutenberg_mirror_file
from storiesonhand_web.public_imports import PublicImports
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import ServiceError


BOOK={'id':912345,'title':'Fictional Mirror Voyage','copyright':False,'media_type':'Text',
      'authors':[{'name':'Example, Rowan'}],'languages':['en'],'summaries':['An invented catalog fixture.'],
      'formats':{'application/epub+zip':'https://www.gutenberg.org/ebooks/912345.epub3.images'}}
LISTING='<html><a href="../">Parent</a><a href="pg912345.epub">EPUB</a><a href="pg912345-images-3.epub">EPUB3</a></html>'


class Catalog:
    def cached(self,key,operation,**kwargs):return operation()


class GutenbergImportTests(unittest.TestCase):
    def setUp(self):self.catalog=FreeCatalog(Catalog())

    def test_resolution_uses_fresh_rights_and_only_an_explicit_mirror_epub(self):
        with patch('storiesonhand_web.free_catalog.fetch',side_effect=[deepcopy(BOOK),LISTING]) as fetch:
            item,manifest=self.catalog.resolve('gutenberg:912345')
        self.assertEqual(fetch.call_args_list[0].args[0],'https://gutendex.com/books/912345/')
        self.assertEqual(fetch.call_args_list[1].args[0],'https://gutenberg.pglaf.org/cache/epub/912345/')
        self.assertTrue(fetch.call_args_list[1].kwargs['text'])
        self.assertEqual(manifest['url'],'https://gutenberg.pglaf.org/cache/epub/912345/pg912345-images-3.epub')
        self.assertEqual(manifest['hosts'],['gutenberg.pglaf.org']);self.assertEqual(item['language'],'en')
        self.assertTrue(item['importSupported']);self.assertEqual(item['sourceUrl'],'https://www.gutenberg.org/ebooks/912345')
        self.assertNotIn('downloadUrl',item)

    def test_metadata_cannot_invent_download_rights_identity_language_or_format(self):
        for change in ({'id':912346},{'id':True},{'copyright':True},{'copyright':None},{'media_type':'Sound'},
                       {'languages':[]},{'languages':['en','fr']},{'formats':{}},
                       {'formats':{'application/epub+zip':'https://private.invalid/file.epub'}},
                       {'formats':{'application/epub+zip':'https://www.gutenberg.org/ebooks/912346.epub3.images'}},
                       {'formats':{'application/epub+zip':'https://www.gutenberg.org:bad/ebooks/912345.epub3.images'}}):
            with self.subTest(change=change),patch('storiesonhand_web.free_catalog.fetch',return_value={**BOOK,**change}) as fetch,self.assertRaises(ValueError):
                self.catalog.resolve('gutenberg:912345')
            self.assertEqual(fetch.call_count,1)

    def test_invalid_ids_never_contact_a_source(self):
        for number in ('0','01','-1','../1','1?url=x','1/2','12345678901'):
            with patch('storiesonhand_web.free_catalog.fetch') as fetch,self.assertRaises(ValueError):self.catalog.resolve('gutenberg:'+number)
            fetch.assert_not_called()

    def test_mirror_candidates_never_escape_the_exact_book_or_approved_origin(self):
        for url in ('https://private.invalid/pg912345.epub','//gutenberg.pglaf.org.evil.invalid/pg912345.epub',
                    '/cache/epub/912346/pg912346.epub','../912346/pg912346.epub','pg912345.epub?token=fixture',
                    'https://user@gutenberg.pglaf.org/cache/epub/912345/pg912345.epub','pg912345.exe','%2e%2e/pg912345.epub'):
            with self.subTest(url=url),self.assertRaises(ValueError):gutenberg_mirror_file(912345,'<a href="'+url+'">Not a verified edition</a>')
        with self.assertRaises(ValueError):gutenberg_mirror_file(912345,'<html>Directory listing unavailable</html>')

    def test_unknown_language_is_not_relabelled_as_the_account_preference(self):
        item=gutenberg_book({**BOOK,'languages':['fr']},'en')
        self.assertEqual(item['language'],'fr')
        self.assertIsNone(gutenberg_book({**BOOK,'languages':[]},'en')['language'])

    def test_source_denial_does_not_fall_back_to_main_website_or_guessed_files(self):
        with patch('storiesonhand_web.free_catalog.fetch',side_effect=[BOOK,CatalogUnavailable()]) as fetch,self.assertRaises(CatalogUnavailable):
            self.catalog.resolve('gutenberg:912345')
        self.assertEqual(fetch.call_count,2)

    def test_generated_epub_transfers_and_validates_with_the_original_license_intact(self):
        output=BytesIO()
        with ZipFile(output,'w') as archive:
            archive.writestr('mimetype','application/epub+zip')
            archive.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>')
            archive.writestr('book.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Fictional Mirror Voyage</dc:title><dc:creator>Rowan Example</dc:creator><dc:language>en</dc:language></metadata></package>')
            archive.writestr('license.xhtml','Fictional preserved publisher license fixture.')
        content=output.getvalue()
        with patch('storiesonhand_web.free_catalog.fetch',side_effect=[BOOK,LISTING]):item,manifest=self.catalog.resolve('gutenberg:912345')
        response=MagicMock(status_code=200);response.__enter__.return_value=response;response.iter_content.return_value=iter([content])
        with tempfile.TemporaryDirectory() as directory:
            path=Path(directory)/'offered.epub'
            with patch('storiesonhand_web.public_imports.requests.get',return_value=response) as get:PublicImports.transfer(manifest,path,lambda:False)
            self.assertEqual(get.call_args.args[0],manifest['url']);self.assertEqual(path.read_bytes(),content)
            Engine.validate_file(path,'book',item)
            with ZipFile(path) as archive:self.assertEqual(archive.read('license.xhtml'),b'Fictional preserved publisher license fixture.')

    def test_mirror_redirect_cannot_use_the_main_site_or_another_host(self):
        with patch('storiesonhand_web.free_catalog.fetch',side_effect=[BOOK,LISTING]):_,manifest=self.catalog.resolve('gutenberg:912345')
        for location in ('https://www.gutenberg.org/ebooks/912345.epub3.images','https://private.invalid/file.epub'):
            response=MagicMock(status_code=302,headers={'Location':location})
            with tempfile.TemporaryDirectory() as directory,patch('storiesonhand_web.public_imports.requests.get',return_value=response),self.assertRaises(ServiceError):
                PublicImports.transfer(manifest,Path(directory)/'offered.epub',lambda:False)

    def test_verified_gutenberg_edition_uses_normal_worker_import_and_attribution(self):
        from storiesonhand_core.library import Library,Principal
        from storiesonhand_core.acquisition import Jobs
        from test_public_imports import epub
        book={**BOOK,'title':'Fictional Free Book','authors':[{'name':'Example Writer'}]}
        item=gutenberg_book(book);item['destination']='Books'
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);library=root/'library';library.mkdir()
            db=sqlite3.connect(root/'gather.sqlite3');self.addCleanup(db.close)
            lib=Library(db);jobs=Jobs(db)
            identity=lib.catalog(kind='book',provider='free-source',provider_id=item['providerId'],title=item['title'],metadata=item)
            request=lib.request(Principal(1,True),identity)
            with db:db.execute('INSERT INTO free_request_rights VALUES(?,?,?,?)',(request,item['providerId'],item['rightsUrl'],time.time()))
            job=jobs.enqueue(request,identity);jobs.update(job,state='downloading',client_id='public:'+str(job))
            engine=Engine({'data_dir':directory,'engine':{'test_library':str(library)}},None)
            def transfer(manifest,target,cancelled,progress):
                self.assertEqual(manifest['hosts'],['gutenberg.pglaf.org']);self.assertFalse(cancelled());epub(target)
            with patch('storiesonhand_web.free_catalog.fetch',side_effect=[book,LISTING]),patch.object(PublicImports,'transfer',side_effect=transfer),patch('shutil.disk_usage') as disk:
                disk.return_value.free=1024**4;engine.public_imports.run(job)
            row=db.execute('SELECT state,imported FROM acquisition_job WHERE id=?',(job,)).fetchone()
            self.assertEqual(row['state'],'available')
            target=library/json.loads(row['imported'])['files'][0]
            self.assertTrue(target.is_file());self.assertIn('Project Gutenberg',target.with_name(target.name+'.source.txt').read_text())
            self.assertEqual(list((root/'public-downloads').iterdir()),[])
            db.close()
