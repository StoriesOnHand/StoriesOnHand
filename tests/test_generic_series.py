import copy
import json
from pathlib import Path
import time
import unittest
from concurrent.futures import ThreadPoolExecutor
from unittest.mock import patch

from storiesonhand_core.series_identity import reconcile_series,reconcile_slot,compilation
from storiesonhand_web.collections import Collections
from storiesonhand_web.metadata_cache import metadata_query
from storiesonhand_web.series_confirmation import SeriesConfirmation
from tests.test_collection_requests import CachedCatalog

FIXTURES=Path(__file__).parent/'fixtures'


def row(identity,title='Example Story',author='Example Author',lang='en',**extras):
    return dict({'id':identity,'title':title,'contributions':[{'author':{'name':author}}],
        'editions':[{'title':title,'language':{'code2':lang}}]},**extras)


class WorkIdentityTests(unittest.TestCase):
    def test_unrelated_same_language_titles_are_not_chosen_by_popularity(self):
        chosen,info=reconcile_slot([row(1,users_count=10000),row(2,'A Different Story',users_count=1)],{})
        self.assertIsNone(chosen);self.assertTrue(info['conflict'])

    def test_same_title_different_authors_remains_ambiguous(self):
        chosen,info=reconcile_slot([row(1),row(2,author='Someone Else')],{})
        self.assertIsNone(chosen);self.assertTrue(info['conflict'])

    def test_checked_isbn_equivalence_and_known_author_can_link_edition_titles(self):
        a=row(1);b=row(2,'Translated Story')
        a['editions'][0]['isbn_10']='0441172717';b['editions'][0]['isbn_13']='9780441172719'
        chosen,info=reconcile_slot([a,b],{'provider':'hardcover','providerId':'1'})
        self.assertEqual(chosen['id'],1);self.assertEqual(info['merged'],1)

    def test_explicit_original_work_link_is_used(self):
        a=row(1);b=row(2,'An Alternate Title');a['editions'][0]['original_book_id']=2
        chosen,info=reconcile_slot([a,b],{})
        self.assertIsNotNone(chosen);self.assertEqual(info['merged'],1)

    def test_shared_generic_alias_does_not_merge_two_distinct_stories(self):
        a=row(1,'First Story',alternative_titles=['A Generic Series'])
        b=row(2,'Second Story',alternative_titles=['A Generic Series'])
        self.assertIsNone(reconcile_slot([a,b],{})[0])

    def test_source_entry_flag_keeps_a_legitimate_volume_with_internal_books(self):
        self.assertFalse(compilation({'compilation':False,'book':row(1,compilation=True)}))
        self.assertTrue(compilation({'compilation':True,'book':row(1,compilation=False)}))

    def test_slashed_collection_does_not_pass_as_a_single_volume(self):
        self.assertTrue(compilation({'compilation':False,'book':row(1,'First / Second / Third',compilation=True)}))

    def test_missing_author_is_not_sufficient_to_confirm_a_unique_work(self):
        self.assertIsNone(reconcile_slot([row(1,contributions=[])],{})[0])

    def test_source_same_work_cannot_fill_two_slots(self):
        result=reconcile_series([{'position':1,'book':row(1)},{'position':2,'book':row(1)}],{},2)
        self.assertEqual(result['conflicts'],[1,2]);self.assertFalse(result['countMatches'])

    def test_unknown_or_inconsistent_total_is_not_a_complete_series(self):
        entries=[{'position':i,'book':row(i,f'Book {i}')} for i in (1,2,3)]
        self.assertFalse(reconcile_series(entries,{},None)['countMatches'])
        self.assertFalse(reconcile_series(entries,{},2)['countMatches'])

    def test_untitled_upcoming_slot_is_not_a_found_book(self):
        entries=[{'position':1,'book':row(1,'A Real Story')},{'position':2,'book':row(2,'Untitled Example Series #2')}]
        result=reconcile_series(entries,{},2)
        self.assertFalse(result['countMatches']);self.assertEqual(result['missing'],[2])

    def test_external_hint_needs_matching_title_and_author_not_just_a_number(self):
        hint={'titles':['Example Story'],'authors':['Someone Else']}
        self.assertIsNone(reconcile_slot([row(1),row(2,'Other')],{},confirmation=hint)[0])


class RealSeriesFixtureTests(unittest.TestCase):
    def setUp(self):
        self.hints=json.loads((FIXTURES/'wikidata_series_confirmations.json').read_text(encoding='utf-8'))

    def plan(self,name,use_hint=True,origin_id=None):
        data=json.loads((FIXTURES/(name+'_catalog.json')).read_text(encoding='utf-8'))
        first=next(e['book'] for e in data['rows'] if e.get('position')==1 and not e.get('compilation') and not e['book'].get('compilation'))
        if origin_id is not None:first=next(e['book'] for e in data['rows'] if e['book']['id']==origin_id)
        origin={'kind':'book','provider':'hardcover','providerId':str(first['id']),'ref':'hardcover:book:'+str(first['id']),
            'title':first['title'],'authors':[a['author']['name'] for a in first['contributions']]}
        option={'ref':'hardcover:series:'+str(data['id']),'title':data['title'],'type':'book_series'}
        resolver=Collections({},CachedCatalog());pages=[]
        def fetch(query,variables):
            pages.append(variables['offset']);return {'series':[{'primary_books_count':data['expected'],'book_series':data['rows'][variables['offset']:variables['offset']+25]}]}
        hint=copy.deepcopy(self.hints.get(name)) if use_hint else None
        if hint:hint['slots']={int(k):v for k,v in hint['slots'].items()}
        with patch.object(resolver,'options',return_value=[option]),patch.object(resolver,'hardcover',side_effect=fetch),patch.object(resolver,'corroborate',return_value=hint):
            plan=resolver.resolve(origin,option['ref'])
        return plan,pages

    def test_multiple_unrelated_real_series_use_the_same_resolver(self):
        for name,count in [('house_of_night',12),('harry_potter',7),('lord_of_the_rings',3),('hunger_games',5),('mistborn',3)]:
            with self.subTest(series=name):
                plan,pages=self.plan(name)
                self.assertTrue(plan['complete']);self.assertEqual(len(plan['members']),count)
                self.assertEqual(len({m['providerId'] for m in plan['members']}),count)
                self.assertEqual(plan['conflictingPositions'],[]);self.assertEqual(plan['missingPositions'],[])

    def test_an_untitled_future_percy_jackson_volume_is_not_reported_found(self):
        plan,_=self.plan('percy_jackson')
        self.assertFalse(plan['complete']);self.assertEqual(len(plan['members']),7);self.assertIn(8,plan['missingPositions'])

    def test_prequel_origin_does_not_claim_the_main_saga_is_the_whole_collection(self):
        plan,_=self.plan('witcher',origin_id=89809)
        self.assertFalse(plan['complete']);self.assertTrue(plan['rootOutsideMainSequence'])

    def test_missing_corroboration_keeps_bad_source_slots_uncertain(self):
        plan,_=self.plan('harry_potter',use_hint=False)
        self.assertFalse(plan['complete']);self.assertIn(5,plan['conflictingPositions'])

    def test_corroboration_survives_the_real_catalog_json_cache(self):
        from storiesonhand_web.catalog import Catalog
        data=json.loads((FIXTURES/'harry_potter_catalog.json').read_text(encoding='utf-8'))
        cached=Catalog({}).cached(('corroboration-fixture',),lambda:self.hints['harry_potter'])
        result=reconcile_series(data['rows'],{},data['expected'],'en',cached['slots'])
        self.assertTrue(result['countMatches']);self.assertEqual(result['conflicts'],[])

    def test_unrelated_source_records_are_not_download_candidates(self):
        plan,_=self.plan('harry_potter')
        self.assertNotIn('Speeches on Parliamentary Reform In 1866',[m['title'] for m in plan['members']])
        plan,_=self.plan('lord_of_the_rings')
        self.assertEqual([m['title'] for m in plan['members']],['The Fellowship of the Ring','The Two Towers','The Return of the King'])

    def test_inflight_identical_metadata_calls_share_one_network_operation(self):
        counter=[];key=('single-flight-test',time.monotonic())
        def fetch():counter.append(1);time.sleep(.03);return {'publicMetadata':True}
        with ThreadPoolExecutor(max_workers=5) as pool:results=list(pool.map(lambda _:metadata_query(key,fetch),range(5)))
        self.assertEqual(len(counter),1);self.assertTrue(all(r['publicMetadata'] for r in results))

    def test_failed_metadata_calls_are_not_cached_as_empty_success(self):
        key=('failed-query-test',time.monotonic())
        with self.assertRaises(ValueError):metadata_query(key,lambda:(_ for _ in ()).throw(ValueError('synthetic outage')))
        self.assertEqual(metadata_query(key,lambda:{'retried':True}),{'retried':True})


class ConfirmationLimitsTests(unittest.TestCase):
    def test_no_unbounded_entity_batch_or_request_loop(self):
        client=SeriesConfirmation()
        with self.assertRaises(ValueError):client.entities(['Q'+str(i) for i in range(1,52)],'en')
        client.calls=3
        with self.assertRaises(ValueError):client.request(action='wbsearchentities',search='A Series')

    def test_series_author_and_root_work_are_required(self):
        responses=[{'search':[{'id':'Q1','label':'A Series'}]},
            {'entities':{'Q1':{'claims':{'P50':[{'mainsnak':{'datavalue':{'value':{'id':'Q2'}}}}],
                'P527':[{'mainsnak':{'datavalue':{'value':{'id':'Q3'}}},'qualifiers':{'P1545':[{'datavalue':{'value':'1'}}]}}]}}}},
            {'entities':{'Q2':{'labels':{'en':{'value':'A Different Author'}}},'Q3':{'labels':{'en':{'value':'Example Story'}}}}}]
        client=SeriesConfirmation()
        with patch.object(client,'request',side_effect=responses):result=client.resolve('A Series',{'title':'Example Story','authors':['Example Author']})
        self.assertIsNone(result)


class CrossProviderSeriesTests(unittest.TestCase):
    def test_declared_alternate_title_connects_fallback_work_to_main_catalog(self):
        item={'kind':'book','provider':'openlibrary','providerId':'OL1W','title':'Example Story','authors':['Example Author'],'ref':'openlibrary:book:OL1W'}
        provider=row(1,'Example Story: An Adventure',alternative_titles=['Example Story'])
        resolver=Collections({},CachedCatalog())
        def fetch(query,variables):
            if 'queryType' in variables:return {'search':{'results':{'hits':[{'document':{'id':1,'title':provider['title'],'author_names':['Example Author']}}]}}}
            return {'books':[provider]}
        with patch.object(resolver,'hardcover',side_effect=fetch):found=resolver.lookup_book(item)
        self.assertEqual(found['id'],1)

    def test_matching_isbn_cannot_override_a_different_author(self):
        item={'kind':'book','provider':'openlibrary','providerId':'OL1W','title':'Example Story','authors':['Example Author'],'isbn':['0441172717']}
        response={'search':{'results':{'hits':[{'document':{'id':1,'title':'Example Story','isbns':['9780441172719'],'author_names':['Another Author']}}]}}}
        resolver=Collections({},CachedCatalog())
        with patch.object(resolver,'hardcover',return_value=response):self.assertIsNone(resolver.lookup_book(item))

    def test_stable_provider_id_allows_a_benign_title_change(self):
        item={'kind':'book','provider':'hardcover','providerId':'1','title':'Old Title','authors':['Example Author']}
        resolver=Collections({},CachedCatalog())
        with patch.object(resolver,'hardcover',return_value={'books':[row(1,'Updated Title')]}):self.assertEqual(resolver.lookup_book(item)['title'],'Updated Title')
