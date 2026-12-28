from contextlib import closing
from io import BytesIO
import json
import sqlite3
import unittest
from zipfile import ZipFile

from storiesonhand_web.raster import Image

import test_book_reader
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web import book_reader


def comic_fixture(fixture):
    comic = fixture.reading / 'Fictional Comic.cbz'
    with ZipFile(comic, 'w') as archive:
        for name, color in [('Page 10.png', 'blue'), ('Page 2.png', 'red')]:
            with Image.new('RGB', (60, 90), color) as pixels, BytesIO() as output:
                pixels.save(output, 'PNG')
                archive.writestr(name, output.getvalue())
        archive.writestr('ComicInfo.xml', '<ComicInfo><Title>Fictional Comic</Title></ComicInfo>')
    identity = 52
    item = {'kind': 'comic', 'title': 'Fictional Comic', 'ref': 'anilist:fixture52'}
    with closing(sqlite3.connect(fixture.root/'gather.sqlite3')) as db, db:
        db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',
                   (identity, 'comic', 'anilist', 'fixture52', item['title'], json.dumps(item)))
        db.execute('INSERT INTO acquisition_job (catalog_id,unit_key,unit,state,imported,updated) VALUES(?,?,?,?,?,?)',
                   (identity, 'comic', '{}', 'available', json.dumps({'files':[comic.name], 'existing':True}), '2026-12-01'))
    return identity, comic


class ComicReaderTests(unittest.TestCase):
    def setUp(self):
        self.fixture = test_book_reader.BookReaderTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.identity, self.comic = comic_fixture(self.fixture)
        self.edition = book_reader.edition_key(self.comic, self.comic.stat())
        self.base = f'/api/catalog/{self.identity}/comic/{self.edition}'

    def get(self, path):
        return self.fixture.get(path)

    def test_cbz_pages_are_naturally_sorted_and_require_access(self):
        self.assertEqual(self.get(self.base).status_code, 401)
        self.assertEqual(self.get(self.base+'/page/0').status_code, 401)
        self.fixture.login()
        readers = self.get(f'/api/catalog/{self.identity}/readers').json
        self.assertEqual(readers['comics'][0]['edition'], self.edition)
        self.assertEqual(self.get(self.base).json['pages'], 2)
        for page, channel in [(0, 0), (1, 2)]:
            response = self.get(self.base+f'/page/{page}')
            self.assertEqual(response.mimetype, 'image/jpeg')
            self.assertIn('no-store', response.headers['Cache-Control'])
            with Image.open(BytesIO(response.data)) as image:
                self.assertGreater(image.getpixel((10, 10))[channel], 245)
        self.assertEqual(self.get(self.base+'/page/2').status_code, 404)
        with closing(sqlite3.connect(self.fixture.root/'gather.sqlite3')) as db:
            ContentPolicies(db).save(1, {'age':12})
        self.assertEqual(self.get(self.base).status_code, 403)
        self.assertEqual(self.get(self.base+'/page/0').status_code, 403)

    def test_unsafe_archive_paths_and_non_raster_content_are_rejected(self):
        self.fixture.login()
        with ZipFile(self.comic, 'a') as archive:
            archive.writestr('../page3.png', b'not an image')
        edition = book_reader.edition_key(self.comic, self.comic.stat())
        self.assertEqual(self.get(self.base).status_code, 404)
        self.assertEqual(self.get(self.base.replace(self.edition, edition)).status_code, 422)
        with ZipFile(self.comic, 'w') as archive:
            archive.writestr('1.png', b'<svg xmlns="http://www.w3.org/2000/svg"/>')
        edition = book_reader.edition_key(self.comic, self.comic.stat())
        self.assertEqual(self.get(self.base.replace(self.edition, edition)+'/page/0').status_code, 422)
