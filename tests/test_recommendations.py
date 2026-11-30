import unittest
from unittest import mock
from storiesonhand_web.catalog import Catalog, CatalogUnavailable


class FakeResponse:
    def __init__(self, status_code, content=b'', json_data=None, exc=None):
        self.status_code = status_code
        self.content = content
        self._json_data = json_data if json_data is not None else {}
        self._exc = exc

    def raise_for_status(self):
        import requests
        if self.status_code >= 400:
            if self._exc:
                raise self._exc
            raise requests.HTTPError(f'{self.status_code} status')

    def json(self):
        return self._json_data


class RetryTests(unittest.TestCase):
    """Transient provider throttling (429/5xx) must retry, not fail the
    whole recommendation for a category. A definitive 4xx must not."""

    def setUp(self):
        sleeper = mock.patch("time.sleep", return_value=None)
        sleeper.start()
        self.addCleanup(sleeper.stop)

    def test_single_429_then_success_is_retried(self):
        catalog = Catalog({})
        responses = iter([
            FakeResponse(429),
            FakeResponse(200, json_data={'results': [{'id': 1}]}),
        ])
        with mock.patch('storiesonhand_web.catalog.requests.Session') as session:
            client = session.return_value.__enter__.return_value
            client.headers = {}
            client.get = mock.Mock(side_effect=lambda *a, **k: next(responses))
            client.post = client.get
            out = catalog.remote('https://provider.test/x')
        self.assertEqual(out, {'results': [{'id': 1}]})
        self.assertEqual(client.get.call_count, 2)

    def test_rate_limited_three_times_raises(self):
        catalog = Catalog({})
        with mock.patch('storiesonhand_web.catalog.requests.Session') as session:
            client = session.return_value.__enter__.return_value
            client.headers = {}
            client.get = mock.Mock(return_value=FakeResponse(429))
            client.post = client.get
            with self.assertRaises(CatalogUnavailable):
                catalog.remote('https://provider.test/x')

    def test_500_then_success_is_retried(self):
        catalog = Catalog({})
        responses = iter([
            FakeResponse(503),
            FakeResponse(200, json_data={'results': []}),
        ])
        with mock.patch('storiesonhand_web.catalog.requests.Session') as session:
            client = session.return_value.__enter__.return_value
            client.headers = {}
            client.get = mock.Mock(side_effect=lambda *a, **k: next(responses))
            client.post = client.get
            out = catalog.remote('https://provider.test/x')
        self.assertEqual(out, {'results': []})
        self.assertEqual(client.get.call_count, 2)

    def test_definitive_404_is_not_retried(self):
        catalog = Catalog({})
        with mock.patch('storiesonhand_web.catalog.requests.Session') as session:
            client = session.return_value.__enter__.return_value
            client.headers = {}
            client.get = mock.Mock(return_value=FakeResponse(404))
            client.post = client.get
            with self.assertRaises(CatalogUnavailable):
                catalog.remote('https://provider.test/x')
        self.assertEqual(client.get.call_count, 1)

    def test_transport_failure_never_retains_provider_details_in_exception(self):
        import requests
        catalog = Catalog({})
        with mock.patch('storiesonhand_web.catalog.requests.Session') as session:
            client = session.return_value.__enter__.return_value
            client.headers = {}
            client.get.side_effect = requests.ConnectionError('Fictional private provider detail')
            with self.assertRaises(CatalogUnavailable) as raised:
                catalog.remote('https://provider.test/x')
        self.assertIsNone(raised.exception.__cause__)
        self.assertEqual(str(raised.exception), '')
        self.assertEqual(client.get.call_count, 3)


class IllustratedClassificationTests(unittest.TestCase):
    """Every illustrated series must resolve to the intended category:
    Japanese manga, Korean manhwa, and vertical-scroll webtoons (which are
    Korean long strips) must be surfaced under the correct kind."""

    def _media(self, origin, scroll, title='T', gid=1):
        tags = [{'name': 'Long Strip'}] if scroll else [{'name': 'Other'}]
        return {'id': gid, 'countryOfOrigin': origin, 'isAdult': False,
                'title': {'english': title, 'romaji': title}, 'synonyms': [],
                'startDate': {'year': 2024}, 'genres': [], 'tags': tags,
                'coverImage': {}, 'chapters': 10, 'volumes': 1,
                'status': 'FINISHED'}

    def _search(self, rows):
        catalog = Catalog({})
        catalog.remote = mock.Mock(return_value={'data': {'Page': {'media': rows}}})
        return catalog

    def test_japanese_paged_manga_is_manga(self):
        catalog = self._search([self._media('JP', False)])
        out = catalog.illustrated_search('', 'manga')
        self.assertTrue(out)
        self.assertTrue(all(i['kind'] == 'manga' for i in out))

    def test_korean_paged_series_is_manhwa(self):
        catalog = self._search([self._media('KR', False)])
        out = catalog.illustrated_search('', 'manhwa')
        self.assertTrue(out)
        self.assertTrue(all(i['kind'] == 'manhwa' for i in out))

    def test_korean_vertical_scroll_is_a_webtoon(self):
        catalog = self._search([self._media('KR', True)])
        out = catalog.illustrated_search('', 'webtoon')
        # A Korean long strip is both manhwa (origin) and webtoon (format);
        # it must be surfaced under the webtoon category.
        self.assertTrue(out)
        self.assertTrue(all('webtoon' in i['categories'] for i in out))

    def test_webtoon_query_does_not_exclude_korean_series(self):
        calls = []
        catalog = Catalog({})
        def fake(url, **options):
            calls.append(options.get('body', {}).get('query', ''))
            return {'data': {'Page': {'media': [self._media('KR', True)]}}}
        catalog.remote = fake
        catalog.illustrated_search('', 'webtoon')
        self.assertNotIn('countryOfOrigin:JP', calls[0])

    def test_manga_query_restricts_to_japan(self):
        calls = []
        catalog = Catalog({})
        def fake(url, **options):
            calls.append(options.get('body', {}).get('query', ''))
            return {'data': {'Page': {'media': [self._media('JP', False)]}}}
        catalog.remote = fake
        catalog.illustrated_search('', 'manga')
        self.assertIn('countryOfOrigin:JP', calls[0])

    def test_blind_series_without_origin_is_skipped(self):
        catalog = self._search([{'countryOfOrigin': 'CN'}])
        out = catalog.illustrated_search('', 'manga')
        self.assertEqual(out, [])


if __name__ == '__main__':
    unittest.main()