import unittest
from unittest.mock import Mock
from storiesonhand_web.catalog import Catalog,CatalogUnavailable
from storiesonhand_web.video_tools import VideoTools


class VideoToolTests(unittest.TestCase):
    def setUp(self):self.catalog=Catalog({});self.tools=VideoTools(self.catalog);self.catalog.tmdb=Mock()

    def test_discovery_validates_translates_and_bounds_filters(self):
        self.catalog.tmdb.return_value={'results':[],'total_pages':500}
        result=self.tools.discover({'kind':'tv','genre':'18','yearFrom':'2020','yearTo':'2024','network':'213','provider':'8','region':'US','sort':'newest'})
        params=self.catalog.tmdb.call_args.kwargs
        self.assertEqual(params['sort_by'],'first_air_date.desc');self.assertEqual(params['first_air_date.gte'],'2020-01-01')
        self.assertEqual(params['watch_region'],'US');self.assertEqual(params['with_networks'],213);self.assertTrue(result['hasMore'])
        for args in ({'kind':'book'},{'page':'101'},{'genre':'1|2'},{'region':'US&adult=true','provider':'8'},{'yearFrom':'2024','yearTo':'2020'},{'sort':'arbitrary'},{'include_adult':'true'},{'network':'1','kind':'movie'}):
            with self.assertRaises(ValueError):self.tools.discover(args)

    def test_anime_filter_is_animation_and_japanese(self):
        self.catalog.tmdb.return_value={'results':[]};self.tools.discover({'kind':'anime','genre':'18'})
        params=self.catalog.tmdb.call_args.kwargs;self.assertEqual(params['with_genres'],'16,18');self.assertEqual(params['with_original_language'],'ja')
        with self.assertRaises(ValueError):self.tools.discover({'kind':'anime','language':'en'})

    def test_country_drama_filters_with_and_without_a_key(self):
        from unittest.mock import patch
        from storiesonhand_web.keyless import DRAMAS,discover,REGIONAL
        for shelf,(country,code) in DRAMAS.items():
            def fake(path):
                return {'meta':dict(id=path.split('/')[-1],name='Sample',country=country,genres=['Drama'])}
            with patch('storiesonhand_web.keyless.fetch',side_effect=fake):
                self.catalog.tmdb_key=''
                self.assertEqual(len(discover(self.catalog,'tv',shelf)),len(REGIONAL[shelf]))
                self.assertEqual(discover(self.catalog,'movie',shelf),[])
            self.catalog.tmdb_key='fictional'
            self.catalog.tmdb.return_value={'results':[]}
            discover(self.catalog,'tv',shelf)
            self.assertEqual(self.catalog.tmdb.call_args.kwargs['with_origin_country'],code)
            self.assertEqual(self.catalog.tmdb.call_args.kwargs['with_genres'],18)

    def test_keyless_browse_pages_do_not_expand_schedules(self):
        from unittest.mock import patch
        from storiesonhand_web.keyless import episode_schedule
        item=dict(kind='tv',provider='cinemeta',providerId='tt1234567')
        videos=[dict(season=1,episode=i,name=f'Chapter {i}') for i in range(1,53)]
        videos.extend([dict(season=1,episode=2,name='Conflict'),dict(season=0,episode=1,name='Special')])
        with patch('storiesonhand_web.keyless.fetch',return_value={'meta':{'id':'tt1234567','videos':videos}}) as fetch:
            first=self.tools.episodes(item,'1',1)
            self.assertTrue(first['hasMore'])
            self.assertFalse(first['items'][1]['name'])
            self.assertEqual([e['number'] for e in self.tools.episodes(item,1,2)['items']],[51,52])
            self.assertEqual(self.tools.episodes(item,0,1)['items'][0]['name'],'Special')
            self.assertEqual(episode_schedule(self.catalog,'tt1234567'),{})
            fetch.assert_called_once()
            self.catalog.tmdb.assert_not_called()

    def test_episode_boundaries_deduplication_and_unknown_airdates(self):
        item={'provider':'tmdb','providerId':'7','kind':'tv','seasonList':[{'number':1}]}
        rows=[{'episode_number':n,'season_number':1,'name':'Example '+str(n),'air_date':'2020-01-01'} for n in range(1,54)]
        rows+=[dict(rows[0]),{'episode_number':54,'season_number':2},{'episode_number':55,'season_number':1,'air_date':None}]
        self.catalog.tmdb.return_value={'season_number':1,'episodes':rows}
        first=self.tools.episodes(item,1,1);second=self.tools.episodes(item,1,2)
        self.assertEqual(len(first['items']),50);self.assertTrue(first['hasMore']);self.assertEqual(second['total'],54);self.assertFalse(second['items'][-1]['aired'])
        with self.assertRaises(ValueError):self.tools.episodes(item,2,1)
        self.catalog.clear_cache();self.catalog.tmdb.return_value={'season_number':3,'episodes':[]}
        with self.assertRaises(CatalogUnavailable):self.tools.episodes(item,1,1)

    def test_watch_provider_groups_attribution_and_safe_link(self):
        item={'provider':'tmdb','providerId':'7','kind':'movie'}
        self.catalog.tmdb.return_value={'results':{'US':{'link':'https://evil.test','free':[{'provider_name':'Example'}],'ads':[{'provider_name':'Ads'}]}}}
        result=self.tools.providers(item,'US');self.assertIsNone(result['link']);self.assertIn('JustWatch',result['attribution']);self.assertEqual([r['type'] for r in result['groups']],['free','ads'])
        self.assertEqual(self.tools.providers(item,'GB')['groups'],[])

    def test_people_credits_deduplicate_and_exclude_adult_titles(self):
        self.catalog.tmdb.side_effect=[{'id':5,'name':'Example Person','biography':'Public profile'}, {'cast':[{'id':7,'title':'Example','media_type':'movie'},{'id':8,'title':'Excluded','media_type':'movie','adult':True}],'crew':[{'id':7,'title':'Example','media_type':'movie'}]}]
        result=self.tools.person(5,1);self.assertEqual(len(result['items']),1)

    def test_options_only_use_fixed_catalog_paths(self):
        self.catalog.tmdb.side_effect=[{'genres':[{'id':18,'name':'Drama'}]},{'results':[{'provider_id':8,'provider_name':'Example'}]}]
        result=self.tools.options('movie','US');self.assertEqual(result['genres'][0]['id'],18);self.assertEqual(result['providers'][0]['id'],8)

class DiscoveryPreferenceTests(unittest.TestCase):
    def test_account_defaults_and_explicit_filters_are_independent(self):
        from unittest.mock import patch
        from test_web import WebTests
        case=WebTests()
        case.setUp()
        try:
            case.login()
            prefs={'recommendationsEnabled':True,'hideRequested':False,
                   'discoveryRegion':'gb','discoveryLanguage':'fr'}
            self.assertEqual(case.post('/api/preferences',prefs).status_code,200)
            with patch('storiesonhand_web.video_routes.VideoTools.discover',return_value={'items':[]}) as explore:
                self.assertEqual(case.get('/api/explore').status_code,200)
                self.assertEqual(explore.call_args.args[0],{'region':'GB','language':'fr'})
                self.assertEqual(case.get('/api/explore?kind=anime').status_code,200)
                self.assertEqual(explore.call_args.args[0],{'kind':'anime','region':'GB'})
                self.assertEqual(case.get('/api/explore?region=CA&language=').status_code,200)
                self.assertEqual(explore.call_args.args[0],{'region':'CA','language':''})
            self.assertEqual(case.post('/api/preferences',dict(prefs,discoveryRegion='USA')).status_code,400)
            self.assertEqual(case.post('/api/preferences',dict(prefs,discoveryLanguage=['fr'])).status_code,400)
            self.assertEqual(case.get('/api/preferences').json['discoveryRegion'],'GB')
        finally:
            case.tearDown()
