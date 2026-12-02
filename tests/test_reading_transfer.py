"""Browser API behavior using identical synthetic EPUB bytes and private position rows."""
from contextlib import closing
import hashlib
import sqlite3
import unittest

import test_book_reader as fixture


class ReadingTransferTests(unittest.TestCase):
    url='https://gather.test'
    setUp=fixture.BookReaderTests.setUp
    get=fixture.BookReaderTests.get
    change=fixture.BookReaderTests.change
    login=fixture.BookReaderTests.login

    def payload(self,**extra):
        return dict({'format':'storiesonhand-epub-position-v1','sha256':hashlib.sha256(self.book.read_bytes()).hexdigest(),
                     'chapter':1,'offset':6250},**extra)

    def test_transfer_is_previewed_then_updates_the_real_resume_position(self):
        endpoint=self.chapter+'/position-transfer'
        self.assertEqual(self.get(endpoint).status_code,401)
        self.login()
        review=self.change(endpoint,{'position':self.payload()})
        self.assertEqual(review.status_code,200,review.json)
        self.assertEqual(self.get(self.readers).json['books'][0]['offset'],0)
        self.assertIn('no-store',review.headers['Cache-Control'])
        self.assertEqual(self.change(endpoint,{'preview':review.json['preview']}).status_code,200)
        self.assertEqual(self.get(endpoint).json,self.payload())
        self.assertEqual(self.get(self.readers).json['books'][0]['offset'],6250)
        self.assertEqual(self.change(endpoint,{'preview':review.json['preview']}).status_code,400)

    def test_wrong_edition_invalid_section_and_existing_progress_are_kept(self):
        endpoint=self.chapter+'/position-transfer';self.login()
        self.assertEqual(self.change(endpoint,{'position':self.payload(sha256='0'*64)}).status_code,400)
        self.assertEqual(self.change(endpoint,{'position':self.payload(chapter=5)}).status_code,400)
        self.assertEqual(self.change(endpoint,{'position':self.payload(notes='not part of this format')}).status_code,400)
        review=self.change(endpoint,{'position':self.payload()}).json
        self.assertEqual(self.change(self.chapter+'/0',{'offset':2500}).status_code,200)
        self.assertEqual(self.change(endpoint,{'preview':review['preview']}).status_code,400)
        self.assertEqual(self.get(endpoint).json,self.payload(chapter=0,offset=2500))

    def test_revoking_content_access_between_preview_and_import_blocks_write(self):
        endpoint=self.chapter+'/position-transfer';self.login()
        review=self.change(endpoint,{'position':self.payload()}).json
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            db.execute("INSERT INTO blocked_title VALUES(?,?,?)",('hardcover:fiction51',self.catalog_id,'2026-12-01'))
        self.assertEqual(self.change(endpoint,{'preview':review['preview']}).status_code,403)
        with closing(sqlite3.connect(self.root/'gather.sqlite3')) as db,db:
            self.assertIsNone(db.execute('SELECT 1 FROM book_position').fetchone())
