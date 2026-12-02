from contextlib import closing
import json
import sqlite3
import unittest

import test_book_reader
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_web import book_reader


def pdf_fixture(fixture):
    streams = [
        b'1 0 0 rg 24 24 120 100 re f',
        b'0 0 1 rg 24 24 120 100 re f',
    ]
    objects = [
        b'<< /Type /Catalog /Pages 2 0 R >>',
        b'<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 180 160] /Resources << >> /Contents 5 0 R >>',
        b'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 180 160] /Resources << >> /Contents 6 0 R >>',
        *(b'<< /Length %d >>\nstream\n'%len(stream)+stream+b'\nendstream' for stream in streams),
    ]
    result=bytearray(b'%PDF-1.4\n')
    offsets=[]
    for index,page in enumerate(objects,1):
        offsets.append(len(result))
        result.extend(b'%d 0 obj\n'%index+page+b'\nendobj\n')
    xref=len(result)
    result.extend(b'xref\n0 %d\n0000000000 65535 f \n'%(len(objects)+1))
    for offset in offsets:
        result.extend(b'%010d 00000 n \n'%offset)
    result.extend(b'trailer\n<< /Root 1 0 R /Size %d >>\nstartxref\n%d\n%%%%EOF\n'%(len(objects)+1,xref))
    pdf = fixture.reading / 'Fictional Document.pdf'
    pdf.write_bytes(result)
    identity = 53
    item = {'kind': 'book', 'title': 'Fictional Document', 'ref': 'hardcover:fixture53'}
    with closing(sqlite3.connect(fixture.root/'gather.sqlite3')) as db, db:
        db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',
                   (identity, 'book', 'hardcover', 'fixture53', item['title'], json.dumps(item)))
        db.execute('INSERT INTO acquisition_job (catalog_id,unit_key,unit,state,imported,updated) VALUES(?,?,?,?,?,?)',
                   (identity, 'book', '{}', 'available', json.dumps({'files':[pdf.name], 'existing':True}), '2026-12-01'))
    return identity, pdf


class PdfReaderTests(unittest.TestCase):
    def setUp(self):
        self.fixture = test_book_reader.BookReaderTests()
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.identity, self.pdf = pdf_fixture(self.fixture)
        self.edition = book_reader.edition_key(self.pdf, self.pdf.stat())
        self.base = f'/api/catalog/{self.identity}/pdf/{self.edition}'

    def get(self, **kwargs):
        return self.fixture.get(self.base, **kwargs)

    def test_pdf_stream_and_ranges_recheck_the_same_access(self):
        self.assertEqual(self.get(headers={'Range':'bytes=0-4'}).status_code, 401)
        self.fixture.login()
        result = self.fixture.get(f'/api/catalog/{self.identity}/readers').json
        self.assertEqual(result['pdfs'][0]['edition'], self.edition)
        with self.get() as response:
            self.assertEqual(response.mimetype, 'application/pdf')
            self.assertIn('attachment', response.headers['Content-Disposition'])
            self.assertIn('no-store', response.headers['Cache-Control'])
            self.assertEqual(response.data, self.pdf.read_bytes())
        with self.get(headers={'Range':'bytes=0-4'}) as response:
            self.assertEqual(response.status_code, 206)
            self.assertEqual(response.data, b'%PDF-')
        with closing(sqlite3.connect(self.fixture.root/'gather.sqlite3')) as db:
            ContentPolicies(db).save(1, {'age':12})
        self.assertEqual(self.get(headers={'Range':'bytes=0-4'}).status_code, 403)

    def test_changed_or_non_pdf_file_does_not_stream(self):
        self.fixture.login()
        self.pdf.write_bytes(b'Not a PDF.')
        self.assertEqual(self.get().status_code, 404)
        edition = book_reader.edition_key(self.pdf, self.pdf.stat())
        self.assertEqual(self.fixture.get(self.base.replace(self.edition, edition)).status_code, 422)
