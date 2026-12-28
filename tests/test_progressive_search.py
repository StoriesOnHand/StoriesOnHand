from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import threading
import time
import unittest
import sqlite3
import tempfile
import secrets
from pathlib import Path
from unittest.mock import Mock, patch

from storiesonhand_web.catalog import Catalog, CatalogUnavailable
from storiesonhand_web.search import ProgressiveSearch
from storiesonhand_core.library import Library
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web.app import create_app


def movie(identity='1'):
    return {'kind':'movie','provider':'tmdb','providerId':identity,
            'ref':'tmdb:movie:'+identity,'title':'Example '+identity}


class ProgressiveSearchTests(unittest.TestCase):
    def setUp(self):
        self.catalog=Catalog({});self.search=ProgressiveSearch(self.catalog)
        self.release=threading.Event()

    def tearDown(self):
        self.release.set();self.search.close()

    def wait_snapshot(self, predicate, **options):
        for _ in range(200):
            value=self.search.snapshot(1,'example',**options)
            if predicate(value):return value
            time.sleep(.002)
        self.fail('Search did not reach the expected state')

    def test_slow_provider_does_not_hold_fast_titles_or_duplicate_work(self):
        entered=threading.Event();slow=Mock()
        def waiting():entered.set();self.release.wait(2);slow();return [movie('2')],[]
        with patch.object(self.search,'parts',return_value=[('Fast',lambda:([movie()],[])),('Slow',waiting)]):
            first=self.wait_snapshot(lambda r:bool(r['items']))
            self.assertTrue(entered.wait(1));self.assertTrue(first['pending'])
            self.assertEqual(first['pendingProviders'],['Slow'])
            same=self.search.snapshot(1,'example',since=first['revision'])
            self.assertTrue(same['unchanged']);self.assertEqual(same['items'],[])
            self.release.set();done=self.wait_snapshot(lambda r:not r['pending'])
        self.assertEqual(len(done['items']),2);self.assertEqual(slow.call_count,1)

    def test_source_bindings_attach_when_slow_source_finishes(self):
        item=dict(movie(),kind='manhwa',provider='anilist',providerId='4',ref='anilist:manhwa:4')
        bound=dict(item,provider='suwayomi',providerId='5',ref='suwayomi:manhwa:5',sourceBindings=[{'sourceId':'7','mangaId':5}])
        def source():self.release.wait(2);return [bound],[{'name':'Reading','available':True}]
        with patch.object(self.search,'parts',return_value=[('Metadata',lambda:([item],[])),('Reading',source)]):
            self.wait_snapshot(lambda r:bool(r['items']))
            self.release.set();result=self.wait_snapshot(lambda r:not r['pending'])
        self.assertEqual(len(result['items']),1)
        self.assertEqual(result['items'][0]['sourceBindings'][0]['mangaId'],5)

    def test_mature_and_family_results_never_share_cache_entries(self):
        def parts(q,kind,allowed):return [('Reading',lambda:([movie('2' if allowed else '1')],[]))]
        with patch.object(self.search,'parts',side_effect=parts):
            mature=self.wait_snapshot(lambda r:not r['pending'],allow_mature=True)
            family=self.wait_snapshot(lambda r:not r['pending'],allow_mature=False)
        self.assertEqual(mature['items'][0]['providerId'],'2')
        self.assertEqual(family['items'][0]['providerId'],'1')

    def test_failure_keeps_fast_results_hides_exception_and_allows_retry(self):
        def failed():raise RuntimeError('private provider diagnostic must never be returned')
        operation=Mock(side_effect=failed)
        with patch.object(self.search,'parts',return_value=[('Fast',lambda:([movie()],[])),('Unavailable',operation)]):
            result=self.wait_snapshot(lambda r:not r['pending'])
            self.assertEqual(len(result['items']),1)
            self.assertNotIn('private provider',str(result))
            self.assertEqual(result['providers'][-1],{'name':'Unavailable','available':False})
            self.search.snapshot(1,'example')
        self.release.set()
        self.search.pool.shutdown(wait=True)
        self.assertGreaterEqual(operation.call_count,2)

    def test_job_registry_is_bounded_and_old_queued_work_cancelled(self):
        def waiting():self.release.wait(2);return [],[]
        with patch.object(self.search,'parts',return_value=[('Slow',waiting)]):
            for i in range(60):self.search.snapshot(i+1,'example')
            self.assertLessEqual(len(self.search.jobs),32)
            self.search.snapshot(100,'old');self.search.snapshot(100,'new')
            self.assertNotIn((100,'','all','old',False),self.search.jobs)

    def test_two_browser_tabs_do_not_cancel_each_others_search(self):
        def waiting():self.release.wait(2);return [movie()],[]
        with patch.object(self.search,'parts',return_value=[('Slow',waiting)]):
            self.search.snapshot(1,'same',flow='tab-a');self.search.snapshot(1,'same',flow='tab-b')
            self.search.snapshot(1,'next',flow='tab-a')
        self.assertIn((1,'tab-b','all','same',False),self.search.jobs)

    def test_unsupported_kind_does_not_schedule_work(self):
        with self.assertRaises(ValueError):self.search.snapshot(1,'example',kind='unsupported')
        self.assertEqual(self.search.jobs,{})

    def test_blocked_reading_workers_cannot_starve_metadata_workers(self):
        entered=[threading.Event(),threading.Event()]
        def blocked(index):
            def operation():entered[index].set();self.release.wait(2);return [],[]
            return operation
        with patch.object(self.search,'parts',return_value=[('Source A',blocked(0),True),('Source B',blocked(1),True),('Movies',lambda:([movie()],[]))]):
            value=self.wait_snapshot(lambda r:bool(r['items']))
            self.assertTrue(all(event.wait(1) for event in entered));self.assertTrue(value['pending'])
            self.assertEqual(value['items'][0]['kind'],'movie')


class SharedCacheTests(unittest.TestCase):
    def test_concurrent_requests_fetch_once_and_receive_independent_values(self):
        catalog=Catalog({});entered=threading.Event();release=threading.Event()
        def fetch():entered.set();release.wait(2);return {'items':[]}
        operation=Mock(side_effect=fetch)
        with ThreadPoolExecutor(max_workers=8) as pool:
            futures=[pool.submit(catalog.cached,'same',operation) for _ in range(8)]
            self.assertTrue(entered.wait(1));release.set();results=[f.result() for f in futures]
        self.assertEqual(operation.call_count,1)
        results[0]['items'].append('local change');self.assertEqual(results[1]['items'],[])

    def test_connection_change_does_not_cache_old_inflight_result(self):
        catalog=Catalog({});entered=threading.Event();release=threading.Event()
        def fetch():entered.set();release.wait(2);return 'old'
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending=pool.submit(catalog.cached,'key',fetch);self.assertTrue(entered.wait(1))
            catalog.clear_cache();self.assertEqual(catalog.cached('key',lambda:'new'),'new')
            release.set();self.assertEqual(pending.result(),'old')
        self.assertEqual(catalog.cached('key',lambda:'unexpected'),'new')

    def test_cache_failure_does_not_poison_future_retry(self):
        catalog=Catalog({})
        with self.assertRaises(CatalogUnavailable):catalog.cached('key',Mock(side_effect=CatalogUnavailable()))
        self.assertEqual(catalog.cached('key',lambda:'recovered'),'recovered')


class CatalogWriteTests(unittest.TestCase):
    def test_search_refresh_preserves_verified_routing_until_new_details_arrive(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            args=dict(kind='movie',provider='tmdb',provider_id='1',title='Example')
            identity=library.catalog(**args,metadata={'destination':'Kids Movies','certification':'PG','usRatings':['PG'],'usRatingChecked':True,'usRatingCheckedAt':123})
            library.catalog(**args,metadata={'destination':'Movies'})
            import json
            stored=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])
            self.assertEqual(stored['destination'],'Kids Movies');self.assertEqual(stored['usRatings'],['PG'])
            library.catalog(**args,metadata={'destination':'Movies','certification':'R','usRatings':['R'],'usRatingChecked':True,'usRatingCheckedAt':456})
            self.assertEqual(json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(identity,)).fetchone()[0])['destination'],'Movies')

    def test_unchanged_browsing_does_not_write_again_but_metadata_updates_do(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            args=dict(kind='movie',provider='tmdb',provider_id='1',title='Example',metadata={'ref':'tmdb:movie:1'})
            identity=library.catalog(**args);changes=db.total_changes
            self.assertEqual(library.catalog(**args),identity);self.assertEqual(db.total_changes,changes)
            library.catalog(**dict(args,title='Updated title'))
            self.assertGreater(db.total_changes,changes)

    def test_batch_catalog_writes_roll_back_together(self):
        with closing(sqlite3.connect(':memory:')) as db:
            library=Library(db)
            with self.assertRaises(ValueError):
                with db:
                    library.catalog(kind='movie',provider='tmdb',provider_id='1',title='Example',commit=False)
                    library.catalog(kind='invalid',provider='tmdb',provider_id='2',title='Invalid',commit=False)
            self.assertEqual(db.execute('SELECT count(*) FROM catalog').fetchone()[0],0)


class ProgressivePolicyTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.app=create_app({'data_dir':self.temp.name,'public_url':'https://gather.test',
            'session_secret':secrets.token_urlsafe(32),'owner':{'username':'owner','password_hash':'unused'}})
        self.client=self.app.test_client()

    def tearDown(self):self.temp.cleanup()

    def owner_session(self):
        # Owner sessions are server-side records; a signed cookie alone is not enough.
        from storiesonhand_web.app import owner_token_hash
        import time
        token=secrets.token_urlsafe(32)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            db.execute('INSERT INTO owner_session VALUES(?,?,?)',(owner_token_hash(token),time.time(),time.time()));db.commit()
        with self.client.session_transaction(base_url='https://gather.test') as session:session['user_id']=1;session['owner_session']=token

    def test_progressive_results_keep_age_checks_and_mature_source_boundary(self):
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:
            policies=ContentPolicies(db);policies.save(1,{'age':12})
            policies.audience('openlibrary:book:OL1W',8);policies.audience('openlibrary:book:OL2W',18)
        self.owner_session()
        rows=[{'kind':'book','title':'Example '+i,'provider':'openlibrary','providerId':'OL'+i+'W','ref':'openlibrary:book:OL'+i+'W'} for i in ('1','2')]
        with patch('storiesonhand_web.app.ProgressiveSearch.snapshot',return_value={'items':rows,'providers':[],'pending':False,'revision':2}) as search:
            r=self.client.get('/api/search?q=example&progressive=1&flow=test-tab',base_url='https://gather.test')
        self.assertEqual(r.status_code,200);self.assertEqual([i['providerId'] for i in r.json['items']],['OL1W'])
        self.assertFalse(search.call_args.kwargs['allow_mature'])

    def test_progressive_route_requires_login_and_valid_flow(self):
        with patch('storiesonhand_web.app.ProgressiveSearch.snapshot') as search:
            self.assertEqual(self.client.get('/api/search?q=example&progressive=1',base_url='https://gather.test').status_code,401)
            self.owner_session()
            self.assertEqual(self.client.get('/api/search?q=example&progressive=1&flow='+('a'*65),base_url='https://gather.test').status_code,400)
            search.assert_not_called()
