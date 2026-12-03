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

    def edit_fixture(self):
        config=self.engine.config
        config.update(services={'audiobookshelf':{'url':'https://books.example.invalid','api_key':'fictional-server-key','public_url':'https://listen.example.invalid'}},
                      _audiobookshelf={'enabled':True,'libraries':['fictional-library'],'notifyImports':False})
        link={'provider':'audiobookshelf','itemId':'fictional-book','libraryId':'fictional-library'}
        record={'kind':'audiobook','title':'Fictional Book','sourceKey':signature(config),'reader':link}
        with self.db:self.db.execute("INSERT INTO inventory_item VALUES('audiobookshelf','fictional-book',?)",(json.dumps(record),))
        return {'id':'fictional-book','libraryId':'fictional-library','mediaType':'book','media':{'metadata':{'title':'Fictional Book'}}}

    def test_metadata_preview_only_patches_exact_reviewed_fields(self):
        book=self.edit_fixture();endpoint='/api/admin/audiobookshelf/books/fictional-book/metadata'
        changes={'title':'Renamed Fictional Book'}
        calls=[]
        def remote(method,path,**kwargs):
            calls.append(method)
            if method=='PATCH':book['media']['metadata'].update(kwargs['body']['metadata'])
            return book
        with patch.object(Audiobookshelf,'request',side_effect=remote):
            self.assertEqual(self.client.get(endpoint,base_url=self.url).json['fields']['title'],'Fictional Book')
            preview=self.post(endpoint,{'changes':changes})
            self.assertEqual(preview.status_code,200);self.assertEqual(preview.json['after'],changes)
            self.assertNotIn('PATCH',calls)
            bad=self.post(endpoint,{'changes':{'title':'Wrong change'},'preview':preview.json['preview']})
            self.assertGreaterEqual(bad.status_code,400);self.assertNotIn('PATCH',calls)
            result=self.post(endpoint,{'changes':changes,'preview':preview.json['preview']})
            self.assertEqual(result.status_code,200);self.assertEqual(calls.count('PATCH'),1)
            self.assertGreaterEqual(self.post(endpoint,{'changes':changes,'preview':preview.json['preview']}).status_code,400)
            self.assertEqual(calls.count('PATCH'),1)

    def test_progress_uses_only_the_member_key_and_refuses_older_snapshots(self):
        book=self.edit_fixture()
        book['userMediaProgress']={'libraryItemId':'fictional-book','currentTime':42,'duration':120,'lastUpdate':1700000000100,'isFinished':False}
        audiobook=self.library.catalog(kind='audiobook',provider='fixture',provider_id='ab',title='Fictional Book',
            metadata={'kind':'audiobook','title':'Fictional Book','provider':'fixture','providerId':'ab','ref':'fixture:audiobook:ab'})
        endpoint=f'/api/catalog/{audiobook}/audiobookshelf/fictional-book/progress'
        def remote(client,method,path,**kwargs):
            self.assertEqual((method,path),('GET','/api/items/fictional-book'))
            self.assertEqual(client.key,'fictional-one-use-key')
            self.assertEqual(kwargs['params'],{'expanded':1,'include':'progress'})
            return book
        with patch('storiesonhand_web.audiobookshelf_routes.reading_targets',return_value=[{'progressId':'fictional-book'}]),patch.object(Audiobookshelf,'request',autospec=True,side_effect=remote) as request_mock:
            initial=self.client.get(endpoint,base_url=self.url).json
            self.assertIsNone(initial['progress'])
            body={'key':'fictional-one-use-key','context':initial['context']}
            wrong=self.post(endpoint,dict(body,context='unverified'))
            self.assertGreaterEqual(wrong.status_code,400)
            request_mock.assert_not_called()
            result=self.post(endpoint,body)
            self.assertEqual(result.status_code,200);self.assertEqual(result.json['progress']['position'],42)
            book['userMediaProgress'].update(lastUpdate=1,currentTime=24)
            self.assertEqual(self.post(endpoint,body).json['progress']['position'],42)
            with self.db:
                self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(99,'fictional-member','Fictional member')")
                self.db.execute('UPDATE audiobook_progress_snapshot SET user_id=99')
            self.assertIsNone(self.client.get(endpoint,base_url=self.url).json['progress'])
            self.assertEqual(request_mock.call_count,2)
        self.assertGreaterEqual(self.client.get(endpoint,base_url=self.url).status_code,400)

    def test_one_mapped_recording_can_copy_reviewed_progress_to_native_player(self):
        book=self.edit_fixture()
        root=self.root/'existing';root.mkdir()
        self.engine.config['engine']['existing_root']=str(root)
        local=root/'Fictional recording.m4b'
        local.write_bytes(b'Fictional audiobook for private progress')
        book['media'].update(numAudioFiles=1,numTracks=1,duration=120,
            audioFiles=[{'metadata':{'path':str(local),'size':local.stat().st_size}}])
        book['userMediaProgress']={'libraryItemId':'fictional-book','currentTime':42,'duration':120,'lastUpdate':1700000000100,'isFinished':False}
        audiobook=self.library.catalog(kind='audiobook',provider='fixture',provider_id='ab',title='Fictional Book',
            metadata={'kind':'audiobook','title':'Fictional Book','provider':'fixture','providerId':'ab','ref':'fixture:audiobook:ab'})
        indexed=Audiobookshelf.record(book,'fictional-library',self.engine.inventory,signature(self.engine.config))
        self.assertTrue(indexed['mapped'])
        with self.db:
            self.db.execute('UPDATE inventory_item SET payload=? WHERE source=? AND identity=?',
                            (json.dumps(indexed),'audiobookshelf','fictional-book'))
            self.db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(?,'fixture-audio','{}','available',?,'2026-12-02')""",
                (audiobook,json.dumps({'files':[local.name],'existing':True})))
        endpoint=f'/api/catalog/{audiobook}/audiobookshelf/fictional-book/progress'
        with patch('storiesonhand_web.audiobookshelf_routes.reading_targets',return_value=[{'progressId':'fictional-book'}]),patch.object(Audiobookshelf,'request',return_value=book) as remote:
            token=self.client.get(endpoint,base_url=self.url).json['context']
            result=self.post(endpoint,{'key':'fictional-one-use-key','context':token})
            self.assertEqual(result.status_code,200,result.json)
            proof=result.json['nativePreview']['preview']
            self.assertIsNone(self.db.execute('SELECT 1 FROM native_audio_position').fetchone())
            with self.db:self.db.execute('UPDATE audiobook_progress_snapshot SET position=43')
            changed=self.post(endpoint+'/native-transfer',{'preview':proof})
            self.assertEqual(changed.status_code,400)
            with self.db:self.db.execute('UPDATE audiobook_progress_snapshot SET position=42')
            saved=self.post(endpoint+'/native-transfer',{'preview':proof})
            self.assertEqual(saved.status_code,200,saved.json)
            self.assertEqual(tuple(self.db.execute('SELECT position,duration,finished FROM native_audio_position').fetchone()),(42,120,0))
            self.assertEqual(self.post(endpoint+'/native-transfer',{'preview':proof}).status_code,400)
            remote.assert_called_once()

    def test_multipart_progress_needs_exact_order_and_never_overwrites_a_local_part(self):
        book=self.edit_fixture()
        root=self.root/'existing';root.mkdir()
        self.engine.config['engine']['existing_root']=str(root)
        paths=[root/'Track 01.mp3',root/'Track 02.mp3',root/'Track 03.mp3']
        metadata=[]
        for index,path in enumerate(paths,1):
            path.write_bytes(b'Fictional test audiobook '+bytes([index]))
            metadata.append({'path':str(path),'size':path.stat().st_size})
        tracks=[{'index':i+1,'startOffset':60*i,'duration':60,'metadata':meta} for i,meta in enumerate(metadata)]
        book['media'].update(numAudioFiles=3,numTracks=3,duration=180,
            audioFiles=[{'metadata':m} for m in metadata],tracks=list(reversed(tracks)))
        book['userMediaProgress']={'libraryItemId':'fictional-book','currentTime':95,'duration':180,'lastUpdate':1700000000100,'isFinished':False}
        audiobook=self.library.catalog(kind='audiobook',provider='fixture',provider_id='ab',title='Fictional Book',
            metadata={'kind':'audiobook','title':'Fictional Book','provider':'fixture','providerId':'ab','ref':'fixture:audiobook:ab'})
        indexed=Audiobookshelf.record(book,'fictional-library',self.engine.inventory,signature(self.engine.config))
        self.assertTrue(indexed['mapped'])
        with self.db:
            self.db.execute('UPDATE inventory_item SET payload=? WHERE source=? AND identity=?',
                            (json.dumps(indexed),'audiobookshelf','fictional-book'))
            self.db.execute("""INSERT INTO acquisition_job(catalog_id,unit_key,unit,state,imported,updated)
                VALUES(?,'fixture-audio','{}','available',?,'2026-12-02')""",
                (audiobook,json.dumps({'files':[p.name for p in paths],'existing':True})))
        endpoint=f'/api/catalog/{audiobook}/audiobookshelf/fictional-book/progress'
        with patch('storiesonhand_web.audiobookshelf_routes.reading_targets',return_value=[{'progressId':'fictional-book'}]),patch.object(Audiobookshelf,'request',return_value=book):
            token=self.client.get(endpoint,base_url=self.url).json['context']
            def preview():return self.post(endpoint,{'key':'fictional-one-use-key','context':token}).json['nativePreview']
            tracks[1]['metadata'],tracks[2]['metadata']=tracks[2]['metadata'],tracks[1]['metadata']
            self.assertIsNone(preview())
            tracks[1]['metadata'],tracks[2]['metadata']=tracks[2]['metadata'],tracks[1]['metadata']
            tracks[1]['startOffset']=61
            self.assertIsNone(preview())
            tracks[1]['startOffset']=60
            result=preview()
            self.assertEqual((result['part'],result['parts'],result['position']),(2,3,35))
            proof=result['preview']
            from storiesonhand_web.book_reader import edition_key
            third=edition_key(paths[2],paths[2].stat())
            with self.db:self.db.execute('INSERT INTO native_audio_position VALUES(?,?,?,?,?,?,?,?)',
                                         (1,audiobook,third,10,60,0,'a'*24,100))
            self.assertEqual(self.post(endpoint+'/native-transfer',{'preview':proof}).status_code,400)
            self.assertEqual(self.db.execute('SELECT count(*) FROM native_audio_position').fetchone()[0],1)
            self.assertIsNone(preview())
            with self.db:self.db.execute('DELETE FROM native_audio_position')
            saved=self.post(endpoint+'/native-transfer',{'preview':proof})
            self.assertEqual(saved.status_code,200,saved.json)
            rows=self.db.execute('SELECT position,duration,finished FROM native_audio_position ORDER BY updated').fetchall()
            self.assertEqual([tuple(row) for row in rows],[(60,60,1),(35,60,0)])
