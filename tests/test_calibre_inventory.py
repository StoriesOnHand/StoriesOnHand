from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
import os
import sqlite3
import time
import unittest
from unittest.mock import patch

from storiesonhand_web.calibre_inventory import read_catalog
from storiesonhand_web.inventory import LibraryInventory


class CalibreInventoryTests(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.library = self.root/'Existing'/'Calibre'
        self.library.mkdir(parents=True)
        self.db_file = self.library/'metadata.db'
        with closing(sqlite3.connect(self.db_file)) as db:
            db.executescript("""
                CREATE TABLE books(id INTEGER PRIMARY KEY,title TEXT,path TEXT);
                CREATE TABLE data(id INTEGER PRIMARY KEY,book INTEGER,format TEXT,name TEXT);
                CREATE TABLE authors(id INTEGER PRIMARY KEY,name TEXT);
                CREATE TABLE books_authors_link(book INTEGER,author INTEGER);
                CREATE TABLE identifiers(book INTEGER,type TEXT,val TEXT);
                INSERT INTO books VALUES(1,'Fictional Compass','Author/Compass (1)');
                INSERT INTO data(book,format,name) VALUES(1,'EPUB','Compass'),(1,'PDF','Compass');
                INSERT INTO authors VALUES(7,'Morgan Page');
                INSERT INTO books_authors_link VALUES(1,7);
                INSERT INTO identifiers VALUES(1,'isbn','0-306-40615-2');
            """)
        self.directory = self.library/'Author'/'Compass (1)'
        self.directory.mkdir(parents=True)
        self.files = [self.directory/('Compass'+ext) for ext in ('.epub','.pdf')]
        for file in self.files:
            file.write_bytes(b'fictional format')
        self.inventory = LibraryInventory({'data_dir':str(self.root),
            'engine':{'existing_root':str(self.root/'Existing')},
            'library_inventory':{'reading_roots':[{'kind':'book','path':str(self.library)}]}})

    def test_sync_and_match_multiple_existing_formats_without_writing_library(self):
        before = {p:p.stat().st_mtime_ns for p in self.library.rglob('*')}
        with patch('storiesonhand_web.inventory.bibliographic',side_effect=AssertionError('catalogued format reparsed')) as parser:
            self.assertTrue(self.inventory.sync())
            parser.assert_not_called()
        for item in ({'title':'Fictional Compass','authors':['Morgan Page']},
                     {'title':'Other label','isbn':['9780306406157']},
                     {'title':'Other label','isbn':['0306406152']}):
            self.assertEqual(set(self.inventory.matches(dict(item,ref='fixture',kind='book'))),set(map(str,self.files)))
        self.assertEqual(before,{p:p.stat().st_mtime_ns for p in self.library.rglob('*')})

    def test_invalid_file_references_and_conflicting_catalog_entries_are_excluded(self):
        outside = self.library.parent/'outside.pdf'
        outside.touch()
        with closing(sqlite3.connect(self.db_file)) as db,db:
            db.executemany('INSERT INTO books VALUES(?,?,?)',[
                (2,'Escape','..'),(3,'Other book','Author/Compass (1)'),(4,'Hidden','.storiesonhand-recycle')])
            db.executemany('INSERT INTO data(book,name,format) VALUES(?,?,?)',[
                (2,'outside','PDF'),(3,'Compass','EPUB'),(3,'absent','PDF'),(3,'../outside','PDF'),(4,'Hidden','PDF')])
        records = self.inventory.books()
        self.assertEqual([r[0] for r in records],[str(self.files[1])])

    def test_parent_folder_scan_preserves_catalog_metadata_and_only_parses_loose_books(self):
        self.inventory.config['library_inventory']['reading_roots'].insert(0,
            {'kind':'book','path':str(self.library.parent)})
        loose = self.library.parent/'loose.epub'
        loose.touch()
        with patch('storiesonhand_web.inventory.bibliographic',return_value={
                'kind':'book','title':'Loose','paths':[str(loose)]}) as parser:
            rows = self.inventory.books()
        parser.assert_called_once_with(loose,'book')
        self.assertEqual({r[0] for r in rows},{str(loose),*map(str,self.files)})

    def test_busy_or_unreadable_database_keeps_preceding_inventory(self):
        self.inventory.sync()
        marker = self.library/'metadata.db-wal'
        marker.write_bytes(b'pending')
        self.inventory.sync()
        with closing(self.inventory.connection()) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM inventory_item WHERE source='reading'").fetchone()[0],2)
            self.assertEqual(db.execute("SELECT ok FROM inventory_status WHERE source='reading'").fetchone()[0],0)
        marker.unlink()
        self.db_file.write_bytes(b'invalid sqlite')
        self.inventory.sync()
        with closing(self.inventory.connection()) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM inventory_item WHERE source='reading'").fetchone()[0],2)

    def test_reject_view_and_limit_elapsed_work(self):
        with self.assertRaises((ValueError,sqlite3.DatabaseError)):
            read_catalog(self.library,time.monotonic()-1)
        with closing(sqlite3.connect(self.db_file)) as db,db:
            db.execute('ALTER TABLE books RENAME TO original')
            db.execute('CREATE VIEW books AS SELECT * FROM original')
        with self.assertRaisesRegex(ValueError,'schema'):
            read_catalog(self.library,time.monotonic()+10)

    def test_symlink_cannot_redirect_an_indexed_format_or_catalog(self):
        self.inventory.sync()
        outside = self.library.parent/'outside.pdf'
        outside.touch()
        file = self.files[1]
        file.unlink()
        try:
            file.symlink_to(outside)
        except OSError:
            self.skipTest('symbolic links unavailable')
        item = {'ref':'fixture','kind':'book','title':'Fictional Compass','authors':['Morgan Page']}
        self.assertEqual(self.inventory.matches(item),[str(self.files[0])])
        self.assertEqual([r[0] for r in self.inventory.books()],[str(self.files[0])])
        actual = self.library.parent/'real.db'
        os.replace(self.db_file,actual)
        self.db_file.symlink_to(actual)
        with self.assertRaises(ValueError):
            self.inventory.books()

    def test_only_uncontested_formats_survive_many_duplicate_claims(self):
        # All books claim the same format. Only one has its own second format.
        (self.directory/'Separate.epub').touch()
        with closing(sqlite3.connect(self.db_file)) as db,db:
            db.executemany("INSERT INTO books VALUES(?,?,'Author/Compass (1)')",
                           ((n,'Fictional '+str(n)) for n in range(2,302)))
            db.executemany("INSERT INTO data(book,name,format) VALUES(?,'Compass','EPUB')",
                           ((n,) for n in range(2,302)))
            db.execute("INSERT INTO data(book,name,format) VALUES(301,'Separate','EPUB')")
        items=read_catalog(self.library,time.monotonic()+10)
        self.assertEqual({Path(file).name:entry['title'] for file,entry in items},
                         {'Compass.pdf':'Fictional Compass','Separate.epub':'Fictional 301'})
