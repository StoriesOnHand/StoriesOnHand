from contextlib import closing
from pathlib import Path
from unittest.mock import patch,MagicMock
from zipfile import ZipFile
import hashlib,json,sqlite3,tempfile,time,unittest
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.acquisition import Jobs
from storiesonhand_web.engine import Engine
from storiesonhand_web.public_imports import PublicImports,allowed_url
from storiesonhand_web.free_catalog import FreeCatalog
from storiesonhand_web.services import ServiceError


def epub(path):
    with ZipFile(path,'w') as z:
        z.writestr('mimetype','application/epub+zip')
        z.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>')
        z.writestr('book.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Fictional Free Book</dc:title><dc:creator>Example Writer</dc:creator><dc:language>en</dc:language></metadata></package>')


class PublicImportTests(unittest.TestCase):
    def test_media_probe_cannot_open_network_or_playlist_formats(self):
        with tempfile.TemporaryDirectory() as directory:
            file=Path(directory)/'fictional.mp4';file.write_bytes(b'fixture'*40)
            result=MagicMock(returncode=0,stdout=json.dumps({'format':{'duration':'120'},'streams':[{'codec_type':'video'}]}))
            with patch('storiesonhand_web.engine.subprocess.run',return_value=result) as probe:Engine.validate_file(file,'movie')
            args=probe.call_args.args[0]
            self.assertEqual(args[args.index('-protocol_whitelist')+1],'file')
            self.assertNotIn('hls',args[args.index('-format_whitelist')+1]);self.assertNotIn('concat',args[args.index('-format_whitelist')+1])
    def test_transfer_hosts_and_redirects_are_strict(self):
        hosts=['archive.org','*.archive.org']
        for url in ('http://archive.org/file','https://user@archive.org/file','https://archive.org.evil.invalid/file','https://evil.invalid/file','https://archive.org:80/file'):
            self.assertFalse(allowed_url(url,hosts))
        self.assertTrue(allowed_url('https://ia800.example.archive.org/download/file.mp4',hosts))
        with tempfile.TemporaryDirectory() as directory:
            response=MagicMock(status_code=302,headers={'Location':'https://private.invalid/file'})
            with patch('storiesonhand_web.public_imports.requests.get',return_value=response),self.assertRaises(ServiceError):
                PublicImports.transfer({'url':'https://archive.org/download/example','hosts':hosts,'maximum':1024},Path(directory)/'file',lambda:False)
            self.assertFalse(list(Path(directory).iterdir()))
    def test_size_checksum_and_cancellation_fail_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            for manifest,cancel in [({'maximum':2},False),({'maximum':100,'expectedSize':99},False),({'maximum':100,'sha1':'a'*40},False),({'maximum':100},True)]:
                response=MagicMock(status_code=200);response.__enter__.return_value=response;response.iter_content.return_value=iter([b'fictional'])
                target=Path(directory)/str(time.time_ns())
                with patch('storiesonhand_web.public_imports.requests.get',return_value=response),self.assertRaises(ServiceError):
                    PublicImports.transfer({'url':'https://standardebooks.org/fictional.epub','hosts':['standardebooks.org'],**manifest},target,lambda:cancel)
    def test_native_import_uses_approved_library_keeps_source_credit_and_cleans_only_own_stage(self):
        with tempfile.TemporaryDirectory() as directory:
            root=Path(directory);library=root/'library';library.mkdir();db=sqlite3.connect(root/'gather.sqlite3');lib=Library(db);jobs=Jobs(db)
            item={'id':'standard:example/fictional-free-book','providerId':'standard:example/fictional-free-book','provider':'free-source','ref':'free-source:book:standard:example/fictional-free-book','kind':'book','title':'Fictional Free Book','authors':['Example Writer'],'destination':'Books','language':'en','sourceUrl':'https://standardebooks.org/ebooks/example/fictional-free-book','rightsUrl':'https://standardebooks.org/uncopyright','attribution':'Example Writer; Standard Ebooks'}
            identity=lib.catalog(kind='book',provider='free-source',provider_id=item['providerId'],title=item['title'],metadata=item);request=lib.request(Principal(1,True),identity)
            with db:db.execute('INSERT INTO free_request_rights VALUES(?,?,?,?)',(request,item['providerId'],item['rightsUrl'],time.time()))
            job=jobs.enqueue(request,identity);jobs.update(job,state='downloading',client_id='public:'+str(job))
            engine=Engine({'data_dir':directory,'engine':{'test_library':str(library)}},None)
            sibling=root/'public-downloads'/'unrelated';sibling.mkdir(parents=True);(sibling/'keep.txt').write_text('keep')
            def transfer(manifest,target,cancelled,progress):
                self.assertFalse(cancelled());epub(target);progress(target.stat().st_size)
            with patch('storiesonhand_web.public_imports.FreeCatalog.resolve',return_value=(item,{'maximum':1024*1024,'extension':'.epub'})),patch('storiesonhand_web.public_imports.PublicImports.transfer',side_effect=transfer),patch('shutil.disk_usage') as disk:
                disk.return_value.free=1024**4;engine.public_imports.run(job)
            row=db.execute('SELECT * FROM acquisition_job WHERE id=?',(job,)).fetchone();self.assertEqual(row['state'],'available',row['message'])
            imported=json.loads(row['imported']);self.assertTrue((library/imported['files'][0]).is_file());self.assertEqual((library/imported['files'][0]).name,'Fictional Free Book.epub')
            self.assertIn('Standard Ebooks',(library/imported['files'][0]).with_name('Fictional Free Book.epub.source.txt').read_text())
            self.assertEqual(list((root/'public-downloads').iterdir()),[sibling]);self.assertEqual((sibling/'keep.txt').read_text(),'keep');db.close()
    def test_source_staging_cannot_bypass_download_root_validation(self):
        with tempfile.TemporaryDirectory() as directory:
            outside=Path(directory)/'outside.epub';epub(outside);engine=Engine({'data_dir':directory,'engine':{'test_library':directory}},None)
            with self.assertRaises(ServiceError):engine.import_files({'catalog_id':1,'selected_release':1},'',{'kind':'book','provider':'free-source'},public_source=outside)
    def test_archive_resolver_rejects_restricted_unknown_license_and_outside_collections(self):
        data={'metadata':{'mediatype':'movies','collection':['feature_films'],'title':'Fictional film','licenseurl':'https://creativecommons.org/publicdomain/mark/1.0/'},'files':[{'name':'Fictional.mp4','format':'MPEG4','size':'1000'}]}
        class Catalog:
            def cached(self,key,load,**options):return load()
        for change in ({'access-restricted-item':'true'},{'licenseurl':'All rights reserved'},{'collection':['not-reviewed']}):
            altered={**data,'metadata':{**data['metadata'],**change}}
            with patch('storiesonhand_web.free_catalog.fetch',return_value=altered),self.assertRaises(ValueError):FreeCatalog(Catalog()).resolve('archive:fictional-film')
        with patch('storiesonhand_web.free_catalog.fetch',return_value=data):
            item,manifest=FreeCatalog(Catalog()).resolve('archive:fictional-film');self.assertEqual(item['title'],'Fictional film');self.assertTrue(manifest['url'].startswith('https://archive.org/download/fictional-film/'))
