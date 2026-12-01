"""Native MangaDex adapter against API-shaped fixtures (no network)."""
import hashlib, json, unittest
from unittest.mock import patch
from storiesonhand_web.native_reading import NativeReading, series_url
from storiesonhand_web.services import ServiceError

SERIES = '0f8e2c1a-1111-4222-8333-444455556666'
CH1, CH1B, CH2 = 'aaaaaaaa-1111-4222-8333-444455556666', 'bbbbbbbb-1111-4222-8333-444455556666', 'cccccccc-1111-4222-8333-444455556666'


def manga(rating='safe', language='ja'):
    return {'id': SERIES, 'attributes': {'title': {'en': 'Fictional Blade'}, 'description': {'en': 'A fictional story.'}, 'contentRating': rating,
                                         'originalLanguage': language, 'year': 2020, 'status': 'ongoing'},
            'relationships': [{'type': 'cover_art', 'attributes': {'fileName': 'cover.png'}}, {'type': 'author', 'attributes': {'name': 'Ada Example'}}]}


class MangaDexTests(unittest.TestCase):
    def setUp(self):
        self.reader = NativeReading({'native_reading_sources': ['mangadex']})
        self.calls = []

    def respond(self, routes):
        def fetch(url, hosts, **options):
            self.calls.append(url)
            for prefix, body in routes.items():
                if url.startswith('https://api.mangadex.org' + prefix):return json.dumps(body)
            raise AssertionError('unexpected ' + url)
        return patch.object(self.reader, 'fetch', side_effect=fetch)

    def test_series_url_is_canonical_and_strict(self):
        self.assertEqual(series_url(f'https://mangadex.org/title/{SERIES}/fictional-blade'), ('mangadex', f'https://mangadex.org/title/{SERIES}'))
        for bad in (f'http://mangadex.org/title/{SERIES}', f'https://evil.org/title/{SERIES}', 'https://mangadex.org/title/not-a-uuid'):
            with self.assertRaises(ServiceError):series_url(bad)

    def test_search_filters_content_rating_and_builds_items(self):
        with self.respond({'/manga?': {'result': 'ok', 'data': [manga(), manga(language='ko'), manga(rating='erotica'), manga(rating='unknown'), manga(rating='pornographic')]}}):
            items = self.reader.search('blade', 'mangadex')
        self.assertEqual([i['kind'] for i in items], ['manga', 'manhwa'])
        self.assertEqual([s['native'] for s in self.reader.sources('manhwa')], ['mangadex'])
        self.assertEqual(items[0]['cover'], f'https://uploads.mangadex.org/covers/{SERIES}/cover.png.512.jpg')
        self.assertEqual(items[0]['authors'], ['Ada Example'])
        self.assertIn('contentRating%5B%5D=suggestive', self.calls[0]); self.assertNotIn('erotica', self.calls[0]); self.assertNotIn('pornographic', self.calls[0])
        with self.respond({'/manga?': {'result': 'ok', 'data': []}}):self.reader.search('blade', 'mangadex', allow_mature=True)
        self.assertIn('erotica', self.calls[-1]); self.assertNotIn('pornographic', self.calls[-1])

    def test_resolve_requires_matching_identity_and_permitted_rating(self):
        with self.respond({f'/manga/{SERIES}': {'result': 'ok', 'data': manga()}}):
            self.assertEqual(self.reader.resolve(f'https://mangadex.org/title/{SERIES}')['title'], 'Fictional Blade')
        with self.respond({f'/manga/{SERIES}': {'result': 'ok', 'data': manga(rating='erotica')}}):
            with self.assertRaises(PermissionError):self.reader.resolve(f'https://mangadex.org/title/{SERIES}')

    def test_chapters_skip_external_oneshot_and_duplicate_groups(self):
        feed = {'result': 'ok', 'total': 4, 'data': [
            {'id': CH1, 'attributes': {'chapter': '1', 'title': 'Start', 'pages': 20}},
            {'id': CH1B, 'attributes': {'chapter': '1', 'title': 'Other group', 'pages': 21}},
            {'id': CH2, 'attributes': {'chapter': '2', 'pages': 0, 'externalUrl': 'https://elsewhere.example/2'}},
            {'id': 'dddddddd-1111-4222-8333-444455556666', 'attributes': {'chapter': None, 'pages': 5}}]}
        item = {'nativeSource': {'source': 'mangadex', 'url': f'https://mangadex.org/title/{SERIES}', 'key': __import__('storiesonhand_web.native_reading', fromlist=['series_key']).series_key('mangadex', f'https://mangadex.org/title/{SERIES}')}}
        with self.respond({f'/manga/{SERIES}/feed': feed}):
            result = self.reader.chapters(item)
        self.assertEqual([(row['number'], row['name']) for row in result['items']], [(1.0, 'Start')])
        self.assertFalse(result['hasMore'])

    def test_images_reverify_chapter_and_use_approved_hosts(self):
        link = f'https://mangadex.org/chapter/{CH1}'
        chapter = {'id': hashlib.sha256(link.encode()).hexdigest()[:24], 'number': 1.0, 'url': link, 'source': 'mangadex', 'series': f'https://mangadex.org/title/{SERIES}'}
        verify = {'result': 'ok', 'data': {'id': CH1, 'attributes': {'chapter': '1', 'pages': 2, 'translatedLanguage': 'en'}, 'relationships': [{'type': 'manga', 'id': SERIES, 'attributes': {'contentRating':'safe'}}]}}
        good = {'result': 'ok', 'baseUrl': 'https://abc123.def.mangadex.network', 'chapter': {'hash': 'a' * 32, 'data': ['1.png', '2.png']}}
        with self.respond({f'/chapter/{CH1}': verify, f'/at-home/server/{CH1}': good}):
            self.assertEqual(self.reader.images(chapter), [f'https://abc123.def.mangadex.network/data/{"a" * 32}/1.png', f'https://abc123.def.mangadex.network/data/{"a" * 32}/2.png'])
        self.assertIn('forcePort443=true', self.calls[-1])
        with self.respond({f'/chapter/{CH1}': verify, f'/at-home/server/{CH1}': dict(good, baseUrl='https://evil.example')}):
            with self.assertRaises(ServiceError):self.reader.images(chapter)
        self.reader.config['mangadex_data_saver'] = True
        variants = dict(good['chapter'], dataSaver=['small-1.jpg', 'small-2.jpg'])
        with self.respond({f'/chapter/{CH1}': verify, f'/at-home/server/{CH1}': dict(good, chapter=variants)}):
            urls = self.reader.images(chapter)
            self.assertEqual([url.split('/')[-1] for url in urls], variants['dataSaver'])
            self.assertTrue(all('/data-saver/' in url for url in urls))
        for reduced, key in ((True, 'dataSaver'), (False, 'data')):
            self.reader.config['mangadex_data_saver'] = reduced
            for invalid in (None, [], ['a.jpg'], ['a.jpg', 'a.jpg'], ['..', 'a.jpg'], 'ab'):
                with self.subTest(reduced=reduced, invalid=invalid), self.respond({
                        f'/chapter/{CH1}': verify,
                        f'/at-home/server/{CH1}': dict(good, chapter=dict(variants, **{key: invalid}))}):
                    with self.assertRaises(ServiceError):self.reader.images(chapter)
        restricted = json.loads(json.dumps(verify))
        restricted['data']['relationships'][0]['attributes']['contentRating'] = 'erotica'
        with self.respond({f'/chapter/{CH1}': restricted}), self.assertRaises(PermissionError):
            self.reader.images(chapter)
        other_language = json.loads(json.dumps(verify))
        other_language['data']['attributes']['translatedLanguage'] = 'fr'
        with self.respond({f'/chapter/{CH1}': other_language}), self.assertRaises(ServiceError):
            self.reader.images(chapter)
        moved = json.loads(json.dumps(verify)); moved['data']['attributes']['chapter'] = '7'
        with self.respond({f'/chapter/{CH1}': moved}):
            with self.assertRaises(ServiceError):self.reader.images(chapter)
        self.assertEqual(NativeReading.chapter_identity('mangadex', chapter['series'], link)['id'], chapter['id'])


if __name__ == '__main__':
    unittest.main()
