"""Synthetic portability fixtures. No real notebooks or reading accounts."""
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import subprocess
import unittest
from contextlib import closing
from io import BytesIO
from zipfile import ZipFile

import test_book_reader as fixture
from storiesonhand_core.accounts import AuthSessions
from storiesonhand_web.reading_bundle import FORMAT, GRIMMORY, NOTEBOOK, grimmory_section


class ReadingBundleTests(unittest.TestCase):
    url='https://library.example.invalid'
    setUp=fixture.BookReaderTests.setUp
    get=fixture.BookReaderTests.get
    change=fixture.BookReaderTests.change
    login=fixture.BookReaderTests.login

    def make_bundle(self,**changes):
        return dict(dict(format=FORMAT,sha256=hashlib.sha256(self.book.read_bytes()).hexdigest(),
                         position={'chapter':1,'offset':200},
                         annotations=[{'kind':'note','chapter':1,'offset':500,'text':'Fictional note'},
                                      {'kind':'bookmark','chapter':0,'offset':900,'text':''}],shelves=['To read']),**changes)

    def canonicalize(self):
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            item=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(self.catalog_id,)).fetchone()[0])
            item['ref']='hardcover:book:51'
            db.execute('UPDATE catalog SET provider_id=?,metadata=? WHERE id=?',('51',json.dumps(item),self.catalog_id))

    def test_native_round_trip_adds_data_without_overwriting_local_position(self):
        self.canonicalize();self.login();endpoint=self.chapter+'/edition-transfer'
        bundle=self.make_bundle()
        review=self.change(endpoint,{'bundle':bundle})
        self.assertEqual(review.status_code,200,review.json)
        self.assertEqual(review.json['annotationsAdded'],2)
        self.assertTrue(review.json['positionSaved'])
        self.assertEqual(self.get(self.chapter+'/annotations').json['items'],[])
        self.assertEqual(self.get('/api/reading-shelves').json['shelves'],[])
        self.assertEqual(self.change(self.chapter+'/0',{'offset':700}).status_code,200)
        confirm={'bundle':bundle,'preview':review.json['preview']}
        result=self.change(endpoint,confirm)
        self.assertEqual(result.status_code,200,result.json)
        self.assertTrue(result.json['positionKept'])
        self.assertEqual(result.json['shelvesAdded'],1)
        exported=self.get(endpoint)
        self.assertEqual(exported.status_code,200,exported.json)
        self.assertIn('no-store',exported.headers['Cache-Control'])
        self.assertEqual(exported.json['position'],{'chapter':0,'offset':700})
        self.assertEqual({n['kind'] for n in exported.json['annotations']},{'note','bookmark'})
        self.assertEqual(exported.json['shelves'],['To read'])
        repeat=self.change(endpoint,confirm)
        self.assertEqual((repeat.json['annotationsAdded'],repeat.json['shelvesAdded']),(0,0))

    def test_auto_match_uses_exact_bytes_and_applies_only_after_confirmation(self):
        self.canonicalize();self.login()
        endpoint='/api/reading/edition-transfer/match'
        bundle=self.make_bundle()
        title='Fictional <Book>'
        data={'items':[{'title':title,'bundle':bundle},
                       {'title':title,'bundle':dict(bundle,sha256='f'*64)}]}
        result=self.change(endpoint,data)
        self.assertEqual(result.status_code,200,result.json)
        match,missing=result.json['items']
        self.assertEqual((match['catalogId'],match['edition']),(self.catalog_id,self.edition))
        self.assertEqual(missing,{'matched':False,'reason':'no-exact-edition'})
        self.assertNotIn(str(self.reading),json.dumps(result.json))
        self.assertEqual(self.get(self.chapter+'/annotations').json['items'],[])
        self.assertEqual(self.get('/api/reading-shelves').json['shelves'],[])
        transfer={'catalogId':match['catalogId'],'edition':match['edition'],'bundle':bundle,'preview':match['preview']}
        saved=self.change('/api/reading/edition-transfer/batch',{'items':[transfer]})
        self.assertEqual(saved.status_code,200,saved.json)
        export=self.get(self.chapter+'/edition-transfer').json
        self.assertEqual((export['bookTitle'],export['bookRef']),(title,'hardcover:book:51'))
        addressed=self.change(endpoint,{'items':[dict(title='Different display title',ref=export['bookRef'],bundle=export)]})
        self.assertTrue(addressed.json['items'][0]['matched'])
        self.assertTrue(addressed.json['items'][0]['positionKept'])

    def test_auto_match_falls_back_to_title_when_source_catalog_id_has_the_wrong_bytes(self):
        self.canonicalize();self.login()
        bundle=self.make_bundle()
        twin=self.reading/'Original edition.epub';twin.write_bytes(self.book.read_bytes())
        self.book.write_bytes(self.book.read_bytes()+b' different bytes')
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            item={'kind':'book','title':'Fictional <Book>','ref':'hardcover:book:52'}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',(52,'book','hardcover','52',item['title'],json.dumps(item)))
            db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(52,'book','{}','available',?,'2026-12-02')""",
                (json.dumps({'files':[twin.name],'existing':True}),))
        response=self.change('/api/reading/edition-transfer/match',
                             {'items':[{'title':'Fictional <Book>','ref':'hardcover:book:51','bundle':bundle}]})
        match=response.json['items'][0]
        self.assertTrue(match['matched'])
        self.assertEqual(match['catalogId'],52)

    def test_auto_match_never_guesses_between_duplicate_or_inaccessible_editions(self):
        self.canonicalize();self.login()
        twin=self.reading/'Another copy.epub'
        twin.write_bytes(self.book.read_bytes())
        endpoint='/api/reading/edition-transfer/match'
        bundle=self.make_bundle()
        entry=dict(title='Fictional <Book>',bundle=bundle)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('UPDATE acquisition_job SET imported=? WHERE catalog_id=?',
                       (json.dumps({'files':[self.book.name,twin.name],'existing':True}),self.catalog_id))
        self.assertEqual(self.change(endpoint,{'items':[entry]}).json['items'],
                         [{'matched':False,'reason':'review-required'}])
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('hardcover:book:51',self.catalog_id,'2026-12-02'))
        self.assertEqual(self.change(endpoint,{'items':[entry]}).json['items'],
                         [{'matched':False,'reason':'no-exact-edition'}])

    def test_batch_rolls_back_every_book_if_one_edition_loses_access(self):
        self.canonicalize();self.login()
        other=self.reading/'Fictional second book.epub'
        fixture.epub(other)
        from storiesonhand_web.book_reader import edition_key
        edition=edition_key(other,other.stat())
        other_path=f'/api/catalog/52/book/{edition}'
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            item={'kind':'book','title':'Fictional second book','ref':'hardcover:book:52'}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',(52,'book','hardcover','52',item['title'],json.dumps(item)))
            db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(52,'book','{}','available',?,'2026-12-02')""",
                (json.dumps({'files':[other.name],'existing':True}),))
        first=self.make_bundle()
        second=dict(format=GRIMMORY,sha256=hashlib.sha256(other.read_bytes()).hexdigest(),
                    href='ch2.xhtml',shelves=['To read'])
        entries=[]
        for identity,key,path,bundle in ((51,self.edition,self.chapter,first),(52,edition,other_path,second)):
            preview=self.change(path+'/edition-transfer',{'bundle':bundle})
            self.assertEqual(preview.status_code,200,preview.json)
            entries.append(dict(catalogId=identity,edition=key,bundle=bundle,preview=preview.json['preview']))
        endpoint='/api/reading/edition-transfer/batch'
        self.assertEqual(self.change(endpoint,{'items':[entries[0],entries[0]]}).status_code,400)
        self.assertEqual(self.change(endpoint,{'items':[entries[0],dict(entries[1],preview=entries[0]['preview'])]}).status_code,403)
        self.assertEqual(self.change(endpoint,{'items':[entries[0],dict(entries[1],bundle=dict(second,shelves=['Changed']))]}).status_code,400)
        self.assertEqual(self.change(endpoint,{'items':entries,'padding':'x'*(512*1024)}).status_code,413)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('hardcover:book:52',52,'2026-12-02'))
        self.assertEqual(self.change(endpoint,{'items':entries}).status_code,403)
        self.assertEqual(self.get(self.chapter+'/annotations').json['items'],[])
        self.assertEqual(self.get('/api/reading-shelves').json['shelves'],[])
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('DELETE FROM blocked_title WHERE catalog_id=52')
        result=self.change(endpoint,{'items':entries})
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual([row['positionSaved'] for row in result.json['items']],[True,True])
        self.assertEqual(self.get(other_path+'/edition-transfer').json['position'],{'chapter':1,'offset':0})
        repeated=self.change(endpoint,{'items':entries})
        self.assertEqual([row['shelvesAdded'] for row in repeated.json['items']],[0,0])
        self.assertTrue(all(row['positionKept'] for row in repeated.json['items']))

    def test_reading_bundle_rechecks_hash_payload_and_access(self):
        self.canonicalize();self.login();endpoint=self.chapter+'/edition-transfer'
        self.assertEqual(self.change(endpoint,{'bundle':self.make_bundle(sha256='0'*64)}).status_code,400)
        self.assertEqual(self.change(endpoint,{'bundle':self.make_bundle(position={'chapter':30,'offset':0})}).status_code,400)
        valid=self.make_bundle()
        review=self.change(endpoint,{'bundle':valid}).json
        self.assertEqual(self.change(endpoint,{'bundle':dict(valid,shelves=['Unreviewed shelf']),'preview':review['preview']}).status_code,400)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)',('hardcover:book:51',self.catalog_id,'2026-12-02'))
        self.assertEqual(self.change(endpoint,{'bundle':valid,'preview':review['preview']}).status_code,403)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM book_annotation').fetchone()[0],0)

    def test_grimmory_notebook_keeps_original_text_without_guessing_position(self):
        endpoint=self.chapter+'/edition-transfer';notebooks=self.chapter+'/notebooks'
        self.assertEqual(self.get(notebooks).status_code,401)
        self.login()
        text='# Fictional Book\n\n## Chapter Two\n\n> A passage.\n\nNote: Text kept as-is.'
        bundle={'format':NOTEBOOK,'markdown':text}
        review=self.change(endpoint,{'bundle':bundle})
        self.assertEqual(review.status_code,200,review.json)
        self.assertNotIn(text,review.get_data(as_text=True))
        self.assertEqual(self.get(notebooks).json['items'],[])

        confirm={'bundle':bundle,'preview':review.json['preview']}
        for additions in (1,0):
            result=self.change(endpoint,confirm)
            self.assertEqual(result.status_code,200,result.json)
            self.assertEqual(result.json['notebooksAdded'],additions)
        entries=self.get(notebooks).json['items']
        self.assertEqual([n['markdown'] for n in entries],[text])
        exported=self.get(endpoint).json
        self.assertIsNone(exported['position'])
        self.assertEqual(exported['notebooks'],[text])
        self.assertEqual(self.get(self.chapter+'/annotations').json['items'],[])
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM book_position').fetchone()[0],0)
        self.assertEqual(self.change(notebooks+'/'+str(entries[0]['id']),{},'DELETE').status_code,200)
        self.assertEqual(self.get(notebooks).json['items'],[])
        recovered=self.change(endpoint,{'bundle':exported}).json
        self.assertEqual(self.change(endpoint,{'bundle':exported,'preview':recovered['preview']}).json['notebooksAdded'],1)

    def test_bundle_has_its_own_bounded_request_size(self):
        self.login()
        data=self.make_bundle(shelves=[],annotations=[
            {'kind':'note','chapter':0,'offset':i,'text':'Fixture text. '*68} for i in range(90)])
        endpoint=self.chapter+'/edition-transfer'
        self.assertGreater(len(json.dumps(data)),65536)
        self.assertEqual(self.change(endpoint,{'bundle':data}).status_code,200)
        self.assertEqual(self.change(endpoint,{'bundle':dict(data,annotations=data['annotations']*4)}).status_code,413)

    def test_grimmory_matches_the_original_epub_and_adds_shelves_with_section_start(self):
        self.canonicalize();self.login();endpoint=self.chapter+'/edition-transfer'
        bundle={'format':GRIMMORY,'sha256':self.make_bundle()['sha256'],'href':'ch2.xhtml#place','shelves':['Fictional shelf']}
        self.assertEqual(self.change(endpoint,{'bundle':dict(bundle,sha256='b'*64)}).status_code,400)
        self.assertEqual(self.change(endpoint,{'bundle':dict(bundle,href='https://example.invalid/ch2.xhtml',shelves=[])}).status_code,400)
        shelf_only=self.change(endpoint,{'bundle':dict(bundle,href='missing.xhtml')})
        self.assertEqual(shelf_only.status_code,200,shelf_only.json)
        self.assertIsNone(shelf_only.json['position'])
        review=self.change(endpoint,{'bundle':bundle})
        self.assertEqual(review.json['position'],{'chapter':1,'offset':0})
        self.assertEqual(review.json['shelfNames'],['Fictional shelf'])
        self.assertEqual(self.get('/api/reading-shelves').json['shelves'],[])
        result=self.change(endpoint,{'bundle':bundle,'preview':review.json['preview']})
        self.assertTrue(result.json['positionSaved'])
        self.assertEqual(result.json['shelvesAdded'],1)
        self.assertEqual(self.get(self.readers).json['books'][0]['chapter'],1)
        replay=self.change(endpoint,{'bundle':bundle,'preview':review.json['preview']})
        self.assertTrue(replay.json['positionKept'])
        self.assertEqual(replay.json['shelvesAdded'],0)

    def test_epub_cfi_uses_physical_spine_then_resolves_the_reading_section(self):
        with BytesIO() as buffer, ZipFile(buffer,'w') as book:
            book.writestr('META-INF/container.xml','<container><rootfiles><rootfile full-path="text/book.opf"/></rootfiles></container>')
            book.writestr('text/book.opf','''<package><metadata/><manifest>
                <item id="cover" href="cover.xhtml" media-type="application/xhtml+xml"/>
                <item id="opening" href="one.xhtml" media-type="application/xhtml+xml"/>
                <item id="finale" href="two.xhtml" media-type="application/xhtml+xml"/>
                </manifest><spine><itemref idref="cover" linear="no"/><itemref id="refOne" idref="opening"/>
                <itemref idref="finale"/></spine></package>''')
            self.assertEqual(grimmory_section(book,'','/6/4[refOne]'),0)
            self.assertEqual(grimmory_section(book,'text/two.xhtml','/6/6[finale]'),1)
            self.assertIsNone(grimmory_section(book,'','/6/2[cover]'))
            self.assertIsNone(grimmory_section(book,'text/one.xhtml','/6/6[finale]'))
            self.assertIsNone(grimmory_section(book,'https://invalid.example/one.xhtml','/6/4[refOne]'))
            self.assertIsNone(grimmory_section(book,'','/6/4[other]'))

    def test_other_authorized_reader_cannot_read_delete_or_apply_private_notebook(self):
        self.login()
        bundle={'format':NOTEBOOK,'markdown':'# Fictional notebook'}
        transfer=self.chapter+'/edition-transfer';notebooks=self.chapter+'/notebooks'
        review=self.change(transfer,{'bundle':bundle}).json
        request_body={'bundle':bundle,'preview':review['preview']}
        self.assertEqual(self.change(transfer,request_body).status_code,200)
        note=self.get(notebooks).json['items'][0]['id']
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute("INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(2,'other','Other fixture',1)")
            proof=AuthSessions(db,self.app.secret_key).create(2,{'provider':'fixture','server_id':'fixture','remote_id':'2'})
        other=self.app.test_client()
        with other.session_transaction(base_url=self.url) as session:
            session.update(user_id=2,media_session=proof,csrf='fixture')
        def call(path,method='GET',body=None):
            return other.open(path,method=method,base_url=self.url,json=body,headers={'X-CSRF-Token':'fixture'})
        self.assertEqual(call(self.chapter+'/0').status_code,200)  # Same EPUB access.
        self.assertEqual(call(notebooks).json['items'],[])
        self.assertEqual(call(transfer,'POST',request_body).status_code,403)
        self.assertEqual(call(notebooks+'/'+str(note),'DELETE',{}).status_code,200)
        self.assertEqual(self.get(notebooks).json['items'][0]['id'],note)


@unittest.skipUnless(shutil.which('node'),'Node is required for browser behavior tests')
class TransferBrowserTests(unittest.TestCase):
    def test_file_review_and_account_switch(self):
        result=subprocess.run(['node','--test',str(Path(__file__).with_name('browser_reading_transfer.cjs'))],
                              capture_output=True,text=True,timeout=15)
        self.assertEqual(result.returncode,0,result.stdout+result.stderr)
