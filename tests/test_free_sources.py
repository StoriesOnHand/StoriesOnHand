import unittest
from urllib.parse import urlsplit
from storiesonhand_core.free_sources import catalog,response


class FreeSourcesTests(unittest.TestCase):
    def test_catalog_has_books_and_films_with_source_and_rights(self):
        rows=catalog();self.assertEqual({r['kind'] for r in rows},{'book','movie'})
        self.assertEqual(len({r['id'] for r in rows}),len(rows))
        for row in rows:
            self.assertEqual(urlsplit(row['sourceUrl']).scheme,'https')
            self.assertIn(urlsplit(row['sourceUrl']).hostname,{'standardebooks.org','peach.blender.org','durian.blender.org'})
            self.assertTrue(row['rightsUrl']);self.assertTrue(row['rightsLabel']);self.assertTrue(row['attribution'])
            self.assertNotIn('downloadUrl',row)

    def test_search_matches_all_terms_and_filters_kind(self):
        self.assertEqual([r['title'] for r in catalog('austen pride','book')],['Pride and Prejudice'])
        self.assertEqual(catalog('austen','movie'),[])
        self.assertEqual(len(catalog('blender','movie')),2)
        self.assertEqual(catalog('<script>'),[])

    def test_bounds_and_unknown_media_types_are_rejected(self):
        for kind in ('tv','../../private'):
            with self.assertRaises(ValueError):catalog(kind=kind)
        with self.assertRaises(ValueError):catalog('x'*151)

    def test_returned_records_cannot_change_the_source_registry(self):
        rows=catalog();rows[0]['sourceUrl']='https://invalid.example';rows[0]['authors'].append('Changed')
        fresh=catalog()[0];self.assertNotEqual(fresh['sourceUrl'],rows[0]['sourceUrl']);self.assertNotIn('Changed',fresh['authors'])

    def test_sources_never_promise_automatic_import_or_worldwide_public_domain(self):
        self.assertFalse(response([])['automaticImports'])
        self.assertTrue(all(r['rightsRegion']=='US' for r in catalog(kind='book')))
        self.assertTrue(all('Creative Commons' in r['rightsLabel'] for r in catalog(kind='movie')))
        self.assertTrue(all('contentRating' not in r for r in catalog()))
