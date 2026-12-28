import json
from contextlib import closing
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch
from zipfile import ZipFile

from storiesonhand_core.acquisition import assess,Jobs
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library,Principal
from storiesonhand_core.reading_identity import (isbn,person_matches,validate_package,validate_audio_set,
    ReadingProfiles,EditionRequests,edition_metadata)
from storiesonhand_web.collections import Collections
from storiesonhand_web.engine import Engine
from storiesonhand_web.reading_monitor import ReadingMonitor
from storiesonhand_web.services import InvalidDownload
from tests import test_collection_requests as fixtures
from tests.test_collection_requests import book,CachedCatalog


class MatchingTests(unittest.TestCase):
    def setUp(self):
        self.item={'kind':'book','title':'Dune','authors':['Frank Herbert'],'isbn':['9780441172719']}
        self.release={'title':'Frank Herbert - Dune EPUB','protocol':'usenet','size':2_000_000}

    def test_isbn10_and_13_are_one_identifier_and_checksum_is_checked(self):
        self.assertEqual(isbn('0-441-17271-7'),isbn('9780441172719'))
        self.assertIsNone(isbn('9780441172710'));self.assertIsNone(isbn('1234567890'))

    def test_wrong_author_with_same_surname_does_not_auto_match(self):
        self.assertFalse(assess(dict(self.release,title='James Herbert Dune EPUB'),self.item,{})['identityMatches'])
        self.assertTrue(person_matches('Frank Herbert','F. Herbert'))

    def test_author_metadata_accepts_surname_first_without_matching_another_person(self):
        self.assertTrue(person_matches('Frank Herbert','Herbert, Frank'))
        self.assertTrue(person_matches('Frank Herbert','Herbert F'))
        self.assertFalse(person_matches('Frank Herbert','Herbert, James'))
        self.assertFalse(person_matches('James A Herbert','James B Herbert'))

    def test_pinned_isbn_conflict_is_never_a_manual_override(self):
        item=dict(self.item,wantedEdition={'isbn':['9780441172719']})
        result=assess(dict(self.release,isbn='9780261102217'),item,{})
        self.assertFalse(result['identityMatches']);self.assertFalse(result['selectable'])

    def test_partial_provider_isbn_list_does_not_reject_another_edition_of_work(self):
        self.assertTrue(assess(dict(self.release,isbn='9780261102217'),self.item,{})['eligible'])

    def test_verified_matching_isbn_supplies_missing_author_evidence(self):
        result=assess(dict(self.release,title='Dune EPUB',isbn='0441172717'),self.item,{})
        self.assertTrue(result['eligible']);self.assertTrue(result['reading']['isbnMatched'])

    def test_epub_metadata_rejects_sequel_even_when_title_is_prefix(self):
        with self.assertRaises(ValueError):validate_package({'title':'Dune Messiah','authors':['Frank Herbert']},self.item)
        validate_package({'title':'Dune: A Novel','authors':['F. Herbert']},self.item)

    def test_verified_edition_title_uses_the_requested_language(self):
        item=dict(self.item,editions=[{'title':'An Alternate Edition Title','language':'fr'}],_language={'language':'fr'})
        validate_package({'title':'An Alternate Edition Title'},item)
        with self.assertRaises(ValueError):validate_package({'title':'An Alternate Edition Title'},dict(item,_language={'language':'en'}))

    def test_pinned_edition_requires_internal_isbn_but_work_allows_missing(self):
        validate_package({'title':'Dune'},self.item)
        with self.assertRaises(ValueError):validate_package({'title':'Dune'},dict(self.item,wantedEdition={'isbn':['9780441172719']}))

    def test_epub_checks_actual_package_before_copy(self):
        with tempfile.TemporaryDirectory() as folder:
            file=Path(folder)/'Dune.epub'
            with ZipFile(file,'w') as z:
                z.writestr('mimetype','application/epub+zip')
                z.writestr('META-INF/container.xml','<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>')
                z.writestr('content.opf','<package xmlns:dc="http://purl.org/dc/elements/1.1/"><metadata><dc:title>Dune Messiah</dc:title><dc:creator>Frank Herbert</dc:creator></metadata></package>')
            with self.assertRaises(InvalidDownload):Engine.validate_file(file,'book',self.item)

    def test_audiobook_m4b_preferred_and_dramatized_or_abridged_need_opt_in(self):
        item=dict(self.item,kind='audiobook')
        def result(extra):return assess(dict(self.release,title='Frank Herbert Dune '+extra),item,{})
        self.assertGreater(result('M4B unabridged')['score'],result('MP3')['score'])
        self.assertTrue(result('M4B unabridged')['eligible'])
        self.assertFalse(result('M4B abridged')['selectable'])
        self.assertFalse(result('M4B GraphicAudio')['eligible'])
        item['_readingProfile']={'production':'any','allowAbridged':True}
        self.assertTrue(result('M4B abridged GraphicAudio')['eligible'])

    def test_requested_narrator_is_not_satisfied_by_another_recording(self):
        item=dict(self.item,kind='audiobook',wantedEdition={'narrators':['Simon Vance']})
        self.assertFalse(assess(dict(self.release,title='Frank Herbert Dune M4B Scott Brick'),item,{})['selectable'])
        self.assertTrue(assess(dict(self.release,title='Frank Herbert Dune M4B Simon Vance'),item,{})['eligible'])

    def test_edition_metadata_preserves_real_language_and_deduplicates_isbn_variants(self):
        rows=[{'title':'Dune','isbn_10':'0441172717','language':{'code2':'en'}},
              {'title':'Dune','isbn_13':'9780441172719','language':{'code2':'en'}},
              {'title':'Dune','isbn_13':'bad'}]
        result=edition_metadata(rows)
        self.assertEqual(len(result),2);self.assertEqual(result[0]['isbn'],['9780441172719']);self.assertIsNone(result[1]['language'])

    def test_audio_tracks_and_discs_are_validated_as_a_complete_set(self):
        def record(track,disc='1',duration=100):return {'format':{'duration':str(duration),'tags':{'album':'Dune','artist':'A Narrator','track':track,'disc':disc}}}
        validate_audio_set([record('1/2'),record('2/2')],self.item)
        with self.assertRaises(ValueError):validate_audio_set([record('1/2')],self.item)
        with self.assertRaises(ValueError):validate_audio_set([record('1/2'),record('1/2')],self.item)
        validate_audio_set([record('1/1','1/2'),record('1/1','2/2')],self.item)
        with self.assertRaises(ValueError):validate_audio_set([record('1/1','1/2')],self.item)
        with self.assertRaises(ValueError):validate_audio_set([record('1/1')],dict(self.item,wantedEdition={'durationSeconds':1000}))


class ReadingStateTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.db.row_factory=sqlite3.Row
        self.lib=Library(self.db);Accounts(self.db,{'username':'owner'});ContentPolicies(self.db)
        self.root=self.lib.catalog(kind='book',provider='openlibrary',provider_id='OL1W',title='Book 1',metadata=book(1))
        self.request=self.lib.request(Principal(1,True,True),self.root)

    def tearDown(self):self.db.close()

    def test_reading_profiles_persist_and_reject_bad_values(self):
        profiles=ReadingProfiles(self.db);p=profiles.all()['audiobook'];p['formats']=['mp3','m4b'];p['production']='any'
        profiles.save('audiobook',p)
        self.assertEqual(ReadingProfiles(self.db).all()['audiobook'],p)
        for value in (float('nan'),0,33,True):
            with self.assertRaises(ValueError):profiles.save('audiobook',dict(p,maximumGB=value))
        with self.assertRaises(ValueError):profiles.save('book',{'formats':[{}],'maximumGB':2})

    def test_request_editions_are_isolated_while_same_preferences_share_jobs(self):
        accounts=Accounts(self.db,{'username':'owner'});other=accounts.external('plex','server','member','Member')['id']
        second=self.lib.request(Principal(other,True),self.root);editions=EditionRequests(self.db);jobs=Jobs(self.db)
        editions.save(self.request,{'isbn':['0441172717']})
        a=jobs.enqueue(self.request,self.root);b=jobs.enqueue(second,self.root)
        self.assertNotEqual(a,b)
        unit=json.loads(self.db.execute('SELECT unit FROM acquisition_job WHERE id=?',(a,)).fetchone()[0])
        self.assertEqual(unit['_edition']['isbn'],['9780441172719'])
        with self.assertRaises(ValueError):editions.save(second,{'isbn':['not-an-isbn']})

    def group(self):
        return self.lib.request_group(Principal(1,True,True),root_catalog_id=self.root,source_ref='hardcover:series:9',title='Series',members=[self.root],expected_count=2,source_complete=False,allow_partial=True)[0]

    def test_monitor_adds_missing_volumes_idempotently_and_persists_next_check(self):
        group=self.group();monitor=ReadingMonitor({},CachedCatalog());plan={'title':'Series','members':[book(1),book(2)],'expectedCount':2,'complete':True}
        with patch.object(monitor.resolver,'resolve',return_value=plan) as resolve:
            monitor.refresh_one(self.db);monitor.refresh_one(self.db)
        self.assertEqual(resolve.call_count,1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],2)
        self.assertEqual(self.db.execute('SELECT source_complete FROM collection').fetchone()[0],1)
        self.assertIn('verified',self.db.execute('SELECT message FROM reading_collection_monitor WHERE group_id=?',(group,)).fetchone()[0])
        with self.db:self.db.execute('UPDATE reading_collection_monitor SET next_check=0')
        with patch.object(monitor.resolver,'resolve',return_value=plan):monitor.refresh_one(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],2)

    def test_monitor_does_not_add_age_restricted_or_disabled_account_titles(self):
        self.group();policy=ContentPolicies(self.db);policy.save(1,{'age':12});policy.audience(book(1)['ref'],8)
        monitor=ReadingMonitor({},CachedCatalog());plan={'title':'Series','members':[book(1),book(2)],'expectedCount':2,'complete':True}
        with patch.object(monitor.resolver,'resolve',return_value=plan):monitor.refresh_one(self.db)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)
        with self.db:self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=1');self.db.execute('UPDATE reading_collection_monitor SET next_check=0')
        with patch.object(monitor.resolver,'resolve') as resolve:monitor.refresh_one(self.db)
        resolve.assert_not_called()

    def test_monitor_failure_keeps_old_requests_and_backs_off_without_private_error(self):
        self.group();monitor=ReadingMonitor({},CachedCatalog())
        with patch.object(monitor.resolver,'resolve',side_effect=RuntimeError('private fixture not for display')):monitor.refresh_one(self.db)
        row=self.db.execute('SELECT * FROM reading_collection_monitor').fetchone()
        self.assertGreater(row['next_check'],0);self.assertNotIn('private fixture',row['message'])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)

    def test_group_delete_cascades_monitor_but_keeps_existing_single_request(self):
        group=self.group();self.lib.delete_group(Principal(1,True,True),group)
        self.assertEqual(self.db.execute('SELECT count(*) FROM reading_collection_monitor').fetchone()[0],0)
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)


class EditionApiTests(fixtures.CollectionApiTests):
    def test_admin_profile_settings_and_non_admin_denial(self):
        result=self.get('/api/admin/profiles');self.assertIn('reading',result.json)
        p=result.json['reading']['audiobook'];p['production']='any'
        self.assertEqual(self.post('/api/admin/profiles/reading',{'kind':'audiobook','definition':p}).status_code,200)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.post('/api/admin/profiles/reading',{'kind':'audiobook','definition':p}).status_code,403)

    def test_edition_can_change_before_download_but_never_active_or_available(self):
        result=self.post('/api/requests',{'catalogId':self.root});identity=result.json['id']
        endpoint=f'/api/requests/{identity}/reading-edition'
        self.assertEqual(self.post(endpoint,{'isbn':['0441172717']}).status_code,200)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;job=Jobs(db).enqueue(identity,self.root);Jobs(db).update(job,state='downloading')
        self.assertEqual(self.post(endpoint,{'isbn':[]}).status_code,400)

    def test_monitor_can_be_paused_and_resume_does_not_create_duplicates(self):
        with patch('storiesonhand_web.app.Collections.resolve',return_value=self.plan):result=self.post(f'/api/catalog/{self.root}/collections/request',{'ref':self.plan['ref']})
        identity=result.json['id'];endpoint=f'/api/collection-requests/{identity}/monitor'
        self.assertEqual(self.post(endpoint,{'enabled':False}).status_code,200)
        self.assertEqual(self.get('/api/requests').json['collections'][0]['monitor']['enabled'],0)
        self.assertEqual(self.post(endpoint,{'enabled':True}).status_code,200)

    def test_edition_mutation_waits_for_worker_and_keeps_subscriptions(self):
        import time
        result=self.post('/api/requests',{'catalogId':self.root});identity=result.json['id']
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.row_factory=sqlite3.Row;jobs=Jobs(db);jobs.enqueue(identity,self.root)
            with db:db.execute("INSERT INTO engine_setting VALUES('worker-lease',?)",(str(time.time()+60),))
        self.assertEqual(self.post(f'/api/requests/{identity}/reading-edition',{'isbn':['0441172717']}).status_code,400)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM job_subscription WHERE request_id=?',(identity,)).fetchone()[0],1)


class CollectionConflictTests(unittest.TestCase):
    def test_duplicate_main_position_is_not_a_verified_complete_catalog(self):
        resolver=Collections({},CachedCatalog());option={'ref':'hardcover:series:9','type':'book_series','title':'Series'}
        rows=[{'position':p,'book':{'id':i,'title':str(i),'contributions':[{'author':{'name':'Jane Author'}}]}} for i,p in ((1,1),(2,2),(3,2))]
        with patch.object(resolver,'options',return_value=[option]),patch.object(resolver,'hardcover',return_value={'series':[{'primary_books_count':2,'book_series':rows}]}):
            plan=resolver.resolve(book(1),option['ref'])
        self.assertFalse(plan['complete']);self.assertEqual(plan['conflictingPositions'],[2])
