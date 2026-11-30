import unittest
from unittest.mock import patch

from storiesonhand_web.browse import Browse,variety
from storiesonhand_web.catalog import Catalog


def item(identity,author='Writer',genre=14):
    return {'kind':'book','provider':'hardcover','providerId':str(identity),'ref':'hardcover:book:'+str(identity),
            'title':'Book '+str(identity),'authors':[author],'genreIds':[genre],'rating':8,'destination':'Books'}


class BrowseTests(unittest.TestCase):
    def setUp(self):self.catalog=Catalog({});self.service=Browse({},self.catalog)

    def test_expanded_selection_is_personal_and_not_shared_between_users(self):
        candidates=[item(i,genre=14 if i%2 else 80) for i in range(1,121)]
        a=[dict(item(999,genre=14),feedback=1)];b=[dict(item(998,genre=80),feedback=1)]
        with patch.object(self.service,'candidates',return_value=candidates):
            first=self.service.expanded('book',a,1,[])
            second=self.service.expanded('book',b,2,[])
        self.assertGreater(len(first),48)
        self.assertEqual(first[0]['genreIds'],[14]);self.assertEqual(second[0]['genreIds'],[80])

    def test_hidden_and_rejected_titles_do_not_reappear_when_expanding(self):
        history=[item(1),dict(item(2),feedback=-1)]
        with patch.object(self.service,'candidates',return_value=[item(i) for i in range(1,100)]):
            rows=self.service.expanded('book',history,1,[])
        self.assertNotIn('1',[r['providerId'] for r in rows]);self.assertNotIn('2',[r['providerId'] for r in rows])

    def test_author_variety_keeps_a_large_bibliography_from_filling_the_first_row(self):
        rows=variety([item(1,'A'),item(2,'A'),item(3,'A'),item(4,'B'),item(5,'C')],'book')
        self.assertEqual([r['authors'][0] for r in rows[:3]],['A','B','C'])

    def test_country_chart_is_labelled_as_country_origin_popularity(self):
        calls=[]
        def tmdb(path,**params):
            calls.append((path,params))
            if path=='configuration/countries':return [{'iso_3166_1':'US','english_name':'United States'}]
            n=params.get('page',1)
            return {'results':[{'id':n*100+i,'title':'Movie '+str(i),'original_language':'en','genre_ids':[18]} for i in range(20)]}
        with patch.object(self.catalog,'tmdb',side_effect=tmdb):result=self.service.chart('movie','US')
        self.assertEqual(result['period'],'current');self.assertIn('not country viewing charts',result['note'])
        self.assertTrue(all(params.get('with_origin_country')=='US' for path,params in calls if path!='configuration/countries'))

    def test_weekly_global_chart_uses_the_verified_weekly_source(self):
        with patch.object(self.catalog,'tmdb',return_value={'results':[{'id':1,'title':'Example','original_language':'en'}]}) as fetch:
            result=self.service.chart('movie')
        self.assertEqual(result['period'],'week')
        self.assertTrue(all(call.args[0]=='trending/movie/week' for call in fetch.call_args_list))

    def test_invalid_country_is_rejected_before_requesting_a_chart(self):
        with patch.object(self.service,'regions',return_value=[{'code':'US','name':'United States'}]):
            with self.assertRaises(ValueError):self.service.chart('movie','untrusted')

    def test_current_illustrated_chart_is_not_claimed_as_a_weekly_chart(self):
        with patch.object(self.service,'illustrated',return_value=[dict(item(1),kind='manhwa')]):
            result=self.service.chart('manhwa')
        self.assertEqual(result['period'],'current');self.assertIn('verified weekly ranking is not supplied',result['note'])

    def test_audio_chart_filters_for_verified_listening_editions(self):
        row={'id':1,'title':'Example','cached_tags':{},'contributions':[],'cached_image':{},'rating':4,'release_date':'2024-01-01'}
        def query(query,variables):
            return {'reading_formats':[{'id':2,'format':'Listened'}]} if 'reading_formats' in query else {'books_trending':{'ids':[1],'error':None}}
        with patch('storiesonhand_web.books.Collections.hardcover',side_effect=query),patch('storiesonhand_web.books.Books.records',return_value=[row]) as records:
            result=self.service.chart('audiobook')
        self.assertEqual(result['period'],'week');self.assertEqual(result['items'][0]['kind'],'audiobook')
        self.assertEqual(records.call_args.args[0]['editions'],{'reading_format_id':{'_eq':2}})

