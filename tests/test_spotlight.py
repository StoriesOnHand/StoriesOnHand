import unittest
from unittest.mock import patch
from storiesonhand_web.catalog import Catalog
from storiesonhand_web.spotlight import ranked,display_genres


class DiscoveryCharts(unittest.TestCase):
    def setUp(self):
        self.catalog=Catalog(dict(tmdb_key='fixture'))

    def test_trending_preserves_order_and_rejects_people_or_adult(self):
        data=[dict(id=i,title='Example',media_type='movie',genre_ids=[28]) for i in [8,7,8]]
        data.extend([dict(media_type='person'),dict(media_type='movie',id=9,adult=True)])
        with patch.object(self.catalog,'tmdb',return_value=dict(results=data)) as call:
            items,source=ranked(self.catalog,'trending',{'movie','tv'})
            ranked(self.catalog,'trending',{'tv','movie'})
        call.assert_called_once_with('trending/all/day')
        self.assertEqual([r['providerId'] for r in items],['8','7'])
        self.assertEqual(source,'tmdb')
        self.assertNotIn('genres',items[0])
        self.assertIn('Action',display_genres(items)[0]['genres'])

    def test_ranked_pagination_and_bounds(self):
        def response(path,**params):
            return dict(results=[dict(id=i,title='Film',popularity=i) for i in range(params['page']*20,params['page']*20+20)])
        with patch.object(self.catalog,'tmdb',side_effect=response) as call:
            items,_=ranked(self.catalog,'top',{'movie'})
            self.assertEqual(len(items),60)
            self.assertEqual(items[0]['providerId'],'79')
            self.assertEqual(call.call_count,3)
            ranked(self.catalog,'recent',{'anime'})
            args=call.call_args.kwargs
            self.assertIn('first_air_date.gte',args)
            self.assertIn('first_air_date.lte',args)
            self.assertEqual(args['with_original_language'],'ja')
            with self.assertRaises(ValueError):ranked(self.catalog,'bogus',{'movie'})

    def test_keyless_returns_popularity_without_claiming_daily_trends(self):
        with patch('storiesonhand_web.spotlight.discover',return_value=[dict(ref='x',kind='movie')]):
            items,source=ranked(Catalog({}),'trending',{'movie'})
        self.assertEqual(source,'cinemeta')
        self.assertEqual(len(items),1)
