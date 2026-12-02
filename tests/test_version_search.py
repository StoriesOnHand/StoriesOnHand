"""Fictional release searches; never contact an indexer or download client."""
import hashlib
import json
import sqlite3
import unittest
from unittest.mock import Mock, patch

from storiesonhand_core.acquisition import assess, Jobs
from storiesonhand_core.library import Library, Principal
from storiesonhand_web.catalog import Catalog
from storiesonhand_web.engine import Engine
from storiesonhand_web.services import Services


class VersionSearchTests(unittest.TestCase):
    def setUp(self):
        self.item=dict(title='Fictional Journey',kind='movie',year='2002',ref='tmdb:movie:42',provider='tmdb',providerId='42',sourceKind='movie')
        self.release=dict(title='Fictional.Journey.2001.2160p.WEB-DL',protocol='usenet',size=3*1024**3,seeders=0)

    def details(self, original='2001', dates=('2002','2026')):
        catalog=Catalog({})
        row=dict(release_date=original+'-07-01',release_dates={'results':[{'iso_3166_1':'US','release_dates':[{'type':3,'release_date':y+'-03-01'} for y in dates]}]})
        with patch.object(catalog,'tmdb',return_value=row):return catalog.details(self.item)

    def test_original_and_verified_regional_year_match_but_rerelease_does_not(self):
        item=self.details()
        self.assertEqual(item['releaseYears'],['2001','2002'])
        for year in ('2001','2002'):
            self.assertTrue(assess(dict(self.release,title=f'Fictional.Journey.{year}.1080p.WEB-DL'),item,{})['identityMatches'])
        for title in ('Fictional.Journey.2026.1080p','Fictional.Journey.2000.1080p','Another.Journey.2001.1080p'):
            self.assertFalse(assess(dict(self.release,title=title),item,{})['identityMatches'])
        self.assertFalse(assess(self.release,self.item,{})['identityMatches'])

    def test_unverified_neighbor_and_late_rerelease_do_not_expand_years(self):
        self.assertEqual(self.details(dates=('2026',))['releaseYears'],['2001'])
        self.assertFalse(assess(dict(self.release,title='Fictional.Journey.2002.1080p'),self.details(dates=()),{})['identityMatches'])

    def test_premiere_does_not_hide_later_theatrical_year(self):
        catalog=Catalog({})
        row={'release_date':'2001-07-01','release_dates':{'results':[{'iso_3166_1':'US','release_dates':[
            {'type':1,'release_date':'2001-12-01'},{'type':3,'release_date':'2002-09-01'}]}]}}
        with patch.object(catalog,'tmdb',return_value=row):
            self.assertEqual(catalog.details(self.item)['releaseYears'],['2001','2002'])

    def test_optional_year_lookup_outage_keeps_existing_strict_matching(self):
        from storiesonhand_web.catalog import CatalogUnavailable
        engine=Engine({},Mock(details=Mock(side_effect=CatalogUnavailable())))
        item=engine.ensure_runtime(None,{},dict(self.item,runtime=120))
        self.assertNotIn('releaseYears',item)
        self.assertFalse(assess(self.release,item,{})['identityMatches'])

    def search(self, *, broaden=False, rejected=frozenset()):
        item=dict(self.item,year='2001',aliases=['Alternate One','Alternate Two','Alternate Three'],_language={'language':'en','foreignAudio':'original','subtitles':True})
        services=Services({'indexer_connector':{'url':'https://connector.invalid','api_key':'fictional'}})
        queries=[]
        def remote(*args,**kwargs):
            query=kwargs['params']['query'];queries.append(query)
            response=Mock(status_code=200,content=b'[]')
            response.json.return_value=[dict(self.release,indexer='Fictional Indexer',indexerId=1,guid='failed-copy' if query.endswith('2001') else 'other-copy',downloadUrl='https://connector.invalid/nzb')]
            response.iter_content.return_value=[json.dumps(response.json.return_value).encode()]
            return response
        with patch('storiesonhand_web.services.requests.get',side_effect=remote):
            results,_=services.search(item,{},broaden=broaden,rejected=rejected)
        return queries,results

    def test_alternate_pack_queries_exact_release_numbers_and_reserves_title_fallback(self):
        item={'kind':'tv','title':'Fictional Show','aliases':['Alias A','Alias B','Alias C']}
        services=Services({'indexer_connector':{'url':'https://connector.invalid','api_key':'fictional'}})
        unit={'season':1,'_pack':[{'season':1,'episode':n,'_numberingScheme':'alternate',
                                   'scene':{'season':5,'episode':8+n}} for n in (1,2)]}
        response=Mock(status_code=200)
        response.iter_content.return_value=[b'[]']
        with patch('storiesonhand_web.services.requests.get',return_value=response) as remote:
            services.search(item,unit,broaden=True)
        queries=[call.kwargs['params']['query'] for call in remote.call_args_list]
        self.assertEqual(queries[0],'Fictional Show S05E09-E10')
        self.assertIn('Fictional Show',queries)
        self.assertLessEqual(len(queries),4)

    def test_manual_refresh_broadens_even_when_first_query_is_eligible(self):
        queries,results=self.search(broaden=True)
        self.assertGreater(len(queries),1);self.assertLessEqual(len(queries),4)
        self.assertIn('Fictional Journey',queries)
        self.assertEqual(len(results),2)

    def test_background_search_stays_economical_until_first_copy_was_rejected(self):
        queries,_=self.search();self.assertEqual(len(queries),1)
        rejected={hashlib.sha256(b'Fictional Indexer\0failed-copy').hexdigest()}
        queries,results=self.search(rejected=rejected)
        self.assertGreater(len(queries),1);self.assertEqual(len(results),2)

    def test_identity_enrichment_reassesses_cached_results_and_preserves_rejection(self):
        db=sqlite3.connect(':memory:');db.row_factory=sqlite3.Row
        self.addCleanup(db.close)
        lib=Library(db);catalog_id=lib.catalog(kind='movie',provider='tmdb',provider_id='42',title=self.item['title'],metadata=self.item)
        request=lib.request(Principal(1,True),catalog_id);jobs=Jobs(db);job_id=jobs.enqueue(request,catalog_id)
        release=dict(self.release,provider='Fictional Indexer',guid='copy',fetched=__import__('time').time(),assessment=assess(self.release,self.item,{}))
        jobs.releases(job_id,[release]);job=db.execute('SELECT * FROM acquisition_job').fetchone()
        engine=Engine({},Mock(details=Mock(return_value=self.details())))
        item=engine.ensure_runtime(db,job,self.item);engine.reassess(db,job,item)
        self.assertTrue(jobs.choices(job_id)[0]['assessment']['eligible'])
        jobs.reject(job_id,jobs.choices(job_id)[0]['id']);engine.reassess(db,job,item)
        self.assertFalse(jobs.choices(job_id)[0]['assessment']['selectable'])
        lib.catalog(kind='movie',provider='tmdb',provider_id='42',title=self.item['title'],metadata=self.item)
        stored=json.loads(db.execute('SELECT metadata FROM catalog WHERE id=?',(catalog_id,)).fetchone()[0])
        self.assertEqual(stored['releaseYears'],['2001','2002'])
