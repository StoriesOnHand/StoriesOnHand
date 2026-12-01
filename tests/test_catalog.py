import unittest
from storiesonhand_web.catalog import Catalog, destination, plain, is_western_comic


class CatalogTests(unittest.TestCase):
    def test_movie_collection_and_cinematic_metadata_require_trusted_fields(self):
        catalog=Catalog({});catalog.tmdb=lambda path,**params:{'id':7,'genres':[],'backdrop_path':'/scene.jpg','belongs_to_collection':{'id':9,'name':'Example Collection','poster_path':'/poster.jpg'},'credits':{'cast':[{'name':'An Actor','character':'A character','profile_path':'/actor.jpg'}]},'videos':{'results':[{'site':'YouTube','type':'Trailer','key':'abcdefghijk'}]}}
        item={'provider':'tmdb','providerId':'7','sourceKind':'movie','kind':'movie','title':'Example','ref':'tmdb:movie:7','language':'en'}
        result=catalog.details(item)
        self.assertEqual(result['movieCollection']['id'],9);self.assertEqual(result['backdrop'],'https://image.tmdb.org/t/p/w1280/scene.jpg');self.assertEqual(result['cast'][0]['name'],'An Actor');self.assertEqual(result['trailer'],'https://www.youtube.com/watch?v=abcdefghijk')

    def test_unverified_movie_collection_and_unsafe_artwork_or_trailer_are_not_links(self):
        catalog=Catalog({});catalog.tmdb=lambda path,**params:{'genres':[],'backdrop_path':'//untrusted.invalid/file','belongs_to_collection':None,'videos':{'results':[{'site':'YouTube','type':'Trailer','key':'<script>bad</script>'}]}}
        result=catalog.details({'provider':'tmdb','providerId':'7','sourceKind':'movie','kind':'movie','title':'Example','ref':'tmdb:movie:7','language':'en'})
        self.assertIsNone(result['movieCollection']);self.assertIsNone(result['backdrop']);self.assertIsNone(result['trailer'])

    def test_only_normalized_real_seasons_are_exposed(self):
        catalog=Catalog({});catalog.tmdb=lambda path,**params:{'genres':[],'seasons':[{'season_number':0,'episode_count':3,'name':'Specials'},{'season_number':1,'episode_count':8,'name':'Season 1'},{'season_number':True,'episode_count':10},{'season_number':9999,'episode_count':10},{'season_number':2,'episode_count':0}]}
        result=catalog.details({'provider':'tmdb','providerId':'7','sourceKind':'tv','kind':'tv','title':'Example','ref':'tmdb:tv:7','language':'en'})
        self.assertEqual([s['number'] for s in result['seasonList']],[0,1])
    def test_prose_novel_is_not_a_comic_because_of_a_subject_mention(self):
        self.assertFalse(is_western_comic({'title':'A prose novel','subject':['Fiction','Comics'],'ddc':['813.54']}))

    def test_ambiguous_novel_and_adaptation_record_is_not_labeled_a_comic(self):
        self.assertFalse(is_western_comic({'subject':['Graphic novels'],'ddc':['823.91','741.5']}))

    def test_manga_is_not_a_western_comic(self):
        self.assertFalse(is_western_comic({'subject':['Graphic novels','Manga'],'ddc':['741.5952']}))

    def test_confirmed_graphic_novel_is_a_comic(self):
        self.assertTrue(is_western_comic({'subject':['Graphic novels','Comic books, strips'],'ddc':['741.5973']}))

    def test_bestseller_list_name_does_not_turn_a_comic_into_manga(self):
        self.assertTrue(is_western_comic({'subject':['Graphic novels','nyt:graphic-books-and-manga=2020'],'ddc':['741.5973']}))
    def test_kids_requires_both_family_genre_and_appropriate_rating(self):
        base={'kind':'movie','language':'en','genreIds':[10751]}
        self.assertEqual(destination(dict(base,certification='PG')),'Kids Movies')
        self.assertEqual(destination(dict(base,certification='PG-13')),'Movies')
        self.assertEqual(destination(base),'Movies')
        self.assertEqual(destination(dict(base,genreIds=[],certification='PG')),'Movies')

    def test_korean_show_uses_asian_library(self):
        self.assertEqual(destination({'kind':'tv','language':'ko','originCountries':['KR']}),'Asian TV')
        self.assertEqual(destination({'kind':'tv','language':'ko'}),'TV Shows')

    def test_snowpiercer_tmdb_metadata_does_not_imply_asian_movie_folder(self):
        from storiesonhand_core.catalog_tags import tags,tmdb_fields
        item=tmdb_fields({'provider':'tmdb','kind':'movie','genreIds':[878]},{
            'original_language':'ko','origin_country':['KR'],'production_countries':[{'iso_3166_1':'KR'}],
            'spoken_languages':[{'iso_639_1':code} for code in ['en','fr','ja','ko']]},detailed=True)
        self.assertEqual(destination(item),'Movies')
        self.assertEqual(tags(item),{'genre:878','origin:KR','production:KR','language:ko','spoken:en','spoken:fr','spoken:ja','spoken:ko'})
        self.assertEqual(destination(dict(item,spokenLanguages=['ko'])),'Asian Movies')

    def test_anime_is_not_routed_as_asian_drama(self):
        self.assertEqual(destination({'kind':'anime','language':'ja'}),'Anime')

    def test_html_is_removed_from_provider_descriptions(self):
        self.assertEqual(plain('<b>Hello</b><br>world'),'Hello world')

    def test_all_search_does_not_exclude_korean_illustrated_series(self):
        catalog=Catalog({})
        calls=[]
        def fake(url,**options):
            calls.append(options['body']['query'])
            return {'data':{'Page':{'media':[{'id':1,'countryOfOrigin':'KR','title':{'english':'A Korean webtoon'},'startDate':{}}]}}}
        catalog.remote=fake
        result=catalog.illustrated_search('Korean webtoon','illustrated')
        self.assertEqual(result[0]['kind'],'manhwa')
        self.assertNotIn('countryOfOrigin:JP',calls[0])
