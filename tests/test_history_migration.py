from contextlib import closing
from pathlib import Path
import json,secrets,sqlite3,tempfile,time,unittest
from unittest.mock import Mock,patch
from storiesonhand_core.accounts import Accounts,AuthSessions
from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.history import SCHEMA,import_record,imported_summary,match_account
from storiesonhand_core.library import Library,Principal
from storiesonhand_web.migration import HistoryMigration,SeerrSource
from storiesonhand_web.catalog import Catalog
from storiesonhand_web.catalog import CatalogUnavailable
from storiesonhand_web.services import ServiceError
from storiesonhand_web.app import create_app
from owner_fixture import owner_proof


def item(kind='movie'):
    return {'provider':'tmdb','providerId':'10','kind':kind,'ref':'tmdb:'+kind+':10','title':'Example title',
            'destination':'Movies' if kind=='movie' else 'TV Shows','seasonCounts':{'1':2,'2':3}}


def source(identity=1,kind='movie',**changes):
    return {'id':identity,'userId':1,'type':kind,'tmdbId':'10','status':5,'mediaStatus':5,
            'createdAt':'2025-01-02T03:04:05Z','updatedAt':'2025-02-01T00:00:00Z',
            'is4k':False,'seasons':[{'seasonNumber':1,'status':5}],**changes}


class HistoryTests(unittest.TestCase):
    def setUp(self):
        self.db=sqlite3.connect(':memory:');self.addCleanup(self.db.close)
        self.library=Library(self.db);Accounts(self.db,{'username':'owner'});self.jobs=Jobs(self.db)
        self.db.executescript(SCHEMA+"CREATE TABLE request_state(request_id INTEGER PRIMARY KEY REFERENCES request(id),state TEXT,origin TEXT);")

    def save(self,row=None,metadata=None):
        with self.db:return import_record(self.library,'source-test',row or source(),metadata or item(),1)

    def test_import_preserves_date_status_seasons_and_quality_without_jobs(self):
        result=self.save(source(is4k=True));self.assertTrue(result['newRequest'])
        row=self.db.execute('SELECT * FROM history_import').fetchone()
        self.assertEqual(row['source_status'],5);self.assertEqual(row['is4k'],1)
        self.assertEqual(json.loads(row['seasons'])[0]['seasonNumber'],1)
        self.assertEqual(self.db.execute('SELECT created_at FROM request').fetchone()[0],'2025-01-02T03:04:05+00:00')
        self.assertEqual(self.db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)

    def test_repeat_import_and_4k_duplicate_do_not_duplicate_user_title(self):
        self.save();self.assertFalse(self.save()['imported']);self.save(source(2,is4k=True))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)
        self.assertEqual(self.db.execute('SELECT count(*) FROM history_import').fetchone()[0],2)

    def test_existing_native_request_metadata_and_jobs_are_not_overwritten(self):
        cid=self.library.catalog(kind='movie',provider='tmdb',provider_id='10',title='Existing title',metadata={'destination':'Kids Movies'})
        req=self.library.request(Principal(1,True),cid);job=self.jobs.enqueue(req,cid)
        before=tuple(self.db.execute('SELECT * FROM acquisition_job').fetchone());date=self.db.execute('SELECT created_at FROM request').fetchone()[0]
        self.assertFalse(self.save()['newRequest'])
        self.assertEqual(tuple(self.db.execute('SELECT * FROM acquisition_job').fetchone()),before)
        self.assertEqual(self.db.execute('SELECT created_at FROM request').fetchone()[0],date)
        self.assertEqual(json.loads(self.db.execute('SELECT metadata FROM catalog WHERE id=?',(cid,)).fetchone()[0])['destination'],'Kids Movies')

    def test_tv_anime_alias_uses_existing_request(self):
        cid=self.library.catalog(kind='tv',provider='tmdb',provider_id='10',title='Existing show')
        self.library.request(Principal(1,True),cid)
        self.assertFalse(self.save(source(kind='tv'),item('anime'))['newRequest'])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],1)

    def test_deleted_import_does_not_reappear_on_retry(self):
        self.save()
        with self.db:self.db.execute('DELETE FROM request_state');self.db.execute('DELETE FROM request')
        self.assertTrue(self.save()['deletedPreviously'])
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)

    def test_account_match_uses_server_and_remote_identity_not_name(self):
        self.db.execute("INSERT INTO media_identity VALUES('plex','server-one','remote-one',1)");self.db.commit()
        self.assertEqual(match_account(self.db,[{'provider':'plex','server_id':'server-one','remote_id':'remote-one'}]),1)
        self.assertIsNone(match_account(self.db,[{'provider':'plex','server_id':'different','remote_id':'remote-one','name':'owner'}]))

    def test_completed_source_status_does_not_prove_file_availability(self):
        self.save();request=self.db.execute('SELECT id FROM request').fetchone()[0]
        missing=Mock();missing.matches.return_value=[]
        self.assertEqual(imported_summary(self.db,request,item(),missing)['state'],'imported')
        missing.matches.return_value=['verified-local-file']
        self.assertEqual(imported_summary(self.db,request,item(),missing)['state'],'available')

    def test_season_requests_merge_and_only_available_episodes_count(self):
        self.save(source(kind='tv'),item('tv'))
        self.save(source(2,kind='tv',seasons=[{'seasonNumber':2,'status':5}]),item('tv'))
        inventory=Mock();inventory.matches.side_effect=lambda title,unit=None:['file'] if unit is None or unit['season']==1 else []
        request=self.db.execute('SELECT id FROM request').fetchone()[0]
        status=imported_summary(self.db,request,item('tv'),inventory)
        self.assertEqual((status['state'],status['ready'],status['total']),('partial',2,5))

    def test_invalid_metadata_rolls_back_the_record(self):
        with self.assertRaises(ValueError):self.save(metadata=dict(item(),providerId='wrong'))
        self.assertEqual(self.db.execute('SELECT count(*) FROM request').fetchone()[0],0)

    def test_explicit_account_merge_preserves_import_provenance(self):
        with self.db:self.db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(2,'reader','Reader')")
        self.save()
        with self.db:import_record(self.library,'another-source',source(2),item(),2)
        Accounts(self.db,{'username':'owner'}).merge(Principal(1,is_admin=True),target_id=1,source_ids=[2])
        ids={row[0] for row in self.db.execute('SELECT request_id FROM history_import')}
        self.assertEqual(len(ids),1);self.assertNotIn(None,ids)


class SourceTests(unittest.TestCase):
    def test_user_and_request_pagination_use_their_supported_sort_names(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        with patch.object(client,'get',return_value={'results':[],'pageInfo':{'results':0}}) as get:
            client.pages('user');self.assertEqual(get.call_args.kwargs['sort'],'created')
            client.pages('request');self.assertEqual(get.call_args.kwargs['sort'],'added')

    def test_ip_address_gets_default_port_and_redirects_are_disabled(self):
        source_client=SeerrSource('192.0.2.10',secrets.token_urlsafe(20));self.assertEqual(source_client.url,'http://192.0.2.10:5055')
        response=Mock(status_code=200,content=b'{}');response.json.return_value={}
        with patch('storiesonhand_web.migration.requests.get',return_value=response) as get:source_client.get('status')
        self.assertFalse(get.call_args.kwargs['allow_redirects']);self.assertEqual(get.call_args.kwargs['timeout'],(3,15))

    def test_source_key_and_sensitive_user_fields_never_enter_snapshot(self):
        key=secrets.token_urlsafe(20);source_client=SeerrSource('https://old.example.invalid',key)
        def get(path,**kwargs):return {'auth/me':{'permissions':2},'status':{},'settings/plex':{'machineId':'server'},'settings/jellyfin':{}}.get(path,{})
        private_password=secrets.token_urlsafe(18)
        users=[{'id':1,'plexId':42,'username':'Reader','password':private_password,'plexToken':key,'email':'ignored@example.invalid'}]
        request=source();request.update(media={'tmdbId':10,'status':5},requestedBy={'id':1})
        with patch.object(source_client,'get',side_effect=get),patch.object(source_client,'pages',side_effect=lambda path:users if path=='user' else [request]):snapshot=source_client.snapshot()
        self.assertNotIn(key,json.dumps(snapshot));self.assertNotIn(private_password,json.dumps(snapshot));self.assertNotIn('ignored@example.invalid',json.dumps(snapshot))

    def test_different_addresses_for_same_source_keep_one_fingerprint(self):
        key=secrets.token_urlsafe(20);clients=[SeerrSource(url,key) for url in ('http://192.0.2.10:5055','https://old.example.invalid')]
        sources=[]
        for client in clients:
            with patch.object(client,'get',side_effect=lambda path,**kw:{'permissions':2} if path=='auth/me' else {}),patch.object(client,'pages',return_value=[]):sources.append(client.snapshot()['source'])
        self.assertEqual(sources[0],sources[1]);self.assertNotIn(key,sources[0])

    def test_tag_preview_keeps_manual_blocks_separate(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        tagged=dict(tmdbId=71,mediaType='movie',blocklistedTags='fixture-private',user={'id':3})
        manual=dict(tmdbId=72,mediaType='tv',blocklistedTags=None)
        def read(path,**opts):
            if path=='blocklist':
                return {'pageInfo':{'results':1},'results':[manual if opts['filter']=='manual' else tagged]}
            return {'auth/me':{'permissions':2},'settings/main':{'blocklistedTags':'fixture-private'}}.get(path,{})
        with patch.object(client,'get',side_effect=read),patch.object(client,'pages',return_value=[]):
            data=client.snapshot()
        self.assertEqual(data['tagReview'],dict(configured=True,matches=dict(total=1,sample=[dict(kind='movie',tmdbId='71')])))
        self.assertEqual([x['tmdbId'] for x in data['blocklist']],['72'])
        self.assertNotIn('fixture-private',json.dumps(data))
        for total,entries in ((1,[manual]),(True,[tagged]),(2,[tagged]),(1,[None])):
            with patch.object(client,'get',return_value={'pageInfo':{'results':total},'results':entries}):
                self.assertIsNone(client.tag_preview())
        with patch.object(client,'get',return_value={'pageInfo':{'results':2},'results':[manual,tagged]}):
            result=client.optional_lists([])
            self.assertEqual(result['blocklist'],[])
            self.assertTrue(result['warnings'])
        with patch.object(client,'get',return_value={'pageInfo':{'results':100},'results':[tagged]*20}) as get:
            self.assertEqual(client.tag_preview()['total'],100)
            get.assert_called_once_with('blocklist',take=20,skip=0,filter='blocklistedTags')

    def test_repeated_manual_pages_skip_blocks_but_keep_distinct_media_types(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        def page(kind):
            return dict(pageInfo=dict(results=2),results=[dict(mediaType=kind,tmdbId=72,blocklistedTags=None)])
        for kind,expected in [('movie',0),('tv',2)]:
            with patch.object(client,'get',side_effect=[page('movie'),page(kind)]):
                result=client.optional_lists([])
            self.assertEqual(len(result['blocklist']),expected)
            self.assertEqual(bool(result['warnings']),not expected)

    def test_conflicting_tag_and_manual_preview_skips_manual_import(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        def read(path,**opts):
            if path=='blocklist':
                tag=None if opts['filter']=='manual' else 'private-fixture'
                return dict(pageInfo=dict(results=1),results=[dict(mediaType='tv',tmdbId=72,blocklistedTags=tag)])
            return {'auth/me':{'permissions':2},'settings/main':{'blocklistedTags':'private-fixture'}}.get(path,{})
        with patch.object(client,'get',side_effect=read),patch.object(client,'pages',return_value=[]):
            result=client.snapshot()
        self.assertEqual(result['blocklist'],[])
        self.assertEqual(result['tagReview']['matches']['total'],1)
        self.assertIn('Manual blocks were skipped',str(result['warnings']))
        self.assertNotIn('private-fixture',json.dumps(result))

    def test_current_emby_identity_and_list_payload_contract(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        documents={
            'status':{},'auth/me':{'permissions':2},'settings/main':{'mediaServerType':3},
            'settings/jellyfin':{'serverID':'fictional-emby'},'settings/plex':{},
            'blocklist':{'pageInfo':{'results':1},'results':[{'tmdbId':81,'mediaType':'tv'}]},
            'user/9/watchlist':{'page':1,'totalResults':1,'totalPages':1,'results':[{'mediaType':'movie','tmdbId':10}]},
            'user/9/quota':{'email':'fictional@example.invalid','movie':{'limit':3,'days':7,'used':2,'remaining':1,'restricted':False},
                            'tv':{'used':0,'restricted':False}},
        }
        with patch.object(client,'get',side_effect=lambda path,**kw:documents[path]) as get,patch.object(client,'pages',side_effect=lambda route:[{'id':9,'userType':4,'jellyfinUserId':'fixture','permissions':32|16384}] if route=='user' else []):
            data=client.snapshot()
        self.assertEqual(data['users'][0]['helpers'],['requests.view'])
        self.assertNotIn('permissions',data['users'][0])
        self.assertEqual(data['users'][0]['identities'],[{'provider':'emby','server_id':'fictional-emby','remote_id':'fixture'}])
        self.assertEqual([(x['type'],x['tmdbId']) for x in data['blocklist']],[('tv','81')])
        self.assertEqual([(x['userId'],x['tmdbId']) for x in data['watchlist']],[(9,'10')])
        self.assertEqual(data['users'][0]['videoPolicy']['quotas']['movie'],{'limit':3,'days':7})
        self.assertEqual(data['users'][0]['videoPolicy']['quotas']['series'],{'limit':0,'days':0})
        self.assertTrue(any('unverified rolling movie' in w for w in data['warnings']))
        self.assertNotIn('remaining',json.dumps(data))
        self.assertNotIn('fictional@example.invalid',json.dumps(data))
        get.assert_any_call('blocklist',take=100,skip=0,filter='manual')

    def test_nullable_seasons_and_unidentified_owners_are_not_misattributed(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        records=[dict(id=i,type='movie',requestedBy=owner,seasons=None,media={'tmdbId':i})
                 for i,owner in enumerate([{'id':True},{'id':1.0},None,{'id':1}],1)]
        with patch.object(client,'get',return_value={'permissions':2}),patch.object(client,'optional_lists',return_value={'warnings':[]}),patch.object(client,'pages',side_effect=lambda path:[] if path=='user' else records):
            result=client.snapshot()
            self.assertEqual([r['userId'] for r in result['rows']],[None,None,None,1])
            self.assertTrue(all(r['seasons']==[] for r in result['rows']))
            records[0]['seasons']=[None]
            with self.assertRaisesRegex(ServiceError,'season data'):
                client.snapshot()

    def test_quota_usage_only_from_own_matched_history(self):
        from datetime import datetime,timezone
        now=datetime.now(timezone.utc).isoformat()
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        docs={'status':{},'auth/me':{'permissions':2},'settings/main':{'mediaServerType':3},
              'settings/jellyfin':{'serverID':'fictional-emby'},'settings/plex':{},
              'user/9/quota':{'movie':dict(limit=2,days=7,used=1,restricted=False),
                              'tv':dict(used=0,restricted=False)}}
        requests=[dict(id=i,type='movie',requestedBy={'id':owner},status=2,createdAt=now,
                       ignoreQuota=ignored,media={'tmdbId':i}) for i,owner,ignored in [(1,9,False),(2,8,False),(3,9,True)]]
        with patch.object(client,'get',side_effect=lambda k,**kw:docs[k]),patch.object(client,'optional_lists',return_value={'warnings':[]}),patch.object(client,'pages',side_effect=lambda route:[dict(id=9,userType=4,jellyfinUserId='fixture',permissions=32)] if route=='user' else requests):
            snapshot=client.snapshot()
        self.assertEqual(snapshot['warnings'],[])
        charges=snapshot['users'][0]['videoPolicy']['quotas']['movie']['expirations']
        self.assertEqual(charges,[[datetime.fromisoformat(now).timestamp()+7*86400,1]])

    def test_losing_a_watchlist_page_cannot_import_the_partial_list(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        def get(path,**params):
            if path=='blocklist':return {'pageInfo':{'results':0},'results':[]}
            if params['page']==1:return {'page':1,'totalPages':2,'totalResults':2,'results':[{'tmdbId':1,'type':'movie'}]}
            raise ServiceError('Not available')
        with patch.object(client,'get',side_effect=get):result=client.optional_lists([{'id':3,'identities':[{}]}])
        self.assertEqual(result['watchlist'],[])
        self.assertIn('skipped',result['warnings'][0])

    def test_source_requires_admin_and_redacts_connection_errors(self):
        client=SeerrSource('https://old.example.invalid',secrets.token_urlsafe(20))
        with patch.object(client,'get',side_effect=[{}, {'permissions':0}]):
            with self.assertRaises(ServiceError):client.snapshot()
        with patch('storiesonhand_web.migration.requests.get',side_effect=__import__('requests').ConnectionError('private detail')):
            with self.assertRaises(ServiceError) as error:client.get('status')
        self.assertNotIn('private detail',str(error.exception));self.assertIsNone(error.exception.__cause__)


class MigrationWebTests(unittest.TestCase):
    def test_original_shelfmark_time_is_visible_without_changing_native_date(self):
        from storiesonhand_core.reading_history import metadata,import_record as reading_import
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            lib=Library(db);entry=metadata({'provider':'openlibrary','provider_id':'OL123W','title':'Example Book','author':'Example Author'},'ebook')
            cid=lib.catalog(kind='book',provider='openlibrary',provider_id='OL123W',title=entry['title'],metadata=entry)
            identity=lib.request(Principal(1,True),cid);created=db.execute('SELECT created_at FROM request WHERE id=?',(identity,)).fetchone()[0]
            with db:reading_import(lib,'shelfmark:fixture',{'id':'request:1','item':entry,'createdAt':'2024-01-02T03:04:05Z','updatedAt':'2024-01-03T00:00:00Z','status':'fulfilled','deliveryState':'complete'},1)
        self.login(1);response=self.client.get('/api/requests?page=1',base_url='https://gather.test');self.assertEqual(response.status_code,200)
        row=response.json['items'][0];self.assertEqual(row['created_at'],created);self.assertEqual(row['requested_at'],'2024-01-02T03:04:05+00:00')
        self.assertEqual(row['state'],'imported');self.assertNotIn('owner',self.client.get('/api/requests/shared?page=1',base_url='https://gather.test').json['items'][0])

    def setUp(self):
        self.temp=tempfile.TemporaryDirectory();self.addCleanup(self.temp.cleanup)
        self.config={'data_dir':self.temp.name,'public_url':'https://gather.test','session_secret':secrets.token_urlsafe(32),'owner':{'username':'owner','password_hash':'unused'},'tmdb_key':'configured'}
        self.app=create_app(self.config);self.client=self.app.test_client()
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
            db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(2,'member','Member')")

    def login(self,identity):
        proof=None
        if identity!=1:
            with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
                proof=AuthSessions(db,self.config['session_secret']).create(identity,{'provider':'verification','server_id':'test','remote_id':'member'})
        with self.client.session_transaction(base_url='https://gather.test') as session:
            session.update(user_id=identity,csrf='fixture')
            if identity==1:session['owner_session']=owner_proof(self.config)
            if proof:session['media_session']=proof

    def test_members_cannot_preview_start_or_inspect_imports(self):
        self.login(2)
        for path,method in [('/api/admin/migration/seerr','get'),('/api/admin/migration/seerr/plan','get'),('/api/admin/migration/seerr/preview','post'),('/api/admin/migration/seerr/plan/start','post')]:
            response=getattr(self.client,method)(path,base_url='https://gather.test',json={} if method=='post' else None,headers={'X-CSRF-Token':'fixture'})
            self.assertEqual(response.status_code,403)

    def test_paged_requests_are_date_ordered_and_owner_scoped(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db,db:
            lib=Library(db)
            for index in range(6):
                cid=lib.catalog(kind='book',provider='example',provider_id=str(index),title='Book '+str(index),metadata={'kind':'book','provider':'example','providerId':str(index),'ref':'example:book:'+str(index),'title':'Book '+str(index),'destination':'Books'});req=lib.request(Principal(2,True),cid)
                db.execute('UPDATE request SET created_at=? WHERE id=?',('2025-01-'+str(index+1).zfill(2)+'T00:00:00+00:00',req))
        self.login(2)
        response=self.client.get('/api/requests?page=2&per_page=2',base_url='https://gather.test')
        self.assertEqual(response.status_code,200);self.assertEqual([row['title'] for row in response.json['items']],['Book 3','Book 2']);self.assertTrue(response.json['hasMore'])
        self.assertTrue(all('owner' not in row for row in response.json['items']))
        self.assertEqual(self.client.get('/api/requests?owner=1&page=1',base_url='https://gather.test').status_code,403)

    def test_migration_preview_is_actor_bound_and_encrypted(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:db.execute("INSERT INTO media_identity VALUES('plex','server','remote',1)")
        data={'source':'test','users':[{'id':1,'name':'Reader','identities':[{'provider':'plex','server_id':'server','remote_id':'remote'}]}],'rows':[source()]}
        with patch('storiesonhand_web.migration.SeerrSource.snapshot',return_value=data):preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        self.assertEqual(preview['matchedRequests'],1)
        self.assertEqual(preview['accounts'][0]['breakdown'],dict(movies=1,series=0,other=0,uhd=0))
        with closing(service.connect()) as db:payload=db.execute('SELECT payload FROM history_plan').fetchone()[0]
        self.assertNotIn(b'Reader',payload)
        with self.assertRaises(ValueError):service.status(2,preview['planId'])

    def test_reviewed_import_preserves_lists_without_touching_permissions_or_jobs(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('emby','fixture-server','remote',2)")
            db.execute('UPDATE gather_user SET can_request=0 WHERE id=2')
        data={'source':'fixture','users':[{'id':9,'name':'Reader','identities':[{'provider':'emby','server_id':'fixture-server','remote_id':'remote'}]}],
              'rows':[source(userId=9)],'watchlist':[{'userId':9,'type':'movie','tmdbId':'10'}],
              'blocklist':[{'userId':None,'type':'movie','tmdbId':'11'}],'warnings':[]}
        for attempt in range(2):
            with patch('storiesonhand_web.migration.SeerrSource.snapshot',return_value=json.loads(json.dumps(data))):
                preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
            self.assertEqual(preview['accounts'][0]['sourceId'],9)
            self.assertEqual(preview['blocklist'],1)
            with self.assertRaises(ValueError):service.start(1,preview['planId'],{'sourceAccounts':[2],'watchlist':True,'blocklist':True})
            with patch('storiesonhand_web.migration.threading.Thread'):
                service.start(1,preview['planId'],{'sourceAccounts':[9],'watchlist':True,'blocklist':True})
            with patch.object(service,'metadata',side_effect=lambda key:dict(item(),providerId=key[1],ref='tmdb:movie:'+key[1])):
                service.run(preview['planId'])
            result=service.status(1,preview['planId'])
            self.assertEqual(result['status'],'completed')
            self.assertEqual(result['result']['watchlistAdded'],1-attempt)
            self.assertEqual(result['result']['blocksAdded'],1-attempt)
            with closing(service.connect()) as db,db:
                self.assertEqual(db.execute('SELECT can_request FROM gather_user WHERE id=2').fetchone()[0],0)
                self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
                self.assertEqual(db.execute('SELECT owner_id FROM request').fetchone()[0],2)
                if not attempt:
                    self.assertEqual(db.execute('SELECT user_id FROM watchlist').fetchone()[0],2)
                    self.assertEqual(db.execute('SELECT ref FROM blocked_title').fetchone()[0],'tmdb:movie:11')
                    db.execute('DELETE FROM watchlist');db.execute('DELETE FROM blocked_title')
                else:
                    self.assertIsNone(db.execute('SELECT 1 FROM watchlist').fetchone())
                    self.assertIsNone(db.execute('SELECT 1 FROM blocked_title').fetchone())

    def test_confirmed_rolling_import_expires_without_recharging_history(self):
        from datetime import datetime,timezone
        from storiesonhand_core import imported_video_policy as rules
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
        now=int(time.time())
        docs={'status':{},'auth/me':{'permissions':2},'settings/main':{},
              'settings/plex':{'machineId':'fixture'},'settings/jellyfin':{},
              'user/9/quota':{'movie':dict(limit=3,days=7,used=3,restricted=True),
                              'tv':dict(used=0,restricted=False)}}
        records=[source(i,requestedBy={'id':9},media={'tmdbId':i},status=2,
                        createdAt=datetime.fromtimestamp(now-age*86400,timezone.utc).isoformat())
                 for i,age in enumerate([6,6,4],1)]
        users=[dict(id=9,plexId='remote',permissions=32)]
        with patch.object(SeerrSource,'get',side_effect=lambda k,**kw:docs[k]), \
             patch.object(SeerrSource,'optional_lists',return_value=dict(warnings=[],watchlist=[],blocklist=[])), \
             patch.object(SeerrSource,'pages',side_effect=lambda path:users if path=='user' else records):
            preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        quota=preview['accounts'][0]['videoPolicy']['quotas']['movie']
        self.assertEqual((quota['nextExpiry'],quota['expiringUnits']),(now+86400,2))
        self.assertEqual(quota['laterExpirations'],[dict(at=now+3*86400,units=1)])
        self.assertNotIn('expirations',quota)
        plan=preview['planId']
        with patch('storiesonhand_web.migration.threading.Thread'):
            service.start(1,plan,dict(sourceAccounts=[9],watchlist=False,blocklist=False,permissions=True))
        def metadata(entry):
            return dict(item(),providerId=entry[1],ref='tmdb:movie:'+entry[1])
        with patch.object(service,'metadata',side_effect=metadata):
            service.run(plan)
        self.assertEqual(service.status(1,plan)['result']['policiesAdded'],1)
        with closing(service.connect()) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM history_import').fetchone()[0],3)
            policy=rules.read(db,2)
            with self.assertRaisesRegex(ValueError,'7-day movie'):
                rules.check(db,2,policy,{'movie'},{'movie':1},'standard',now+86399,False)
            rules.check(db,2,policy,{'movie'},{'movie':2},'standard',now+86400,False)
            self.assertEqual(db.execute('SELECT count(*) FROM request_budget').fetchone()[0],0)
            with patch.object(rules.time,'time',return_value=now+86400):
                remaining=rules.preview(policy)['quotas']['movie']
                self.assertEqual((remaining['sourceUsed'],remaining['nextExpiry'],remaining['expiringUnits']),
                                 (1,now+3*86400,1))
            with patch.object(rules.time,'time',return_value=now+3*86400):
                self.assertNotIn('nextExpiry',rules.preview(policy)['quotas']['movie'])

    def test_effective_tv_quota_survives_confirmation_and_counts_seasons(self):
        from datetime import datetime,timezone
        from storiesonhand_core import imported_video_policy as rules
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
        now=int(time.time())
        docs={'status':{},'auth/me':{'permissions':2},'settings/main':{},
              'settings/plex':{'machineId':'fixture'},'settings/jellyfin':{},
              'user/9/quota':{'movie':dict(used=0,restricted=False),
                              'tv':dict(limit=5,days=7,used=5,restricted=True)}}
        records=[source(i,'tv',requestedBy={'id':9},media={'tmdbId':i},status=2,
                        seasons=[dict(seasonNumber=n,status=2) for n in range(1,count+1)],
                        createdAt=datetime.fromtimestamp(now-age*86400,timezone.utc).isoformat())
                 for i,(age,count) in enumerate([(3,2),(3,1),(1,2),(9,1)],1)]
        users=[dict(id=9,plexId='remote',permissions=32)]
        with patch.object(SeerrSource,'get',side_effect=lambda k,**kw:docs[k]), patch.object(
                SeerrSource,'optional_lists',return_value=dict(warnings=[],watchlist=[],blocklist=[])), patch.object(
                SeerrSource,'pages',side_effect=lambda path:users if path=='user' else records):
            preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        quota=preview['accounts'][0]['videoPolicy']['quotas']['series']
        self.assertEqual((quota['sourceUsed'],quota['expiringUnits']),(5,3))
        self.assertEqual(quota['laterExpirations'],[dict(at=now+6*86400,units=2)])
        plan=preview['planId']
        with patch('storiesonhand_web.migration.threading.Thread'):
            service.start(1,plan,dict(sourceAccounts=[9],watchlist=False,blocklist=False,permissions=True))
        with patch.object(service,'metadata',side_effect=lambda key:dict(item('tv'),providerId=key[1],ref='tmdb:tv:'+key[1])):
            service.run(plan)
        self.assertEqual(service.status(1,plan)['result']['policiesAdded'],1)
        with closing(service.connect()) as db:
            quota=rules.read(db,2)['quotas']['series']
            self.assertEqual([rules.source_usage(quota,now+d*86400) for d in (0,5,7)],[5,2,0])
            self.assertEqual(db.execute('SELECT count(*) FROM imported_series_budget').fetchone()[0],0)
            scope=dict(mode='selected',seasons=[1,2],episodes={'3':[1]})
            with patch.object(rules.time,'time',return_value=now+4*86400-1):
                with self.assertRaisesRegex(ValueError,'7-day series'):
                    rules.reserve_seasons(db,2,quota,None,scope,existing_whole=False)
            with patch.object(rules.time,'time',return_value=now+4*86400):
                rules.reserve_seasons(db,2,quota,None,scope,existing_whole=False)
                self.assertEqual(db.execute('SELECT sum(seasons) FROM imported_series_budget').fetchone()[0],3)

    def test_rolling_preview_groups_ties_limits_output_and_keeps_policy(self):
        from storiesonhand_core import imported_video_policy as rules
        entries=[[i,1] for i in range(10,0,-1)]+[[4,2]]
        policy={'quotas':{'series':{'limit':15,'days':7,'expirations':entries}}}
        with patch.object(rules.time,'time',return_value=2):
            result=rules.preview(policy)['quotas']['series']
        self.assertEqual(result['sourceUsed'],10)
        self.assertEqual(result['nextExpiry'],3)
        self.assertEqual(result['laterExpirations'][0],dict(at=4,units=3))
        self.assertEqual(len(result['laterExpirations']),5)
        self.assertEqual(result['moreExpirations'],2)
        self.assertEqual(rules.source_usage(policy['quotas']['series'],0),12)

    def test_review_does_not_follow_a_changed_local_account_match(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
        data={'source':'fixture','users':[{'id':9,'name':'Reader','identities':[{'provider':'plex','server_id':'fixture','remote_id':'remote'}]}],
              'rows':[source(userId=9)],'watchlist':[{'userId':9,'type':'movie','tmdbId':'10'}],'blocklist':[]}
        with patch.object(SeerrSource,'snapshot',return_value=data):
            plan=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))['planId']
        with patch('storiesonhand_web.migration.threading.Thread'):
            service.start(1,plan,{'sourceAccounts':[9],'watchlist':True,'blocklist':False})
        with closing(service.connect()) as db,db:
            db.execute("UPDATE media_identity SET user_id=1 WHERE provider='plex'")
        with patch.object(service,'metadata',return_value=item()):service.run(plan)
        result=service.status(1,plan)['result']
        self.assertEqual((result['unmatchedRecords'],result['listSkipped']),(1,1))
        with closing(service.connect()) as db:
            self.assertIsNone(db.execute('SELECT 1 FROM request').fetchone())
            self.assertIsNone(db.execute('SELECT 1 FROM watchlist').fetchone())

    def test_seerr_server_defaults_are_not_personal_choices(self):
        from storiesonhand_web.migration import event_drafts
        self.assertEqual(event_drafts(dict(notificationTypes=dict(email=8190,webpush=8190,
            pushbullet=2,pushover=16,telegram=9))),{'pushbullet':['request'],'pushover':['problem']})
        self.assertEqual(event_drafts(dict(notificationTypes={})),{})

    def test_shared_notification_matches_are_skipped_before_read_and_at_save(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','first',2)")
        users=[dict(id=i,name=remote,identities=[dict(provider='plex',server_id='fixture',remote_id=remote)])
               for i,remote in enumerate(('first','second'),start=9)]
        fixture=dict(source='fixture',users=users,rows=[],watchlist=[],blocklist=[])
        with patch.object(SeerrSource,'snapshot',side_effect=lambda:json.loads(json.dumps(fixture))), \
                patch.object(SeerrSource,'get',return_value={'notificationTypes':{'email':12}}) as get:
            preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20),True)
            get.assert_called_once_with('user/9/settings/notifications')
            with closing(service.connect()) as db,db:
                db.execute("INSERT INTO media_identity VALUES('plex','fixture','second',2)")
            with patch('storiesonhand_web.migration.threading.Thread'):
                service.start(1,preview['planId'],dict(sourceAccounts=[9],watchlist=False,blocklist=False,notifications=True))
            service.run(preview['planId'])
            self.assertEqual(service.status(1,preview['planId'])['status'],'completed')
            with closing(service.connect()) as db:
                self.assertFalse(db.execute("SELECT 1 FROM user_preferences WHERE user_id=2 AND settings LIKE '%seerrEventDrafts%'").fetchone())
            get.reset_mock()
            second=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20),True)
            get.assert_not_called()
            self.assertIn('shared account matches',str(second['warnings']))

    def test_seerr_event_drafts_are_opt_in_and_owner_only(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
        fixture={'source':'fixture','users':[{'id':9,'name':'Helper',
            'identities':[{'provider':'plex','server_id':'fixture','remote_id':'remote'}]}],
            'rows':[],'watchlist':[],'blocklist':[]}
        response={'email':'hidden@example.invalid','notificationTypes':{'email':12,'pushbullet':True,
                  'telegram':256,'pushover':-1,'unknown':8},'telegramChatId':'never-retain'}
        for read,save in ((False,False),(True,False),(True,True)):
            with patch.object(SeerrSource,'snapshot',return_value=json.loads(json.dumps(fixture))),patch.object(SeerrSource,'get',return_value=response) as get:
                preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20),read)
            if not read:
                get.assert_not_called()
                continue
            get.assert_called_once_with('user/9/settings/notifications')
            self.assertTrue(preview['accounts'][0]['hasEvents'])
            with closing(service.connect()) as db:
                payload=service.cipher.decrypt(db.execute('SELECT payload FROM history_plan WHERE id=?',(preview['planId'],)).fetchone()[0])
                self.assertNotIn(b'never-retain',payload)
                self.assertNotIn(b'hidden@example.invalid',payload)
            with patch('storiesonhand_web.migration.threading.Thread'):
                service.start(1,preview['planId'],dict(sourceAccounts=[9],watchlist=False,blocklist=False,notifications=save))
            service.run(preview['planId'])
            self.assertEqual(service.status(1,preview['planId'])['status'],'completed')
            for user in (1,2):
                self.client=self.app.test_client()
                self.login(user)
                data=self.client.get('/api/notification-settings',base_url='https://gather.test').json
                self.assertEqual(data.get('channels'),[],(user,data.get('message')))
                self.assertEqual(data.get('eventDrafts'),{'email':['approval','ready'],'telegram':['issue']} if user==2 and save else None)

    def test_helper_suggestions_skip_shared_target_even_without_second_history(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            for remote in ('first','second'):
                db.execute("INSERT INTO media_identity VALUES('plex', 'fixture', ?, 2)",(remote,))
        users=[dict(id=i,name=remote,identities=[dict(provider='plex',server_id='fixture',remote_id=remote)])
               for i,remote in enumerate(('first','second'),start=9)]
        users[0]['helpers']=['requests.view']
        data=dict(source='fixture',users=users,rows=[],watchlist=[],blocklist=[])
        with patch.object(SeerrSource,'snapshot',return_value=data):
            preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        self.assertTrue(preview['accounts'][0]['matched'])
        self.assertNotIn('helperReview',preview['accounts'][0])
        self.assertIn('Multiple Seerr accounts',str(preview['warnings']))

    def test_helper_suggestions_never_grant_access(self):
        from storiesonhand_web.migration import helper_suggestions
        for flags in (True, -1, '16', 17, 18, 20, 24, (1<<29)|16, 2**31, 32, 4194304):
            self.assertEqual(helper_suggestions(flags),[])
        self.assertEqual(helper_suggestions(16384|2097152),['requests.view','issues.view'])
        self.assertEqual(helper_suggestions(1048576),['issues.view','issues.reply','issues.resolve'])
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
        data={'source':'fixture','users':[{'id':9,'name':'Helper','helpers':helper_suggestions(16),
              'identities':[{'provider':'plex','server_id':'fixture','remote_id':'remote'}]}],
              'rows':[],'watchlist':[],'blocklist':[]}
        with patch.object(SeerrSource,'snapshot',return_value=data):
            preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        self.assertEqual(preview['accounts'][0]['helperReview'],dict(targetId=2,
            suggestions=['requests.view','requests.approve','requests.manage']))
        with closing(service.connect()) as db:
            self.assertFalse(db.execute('SELECT 1 FROM user_privilege WHERE user_id=2').fetchone())

    def test_video_policy_requires_opt_in_and_is_removable_only_by_admin(self):
        from storiesonhand_core.imported_video_policy import source_policy,read
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:
            db.execute("INSERT INTO media_identity VALUES('plex','fixture','remote',2)")
            db.execute('UPDATE gather_user SET can_request=0 WHERE id=2')
        policy=source_policy(32,{'movieQuotaLimit':1,'movieQuotaDays':7,'tvQuotaLimit':0,'tvQuotaDays':0})
        data={'source':'fixture','users':[{'id':9,'name':'Reader','videoPolicy':policy,
              'identities':[{'provider':'plex','server_id':'fixture','remote_id':'remote'}]}],
              'rows':[],'watchlist':[],'blocklist':[]}
        for enabled in (False,True):
            with patch.object(SeerrSource,'snapshot',return_value=json.loads(json.dumps(data))):
                preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
            self.assertEqual(preview['accounts'][0]['videoPolicy'],policy)
            with patch('storiesonhand_web.migration.threading.Thread'):
                service.start(1,preview['planId'],{'sourceAccounts':[9],'watchlist':False,'blocklist':False,'permissions':enabled})
            service.run(preview['planId'])
            self.assertEqual(service.status(1,preview['planId'])['result']['policiesAdded'],int(enabled))
            with closing(service.connect()) as db:
                self.assertEqual(read(db,2),policy if enabled else None)
                self.assertEqual(db.execute('SELECT can_request FROM gather_user WHERE id=2').fetchone()[0],0)
        for actor,code in ((2,403),(1,200)):
            with self.client.session_transaction(base_url='https://gather.test') as session:
                session.clear()
            self.login(actor)
            response=self.client.post('/api/admin/request-policy',base_url='https://gather.test',
                json={'userId':2,'removeImportedVideoPolicy':True},headers={'X-CSRF-Token':'fixture'})
            self.assertEqual(response.status_code,code)
        with closing(service.connect()) as db:self.assertIsNone(read(db,2))

    def test_background_import_can_be_repeated_without_jobs(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:db.execute("INSERT INTO media_identity VALUES('plex','server','remote',1)")
        data={'source':'test','users':[{'id':1,'name':'Reader','identities':[{'provider':'plex','server_id':'server','remote_id':'remote'}]}],'rows':[source()]}
        for attempt in range(2):
            with patch('storiesonhand_web.migration.SeerrSource.snapshot',return_value=data):preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
            with patch.object(service,'metadata',return_value=item()):service.run(preview['planId'])
            self.assertEqual(service.status(1,preview['planId'])['status'],'completed')
        with closing(service.connect()) as db:
            self.assertEqual(db.execute('SELECT count(*) FROM request').fetchone()[0],1)
            self.assertEqual(db.execute('SELECT count(*) FROM acquisition_job').fetchone()[0],0)
            self.assertEqual(service.cipher.decrypt(db.execute('SELECT payload FROM history_plan LIMIT 1').fetchone()[0]),b'{}')

    def test_unavailable_metadata_is_reported_without_creating_placeholder_requests(self):
        service=HistoryMigration(self.config,Catalog(self.config))
        with closing(service.connect()) as db,db:db.execute("INSERT INTO media_identity VALUES('plex','server','remote',1)")
        data={'source':'test','users':[{'id':1,'name':'Reader','identities':[{'provider':'plex','server_id':'server','remote_id':'remote'}]}],'rows':[source()]}
        with patch('storiesonhand_web.migration.SeerrSource.snapshot',return_value=data):preview=service.preview(1,'https://old.example.invalid',secrets.token_urlsafe(20))
        with patch.object(service,'metadata',side_effect=CatalogUnavailable()):service.run(preview['planId'])
        status=service.status(1,preview['planId']);self.assertEqual(status['status'],'completed');self.assertEqual(status['result']['metadataUnavailable'],1)
        with closing(service.connect()) as db:self.assertEqual(db.execute('SELECT count(*) FROM request').fetchone()[0],0)

    def test_title_filter_before_pagination_is_owner_scoped(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db, db:
            lib = Library(db)
            for i, title in enumerate(["Ocean's Eleven", "Another", "Ocean's Twelve"]):
                metadata = dict(item(), title=title, providerId=str(i+10), ref='tmdb:movie:'+str(i+10))
                cid = lib.catalog(kind='movie', provider='tmdb', provider_id=str(i+10),
                                  title=title, metadata=metadata)
                lib.request(Principal(1 if i==2 else 2, True), cid)
        self.login(2)
        for query in ['Oceans', 'Ocean’s', "Ocean's"]:
            result = self.client.get('/api/requests', base_url='https://gather.test',
                                     query_string={'page':1, 'per_page':1, 'q':query})
            self.assertEqual(result.status_code, 200)
            self.assertEqual(result.json['total'], 1)
            self.assertEqual(result.json['items'][0]['title'], "Ocean's Eleven")

    def test_paginating_keeps_a_collection_together(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            lib=Library(db);members=[]
            for index in range(3):members.append(lib.catalog(kind='book',provider='example',provider_id=str(index),title='Book '+str(index),metadata={'kind':'book','provider':'example','providerId':str(index),'ref':'example:book:'+str(index),'title':'Book '+str(index)}))
            lib.request_group(Principal(2,True),root_catalog_id=members[0],source_ref='example:series:1',title='Example trilogy',members=members,expected_count=3,source_complete=True)
        self.login(2);response=self.client.get('/api/requests?page=1&per_page=1',base_url='https://gather.test')
        self.assertEqual(response.status_code,200);self.assertEqual(len(response.json['collections']),1)
        self.assertEqual(len(response.json['collections'][0]['items']),3);self.assertNotIn('owner',response.json['collections'][0])

    def test_history_files_are_owner_scoped_and_cannot_escape_mounts(self):
        root=Path(self.temp.name)/'allowed';root.mkdir();valid=root/'example.mkv';valid.write_bytes(b'fixture')
        outside=Path(self.temp.name)/'outside.mkv';outside.write_bytes(b'outside')
        self.config['engine']={'existing_root':str(root),'library_root':str(root)}
        # create_app uses this configuration object for all per-request guards.
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            lib=Library(db)
            with db:import_record(lib,'source',source(),item(),2)
            identity=db.execute('SELECT id FROM request').fetchone()[0]
            with db:db.execute("INSERT INTO gather_user(id,username,display_name) VALUES(3,'other','Other')")
        self.login(2)
        with patch('storiesonhand_web.inventory.LibraryInventory.matches',return_value=[str(valid),str(outside)]):
            response=self.client.get(f'/api/requests/{identity}/files',base_url='https://gather.test')
            self.assertEqual(response.status_code,200);self.assertEqual(len(response.json['items']),1)
            url=response.json['items'][0]['url'];self.assertNotIn(str(root),json.dumps(response.json))
            with self.client.get(url,base_url='https://gather.test') as response:self.assertEqual(response.data,b'fixture')
            self.login(3);self.assertEqual(self.client.get(url,base_url='https://gather.test').status_code,403)
