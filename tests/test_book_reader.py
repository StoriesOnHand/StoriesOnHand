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
