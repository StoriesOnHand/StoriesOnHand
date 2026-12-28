"""Shared reading grants, per-title exceptions, and the age hard deny."""
from contextlib import closing
import base64
import json
import secrets
import sqlite3
import tempfile
import unittest
from pathlib import Path
from xml.etree import ElementTree
from zipfile import ZipFile

from werkzeug.security import generate_password_hash

from storiesonhand_core.accounts import Accounts
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.library import Library, Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_core.reading_access import ReadingAccess
from storiesonhand_core.schema import LATEST, MIGRATIONS, apply, version
from storiesonhand_web import book_reader
from storiesonhand_web.app import create_app


def epub(path):
    with ZipFile(path, 'w') as book:
        book.writestr('META-INF/container.xml',
                      '<container><rootfiles><rootfile full-path="book/package.opf"/></rootfiles></container>')
        book.writestr('book/package.opf', '''<package><manifest>
             <item id="one" href="ch1.xhtml" media-type="application/xhtml+xml"/>
             </manifest><spine><itemref idref="one"/></spine></package>''')
        book.writestr('book/ch1.xhtml', '<html><body><h1>Chapter</h1><p>Readable text.</p></body></html>')


class SchemaTests(unittest.TestCase):
    def test_combined_migrations_reconcile_each_previous_schema_eight(self):
        for origin in ('reader','seerr'):
            with self.subTest(origin=origin),closing(sqlite3.connect(':memory:')) as db:
                db.executescript("""PRAGMA foreign_keys=ON;
                    CREATE TABLE gather_user(id INTEGER PRIMARY KEY);
                    CREATE TABLE catalog(id INTEGER PRIMARY KEY);
                    INSERT INTO gather_user VALUES(1);
                    INSERT INTO catalog VALUES(2);
                    CREATE TABLE schema_version(id INTEGER PRIMARY KEY,version INTEGER NOT NULL);
                    INSERT INTO schema_version VALUES(1,8);
                """)
                for migration in MIGRATIONS[:7]:db.executescript(migration)
                if origin=='reader':
                    db.executescript(MIGRATIONS[7])
                    db.execute("INSERT INTO imported_reader_notebook VALUES(1,1,2,?,?,'Fictional notebook')",('a'*64,'b'*64))
                else:
                    db.executescript(MIGRATIONS[9])
                    db.execute('DROP TABLE imported_reader_notebook')
                    db.execute("INSERT INTO imported_video_policy VALUES(1,'{}')")
                db.commit()
                self.assertEqual(apply(db),LATEST)
                self.assertEqual(apply(db),LATEST)
                self.assertEqual(db.execute('SELECT count(*) FROM imported_reader_notebook').fetchone()[0],int(origin=='reader'))
                self.assertEqual(db.execute('SELECT count(*) FROM imported_video_policy').fetchone()[0],int(origin=='seerr'))
                self.assertEqual(db.execute('SELECT count(*) FROM native_audio_position').fetchone()[0],0)

    def test_migrations_apply_in_order_and_are_idempotent(self):
        with tempfile.TemporaryDirectory() as directory, closing(
                sqlite3.connect(Path(directory) / 'gather.sqlite3')) as db:
            self.assertEqual(version(db), 0)
            self.assertEqual(apply(db), LATEST)
            self.assertEqual(version(db), LATEST)
            self.assertEqual(apply(db), LATEST)
            names = {row[0] for row in db.execute(
                "SELECT name FROM sqlite_master WHERE type IN ('table','trigger')")}
            self.assertTrue({'schema_version', 'book_position', 'reader_device', 'reading_folder_grant',
                             'reading_title_exception', 'owner_session', 'native_source_check'} <= names)
            self.assertIn('reading_folder_grant_drop_devices', names)
            db.execute('DROP TABLE reading_folder_grant')
            db.execute('DROP TABLE reading_title_exception')
            db.execute('UPDATE schema_version SET version=1')
            db.commit()
            self.assertEqual(apply(db), LATEST)
            self.assertIsNotNone(db.execute(
                "SELECT 1 FROM sqlite_master WHERE name='reading_folder_grant'").fetchone())
            columns = {row[1] for row in db.execute('PRAGMA table_info(reading_folder_grant)')}
            self.assertEqual(columns, {'id', 'user_id', 'folder_id', 'created_by', 'created_at'})
            effect = db.execute(
                "SELECT sql FROM sqlite_master WHERE name='reading_title_exception'").fetchone()[0]
            self.assertIn("effect IN ('allow', 'deny')", effect)

    def test_upgrading_legacy_reader_tables_preserves_devices_and_progress(self):
        with closing(sqlite3.connect(':memory:')) as db:
            db.executescript("""
                PRAGMA foreign_keys=ON;
                CREATE TABLE gather_user(id INTEGER PRIMARY KEY);
                CREATE TABLE catalog(id INTEGER PRIMARY KEY);
                CREATE TABLE library_folder(id INTEGER PRIMARY KEY);
                INSERT INTO gather_user VALUES(7);
                INSERT INTO catalog VALUES(42);
                CREATE TABLE reader_device(
                    id TEXT PRIMARY KEY, owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
                    label TEXT NOT NULL, digest TEXT NOT NULL, expires INTEGER NOT NULL
                );
                CREATE TABLE book_position(
                    owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
                    catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
                    edition TEXT NOT NULL, chapter INTEGER NOT NULL, offset INTEGER NOT NULL,
                    PRIMARY KEY(owner_id,catalog_id,edition)
                );
                INSERT INTO reader_device VALUES('soh-fixture',7,'Fictional reader','fixture-digest',2147483647);
                INSERT INTO book_position VALUES(7,42,'fixture-edition',2,4300);
            """)
            self.assertEqual(version(db), 0)
            self.assertEqual(apply(db), LATEST)
            self.assertEqual(apply(db), LATEST)
            self.assertEqual(db.execute('SELECT id, owner_id, label FROM reader_device').fetchall(),
                             [('soh-fixture', 7, 'Fictional reader')])
            self.assertEqual(db.execute('SELECT * FROM book_position').fetchall(),
                             [(7, 42, 'fixture-edition', 2, 4300)])
            self.assertEqual(db.execute('PRAGMA foreign_key_check').fetchall(), [])


class DecisionTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.folder = self.root / 'Fiction'
        self.folder.mkdir()
        self.book = self.folder / 'Story.epub'
        epub(self.book)
        self.other = self.root / 'Fiction-extra'
        self.other.mkdir()
        self.outside = self.other / 'Story.epub'
        epub(self.outside)
        self.db = sqlite3.connect(self.root / 'gather.sqlite3')
        self.db.row_factory = sqlite3.Row
        self.addCleanup(self.db.close)
        Library(self.db)
        Accounts(self.db, {'username': 'owner'})
        from storiesonhand_core.community import SCHEMA
        self.db.executescript(SCHEMA)
        Profiles(self.db)
        self.folder_id = self.db.execute(
            'INSERT INTO library_folder(name, path, kind) VALUES(?,?,?)',
            ('Fiction', str(self.folder), 'book')).lastrowid
        self.movie_folder = self.db.execute(
            'INSERT INTO library_folder(name, path, kind) VALUES(?,?,?)',
            ('Movies', str(self.root / 'Movies'), 'movie')).lastrowid
        item = {'kind': 'book', 'title': 'Story', 'ref': 'hardcover:story'}
        self.db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',
                        (7, 'book', 'hardcover', 'story', 'Story', json.dumps(item)))
        self.db.execute('INSERT INTO gather_user(id, username, display_name, is_admin) VALUES(2,?,?,0)',
                        ('member', 'Member'))
        self.db.commit()
        self.item = item
        self.access = ReadingAccess(self.db)
        self.admin = Principal(1, True, True)
        self.member = Principal(2, True, False)

    def test_grant_allow_and_deny_without_bypassing_age_or_blocks(self):
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book))
        self.assertTrue(self.access.covers(2, self.book) is False)
        granted = self.access.grant_folder(self.admin, 2, self.folder_id)
        self.assertEqual(granted['folderId'], self.folder_id)
        self.assertTrue(self.access.can_read(self.member, self.item, 7, path=self.book))
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.outside))
        self.assertFalse(self.access.covers(2, self.root / 'Fiction-extra' / 'Story.epub'))
        with self.assertRaises(ValueError):
            self.access.grant_folder(self.admin, 2, self.movie_folder)
        with self.assertRaises(PermissionError):
            self.access.grant_folder(self.member, 2, self.folder_id)
        self.access.save_exception(self.admin, 2, 7, 'allow')
        self.access.revoke_folder(self.admin, granted['id'])
        self.assertTrue(self.access.can_read(self.member, self.item, 7, path=self.outside))
        denied = self.access.save_exception(self.admin, 2, 7, 'deny')
        self.assertGreaterEqual(denied['devicesRevoked'], 0)
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        self.access.grant_folder(self.admin, 2, self.folder_id)
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        ContentPolicies(self.db).save(2, {'age': 10})
        self.access.save_exception(self.admin, 2, 7, 'allow')
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        ContentPolicies(self.db).audience('hardcover:story', 8)
        self.assertTrue(self.access.can_read(self.member, self.item, 7, path=self.book))
        ContentPolicies(self.db).audience('hardcover:story', 16)
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        ContentPolicies(self.db).save(2, {'age': None, 'allowedKinds': ['movie']})
        ContentPolicies(self.db).audience('hardcover:story', None)
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        ContentPolicies(self.db).save(2, {'age': None, 'allowedKinds': ['book']})
        with self.db:
            self.db.execute('INSERT INTO blocked_title VALUES(?,?,?)', ('hardcover:story', 7, '2026-12-01'))
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))
        self.db.execute('UPDATE gather_user SET disabled=1 WHERE id=2')
        self.db.execute('DELETE FROM blocked_title')
        self.db.commit()
        self.assertFalse(self.access.can_read(self.member, self.item, 7, path=self.book, request_owner=True))


class SharedReadingHttpTests(unittest.TestCase):
    url = 'https://library.example.invalid'

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.reading = self.root / 'existing'
        self.reading.mkdir()
        self.book = self.reading / 'Fictional Book.epub'
        epub(self.book)
        self.owner_password = secrets.token_urlsafe(18)
        self.member_password = secrets.token_urlsafe(18)
        config = {'data_dir': self.temp.name, 'public_url': self.url,
                  'session_secret': secrets.token_urlsafe(40), 'disable_background': True,
                  'owner': {'username': 'owner', 'password_hash': generate_password_hash(
                      self.owner_password, method='pbkdf2:sha256:1000')},
                  'engine': {'existing_root': str(self.reading), 'library_root': str(self.root / 'library'),
                             'test_library': str(self.root / 'testing')}}
        self.app = create_app(config)
        self.client = self.app.test_client()
        self.member_client = self.app.test_client()
        self.catalog_id = 51
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db, db:
            item = {'kind': 'book', 'title': 'Fictional Book', 'ref': 'hardcover:fiction51', 'authors': ['An Author']}
            db.execute('INSERT INTO catalog VALUES(?,?,?,?,?,?)',
                       (self.catalog_id, 'book', 'hardcover', 'fiction51', item['title'], json.dumps(item)))
            db.execute("""INSERT INTO acquisition_job(catalog_id, unit_key, unit, state, imported, updated)
                       VALUES(?,?,?,?,?,?)""",
                       (self.catalog_id, 'book', '{}', 'available',
                        json.dumps({'files': [self.book.name], 'existing': True}), '2026-12-01'))
            self.job_id = db.execute('SELECT id FROM acquisition_job').fetchone()[0]
            db.execute("INSERT INTO gather_user(id, username, display_name, is_admin, can_request) VALUES(2,?,?,0,1)",
                       ('member', 'Member'))
            db.execute('INSERT INTO local_identity(username, user_id, password_hash) VALUES(?,?,?)',
                       ('member', 2, generate_password_hash(self.member_password, method='pbkdf2:sha256:1000')))
            Profiles(db)
            self.folder_id = db.execute(
                'INSERT INTO library_folder(name, path, kind) VALUES(?,?,?)',
                ('Fiction', str(self.reading), 'book')).lastrowid
            self.movie_folder = db.execute(
                'INSERT INTO library_folder(name, path, kind) VALUES(?,?,?)',
                ('Films', str(self.root / 'films'), 'movie')).lastrowid
        self.edition = book_reader.edition_key(self.book, self.book.stat())
        self.chapter = f'/api/catalog/{self.catalog_id}/book/{self.edition}/0'
        self.admin_csrf = self.login(self.client, 'owner', self.owner_password)
        self.member_csrf = self.login(self.member_client, 'member', self.member_password)

    def login(self, client, username, password):
        token = client.get('/api/session', base_url=self.url).json['csrf']
        signed = client.post('/api/login', json={'username': username, 'password': password},
                             headers={'X-CSRF-Token': token}, base_url=self.url)
        self.assertEqual(signed.status_code, 200, signed.get_data(as_text=True))
        return signed.json['csrf']

    def change(self, client, csrf, path, payload=None, method='POST'):
        return client.open(path, method=method, json={} if payload is None else payload,
                           headers={'X-CSRF-Token': csrf}, base_url=self.url)

    def grant(self):
        response = self.change(self.client, self.admin_csrf, '/api/admin/reading-access/grants',
                               {'userId': 2, 'folderId': self.folder_id})
        self.assertEqual(response.status_code, 201, response.get_data(as_text=True))
        return response.json

    def device(self):
        created = self.change(self.member_client, self.member_csrf, '/api/account/reading-devices',
                              {'label': 'Fictional phone'})
        self.assertEqual(created.status_code, 201, created.get_data(as_text=True))
        token = base64.b64encode((created.json['username'] + ':' + created.json['password']).encode()).decode()
        return created.json, {'Authorization': 'Basic ' + token}

    def test_epub_notes_and_bookmarks_remain_private_and_follow_access(self):
        root = self.chapter.rsplit('/',1)[0]+'/annotations'
        self.assertEqual(self.app.test_client().get(root,base_url=self.url).status_code,401)
        self.assertEqual(self.member_client.get(root,base_url=self.url).status_code,404)
        granted = self.grant()
        add = lambda body: self.change(self.member_client,self.member_csrf,root,body)
        self.assertEqual(add({'kind':'bookmark','chapter':9,'offset':0}).status_code,400)
        spot={'kind':'bookmark','chapter':0,'offset':100}
        self.assertEqual(add(spot).status_code,201)
        self.assertEqual(len(add(spot).json['items']),1)
        created=add({'kind':'note','chapter':0,'offset':200,'text':'<b>Private note</b>'})
        self.assertEqual(created.status_code,201)
        note=next(item for item in created.json['items'] if item['kind']=='note')
        self.assertEqual(note['text'],'<b>Private note</b>')
        path=f"{root}/{note['id']}"
        self.assertEqual(self.client.get(root,base_url=self.url).json['items'],[])
        self.assertEqual(self.change(self.client,self.admin_csrf,path,{'text':'Not yours'},method='PATCH').status_code,404)
        self.assertEqual(self.change(self.client,self.admin_csrf,path,method='DELETE').status_code,404)
        edited=self.change(self.member_client,self.member_csrf,path,{'text':'Updated'},method='PATCH')
        self.assertEqual(edited.json['items'][-1]['text'],'Updated')
        self.assertEqual(self.change(self.client,self.admin_csrf,
                         f"/api/admin/reading-access/grants/{granted['id']}",method='DELETE').status_code,200)
        self.assertEqual(self.member_client.get(root,base_url=self.url).status_code,404)
        self.grant()
        self.assertEqual(self.change(self.member_client,self.member_csrf,path,method='DELETE').status_code,200)
        self.assertEqual([row['kind'] for row in self.member_client.get(root,base_url=self.url).json['items']],['bookmark'])

    def test_folder_grant_opens_reader_and_opds_until_revoked(self):
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 404)
        self.assertEqual(self.change(self.member_client, self.member_csrf, '/api/admin/reading-access/grants',
                                     {'userId': 2, 'folderId': self.folder_id}).status_code, 403)
        granted = self.grant()
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 200)
        self.assertIn('Readable text.', self.member_client.get(self.chapter, base_url=self.url).get_data(as_text=True))
        credential, headers = self.device()
        feed = self.member_client.get('/api/opds', headers=headers, base_url=self.url)
        self.assertEqual(feed.status_code, 200)
        href = ElementTree.fromstring(feed.data).find('.//{*}entry/{*}link').attrib['href'].removeprefix(self.url)
        with self.member_client.get(href, headers=headers, base_url=self.url) as downloaded:
            self.assertEqual(downloaded.status_code, 200)
            self.assertEqual(downloaded.data, self.book.read_bytes())
        self.assertEqual(self.change(self.client, self.admin_csrf, '/api/admin/reading-access/grants',
                                     {'userId': 2, 'folderId': self.movie_folder}).status_code, 400)
        revoked = self.change(self.client, self.admin_csrf,
                              f"/api/admin/reading-access/grants/{granted['id']}", method='DELETE')
        self.assertEqual(revoked.status_code, 200, revoked.get_data(as_text=True))
        self.assertEqual(revoked.json['devicesRevoked'], 1)
        self.assertEqual(self.member_client.get('/api/opds', headers=headers, base_url=self.url).status_code, 401)
        self.assertEqual(self.member_client.get(href, headers=headers, base_url=self.url).status_code, 401)
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 404)

    def test_age_category_and_block_deny_grant_allow_and_direct_links(self):
        self.grant()
        credential, headers = self.device()
        href = f'/api/opds/{self.catalog_id}/{self.edition}.epub'
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db:
            ContentPolicies(db).save(2, {'age': 12})
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 403)
        self.assertEqual(self.member_client.get(href, headers=headers, base_url=self.url).status_code, 404)
        self.assertIsNone(ElementTree.fromstring(
            self.member_client.get('/api/opds', headers=headers, base_url=self.url).data).find('.//{*}entry'))
        self.assertEqual(self.change(self.client, self.admin_csrf, '/api/admin/reading-access/exceptions',
                                     {'userId': 2, 'catalogId': self.catalog_id, 'effect': 'allow'}).status_code, 200)
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 403)
        self.assertEqual(self.member_client.get(href, headers=headers, base_url=self.url).status_code, 404)
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db:
            ContentPolicies(db).save(2, {'age': None, 'allowedKinds': ['movie']})
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 403)
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db:
            ContentPolicies(db).save(2, {'age': None})
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 200)
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db, db:
            db.execute('INSERT INTO blocked_title VALUES(?,?,?)', ('hardcover:fiction51', self.catalog_id, '2026-12-01'))
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 403)
        self.assertEqual(self.member_client.get(href, headers=headers, base_url=self.url).status_code, 404)

    def test_own_request_remains_readable_until_a_title_deny_revokes_devices(self):
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db, db:
            request_id = db.execute(
                'INSERT INTO request(owner_id, catalog_id, created_at) VALUES(?,?,?)',
                (2, self.catalog_id, '2026-12-01')).lastrowid
            db.execute('INSERT INTO job_subscription(request_id, job_id) VALUES(?,?)', (request_id, self.job_id))
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 200)
        download = f'/api/requests/{request_id}/files/{self.job_id}/0'
        with self.member_client.get(download, base_url=self.url) as downloaded:
            self.assertEqual(downloaded.status_code, 200)
            self.assertTrue(downloaded.get_data().startswith(b'PK'))
        _, headers = self.device()
        denied = self.change(self.client, self.admin_csrf, '/api/admin/reading-access/exceptions',
                             {'userId': 2, 'catalogId': self.catalog_id, 'effect': 'deny'})
        self.assertEqual(denied.status_code, 200, denied.get_data(as_text=True))
        self.assertEqual(denied.json['devicesRevoked'], 1)
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 404)
        self.assertEqual(self.member_client.get(download, base_url=self.url).status_code, 404)
        self.assertEqual(self.member_client.get('/api/opds', headers=headers, base_url=self.url).status_code, 401)
        with closing(sqlite3.connect(self.root / 'gather.sqlite3')) as db:
            ContentPolicies(db).save(2, {'age': 9})
        removed = self.change(self.client, self.admin_csrf,
                              f"/api/admin/reading-access/exceptions/{denied.json['id']}", method='DELETE')
        self.assertEqual(removed.status_code, 200)
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 403)
        self.assertEqual(self.member_client.get(download, base_url=self.url).status_code, 403)

    def test_title_allow_without_a_grant_and_removing_it_signs_devices_out(self):
        allowed = self.change(self.client, self.admin_csrf, '/api/admin/reading-access/exceptions',
                              {'userId': 2, 'catalogId': self.catalog_id, 'effect': 'allow'})
        self.assertEqual(allowed.status_code, 200, allowed.get_data(as_text=True))
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 200)
        _, headers = self.device()
        feed = self.member_client.get('/api/opds', headers=headers, base_url=self.url)
        self.assertEqual(feed.status_code, 200)
        self.assertIsNotNone(ElementTree.fromstring(feed.data).find('.//{*}entry'))
        removed = self.change(self.client, self.admin_csrf,
                              f"/api/admin/reading-access/exceptions/{allowed.json['id']}", method='DELETE')
        self.assertEqual(removed.status_code, 200)
        self.assertEqual(removed.json['devicesRevoked'], 1)
        self.assertEqual(self.member_client.get('/api/opds', headers=headers, base_url=self.url).status_code, 401)
        self.assertEqual(self.member_client.get(self.chapter, base_url=self.url).status_code, 404)
