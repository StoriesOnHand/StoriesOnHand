"""Fictional native-series requests, scoped subscription expansion and restart."""
from contextlib import closing
from pathlib import Path
import json
import sqlite3
import unittest
from unittest.mock import patch

import test_web
from storiesonhand_core import chapter_scope
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library, Principal
from storiesonhand_web.native_reading import NativeReading, series_key


class NativeChapterSelectionTests(unittest.TestCase):
    get=test_web.WebTests.get
    post=test_web.WebTests.post
    login=test_web.WebTests.login
    tearDown=test_web.WebTests.tearDown

    def setUp(self):
        test_web.WebTests.setUp(self)
        self.login()
        self.path=Path(self.temp.name)/'gather.sqlite3'
        self.url='https://www.webtoons.com/en/fantasy/fictional-ranges/list?title_no=987'
        self.key=series_key('webtoon',self.url)
        self.item={'provider':'native-reading','providerId':self.key,'kind':'webtoon','title':'Fictional Ranges',
                   'ref':'native-reading:webtoon:'+self.key,'nativeSource':{'source':'webtoon','url':self.url,'key':self.key}}
        with closing(sqlite3.connect(self.path)) as db:
            self.identity=Library(db).catalog(kind='webtoon',provider='native-reading',provider_id=self.key,title=self.item['title'],metadata=self.item)
        self.assertEqual(self.post('/api/admin/native-reading',{'sources':['webtoon']}).status_code,200)

    def select(self,start,end):
        return self.post('/api/requests',{'catalogId':self.identity,'chapterSelection':{'from':start,'through':end}})

    def test_invalid_selection_is_atomic_even_for_new_requests(self):
        for first,last in ((True,1),(2,1),(-1,0),(1.0023,2),('1',2),(0,1000000)):
            with self.subTest(first=first,last=last):
                self.assertEqual(self.select(first,last).status_code,400)
        with closing(sqlite3.connect(self.path)) as db:
            for table in ('request','request_budget','request_chapter_scope','acquisition_job'):
                self.assertEqual(db.execute('SELECT count(*) FROM '+table).fetchone()[0],0)

    def test_ranges_merge_while_paused_and_whole_series_requires_explicit_choice(self):
        first=self.select(1.5,3)
        self.assertEqual(first.status_code,201)
        request_id=first.json['id']
        self.assertEqual(self.select(2,5).json['id'],request_id)
        self.assertEqual(self.select(9,9).json['id'],request_id)
        self.post('/api/requests',{'catalogId':self.identity})
        with closing(sqlite3.connect(self.path)) as db:
            self.assertEqual(chapter_scope.get(db,request_id)['ranges'],[[1.5,5],[9,9]])
            self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
        with patch.object(NativeReading,'chapters',return_value={'items':[],'hasMore':False}):
            payload=self.get(f'/api/catalog/{self.identity}/chapters').json
            self.assertEqual(payload['chapterRanges'],[[1.5,5],[9,9]])
            self.assertFalse(payload['wholeSeries'])
        self.assertEqual(self.post('/api/requests',{'catalogId':self.identity,'chapterSelection':'all'}).status_code,201)
        self.assertEqual(self.select(4,5).status_code,400)
        with closing(sqlite3.connect(self.path)) as db:
            self.assertIsNone(chapter_scope.get(db,request_id))
            self.assertEqual(db.execute('SELECT count(*) FROM request_budget').fetchone()[0],1)

    def test_private_ranges_share_only_selected_chapters_and_recheck_source_identity(self):
        picked=self.select(1.5,2).json['id']
        engine=self.client.application.extensions['engine']
        with closing(sqlite3.connect(self.path)) as db:
            library=Library(db);jobs=Jobs(db)
            with db:db.execute("INSERT INTO gather_user(id,username,display_name,can_request) VALUES(27,'fictional','Fictional',1)")
            whole=library.request(Principal(27,True),self.identity)
            roots=[engine.enqueue(request,dict(self.item,catalogId=self.identity)) for request in (whole,picked)]
            self.assertNotEqual(*roots)
            def row(n):
                native={'source':'webtoon','url':self.url,'number':n,'id':str(n),'series':self.url}
                return dict(id=str(n),name='Fictional chapter',chapterNumber=n,_mangaId=self.key,_native=native)
            with patch.object(engine.services,'illustrated_chapters',return_value=[row(1),row(1.5),row(2),row(3)]):
                for root in roots:
                    engine.process(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(root,)).fetchone())
            def subscribed(request):
                return {r[0]:r[1] for r in db.execute("SELECT j.unit_key,j.id FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.unit_key!='title'",(request,))}
            all_jobs=subscribed(whole)
            self.assertEqual(set(all_jobs),{'chapter:1','chapter:1.5','chapter:2','chapter:3'})
            self.assertEqual(subscribed(picked),{key:all_jobs[key] for key in ('chapter:1.5','chapter:2')})
            with self.assertRaises(ValueError):
                jobs.enqueue(picked,self.identity,{'key':'chapter:3','number':3,'sourceMangaId':self.key})
            with self.assertRaises(ValueError):
                jobs.enqueue(picked,self.identity,{'key':'chapter:2','number':2,'sourceMangaId':'different-source'})
            self.assertEqual(self.select(3,3).status_code,201)
            self.assertEqual(subscribed(picked),{key:all_jobs[key] for key in ('chapter:1.5','chapter:2','chapter:3')})
            with db:db.execute("UPDATE request_approval SET state='pending' WHERE request_id=?",(picked,))
            with self.assertRaises(PermissionError):
                jobs.enqueue(picked,self.identity,{'key':'chapter:2','number':2,'sourceMangaId':self.key})

    def test_monitor_rechecks_only_its_ranges_after_restart_and_source_removal(self):
        request_id=self.select(5,5).json['id']
        engine=self.client.application.extensions['engine']
        root=engine.enqueue(request_id,dict(self.item,catalogId=self.identity))
        with closing(sqlite3.connect(self.path)) as db:
            db.row_factory=sqlite3.Row
            jobs=Jobs(db)
            jobs.set_enabled(True)
            with db:db.execute("UPDATE acquisition_job SET state='monitoring',updated='2001-01-01' WHERE id=?",(root,))
            with patch.object(engine,'process') as resumed:engine.tick()
            self.assertEqual(json.loads(resumed.call_args.args[1]['unit'])['_chapterScope']['ranges'],[[5,5]])
            self.assertEqual(self.post('/api/admin/native-reading',{'sources':[]}).status_code,200)
            with patch.object(engine.services,'illustrated_chapters') as fetch:
                engine.process(db,db.execute('SELECT * FROM acquisition_job WHERE id=?',(root,)).fetchone())
                fetch.assert_not_called()
            self.assertEqual(db.execute('SELECT state FROM acquisition_job WHERE id=?',(root,)).fetchone()[0],'waiting')
            self.assertEqual(self.select(6,6).status_code,400)
