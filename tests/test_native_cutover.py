"""Fictional end-to-end source migration and chapter history preservation."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import unittest
from unittest.mock import patch

import test_web
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library, Principal
from storiesonhand_web import native_cutover
from storiesonhand_web.native_reading import NativeReading,series_key
from storiesonhand_web.services import Services,ServiceError


class NativeMigrationTests(unittest.TestCase):
    get=test_web.WebTests.get
    post=test_web.WebTests.post
    login=test_web.WebTests.login
    tearDown=test_web.WebTests.tearDown

    def setUp(self):
        test_web.WebTests.setUp(self)
        self.login()
        self.path=Path(self.temp.name)/'gather.sqlite3'
        self.engine=self.app.extensions['engine']
        self.engine.config.setdefault('services',{})['suwayomi']={'url':'https://fictional.test','catalog_sources':[{'id':'5'}]}
        self.url='https://www.webtoons.com/en/fantasy/migration/list?title_no=987'
        self.key=series_key('webtoon',self.url)
        self.item={'provider':'suwayomi','providerId':'42','kind':'webtoon','title':'Fictional Migration',
                   'ref':'suwayomi:webtoon:42','sourceBindings':[{'sourceId':'5','mangaId':42}]}
        self.native=dict(self.item,provider='native-reading',providerId=self.key,ref='native-reading:webtoon:'+self.key,nativeSource={'key':self.key,'source':'webtoon','url':self.url})
        with closing(sqlite3.connect(self.path)) as db:
            lib=Library(db)
            self.identity=lib.catalog(kind='webtoon',provider='suwayomi',provider_id='42',title=self.item['title'],metadata=self.item)
            self.request=lib.request(Principal(1,True),self.identity)
            self.parent=self.engine.enqueue(self.request,dict(self.item,catalogId=self.identity))
            self.old=Jobs(db).enqueue(self.request,self.identity,{'key':'chapter:99','chapterId':99,'number':3,'sourceMangaId':42})
            with db:db.execute("UPDATE acquisition_job SET state='available' WHERE id=?",(self.old,))
        self.assertEqual(self.post('/api/admin/native-reading',{'sources':['webtoon']}).status_code,200)
        self.route=f'/api/admin/native-reading/{self.identity}/migration/'

    def preview(self,old=None):
        with patch.object(native_cutover,'connector_json',side_effect=[old or {'id':42,'sourceId':'5','realUrl':self.url},[{'mangaId':42,'chapterNumber':2}]]),patch.object(NativeReading,'resolve',return_value=self.native),patch.object(NativeReading,'chapters',return_value={'items':[{'number':4,'id':'known'}],'hasMore':False}):
            return self.post(self.route+'preview',{})

    def apply(self,review,confirmation=None):
        return self.post(self.route+'apply',{'review':review,'confirmation':confirmation or self.item['title']})

    def test_restart_retains_binding_history_and_only_schedules_new_chapters(self):
        result=self.preview()
        self.assertEqual(result.status_code,200,result.json)
        self.assertEqual(result.json['through'],4)
        review=result.json['review']
        with closing(sqlite3.connect(self.path)) as db:
            db.row_factory=sqlite3.Row
            stale_job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.parent,)).fetchone()
        self.assertEqual(self.apply(review,'wrong').status_code,400)
        self.assertEqual(self.apply(review).status_code,200)
        self.assertEqual(self.apply(review).status_code,400)
        restarted=test_web.create_app(self.config,catalog=test_web.FakeCatalog())
        self.engine=restarted.extensions['engine']
        self.assertIn('webtoon',self.engine.config['native_reading_sources'])
        with closing(sqlite3.connect(self.path)) as db:
            lib=Library(db)
            self.assertEqual(lib.catalog(kind='webtoon',provider='native-reading',provider_id=self.key,title=self.native['title'],metadata=self.native),self.identity)
            lib.catalog(kind='webtoon',provider='suwayomi',provider_id='42',title=self.item['title'],metadata=self.item)
            with patch.object(self.engine.services,'illustrated_chapters') as upstream:
                self.engine.process(db,stale_job)
                upstream.assert_not_called()
            job=db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.parent,)).fetchone()
            self.assertNotEqual(job['state'],'expanding')
            self.assertEqual(self.engine.item(db,job)['nativeMigration']['sourceKey'],self.key)
            def chapter(key,n):
                return {'id':key,'chapterNumber':n,'name':'Fictional','_mangaId':self.key,'_native':{'id':key}}
            with patch.object(self.engine.services,'illustrated_chapters',return_value=[chapter('old-number',2),chapter('known',6),chapter('new',7)]):
                self.engine.process(db,job)
            units={r[0]:(r[1],r[2]) for r in db.execute('SELECT unit_key,id,state FROM acquisition_job')}
            self.assertEqual(set(units),{'title','chapter:99','chapter:new'})
            self.assertEqual(units['chapter:99'],(self.old,'available'))
            self.assertEqual(db.execute('SELECT catalog_id FROM request WHERE id=?',(self.request,)).fetchone()[0],self.identity)

    def test_new_chapter_number_and_source_id_cannot_be_rebound_by_later_feed_pages(self):
        self.assertEqual(self.apply(self.preview().json['review']).status_code,200)
        def chapter(key,number):
            return {'id':key,'chapterNumber':number,'name':'Fictional','_mangaId':self.key,'_native':{'id':key}}
        for rows in ([chapter('original',7)],[chapter('replacement',7),chapter('original',8),chapter('next',9)]):
            with closing(sqlite3.connect(self.path)) as db:
                db.row_factory=sqlite3.Row
                with patch.object(self.engine.services,'illustrated_chapters',return_value=rows):
                    parent=db.execute('SELECT * FROM acquisition_job WHERE id=?',(self.parent,)).fetchone()
                    self.engine.process(db,parent)
        with closing(sqlite3.connect(self.path)) as db:
            db.row_factory=sqlite3.Row
            jobs=Jobs(db)
            self.assertEqual({r[0] for r in db.execute("SELECT unit_key FROM acquisition_job WHERE unit_key LIKE 'chapter:%'")},
                             {'chapter:99','chapter:original','chapter:next'})
            for key,number in [('other',7),('known',12),('original',8),('historic',2)]:
                unit={'key':'chapter:'+key,'chapterId':key,'sourceMangaId':self.key,'number':number,'_native':{'id':key}}
                with self.assertRaisesRegex(ValueError,'protected series history'):jobs.enqueue(self.request,self.identity,unit)
            unit={'key':'chapter:original','chapterId':'original','sourceMangaId':self.key,'number':7,'_native':{'id':'original'}}
            original=db.execute("SELECT id FROM acquisition_job WHERE unit_key='chapter:original'").fetchone()[0]
            self.assertEqual(jobs.enqueue(self.request,self.identity,unit),original)

    def test_stale_history_and_unverified_identity_rejected(self):
        self.assertEqual(self.preview({'id':41,'sourceId':'5','realUrl':self.url}).status_code,400)
        result=self.preview()
        self.assertEqual(result.status_code,200,result.json)
        with closing(sqlite3.connect(self.path)) as db:
            with db:db.execute("UPDATE acquisition_job SET state='downloading' WHERE id=?",(self.old,))
        self.assertEqual(self.apply(result.json['review']).status_code,400)
        self.assertEqual(self.preview().status_code,400)

    def test_distinct_existing_native_record_prevents_merging(self):
        with closing(sqlite3.connect(self.path)) as db:
            Library(db).catalog(kind='webtoon',provider='native-reading',provider_id=self.key,title=self.native['title'],metadata=self.native)
        self.assertEqual(self.preview().status_code,400)

    def test_resolving_publisher_link_checks_canonical_title_block(self):
        review=self.preview().json['review']
        self.assertEqual(self.apply(review).status_code,200)
        with closing(sqlite3.connect(self.path)) as db:
            with db:db.execute("INSERT INTO blocked_title VALUES(?,?,datetime('now'))",(self.item['ref'],self.identity))
        with patch.object(NativeReading,'resolve',return_value=self.native):
            response=self.post('/api/reading-source/resolve',{'url':self.url})
        self.assertEqual(response.status_code,403)
        self.assertNotIn('item',response.json)

    def test_inconsistent_saved_identity_fails_before_connecting(self):
        with closing(sqlite3.connect(self.path)) as db:
            changed=dict(self.item,providerId='46')
            with db:db.execute('UPDATE catalog SET metadata=? WHERE id=?',(json.dumps(changed),self.identity))
        with patch.object(native_cutover,'connector_json') as network:
            self.assertEqual(self.post(self.route+'preview',{}).status_code,400)
            network.assert_not_called()

    def test_block_on_original_or_native_record_invalidates_review(self):
        result=self.preview()
        self.assertEqual(result.status_code,200,result.json)
        with closing(sqlite3.connect(self.path)) as db:
            with db:db.execute("INSERT INTO blocked_title VALUES(?,?,datetime('now'))",(self.native['ref'],self.identity))
        self.assertEqual(self.apply(result.json['review']).status_code,403)
        self.assertEqual(self.preview().status_code,403)

    def test_disabled_admin_or_source_invalidates_review(self):
        review=self.preview().json['review']
        self.post('/api/admin/native-reading',{'sources':[]})
        self.assertEqual(self.apply(review).status_code,400)
        with closing(sqlite3.connect(self.path)) as db:
            with db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.apply(review).status_code,403)
        self.assertEqual(self.preview().status_code,403)

    def test_disabled_native_source_never_falls_back(self):
        with patch.object(Services,'call') as network:
            with self.assertRaises(ServiceError):
                Services({'services':{'suwayomi':{'url':'https://fictional.test'}}}).illustrated_chapters(self.native)
            network.assert_not_called()
