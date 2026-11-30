"""Real adapter/index code with fictional transport and temporary audio files."""
from contextlib import closing
from pathlib import Path
from unittest.mock import patch,Mock
import copy
import json
import threading
import time
import unittest

import test_video_workflows as fixtures
import test_worker_concurrency as web_fixtures
from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web.audiobookshelf import Audiobookshelf,signature
from storiesonhand_web.audiobookshelf_routes import AudiobookWork
from storiesonhand_web.inventory import LibraryInventory
from storiesonhand_web.readers import reading_targets
from storiesonhand_web.services import ServiceError


class AudiobookTests(unittest.TestCase):
    def setUp(self):
        fixtures.VideoWorkflowTests.setUp(self)
        Accounts(self.db,{'username':'Fictional owner'})
        self.config.update(disable_background=True,services={'audiobookshelf':{'url':'https://books.example.invalid','public_url':'https://listen.example.invalid','api_key':'fictional'}},
            _audiobookshelf={'enabled':True,'libraries':['fictional-library'],'notifyImports':False,'actorId':1})
        self.inv=LibraryInventory(self.config);self.engine.inventory=self.inv
        self.folder=self.library/'Audiobooks'/'Fictional Book';self.folder.mkdir(parents=True);(self.folder/'recording.m4b').write_bytes(b'fictional recording')
        self.row={'id':'fictional-book','libraryId':'fictional-library','mediaType':'book','path':str(self.folder),'isFile':False,'media':{'numAudioFiles':1,'numTracks':1,'duration':3600,'audioFiles':[{'metadata':{'path':str(self.folder/'recording.m4b'),'size':len(b'fictional recording')},'exclude':False}],
            'metadata':{'title':'Fictional Book','authors':[{'name':'Alice Doe'},{'name':'Bob Roe'}],'narrators':['Jane Reader','Joe Reader'],'isbn':'9780306406157'}}}
        self.item={'kind':'audiobook','title':'Fictional Book','ref':'openlibrary:audiobook:fictional','authors':['Alice Doe','Bob Roe'],'isbn':['9780306406157']}

    def book_record(self,row=None):return Audiobookshelf.record(row or self.row,'fictional-library',self.inv,signature(self.config))

    def index(self,record=None):
        with closing(self.inv.connection()) as db,db:db.execute("INSERT OR REPLACE INTO inventory_item VALUES('audiobookshelf','fictional-book',?)",(json.dumps(record or self.book_record()),))
        self.inv.reload()

    def test_real_record_preserves_authors_narrators_isbn_and_actual_files(self):
        record=self.book_record();self.assertEqual(record['authors'],['Alice Doe','Bob Roe']);self.assertEqual(record['narrators'],['Jane Reader','Joe Reader'])
        self.assertEqual(record['isbn'],['9780306406157']);self.assertTrue(record['mapped']);self.assertEqual(len(record['paths']),1)
        self.index(record);self.assertEqual(len(self.inv.matches(self.item)),1)

    def test_zero_playable_tracks_and_ebook_only_entries_never_become_available(self):
        row=copy.deepcopy(self.row);row['media']['numTracks']=0;self.assertIsNone(self.book_record(row))
        row['media']['numAudioFiles']=0;self.assertIsNone(self.book_record(row))

    def test_remote_catalog_without_all_local_files_stays_unmapped(self):
        row=copy.deepcopy(self.row);row['media']['numAudioFiles']=2;row['media']['numTracks']=2
        self.assertFalse(self.book_record(row)['mapped'])
        row['media']['audioFiles'][0]['metadata']['path']=str(self.root/'unapproved'/'recording.m4b');self.assertEqual(self.book_record(row)['paths'],[])

    def test_explicit_edition_restrictions_are_not_fulfilled_by_other_recording(self):
        self.index()
        good=dict(self.item,wantedEdition={'isbn':['9780306406157'],'narrators':['Jane Reader'],'durationSeconds':3600,'trackCount':1})
        self.assertTrue(self.inv.matches(good))
        for edition in ({'isbn':['9780140328721']},{'narrators':['Another Reader']},{'durationSeconds':9000},{'trackCount':3},{'production':'dramatized'}):
            self.assertFalse(self.inv.matches(dict(self.item,wantedEdition=edition)))

    def test_reader_link_uses_public_item_url_and_connection_changes_invalidate_matches(self):
        self.index();links=reading_targets(self.config,self.inv,self.item)
        self.assertEqual(links[0]['url'],'https://listen.example.invalid/item/fictional-book')
        self.assertNotIn('fictional',links[0]['url'].split('?')[-1] if '?' in links[0]['url'] else '')
        self.config['services']['audiobookshelf']['api_key']='changed-fictional'
        self.assertEqual(self.inv.matches(self.item),[]);self.assertEqual(reading_targets(self.config,self.inv,self.item),[])

    def test_paged_inventory_uses_structured_metadata_and_keeps_record_id(self):
        client=Audiobookshelf(self.config)
        def response(method,path,**kwargs):
            if path.endswith('/batch/get'):
                self.assertEqual(kwargs['body'],{'libraryItemIds':['fictional-book']})
                return {'libraryItems':[self.row]}
            return {'results':[{'id':'fictional-book','mediaType':'book','media':{'numAudioFiles':1,'numTracks':1}}],'total':1}
        with patch.object(client,'libraries',return_value=[{'id':'fictional-library','name':'Books'}]),patch.object(client,'request',side_effect=response) as remote:
            rows=client.inventory(self.inv)
        self.assertEqual(rows[0][0],'fictional-book');self.assertEqual(rows[0][1]['authors'],['Alice Doe','Bob Roe'])
        self.assertEqual(remote.call_args_list[0].kwargs['params']['minified'],1)

    def test_minified_list_is_enriched_by_id_without_assuming_batch_order(self):
        client=Audiobookshelf(self.config);other=copy.deepcopy(self.row);other.update(id='another-book');other['media']['metadata']['title']='Another Book'
        def response(method,path,**kwargs):
            if path.endswith('/batch/get'):return {'libraryItems':[other,self.row]}
            return {'results':[{'id':row['id'],'mediaType':'book','media':{'numAudioFiles':1,'numTracks':1,'metadata':{'authorName':'Alice Doe, Bob Roe'}}} for row in (self.row,other)],'total':2}
        with patch.object(client,'libraries',return_value=[{'id':'fictional-library'}]),patch.object(client,'request',side_effect=response):rows=dict(client.inventory(self.inv))
        self.assertEqual(rows['fictional-book']['title'],'Fictional Book');self.assertEqual(rows['fictional-book']['authors'],['Alice Doe','Bob Roe'])

    def test_expanded_metadata_cannot_escape_selected_library_or_declared_file_identity(self):
        client=Audiobookshelf(self.config);other=copy.deepcopy(self.row);other['libraryId']='unselected-library'
        def response(method,path,**kwargs):
            return {'libraryItems':[other]} if path.endswith('/batch/get') else {'results':[{'id':'fictional-book','mediaType':'book','media':{'numTracks':1}}],'total':1}
        with patch.object(client,'libraries',return_value=[{'id':'fictional-library'}]),patch.object(client,'request',side_effect=response),self.assertRaises(ServiceError):client.inventory(self.inv)
        other=copy.deepcopy(self.row);other['media']['audioFiles'][0]['metadata']['size']+=1
        self.assertFalse(self.book_record(other)['mapped'])

    def test_transport_keeps_bearer_key_out_of_urls_and_disallows_redirects(self):
        response=Mock(status_code=200);response.iter_content.return_value=[b'{"libraries":[]}'];response.__enter__=Mock(return_value=response);response.__exit__=Mock(return_value=False)
        with patch('storiesonhand_web.audiobookshelf.requests.Session') as factory:
            session=factory.return_value.__enter__.return_value;session.request.return_value=response
            self.assertEqual(Audiobookshelf(self.config).libraries(),[])
            args,kwargs=session.request.call_args
            self.assertEqual(kwargs['headers']['Authorization'],'Bearer fictional');self.assertFalse(kwargs['allow_redirects']);self.assertFalse(session.trust_env)
            self.assertNotIn('fictional',args[1]);self.assertNotIn('token',args[1])

    def test_skipped_rows_still_count_towards_the_scan_budget(self):
        client=Audiobookshelf(self.config);calls=0
        def page(*args,**kwargs):
            nonlocal calls
            offset=calls*100;calls+=1
            return {'results':[{'id':'ignored-'+str(n),'mediaType':'book','media':{'numAudioFiles':0,'numTracks':0}} for n in range(offset,offset+100)],'total':20100}
        with patch.object(client,'libraries',return_value=[{'id':'fictional-library'}]),patch.object(client,'request',side_effect=page),self.assertRaises(ServiceError):client.inventory(self.inv)
        self.assertEqual(calls,200)

    def test_pending_automatic_notice_is_dropped_after_opt_out(self):
        self.config['_audiobookshelf']['notifyImports']=True
        work=AudiobookWork(self.engine);self.addCleanup(lambda:work.executor.shutdown(wait=True))
        started=threading.Event();release=threading.Event()
        def libraries(*args):started.set();self.assertTrue(release.wait(3));return [{'id':'fictional-library'}]
        try:
            with patch.object(Audiobookshelf,'libraries',side_effect=libraries),patch.object(Audiobookshelf,'rescan') as rescan:
                work.queue(1,'rescan',automatic=True);self.assertTrue(started.wait(2));work.notice()
                self.config['_audiobookshelf'].update(enabled=False,notifyImports=False);release.set()
                deadline=time.monotonic()+3
                while work.busy and time.monotonic()<deadline:time.sleep(.01)
                rescan.assert_not_called();self.assertFalse(work.busy)
        finally:release.set()


class AudiobookRouteTests(unittest.TestCase):
    setUp=web_fixtures.WorkerConcurrencyTests.setUp
    finish=web_fixtures.WorkerConcurrencyTests.finish
    post=web_fixtures.WorkerConcurrencyTests.post

    def test_book_list_honors_content_categories_and_age_before_totals(self):
        config=self.engine.config;config.update(services={'audiobookshelf':{'url':'https://books.example.invalid','api_key':'fictional'}},_audiobookshelf={'enabled':True,'libraries':['fictional-library'],'notifyImports':False})
        record={'kind':'audiobook','ref':'audiobookshelf:audiobook:fictional-book','title':'Restricted fictional audiobook','sourceKey':signature(config),'paths':['/private/fictional/audio.m4b'],'authors':[],'narrators':[]}
        with self.db:self.db.execute("INSERT INTO inventory_item VALUES('audiobookshelf','fictional-book',?)",(json.dumps(record),))
        ContentPolicies(self.db).save(1,{'allowedKinds':['movie']})
        result=self.client.get('/api/admin/audiobookshelf/books',base_url=self.url)
        self.assertEqual(result.status_code,200);self.assertEqual(result.json['total'],0)
        ContentPolicies(self.db).save(1,{'allowedKinds':['audiobook'],'age':12})
        self.assertEqual(self.client.get('/api/admin/audiobookshelf/books',base_url=self.url).json['total'],0)
        ContentPolicies(self.db).save(1,{'allowedKinds':['audiobook'],'age':None})
        result=self.client.get('/api/admin/audiobookshelf/books',base_url=self.url)
        self.assertEqual(result.json['total'],1);self.assertNotIn('/private/',json.dumps(result.json));self.assertNotIn('api_key',json.dumps(result.json))

    def test_saving_selection_requires_csrf_and_does_not_grant_listening_accounts(self):
        body={'enabled':False,'libraries':[],'notifyImports':False}
        self.assertEqual(self.client.post('/api/admin/audiobookshelf/settings',json=body,base_url=self.url).status_code,403)
        self.assertEqual(self.post('/api/admin/audiobookshelf/settings',body).status_code,200)
        with self.db:self.db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.client.get('/api/admin/audiobookshelf/books',base_url=self.url).status_code,403)
