import json
import unittest
from unittest.mock import Mock,patch

from storiesonhand_web.catalog import Catalog,CatalogUnavailable
from storiesonhand_web.metadata_gateway import create_gateway
from storiesonhand_web.metadata_entry import create_entry

class SharedCatalogTests(unittest.TestCase):
    def setUp(self):
        self.payload={'path':'search/movie','params':{'query':'A Test'}}
        self.lookup=Mock(return_value=(b'{"results":[]}',200))
        self.client=create_gateway('fictional',self.lookup).test_client()

    def test_allowlist(self):
        for path in ['https://example.invalid','movie/../account','account','authentication','movie/1?foo','movie/2/images']:
            self.assertEqual(self.client.post('/lookup',json={'path':path,'params':{}}).status_code,400)
        for params in [{'api_key':'bad'},{'session_id':'bad'},{'include_adult':'true'},{'page':'501'}]:
            self.assertEqual(self.client.post('/lookup',json={'path':'discover/tv','params':params}).status_code,400)
        self.assertFalse(self.lookup.called)

    def test_catalog_routes_and_recent_filters(self):
        for path,params in [('discover/movie',{'primary_release_date.gte':'2026-11-29'}),
                            ('discover/tv',{'first_air_date.lte':'2026-12-29'}),
                            ('tv/12',{'append_to_response':'external_ids'}),
                            ('tv/12/external_ids',{}),('watch/providers/movie',{'watch_region':'US'}),
                            ('list/42',{'page':1}),('find/tt1234567',{'external_source':'imdb_id'})]:
            self.assertEqual(self.client.post('/lookup',json=dict(path=path,params=params)).status_code,200)
        for path in ('list/../account','find/tv','watch/providers/all','tv/1/account_states'):
            self.assertEqual(self.client.post('/lookup',json=dict(path=path,params={})).status_code,400)

    def test_cached_and_limited(self):
        for _ in range(20):self.assertEqual(self.client.post('/lookup',json=self.payload).status_code,200)
        self.assertEqual(self.lookup.call_count,1)
        for i in range(18):
            reply=self.client.post('/lookup',json={'path':'movie/'+str(i+1),'params':{}})
        self.assertEqual(reply.status_code,429)

    def test_safe_failure(self):
        self.lookup.side_effect=ValueError('fictional')
        result=self.client.post('/lookup',json=self.payload)
        self.assertEqual(result.status_code,503)
        self.assertNotIn(b'fictional',result.data)

    def test_browser_entry(self):
        client=create_entry().test_client()
        with patch('storiesonhand_web.metadata_entry.LocalWorker') as worker:
            self.assertEqual(client.post('/metadata/v1',json=self.payload).status_code,400)
            conn=worker.return_value
            conn.getresponse.return_value.status=200
            conn.getresponse.return_value.read.return_value=b'{"results":[]}'
            result=client.post('/metadata/v1',headers={'X-SOH-Client':'a'*32},json=self.payload)
            self.assertEqual(result.json,{'results':[]})
            self.assertIn('no-store',result.headers['Cache-Control'])
            self.assertEqual(conn.request.call_args.args[1],'/lookup')

    def test_shared_client_and_override(self):
        with patch('requests.post') as post:
            response=post.return_value.__enter__.return_value
            response.status_code=200
            response.iter_content.return_value=[b'{"results":[]}']
            cat=Catalog({'_shared_catalog':True,'session_secret':'never-shared'})
            self.assertEqual(cat.tmdb('search/movie',query='test'),{'results':[]})
            self.assertNotIn('never-shared',str(post.call_args))
            self.assertFalse(post.call_args.kwargs['allow_redirects'])
            self.assertEqual(self.client.post('/lookup',json=post.call_args.kwargs['json']).status_code,200)
            cat.tmdb_key='private'
            with patch.object(cat,'remote',return_value={}) as direct:
                cat.tmdb('movie/42')
                self.assertTrue(direct.call_args.args[0].startswith('https://api.themoviedb.org/'))
            with self.assertRaises(CatalogUnavailable):Catalog({}).tmdb('movie/42')
            self.assertEqual(post.call_count,1)
