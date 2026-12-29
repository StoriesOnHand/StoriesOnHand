import unittest
from unittest.mock import patch

from storiesonhand_web.catalog import Catalog


class TitleSearchTests(unittest.TestCase):
    @patch('storiesonhand_web.keyless.feed')
    def test_keyless_retries_only_empty_results(self, feed):
        item = {'kind': 'movie', 'title': "Ocean's Eleven"}
        feed.side_effect = [[], [item]]
        catalog = Catalog({'_video_only': True})
        self.assertEqual(catalog.video_search('Ocean’s Eleven', 'movie'), [item])
        self.assertEqual([c.kwargs['term'] for c in feed.call_args_list],
                         ["Ocean's Eleven", 'Oceans Eleven'])

    def test_configured_provider_success_and_blank(self):
        catalog = Catalog({'_video_only': True, 'tmdb_key': 'fixture'})
        with patch.object(catalog, '_tmdb_search', return_value=[{'kind': 'tv'}]) as search:
            self.assertEqual(catalog.video_search("’'", 'tv'), [])
            self.assertTrue(catalog.video_search('Bob’s Burgers', 'tv'))
            search.assert_called_once_with("Bob's Burgers", 'tv')
