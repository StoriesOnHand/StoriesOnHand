from contextlib import closing
from io import BytesIO
from pathlib import Path
import base64
import json
import secrets
import sqlite3
import tempfile
import unittest
from xml.etree import ElementTree
from zipfile import ZipFile

from storiesonhand_web.raster import Image

from storiesonhand_web.app import create_app
from storiesonhand_web import book_reader
from storiesonhand_core.library import Principal
from werkzeug.security import generate_password_hash


def epub(path):
    with ZipFile(path, 'w') as book:
        book.writestr('META-INF/container.xml','<container><rootfiles><rootfile full-path="book/package.opf"/></rootfiles></container>')
        book.writestr('book/package.opf','''<package><manifest>
             <item id="one" href="ch1.xhtml" media-type="application/xhtml+xml"/>
             <item id="two" href="ch2.xhtml" media-type="application/xhtml+xml"/>
             </manifest><spine><itemref idref="one"/><itemref idref="two"/></spine></package>''')
        book.writestr('book/ch1.xhtml','<html><head><title>Ignored</title></head><body><h1>Chapter One</h1><script>do_not_show()</script><p>Read &amp; enjoy.</p><img src="https://example.invalid/tracker" alt="Illustration"></body></html>')
        book.writestr('book/ch2.xhtml','<p>Chapter two text &lt;script&gt;.</p>')


def structured_epub(path):
    with BytesIO() as image:
        pixels = Image.new('RGB', (30, 20), 'navy')
        pixels.save(image, 'PNG')
        pixels.close()
        picture = image.getvalue()
    with ZipFile(path, 'w') as archive:
        archive.writestr('META-INF/container.xml', '<container><rootfiles><rootfile full-path="book/package.opf"/></rootfiles></container>')
        archive.writestr('book/package.opf', '''<package><manifest>
            <item id="one" href="one.xhtml" media-type="application/xhtml+xml"/>
            <item id="two" href="two.xhtml" media-type="application/xhtml+xml"/>
            <item id="toc" href="nav.xhtml" properties="nav" media-type="application/xhtml+xml"/>
            <item id="cover" href="art/cover.png" media-type="image/png"/>
            <item id="fake" href="art/fake.png" media-type="image/png"/>
            </manifest><spine><itemref idref="one"/><itemref idref="two"/></spine></package>''')
        archive.writestr('book/one.xhtml', '''<html><body><h1>Opening</h1><ul><li>First</li><li>Second</li></ul>
            <script>omit_me()</script>
            <figure><img src="art/cover.png" alt="Fictional cover"/><figcaption>A sample caption</figcaption></figure>
            <img src="https://example.invalid/tracker" alt="Remote illustration"/>
            <img src="art/unlisted.png" alt="Unlisted illustration"/>
            </body></html>''')
        archive.writestr('book/two.xhtml', '<p>Finis</p>')
        archive.writestr('book/nav.xhtml', '''<!DOCTYPE html><nav epub:type="toc"><ol>
             <li><a href="one.xhtml#opening">Opening &amp; prologue</a></li>
             <li><a href="two.xhtml">Closing</a></li>
             <li><a href="https://example.invalid/tracker">No remote link</a></li></ol></nav>''')
        archive.writestr('book/art/cover.png', picture)
        archive.writestr('book/art/unlisted.png', picture)
        archive.writestr('book/art/fake.png', '<svg xmlns="http://www.w3.org/2000/svg"/>')


class BookReaderTests(unittest.TestCase):
    url='https://library.example.invalid'

    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root=Path(self.temp.name)
        self.reading=self.root/'existing';self.reading.mkdir()
        self.book=self.reading/'Fictional Book.epub';epub(self.book)
        self.owner_password=secrets.token_urlsafe(24)
        config={'data_dir':self.temp.name,'public_url':self.url,'session_secret':secrets.token_urlsafe(40),
                'disable_background':True,'owner':{'username':'owner','password_hash':generate_password_hash(self.owner_password,method='pbkdf2:sha256:1000')},
                'engine':{'existing_root':str(self.reading)}}
        self.app=create_app(config)
        self.client=self.app.test_client()
        self.catalog_id=51
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            item={'kind':'book','title':'Fictional <Book>','ref':'hardcover:fiction51','authors':['An Author']}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',(self.catalog_id,'book','hardcover','fiction51',item['title'],json.dumps(item)))
            db.execute("""INSERT INTO acquisition_job (catalog_id,unit_key,unit,state,imported,updated)
                VALUES (?,?,?,?,?,?)""",(self.catalog_id,'book','{}','available',
                json.dumps({'files':[self.book.name],'existing':True}),'2026-12-01'))
        self.edition=book_reader.edition_key(self.book,self.book.stat())
        self.readers=f'/api/catalog/{self.catalog_id}/readers'
        self.chapter=f'/api/catalog/{self.catalog_id}/book/{self.edition}'

    def get(self,path,**kw):
        return self.client.get(path,base_url=self.url,**kw)

    def login(self):
        token=self.get('/api/session').json['csrf']
        signed=self.client.post('/api/login',json={'username':'owner','password':self.owner_password},
                                headers={'X-CSRF-Token':token},base_url=self.url)
        self.assertEqual(signed.status_code,200)
        self.csrf=signed.json['csrf']

    def change(self,path,payload,method='POST'):
        return self.client.open(path,method=method,json=payload,headers={'X-CSRF-Token':self.csrf},base_url=self.url)

    def test_epub_content_and_resume(self):
        self.assertEqual(self.get(self.chapter+'/0').status_code,401)
        self.login()
        self.assertEqual(self.get(self.readers).json['books'][0]['edition'],self.edition)
        response=self.get(self.chapter+'/0')
        self.assertEqual(response.status_code,200)
        self.assertIn('no-store',response.headers['Cache-Control'])
        self.assertEqual(response.json['chapters'],2)
        self.assertEqual(response.json['blocks'],[
            {'kind':'heading','text':'Chapter One'},
            {'kind':'p','text':'Read & enjoy.'},
            {'kind':'p','text':'Illustration'}])
        self.assertEqual(self.get(self.chapter+'/2').status_code,422)
        self.assertEqual(self.change(self.chapter+'/1',{'offset':6250}).status_code,200)
        self.assertEqual((self.get(self.readers).json['books'][0]['chapter'],self.get(self.readers).json['books'][0]['offset']),(1,6250))
        self.assertEqual(self.change(self.chapter+'/1',{'offset':10001}).status_code,400)
        self.assertEqual(self.client.post(self.chapter+'/1',json={'offset':4},base_url=self.url).status_code,403)

    def test_structured_chapter_only_serves_embedded_allowed_raster_images(self):
        structured_epub(self.book)
        edition = book_reader.edition_key(self.book, self.book.stat())
        path = f'/api/catalog/{self.catalog_id}/book/{edition}'
        asset = lambda name: path + '/image/' + book_reader.asset_id('book/art/' + name)
        self.assertEqual(self.get(asset('cover.png')).status_code, 401)
        self.login()
        response = self.get(path + '/0')
        self.assertEqual(response.status_code, 200)
        self.assertEqual(response.json['contents'], [
            {'chapter': 0, 'title': 'Opening & prologue'}, {'chapter': 1, 'title': 'Closing'}])
        self.assertEqual([b['kind'] for b in response.json['blocks']],
                         ['heading', 'ul', 'ul', 'image', 'caption', 'p'])
        self.assertNotIn('omit_me', response.get_data(as_text=True))
        self.assertNotIn('example.invalid', response.get_data(as_text=True))
        self.assertEqual(response.json['blocks'][3]['asset'], book_reader.asset_id('book/art/cover.png'))
        image = self.get(asset('cover.png'))
        self.assertEqual(image.status_code, 200)
        self.assertEqual(image.mimetype, 'image/png')
        self.assertIn('no-store', image.headers['Cache-Control'])
        with Image.open(BytesIO(image.data)) as parsed:
            self.assertEqual(parsed.size, (30, 20))
        for denied in ('unlisted.png', 'fake.png'):
            self.assertEqual(self.get(asset(denied)).status_code, 404)
        from storiesonhand_core.content_policy import ContentPolicies
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            ContentPolicies(db).save(1, {'age': 12})
        self.assertEqual(self.get(asset('cover.png')).status_code, 403)

    def test_paths_outside_roots_and_stale_editions_are_denied(self):
        self.login()
        other=self.root/'outside.epub';epub(other)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('UPDATE acquisition_job SET imported=?',(json.dumps({'files':['../outside.epub'],'existing':True}),))
        self.assertEqual(self.get(self.readers).json.get('books',[]),[])
        self.assertEqual(self.get(self.chapter+'/0').status_code,404)
        with self.assertRaises(ValueError):
            book_reader.member_path('%2e%2e/%2e%2e/hidden','book')
        with self.assertRaises(ValueError):
            book_reader.member_path('https://example.invalid/chapter')

    def test_reader_checks_title_age_before_serving_chapter(self):
        from storiesonhand_core.content_policy import ContentPolicies
        self.login()
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            policies=ContentPolicies(db)
            policies.save(1,{'age':12})
        self.assertEqual(self.get(self.chapter+'/0').status_code,403)
        self.assertEqual(self.change(f'/api/admin/catalog/{self.catalog_id}/audience',{'minimumAge':10}).status_code,200)
        self.assertEqual(self.get(self.chapter+'/0').status_code,200)
        self.assertEqual(self.change(f'/api/admin/catalog/{self.catalog_id}/audience',{'minimumAge':16}).status_code,200)
        self.assertEqual(self.get(self.chapter+'/0').status_code,403)

    def test_opds_is_https_only_scoped_and_revocable(self):
        self.assertEqual(self.get('/api/opds').status_code,401)
        self.assertEqual(self.client.get('/api/opds',base_url=self.url.replace('https','http')).status_code,403)
        self.login()
        created=self.change('/api/account/reading-devices',{'label':'Fictional phone'})
        self.assertEqual(created.status_code,201)
        self.assertIn('no-store',created.headers['Cache-Control'])
        cred=created.json
        authorization='Basic '+base64.b64encode((cred['username']+':'+cred['password']).encode()).decode()
        self.assertNotIn(cred['password'],self.get('/api/account/reading-devices').get_data(as_text=True))
        self.assertEqual(self.get('/api/opds').status_code,401)
        headers={'Authorization':authorization}
        feed=self.get('/api/opds',headers=headers)
        self.assertEqual(feed.status_code,200)
        doc=ElementTree.fromstring(feed.data)
        self.assertEqual(doc.find('.//{*}entry/{*}title').text,'Fictional <Book>')
        href=doc.find('.//{*}entry/{*}link').attrib['href'].removeprefix(self.url)
        self.assertNotIn(cred['password'],href)
        self.assertEqual(self.get(href).status_code,401)
        with self.get(href,headers=headers) as downloaded:
            self.assertEqual(downloaded.status_code,200)
            self.assertEqual(downloaded.data,self.book.read_bytes())
            self.assertEqual(downloaded.mimetype,'application/epub+zip')
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('hardcover:fiction51',self.catalog_id,'2026-12-01'))
        self.assertIsNone(ElementTree.fromstring(self.get('/api/opds',headers=headers).data).find('.//{*}entry'))
        self.assertEqual(self.get(href,headers=headers).status_code,404)
        self.assertEqual(self.get(self.chapter+'/0').status_code,403)
        # A phone credential is not a browser session or an administrative credential.
        self.assertEqual(self.app.test_client().get('/api/admin/settings',headers=headers,base_url=self.url).status_code,401)
        self.assertEqual(self.change('/api/account/reading-devices',{'id':cred['username']},'DELETE').status_code,200)
        self.assertEqual(self.get(href,headers=headers).status_code,401)

    def test_archive_metadata_never_expands_entities(self):
        path=self.reading/'unsupported.epub'
        with ZipFile(path,'w') as malicious:
            malicious.writestr('META-INF/container.xml','<!DOCTYPE x [<!ENTITY x SYSTEM "file:///secret">]><x>&x;</x>')
        with self.assertRaisesRegex(ValueError,'metadata'):
            book_reader.read_chapter((self.reading,Path(path.name)),book_reader.edition_key(path,path.stat()),0)

    def test_opds_offers_pdf_and_cbz_with_exact_format_and_rechecks_access(self):
        pdf=self.reading/'Fixture.pdf'
        pdf.write_bytes(b'%PDF-1.7\n% Fictional file\n%%EOF\n')
        cbz=self.reading/'Fixture.cbz'
        image=BytesIO()
        with Image.new('RGB',(16,16),'navy') as pixels:pixels.save(image,'PNG')
        with ZipFile(cbz,'w') as archive:archive.writestr('Chapter/01.png',image.getvalue())
        unsafe=self.reading/'Invalid.cbz';unsafe.write_bytes(b'not a comic archive')
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            story={'kind':'manga','title':'Fixture comic','ref':'publisher:fiction52'}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',(52,'manga','publisher','fiction52',story['title'],json.dumps(story)))
            db.execute("UPDATE acquisition_job SET imported=? WHERE catalog_id=51",
                       (json.dumps({'files':[self.book.name,pdf.name],'existing':True}),))
            db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(52,'chapter','{}','available',?,'2026-12-01')""",
                (json.dumps({'files':[cbz.name,unsafe.name],'existing':True}),))
        self.login()
        device=self.change('/api/account/reading-devices',{'label':'Fixture reader'}).json
        auth=base64.b64encode((device['username']+':'+device['password']).encode()).decode()
        headers={'Authorization':'Basic '+auth}
        def links(path):
            with self.get(path,headers=headers) as feed:
                self.assertEqual(feed.status_code,200)
                return [node.attrib for node in ElementTree.fromstring(feed.data).findall('.//{*}entry/{*}link')]
        self.assertEqual({row['type'] for row in links('/api/opds')},
                         {'application/epub+zip','application/pdf','application/vnd.comicbook+zip'})
        self.assertEqual({row['type'] for row in links('/api/opds?q=Fixture+comic')},{'application/vnd.comicbook+zip'})
        for identity,file,mime in ((51,pdf,'application/pdf'),(52,cbz,'application/vnd.comicbook+zip')):
            edition=book_reader.edition_key(file,file.stat())
            link=f'/api/opds/{identity}/{edition}{file.suffix}'
            self.assertEqual(self.get(link).status_code,401)
            with self.get(link,headers=headers) as response:
                self.assertEqual(response.data,file.read_bytes())
                self.assertEqual(response.mimetype,mime)
                self.assertIn('attachment',response.headers['Content-Disposition'])
                self.assertIn('no-store',response.headers['Cache-Control'])
            self.assertEqual(self.get(f'/api/opds/{identity}/{edition}.epub',headers=headers).status_code,404)
        self.assertEqual(self.get('/api/opds/52/'+book_reader.edition_key(unsafe,unsafe.stat())+'.cbz',headers=headers).status_code,404)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('publisher:fiction52',52,'2026-12-01'))
        self.assertEqual(links('/api/opds?q=Fixture+comic'),[])
        self.assertEqual(self.get('/api/opds/52/'+book_reader.edition_key(cbz,cbz.stat())+'.cbz',headers=headers).status_code,404)

    def test_matching_for_discovery_does_not_grant_member_file_access(self):
        class VisibleInventory:
            def matches(_,item):
                return [str(self.book)]
        config={'engine':{'existing_root':str(self.reading)}}
        item={'kind':'book','title':'Fictional Book','ref':'hardcover:fiction51'}
        manager,member,other=Principal(1,True,True),Principal(2,True,False),Principal(3,True,False)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            def editions(person):
                return book_reader.candidates(config,VisibleInventory(),db,self.catalog_id,item,person)
            self.assertIn(self.edition,editions(manager))
            self.assertEqual(editions(member),{})
            db.execute('INSERT INTO request(id,owner_id,catalog_id,created_at) VALUES(?,?,?,?)',
                       (22,member.id,self.catalog_id,'2026-12-01'))
            db.execute('INSERT INTO job_subscription VALUES(?,?)',(22,1))
            self.assertIn(self.edition,editions(member))
            self.assertEqual(editions(other),{})
