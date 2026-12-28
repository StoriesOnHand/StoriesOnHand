"""Generic imported-author and alternate-catalog artwork recovery."""
from unittest.mock import Mock,patch
import unittest
from storiesonhand_web.artwork import author_names,book_cover,verified_authors
from storiesonhand_web.catalog import Catalog,CatalogUnavailable

class ArtworkRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.item={'kind':'book','provider':'shelfmark','providerId':'download-1','ref':'shelfmark:book:download-1','title':'Fictional Book','authors':['Jane Writer, Alex Author'],'isbn':[]}
        self.collections=Mock();self.collections.lookup_book.return_value={'id':123};self.collections.book.return_value=dict(self.item,cover='https://assets.hardcover.app/fictional.jpg')
        self.catalog=Mock();self.catalog.openlibrary_search.return_value=[]

    def test_combined_credits_are_split_and_inverted_name_preserved(self):
        self.assertEqual(author_names(['Jane Writer, Alex Author','Smith, John']),['Jane Writer','Alex Author','Smith','John','Jane Writer, Alex Author','Smith, John'])
        for separator in (', ','; ',' and ',' & '):self.assertTrue(verified_authors(['Jane Writer'+separator+'Alex Author'],['Alex Author']))
        self.assertTrue(verified_authors(['MrExample, Jane Writer'],['MrExample','Jane Writer']))
        self.assertFalse(verified_authors(['Smith, John'],['Smith']));self.assertFalse(verified_authors(['Writer, Jane'],['Jane']))
        for separator in (', ','; ',' and ',' & '):
            self.assertFalse(verified_authors(['Jane Writer'+separator+'Alex Author'],['Jane Author']));self.assertFalse(verified_authors(['Jane Writer'+separator+'Alex Author'],['Alex Writer']))

    def test_imported_history_gets_generic_exact_lookup_without_changing_identity(self):
        original=dict(self.item);cover=book_cover(self.item,self.collections,self.catalog)
        self.assertEqual(cover,'https://assets.hardcover.app/fictional.jpg');self.assertEqual(self.item,original)
        candidate=self.collections.lookup_book.call_args.args[0];self.assertIn('Jane Writer',candidate['authors']);self.assertEqual(candidate['providerId'],'download-1')

    def test_title_only_search_still_passes_all_expected_author_evidence(self):
        self.collections.lookup_book.side_effect=[None,{'id':123}]
        self.assertIsNotNone(book_cover(self.item,self.collections,self.catalog));self.assertTrue(self.collections.lookup_book.call_args.kwargs['title_only']);self.assertIn('Alex Author',self.collections.lookup_book.call_args.args[0]['authors'])

    def test_openlibrary_fallback_requires_title_and_author_and_one_work(self):
        self.collections.lookup_book.return_value=None
        valid=dict(self.item,ref='openlibrary:book:OL123W',authors=['Alex Author'],cover='https://covers.openlibrary.org/b/id/123-M.jpg')
        self.catalog.openlibrary_search.return_value=[dict(valid,authors=['Wrong Person']),valid]
        self.assertEqual(book_cover(self.item,self.collections,self.catalog),valid['cover'])
        self.catalog.openlibrary_search.return_value=[valid,dict(valid,ref='openlibrary:book:OL124W',cover='https://covers.openlibrary.org/b/id/124-M.jpg')]
        self.assertIsNone(book_cover(self.item,self.collections,self.catalog))

    def test_isbn_must_be_valid_and_weak_title_only_identity_is_refused(self):
        self.collections.lookup_book.return_value=None
        self.item['authors']=[];self.item['isbn']=['9780000000000'];self.assertIsNone(book_cover(self.item,self.collections,self.catalog));self.collections.lookup_book.assert_not_called()
        self.item['isbn']=['9780306406157'];valid=dict(self.item,ref='openlibrary:book:OL123W',title='An edition subtitle',cover='https://covers.openlibrary.org/b/id/123-M.jpg')
        self.catalog.openlibrary_search.return_value=[valid];self.assertEqual(book_cover(self.item,self.collections,self.catalog),valid['cover'])

    def test_wrong_isbn_or_comma_fragment_never_authorizes_a_same_title_cover(self):
        self.item.update(authors=[],isbn=['9780306406157']);self.collections.book.return_value=dict(self.item,isbn=['9780140328721'],authors=['Other Writer'],cover='https://assets.hardcover.app/wrong.jpg')
        self.assertIsNone(book_cover(self.item,self.collections,self.catalog))
        self.item.update(authors=['Smith, John'],isbn=[]);self.collections.book.return_value=dict(self.item,authors=['Smith'],cover='https://assets.hardcover.app/wrong.jpg')
        self.assertIsNone(book_cover(self.item,self.collections,self.catalog))
        self.collections.lookup_book.return_value=None;self.catalog.openlibrary_search.return_value=[dict(self.item,ref='openlibrary:book:OL123W',authors=['Smith'],cover='https://covers.openlibrary.org/b/id/123-M.jpg')]
        self.assertIsNone(book_cover(self.item,self.collections,self.catalog))
        self.collections.lookup_book.return_value={'id':123};self.catalog.openlibrary_search.return_value=[]
        for separator in (', ','; ',' and ',' & '):
            self.item['authors']=['Jane Writer'+separator+'Alex Author'];self.collections.book.return_value=dict(self.item,authors=['Alex Writer'],cover='https://assets.hardcover.app/wrong.jpg')
            self.assertIsNone(book_cover(self.item,self.collections,self.catalog))

    def test_revocation_stops_secondary_metadata_queries(self):
        self.collections.lookup_book.return_value=None;checks=iter([True,False])
        with self.assertRaises(PermissionError):book_cover(self.item,self.collections,self.catalog,authorize=lambda:next(checks))
        self.assertEqual(self.collections.lookup_book.call_count,1);self.catalog.openlibrary_search.assert_not_called()

    def test_credentials_and_unapproved_hosts_never_become_redirects(self):
        for cover in ['http://assets.hardcover.app/image','https://assets.hardcover.app.attacker.invalid/image','https://user:fixture@assets.hardcover.app/image','https://127.0.0.1/image']:
            self.collections.book.return_value=dict(self.item,cover=cover)
            self.assertIsNone(book_cover(self.item,self.collections,self.catalog))

    def test_unavailable_hardcover_can_use_verified_public_metadata(self):
        self.collections.lookup_book.side_effect=CatalogUnavailable()
        valid=dict(self.item,ref='openlibrary:book:OL123W',authors=['Jane Writer'],cover='https://covers.openlibrary.org/b/id/123-M.jpg')
        self.catalog.openlibrary_search.return_value=[valid];self.assertEqual(book_cover(self.item,self.collections,self.catalog),valid['cover'])

    def test_missing_artwork_cache_expires_early_for_automatic_retry(self):
        catalog=Catalog({});loader=Mock(side_effect=[None,'https://assets.hardcover.app/fictional.jpg'])
        with patch('storiesonhand_web.catalog.time.monotonic',return_value=0):self.assertIsNone(catalog.cached('fixture',loader,ttl=3600,negative_ttl=60))
        with patch('storiesonhand_web.catalog.time.monotonic',return_value=30):self.assertIsNone(catalog.cached('fixture',loader,ttl=3600,negative_ttl=60))
        with patch('storiesonhand_web.catalog.time.monotonic',return_value=61):self.assertIsNotNone(catalog.cached('fixture',loader,ttl=3600,negative_ttl=60))
        self.assertEqual(loader.call_count,2)
