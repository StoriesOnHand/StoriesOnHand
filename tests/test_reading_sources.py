from contextlib import closing
import json
import sqlite3
import secrets
import tempfile
from pathlib import Path
import unittest
from unittest.mock import patch,MagicMock

from storiesonhand_core.library import Library,Principal
from storiesonhand_core.content_policy import ContentPolicies,KINDS
from storiesonhand_web.catalog import Catalog
from storiesonhand_web.reading import search_source,ReadingCatalog,merge_sources,family_safe
from storiesonhand_web.services import Services,ServiceError
from storiesonhand_web.app import create_app
from owner_fixture import owner_proof


class IllustratedCategoriesTests(unittest.TestCase):
    def row(self,identity,country,scroll=False):
        return {'id':identity,'countryOfOrigin':country,'isAdult':False,'title':{'english':'Series '+str(identity)},
                'tags':[{'name':'Long Strip'}] if scroll else [],'startDate':{}}

    def catalog(self,rows):
        catalog=Catalog({});catalog.remote=MagicMock(return_value={'data':{'Page':{'media':rows}}});return catalog

    def test_webtoons_use_format_instead_of_korean_only_query(self):
        catalog=self.catalog([self.row(1,'KR',True),self.row(2,'US',True),self.row(3,'KR')])
        items=catalog.illustrated_search('series','webtoon')
        query=catalog.remote.call_args.kwargs['body']['query']
        self.assertIn('tag_in:["Long Strip"]',query);self.assertNotIn('countryOfOrigin:KR',query)
        self.assertEqual([i['providerId'] for i in items],['1','2'])
        self.assertEqual(items[0]['categories'],['manhwa','webtoon']);self.assertEqual(items[1]['kind'],'webtoon')

    def test_same_korean_scroll_series_has_same_identity_from_either_tab(self):
        catalog=self.catalog([self.row(1,'KR',True)])
        a=catalog.illustrated_search('series','manhwa')[0];b=catalog.illustrated_search('series','webtoon')[0]
        self.assertEqual(a['ref'],b['ref']);self.assertEqual(a['destination'],b['destination'])

    def test_paged_korean_comic_is_manhwa_but_not_a_webtoon(self):
        catalog=self.catalog([self.row(1,'KR')])
        self.assertEqual(len(catalog.illustrated_search('series','manhwa')),1)
        self.assertEqual(catalog.illustrated_search('series','webtoon'),[])

    def test_popular_browse_does_not_send_an_empty_genre_filter(self):
        catalog=self.catalog([self.row(1,'KR')]);items=catalog.illustrated_search('','manhwa')
        query=catalog.remote.call_args.kwargs['body']['query']
        self.assertNotIn('genre_in',query);self.assertNotIn('query()',query);self.assertEqual(len(items),1)

    def test_recommendations_collect_topics_instead_of_requiring_all_at_once(self):
        catalog=Catalog({});calls=[]
        def candidates(q,kind,genres=None):calls.append(genres);return []
        with patch.object(catalog,'illustrated_search',side_effect=candidates):catalog.recommend(1,[{'ref':'example','genreIds':[28,14,10749]}],'manhwa')
        self.assertEqual(len(calls),4);self.assertTrue(all(len(topic)==1 for topic in calls[:3]));self.assertIsNone(calls[-1])

    def test_existing_requested_legacy_identity_is_preserved(self):
        with closing(sqlite3.connect(':memory:')) as db:
            lib=Library(db);old=lib.catalog(kind='webtoon',provider='anilist',provider_id='1',title='Series',metadata={'kind':'webtoon','provider':'anilist','providerId':'1','ref':'anilist:webtoon:1','destination':'Webtoons'})
            request=lib.request(Principal(1,True),old)
            item=self.catalog([self.row(1,'KR',True)]).illustrated_search('series','manhwa')[0]
            new=lib.catalog(kind=item['kind'],provider=item['provider'],provider_id=item['providerId'],title=item['title'],metadata=item)
            self.assertEqual(old,new);self.assertEqual(lib.request(Principal(1,True),new),request)
            self.assertEqual(db.execute('SELECT count(*) FROM catalog').fetchone()[0],1)

    def test_hidden_manhwa_cannot_reappear_through_webtoon_facet(self):
        with closing(sqlite3.connect(':memory:')) as db:
            policy=ContentPolicies(db);p=policy.save(1,{'allowedKinds':[k for k in KINDS if k!='manhwa']})
            item=self.catalog([self.row(1,'KR',True)]).illustrated_search('series','webtoon')[0]
            self.assertFalse(policy.permits(p,item))

    def test_request_filter_matches_both_facets_without_duplicate_requests(self):
        with closing(sqlite3.connect(':memory:')) as db:
            lib=Library(db);item=self.catalog([self.row(1,'KR',True)]).illustrated_search('series','manhwa')[0]
            identity=lib.catalog(kind='manhwa',provider='anilist',provider_id='1',title=item['title'],metadata=item)
            lib.request(Principal(1,True),identity)
            self.assertEqual(len(lib.requests(Principal(1),kind='manhwa')),1)
            self.assertEqual(len(lib.requests(Principal(1),kind='webtoon')),1)

    def test_recommendations_do_not_repeat_legacy_category_alias(self):
        from storiesonhand_core.taste import rank
        old={'provider':'anilist','providerId':'1','kind':'webtoon','ref':'anilist:webtoon:1'}
        new=dict(old,kind='manhwa',ref='anilist:manhwa:1')
        self.assertEqual(rank([new],[old]),[])


class SourceTests(unittest.TestCase):
    def setUp(self):
        self.source={'id':'12','name':'Toonily','kind':'manhwa','familyOnly':True}
        self.config={'services':{'suwayomi':{'url':'http://reading.test','catalog_sources':[self.source]}}}
        self.service=Services(self.config)

    def test_source_fetch_allows_bounded_cold_browser_challenge(self):
        response=MagicMock();response.status_code=200;response.json.return_value={'data':{'fetchSourceManga':{'mangas':[]}}}
        with patch('storiesonhand_web.services.requests.request',return_value=response) as call:
            self.service.illustrated_graphql('query { example }')
        self.assertEqual(call.call_args.kwargs['timeout'],(3,75))
        self.assertFalse(call.call_args.kwargs['allow_redirects'])

    def test_live_search_matches_incomplete_last_word_without_unrelated_suggestions(self):
        source=dict(self.source,familyOnly=False)
        rows=[{'id':1,'title':'Study Group'},{'id':2,'title':'Other Group'},{'id':3,'title':'Study Alone'}]
        with patch.object(self.service,'illustrated_graphql',return_value={'fetchSourceManga':{'mangas':rows}}):
            self.assertEqual([r['id'] for r in search_source(self.service,source,'Study Gr')],[1])

    def test_mature_search_is_not_reported_as_family_filtered(self):
        with patch('storiesonhand_web.reading.search_source',return_value=[]):
            catalog=ReadingCatalog(self.config);catalog.search('Series','manhwa',allow_mature=True)
            self.assertIsNone(catalog.statuses[0]['filter'])
            catalog.search('Series','manhwa',allow_mature=False)
            self.assertEqual(catalog.statuses[0]['filter'],'family')

    def test_source_availability_is_exposed_with_separate_policy_cache_keys(self):
        catalog=Catalog(self.config)
        with patch.object(catalog,'illustrated_search',return_value=[]),patch('storiesonhand_web.reading.search_source',side_effect=ServiceError()):
            adult=catalog.search('Series','manhwa',allow_mature=True)
            family=catalog.search('Series','manhwa',allow_mature=False)
        adult_source=next(p for p in adult['providers'] if p['name']=='Toonily')
        family_source=next(p for p in family['providers'] if p['name']=='Toonily')
        self.assertFalse(adult_source['available']);self.assertIsNone(adult_source['filter'])
        self.assertFalse(family_source['available']);self.assertEqual(family_source['filter'],'family')

    def test_search_excludes_unrelated_suggestions_and_uses_real_query(self):
        response=MagicMock();response.json.return_value=[{'props':{'key':'pref_show_mature','currentValue':False}}]
        with patch.object(self.service,'call',return_value=response),patch.object(self.service,'illustrated_graphql',return_value={'fetchSourceManga':{'mangas':[{'id':1,'title':'Study Group'},{'id':2,'title':'Other Title'}]}}) as query:
            rows=search_source(self.service,self.source,'Study Group')
        self.assertEqual([r['id'] for r in rows],[1]);self.assertEqual(query.call_args.args[1]['query'],'Study Group')
        self.assertIn('LongString!',query.call_args.args[0])

    def test_mature_or_missing_family_preference_fails_closed(self):
        for preferences in ([],[{'props':{'key':'pref_show_mature','currentValue':True}}]):
            response=MagicMock();response.json.return_value=preferences
            with patch.object(self.service,'call',return_value=response),patch.object(self.service,'illustrated_graphql') as query:
                with self.assertRaises(ServiceError):search_source(self.service,self.source,'Series')
                query.assert_not_called()

    def test_mature_grant_toggles_family_mode_on_then_restores_it(self):
        states=[]
        def call(method,url,**options):
            response=MagicMock();response.json.return_value=[{'position':0,'props':{'key':'pref_show_mature','currentValue':states[-1] if states else False}}]
            return response
        def graphql(query,variables):
            if 'updateSourcePreference' in query:
                states.append(bool(variables['on']));return {}
            return {'fetchSourceManga':{'mangas':[{'id':2,'title':'Study Group'}]}}
        with patch.object(self.service,'call',side_effect=call),patch.object(self.service,'illustrated_graphql',side_effect=graphql):
            rows=search_source(self.service,self.source,'Study Group',allow_mature=True)
        self.assertEqual([r['id'] for r in rows],[2]);self.assertEqual(states,[True,False])

    def test_mature_grant_restores_family_mode_when_the_source_fails(self):
        states=[]
        def call(method,url,**options):
            response=MagicMock();response.json.return_value=[{'position':0,'props':{'key':'pref_show_mature','currentValue':states[-1] if states else False}}]
            return response
        def graphql(query,variables):
            if 'updateSourcePreference' in query:states.append(bool(variables['on']));return {}
            raise ServiceError('source offline')
        with patch.object(self.service,'call',side_effect=call),patch.object(self.service,'illustrated_graphql',side_effect=graphql):
            with self.assertRaises(ServiceError):search_source(self.service,self.source,'Series',allow_mature=True)
        self.assertEqual(states,[True,False])

    def test_family_search_never_mutates_the_source_for_other_users(self):
        response=MagicMock();response.json.return_value=[{'position':0,'props':{'key':'pref_show_mature','currentValue':False}}]
        with patch.object(self.service,'call',return_value=response),patch.object(self.service,'illustrated_graphql',return_value={'fetchSourceManga':{'mangas':[{'id':2,'title':'Series'}]}}) as query:
            rows=search_source(self.service,self.source,'Series')
        self.assertEqual([r['id'] for r in rows],[2]);self.assertFalse(any('updateSourcePreference' in args.args[0] for args in query.call_args_list))

    def test_source_only_series_keeps_its_native_binding(self):
        catalog=ReadingCatalog(self.config)
        with patch('storiesonhand_web.reading.search_source',return_value=[{'id':8,'title':'Series'}]):items=catalog.search('Series','manhwa')
        self.assertEqual(items[0]['provider'],'suwayomi');self.assertEqual(items[0]['sourceBindings'][0]['mangaId'],8)
        self.assertFalse(items[0]['catalogComplete'])

    def test_source_attaches_only_to_unique_matching_metadata(self):
        raw={'title':'Series','kind':'webtoon','sourceBindings':[{'sourceId':'1','mangaId':8}]}
        metadata={'title':'Series','kind':'manhwa','categories':['manhwa','webtoon'],'provider':'anilist','providerId':'5'}
        result=merge_sources([dict(metadata)],[raw]);self.assertEqual(len(result),1);self.assertEqual(result[0]['sourceBindings'],raw['sourceBindings'])
        result=merge_sources([dict(metadata),dict(metadata,providerId='6')],[raw]);self.assertEqual(len(result),3)

    def test_binding_preserves_catalog_identity_when_metadata_provider_changes(self):
        with closing(sqlite3.connect(':memory:')) as db:
            lib=Library(db);binding={'sourceId':'1','mangaId':8}
            old=lib.catalog(kind='webtoon',provider='suwayomi',provider_id='8',title='Series',metadata={'sourceBindings':[binding],'kind':'webtoon','provider':'suwayomi','providerId':'8','ref':'suwayomi:webtoon:8'})
            new=lib.catalog(kind='manhwa',provider='anilist',provider_id='5',title='Series',metadata={'sourceBindings':[binding],'categories':['manhwa','webtoon']})
            self.assertEqual(old,new);self.assertEqual(db.execute('SELECT count(*) FROM catalog').fetchone()[0],1)

    def test_chapter_lookup_tries_catalog_alias_and_rejects_similar_result(self):
        self.config['illustrated_sources']=['12']
        self.config['services']['suwayomi']['catalog_sources'][0]['familyOnly']=False
        item={'title':'Fictional Primary','aliases':['Fictional Alternate','Fictional Third']}
        chapters={'fetchChapters':{'chapters':[{'id':11,'name':'Chapter 1','chapterNumber':1}]}}
        with patch('storiesonhand_web.reading.search_source',side_effect=[
                [{'id':7,'title':'Fictional Primary Side Story'}],[{'id':8,'title':'Fictional Alternate'}]]) as search, \
             patch.object(self.service,'illustrated_graphql',return_value=chapters) as fetch:
            result=self.service.illustrated_chapters(item)
        self.assertEqual([call.args[2] for call in search.call_args_list],['Fictional Primary','Fictional Alternate'])
        self.assertEqual(fetch.call_args.args[1],{'id':8})
        self.assertEqual(result[0]['_mangaId'],8)

    def test_unavailable_source_does_not_report_a_missing_title(self):
        self.config['illustrated_sources']=['12']
        with patch('storiesonhand_web.reading.search_source',side_effect=ServiceError('Fictional connection failure')):
            with self.assertRaisesRegex(ServiceError,'could not be searched'):
                self.service.illustrated_chapters({'title':'Fictional Series'})

    def test_partial_source_outage_is_not_reported_as_a_definite_no_match(self):
        self.config['illustrated_sources']=['12','99']
        def search(_service, source, *_args, **_kwargs):
            if source['id']=='99':raise ServiceError('Fictional offline source')
            return []
        with patch('storiesonhand_web.reading.search_source',side_effect=search):
            with self.assertRaisesRegex(ServiceError,'could not be searched'):
                self.service.illustrated_chapters({'title':'Fictional Series'})

    def test_explicit_source_binding_skips_ambiguous_title_search(self):
        self.config['services']['suwayomi']['catalog_sources'][0]['familyOnly']=False
        item={'title':'Series','sourceBindings':[{'sourceId':'12','mangaId':8}]}
        with patch.object(self.service,'illustrated_graphql',return_value={'fetchChapters':{'chapters':[{'id':1,'name':'Chapter 1','chapterNumber':1}]}}) as query:
            result=self.service.illustrated_chapters(item)
        self.assertEqual(query.call_count,1);self.assertEqual(query.call_args.args[1]['id'],8);self.assertEqual(len(result),1)

    def test_pinned_toonily_source_cannot_bypass_changed_family_mode(self):
        response=MagicMock();response.json.return_value=[{'props':{'key':'pref_show_mature','currentValue':True}}]
        item={'title':'Series','_sourceMangaId':8,'sourceBindings':[{'sourceId':'12','mangaId':8,'familyOnly':True}]}
        with patch.object(self.service,'call',return_value=response),patch.object(self.service,'illustrated_graphql') as query:
            with self.assertRaises(ServiceError):self.service.illustrated_chapters(item)
            query.assert_not_called()


class ReadingCoverTests(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.config={'data_dir':self.temp.name,'public_url':'https://storiesonhand.test','session_secret':secrets.token_urlsafe(40),
                     'owner':{'username':'owner','password_hash':'unused'},'services':{'suwayomi':{'url':'http://reading.test'}}}
        item={'kind':'webtoon','provider':'suwayomi','providerId':'8','title':'Series','ref':'suwayomi:webtoon:8','destination':'Webtoons'}
        catalog=MagicMock();catalog.search.return_value={'items':[item],'providers':[]}
        catalog.cached.side_effect=lambda key,operation,**options:operation()
        self.catalog=catalog
        self.app=create_app(self.config,catalog=catalog);self.client=self.app.test_client()
        with self.client.session_transaction(base_url='https://storiesonhand.test') as session:session.update(owner_session=owner_proof(self.config),user_id=1,csrf='fixture')
        self.identity=self.client.get('/api/search?q=Series',base_url='https://storiesonhand.test').json['items'][0]['catalogId']

    def tearDown(self):self.temp.cleanup()
    def cover(self):return self.client.get(f'/api/catalog/{self.identity}/cover',base_url='https://storiesonhand.test')

    def test_cover_requires_authentication_and_content_permission(self):
        anonymous=self.app.test_client()
        self.assertEqual(anonymous.get(f'/api/catalog/{self.identity}/cover',base_url='https://storiesonhand.test').status_code,401)
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:ContentPolicies(db).save(1,{'age':12})
        self.assertEqual(self.cover().status_code,403)

    def test_cover_accepts_only_bounded_image_responses(self):
        result=self.client.post('/api/requests',base_url='https://storiesonhand.test',json={'catalogId':self.identity},headers={'Origin':'https://storiesonhand.test','X-CSRF-Token':'fixture'})
        self.assertEqual(result.status_code,201)
        request=self.client.get('/api/requests',base_url='https://storiesonhand.test').json['items'][0]
        self.assertEqual(request['cover'],f'/api/catalog/{self.identity}/cover')
        library=self.client.get('/api/library',base_url='https://storiesonhand.test').json['items']
        with closing(self.client.get('/library',base_url='https://storiesonhand.test')) as page:self.assertEqual(page.status_code,200)
        self.assertEqual(len(library),1);self.assertEqual(library[0]['catalogId'],self.identity)
        self.assertEqual(library[0]['requestId'],request['id'])
        for mime,chunks,expected in [('image/jpeg',[b'sample-image'],200),('image/svg+xml',[b'<svg/>'],404),('image/png',[b'x'*3_000_001],413)]:
            response=MagicMock();response.headers={'Content-Type':mime};response.iter_content.return_value=iter(chunks)
            with patch('storiesonhand_web.services.Services.call',return_value=response) as call:
                result=self.cover();self.assertEqual(result.status_code,expected)
                self.assertEqual(call.call_args.args[1],'http://reading.test/api/v1/manga/8/thumbnail')
            response.close.assert_called_once()

    def test_cover_revalidation_saves_transfer_but_never_skips_permission(self):
        response=MagicMock();response.headers={'Content-Type':'image/jpeg'}
        response.iter_content.side_effect=lambda size:iter([b'sample-image'])
        with patch('storiesonhand_web.services.Services.call',return_value=response):
            first=self.cover();tag=first.headers['ETag']
            self.assertEqual(first.headers['Cache-Control'],'private, no-cache')
            second=self.client.get(f'/api/catalog/{self.identity}/cover',base_url='https://storiesonhand.test',headers={'If-None-Match':tag})
            self.assertEqual(second.status_code,304);self.assertEqual(second.data,b'')
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:ContentPolicies(db).save(1,{'age':12})
        blocked=self.client.get(f'/api/catalog/{self.identity}/cover',base_url='https://storiesonhand.test',headers={'If-None-Match':tag})
        self.assertEqual(blocked.status_code,403)

    def test_chapter_preview_is_paginated_and_does_not_create_requests(self):
        chapters=[{'chapterNumber':number,'name':f'Chapter {number}','_mangaId':8} for number in range(1,126)]
        with patch('storiesonhand_web.services.Services.illustrated_chapters',return_value=chapters):
            first=self.client.get(f'/api/catalog/{self.identity}/chapters',base_url='https://storiesonhand.test').json
            last=self.client.get(f'/api/catalog/{self.identity}/chapters?page=3',base_url='https://storiesonhand.test').json
        self.assertEqual(first['total'],125);self.assertEqual(len(first['items']),50);self.assertTrue(first['hasNext'])
        self.assertEqual(len(last['items']),25);self.assertFalse(last['hasNext']);self.assertFalse(last['completeCatalog'])
        self.assertEqual(self.client.get('/api/requests',base_url='https://storiesonhand.test').json['items'],[])

    def test_chapter_preview_no_match_is_an_empty_state_without_an_incident_reference(self):
        from storiesonhand_web.services import ReadingTitleNotFound
        with patch('storiesonhand_web.services.Services.illustrated_chapters',side_effect=ReadingTitleNotFound()):
            result=self.client.get(f'/api/catalog/{self.identity}/chapters',base_url='https://storiesonhand.test')
        self.assertEqual(result.status_code,200)
        self.assertTrue(result.json['noSourceMatch'])
        self.assertEqual(result.json['items'],[])
        self.assertNotIn('reference',result.json)
        self.assertEqual(self.client.get('/api/requests',base_url='https://storiesonhand.test').json['items'],[])

    def test_restricted_title_cannot_be_previewed_or_shown_in_library(self):
        self.client.post('/api/requests',base_url='https://storiesonhand.test',json={'catalogId':self.identity},headers={'Origin':'https://storiesonhand.test','X-CSRF-Token':'fixture'})
        with closing(sqlite3.connect(Path(self.temp.name)/'gather.sqlite3')) as db:ContentPolicies(db).save(1,{'age':12})
        with patch('storiesonhand_web.services.Services.illustrated_chapters') as preview:
            self.assertEqual(self.client.get(f'/api/catalog/{self.identity}/chapters',base_url='https://storiesonhand.test').status_code,403)
            preview.assert_not_called()
        self.assertEqual(self.client.get('/api/library',base_url='https://storiesonhand.test').json['items'],[])

    def test_saved_details_remain_usable_during_metadata_outage(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        self.catalog.details.side_effect=CatalogUnavailable()
        result=self.client.get(f'/api/catalog/{self.identity}',base_url='https://storiesonhand.test')
        self.assertEqual(result.status_code,200);self.assertTrue(result.json['metadataUnavailable'])
        self.assertEqual(result.json['item']['title'],'Series')
