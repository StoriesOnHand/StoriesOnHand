from pathlib import Path
from contextlib import closing
from unittest.mock import Mock,patch
import json,sqlite3,tempfile,unittest
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.acquisition import Jobs,assess
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.reading_history import SCHEMA,metadata,extract,import_record,summary
from storiesonhand_web.engine import Engine

def book(**extra):return {'title':'Example Series','provider':'anilist','provider_id':'100','reading_category':'manga','author':'Example Author',**extra}
def record(identity='request:1',**extra):return {'id':identity,'status':'fulfilled','deliveryState':'complete','createdAt':'2025-01-02T03:04:05Z','updatedAt':'2025-02-03T00:00:00Z','item':metadata(book(),'ebook'),'details':{},**extra}

class ReadingHistoryTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.addCleanup(self.db.close);self.library=Library(self.db);Accounts(self.db,{'username':'owner'});self.jobs=Jobs(self.db);self.db.executescript(SCHEMA)
    def save(self,row=None,owner=1):
        with self.db:return import_record(self.library,'shelfmark:fixture',row or record(),owner)
    def test_preserves_original_time_volume_status_without_creating_jobs(self):
        self.save(record(details={'manga_volume':5}));row=self.db.execute('SELECT * FROM reading_history_import').fetchone()
        self.assertEqual(row['created_at'],'2025-01-02T03:04:05+00:00');self.assertEqual(row['status'],'fulfilled');self.assertEqual(json.loads(row['details'])['manga_volume'],5)
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
    def test_retries_and_volumes_become_one_request(self):
        self.save();self.assertFalse(self.save()['imported']);self.save(record('request:2',item=metadata(book(title='Example Series — Vol. 5',manga_volume=5),'ebook')))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1);self.assertEqual(self.db.execute('SELECT count(*) FROM reading_history_import').fetchone()[0],2)
    def test_deleted_import_does_not_resurrect(self):
        self.save()
        with self.db:self.db.execute('DELETE FROM request_state');self.db.execute('DELETE FROM request')
        self.assertFalse(self.save()['imported']);self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
    def test_native_metadata_date_and_job_are_preserved(self):
        item=metadata(book(),'ebook');item.update(description='Richer existing metadata',sourceBindings=[{'name':'Example source','sourceId':'20','mangaId':10}])
        cid=self.library.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
        rid=self.library.request(Principal(1,True),cid);jid=self.jobs.enqueue(rid,cid);old=self.db.execute('SELECT created_at FROM request').fetchone()[0]
        self.save();self.assertEqual(self.db.execute('SELECT created_at FROM request').fetchone()[0],old)
        self.assertEqual(json.loads(self.db.execute('SELECT metadata FROM catalog').fetchone()[0])['description'],'Richer existing metadata')
        self.assertEqual(self.db.execute('SELECT id FROM acquisition_job').fetchone()[0],jid)
    def test_history_completion_never_proves_full_series(self):
        self.save();inventory=Mock();inventory.matches.return_value=['existing-volume.cbz']
        self.assertEqual(summary(self.db,1,record()['item'],inventory)['state'],'partial')
        inventory.matches.return_value=[];self.assertEqual(summary(self.db,1,record()['item'],inventory)['state'],'imported')
    def test_real_book_file_can_be_ready(self):
        row=record(item=metadata({'title':'A Book','provider':'openlibrary','provider_id':'/works/OL100W'},'ebook'));self.save(row)
        inventory=Mock();inventory.matches.return_value=['book.epub'];self.assertEqual(summary(self.db,1,row['item'],inventory)['state'],'available')
    def test_invalid_or_merged_owner_is_rejected(self):
        with self.assertRaises(ValueError):self.save(owner=999)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)
    def test_merging_accounts_preserves_reading_provenance(self):
        self.save()
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(2,'reader','Reader')")
        self.save(record('request:2'),2);Accounts(self.db,{'username':'owner'}).merge(Principal(1,is_admin=True),target_id=1,source_ids=[2])
        self.assertEqual({r[0] for r in self.db.execute('SELECT request_id FROM reading_history_import')},{1})
    def test_metadata_allows_no_private_source_or_download_fields(self):
        item=metadata(book(password='must-not-survive',source_url='https://example.invalid/private',cover_url='https://covers.openlibrary.org/x?token=must-not-survive'),'ebook')
        self.assertNotIn('must-not-survive',json.dumps(item));self.assertNotIn('source_url',item);self.assertIsNone(item['cover'])
    def test_export_opens_source_read_only_and_omits_sensitive_columns(self):
        with tempfile.TemporaryDirectory() as directory:
            p=Path(directory)/'users.db'
            with closing(sqlite3.connect(p)) as db,db:
                db.execute('CREATE TABLE download_requests(id,user_id,status,delivery_state,content_type,book_data,created_at,reviewed_at,delivery_updated_at)')
                db.execute('INSERT INTO download_requests VALUES(1,2,?,?,?,?,?,?,?)',('fulfilled','complete','ebook',json.dumps(book()),'2025-01-02 03:04:05',None,None))
            before=p.read_bytes();snapshot=extract(p,'fixture');self.assertEqual(p.read_bytes(),before);self.assertEqual(snapshot['rows'][0]['createdAt'],'2025-01-02T03:04:05+00:00')
    def test_direct_download_can_match_exact_existing_book_without_duplicate(self):
        old=metadata({'title':'A Book','provider':'openlibrary','provider_id':'OL100W','author':'Example Author'},'ebook')
        cid=self.library.catalog(kind='book',provider='openlibrary',provider_id='OL100W',title=old['title'],metadata=old)
        self.library.request(Principal(1,True),cid)
        direct=metadata({'title':'A Book','provider':'shelfmark','provider_id':'download-1','author':'Example Author'},'ebook');self.save(record(item=direct))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)

    def test_cross_catalog_book_match_preserves_native_metadata_and_source_ref(self):
        old=metadata({'title':'A Book','provider':'hardcover','provider_id':'100','author':'Example Author'},'ebook');old['description']='Detailed native description'
        cid=self.library.catalog(kind='book',provider='hardcover',provider_id='100',title=old['title'],metadata=old);self.library.request(Principal(1,True),cid)
        incoming=metadata({'title':'A Book','provider':'openlibrary','provider_id':'OL100W','author':'Example Author'},'ebook');self.save(record(item=incoming))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)
        self.assertEqual(json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(cid,)).fetchone()[0])['description'],old['description'])
        self.assertEqual(json.loads(self.db.execute('SELECT details FROM reading_history_import').fetchone()[0])['sourceRef'],'openlibrary:book:OL100W')

class ChapterDispatchTests(unittest.TestCase):
    def test_source_chapter_does_not_need_fake_size_or_archive_name(self):
        item={'kind':'manhwa','title':'Example Series','language':'en'};unit={'chapterId':1,'sourceMangaId':10,'_language':{'language':'en','foreignAudio':'dual'}}
        release={'protocol':'chapters','chapterId':1,'sourceMangaId':10,'title':'Example Series · Chapter 1','size':0}
        self.assertTrue(assess(release,item,unit)['eligible'])
        for changes in ({'chapterId':2},{'sourceMangaId':20},{'chapterId':None},{'chapterId':True}):
            self.assertFalse(assess(dict(release,**changes),item,unit)['selectable'])
        self.assertFalse(assess(release,dict(item,kind='book'),unit)['eligible'])
    def test_old_chapter_job_is_verified_before_dispatch(self):
        with tempfile.TemporaryDirectory() as directory:
            db=sqlite3.connect(':memory:');lib=Library(db);Accounts(db,{'username':'owner'});jobs=Jobs(db)
            item={'kind':'manhwa','title':'Example Series','provider':'suwayomi','providerId':'10','ref':'suwayomi:manhwa:10','destination':'Manhwa','language':'en'}
            cid=lib.catalog(kind='manhwa',provider='suwayomi',provider_id='10',title=item['title'],metadata=item);rid=lib.request(Principal(1,True),cid)
            jid=jobs.enqueue(rid,cid,{'key':'chapter:1','chapterId':1,'name':'Chapter 1','number':1});job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(jid,)).fetchone()
            engine=Engine({'data_dir':directory,'services':{'suwayomi':{'catalog_sources':[{'id':'20'}]}}},None)
            engine.services=Mock();engine.services.illustrated_graphql.return_value={'chapter':{'id':1,'chapterNumber':1,'manga':{'id':10,'sourceId':'20'}}}
            with patch.object(engine,'dispatch') as dispatch:
                engine.process(db,job);dispatch.assert_called_once()
                self.assertEqual(json.loads(dispatch.call_args.args[1]['unit'])['sourceMangaId'],10)
            self.assertEqual(json.loads(db.execute('SELECT unit FROM acquisition_job WHERE id=?',(jid,)).fetchone()[0])['sourceMangaId'],10)
            db.close()

if __name__=='__main__':unittest.main()
