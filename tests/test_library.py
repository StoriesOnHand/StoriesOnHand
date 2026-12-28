import sqlite3
import unittest

from storiesonhand_core.library import KINDS, Library, Principal


class LibraryTests(unittest.TestCase):
    def setUp(self):
        self.db = sqlite3.connect(':memory:')
        self.library = Library(self.db)
        self.owner = Principal(1, can_request=True)

    def tearDown(self):
        self.db.close()

    def title(self, number, kind='book'):
        return self.library.catalog(kind=kind, provider='test-catalog', provider_id=str(number), title=f'Title {number}')

    def test_every_reading_and_watching_kind_uses_same_catalog_and_request_history(self):
        for kind in KINDS:
            self.library.request(self.owner, self.title(1, kind))
        self.assertEqual({r['kind'] for r in self.library.requests(self.owner)}, KINDS)

    def test_provider_identity_does_not_collide_between_catalogs(self):
        first = self.title(1)
        second = self.library.catalog(kind='book', provider='other-catalog', provider_id='1', title='Different book')
        self.assertNotEqual(first, second)

    def test_catalog_update_keeps_existing_request_identity(self):
        first = self.title(1)
        requested = self.library.request(self.owner, first)
        second = self.library.catalog(kind='book', provider='test-catalog', provider_id='1', title='Corrected title')
        self.assertEqual(first, second)
        self.assertEqual(self.library.request(self.owner, second), requested)
        self.assertEqual(self.library.requests(self.owner)[0]['title'], 'Corrected title')

    def test_different_users_requests_remain_separate(self):
        book = self.title(1)
        self.library.request(self.owner, book)
        self.library.request(Principal(2, can_request=True), book)
        self.assertEqual(len(self.library.requests(self.owner)), 1)
        with self.assertRaises(PermissionError):
            self.library.requests(self.owner, owner_id=2)

    def test_administrator_can_check_another_account(self):
        self.library.request(Principal(2, can_request=True), self.title(1))
        self.assertEqual(len(self.library.requests(Principal(1, is_admin=True), owner_id=2)), 1)

    def test_read_only_user_cannot_request(self):
        with self.assertRaises(PermissionError):
            self.library.request(Principal(2), self.title(1))

    def test_book_filter_does_not_include_movies(self):
        self.library.request(self.owner, self.title(1))
        self.library.request(self.owner, self.title(2, 'movie'))
        self.assertEqual([r['kind'] for r in self.library.requests(self.owner, kind='book')], ['book'])

    def test_all_twelve_books_are_requested_without_a_six_book_cap(self):
        series = self.library.collection(title='Twelve book series', members=[self.title(n) for n in range(12)],
                                         expected_count=12, source_complete=True)
        result = self.library.request_collection(self.owner, series)
        self.assertEqual(len(result), 12)
        self.assertEqual(self.library.request_collection(self.owner, series), result)

    def test_hundred_volume_collection_does_not_silently_stop_at_fifteen(self):
        series = self.library.collection(title='Long manga', members=[self.title(n, 'manga') for n in range(100)],
                                         expected_count=100, source_complete=True)
        self.assertEqual(len(self.library.request_collection(self.owner, series)), 100)

    def test_unknown_total_cannot_be_marked_complete(self):
        with self.assertRaises(ValueError):
            self.library.collection(title='Source limited webtoon', members=[self.title(1, 'webtoon')],
                                    expected_count=None, source_complete=True)

    def test_partial_series_cannot_silently_be_requested_as_the_full_series(self):
        series = self.library.collection(title='Partial series', members=[self.title(n) for n in range(6)],
                                         expected_count=12, source_complete=False)
        with self.assertRaises(ValueError):
            self.library.request_collection(self.owner, series)
        self.assertEqual(self.library.requests(self.owner), [])

    def test_invalid_member_rolls_back_collection_creation(self):
        with self.assertRaises(sqlite3.IntegrityError):
            self.library.collection(title='Broken catalog', members=[self.title(1), 999], expected_count=2, source_complete=True)
        self.assertEqual(self.db.execute('SELECT COUNT(*) FROM collection').fetchone()[0], 0)


if __name__ == '__main__':
    unittest.main()
