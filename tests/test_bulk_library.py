"""Bulk folder moves, confirmed manual import, and the read-only duplicate report.

Uses temporary directories and fictional titles only.
"""
from contextlib import closing
from pathlib import Path
import json
import os
import secrets
import sqlite3
import tempfile
import unittest
import zipfile
from werkzeug.security import generate_password_hash

from storiesonhand_core.acquisition import Jobs
from storiesonhand_core.library import Library, Principal
from storiesonhand_core.profiles import Profiles
from storiesonhand_web.bulk_library import BulkManualImport, BulkMoveQueue, BulkMoves, DuplicateEditionReport, classify_imports
from storiesonhand_web.engine import Engine
from storiesonhand_web.library_setup import LibrarySetup
from storiesonhand_web.services import ServiceError
import test_web as web_fixtures


def snapshot(paths):
    found = {}
    for path in paths:
        if path.is_symlink():
            found[str(path)] = ('symlink', os.readlink(path))
        elif path.is_file():
            info = path.stat()
            found[str(path)] = (info.st_mtime_ns, info.st_size, path.read_bytes())
        elif path.is_dir():
            found[str(path)] = ('dir',)
        else:
            found[str(path)] = None
    return found


def epub(path, title, isbn='9780306406157'):
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, 'w') as archive:
        archive.writestr('mimetype', 'application/epub+zip', compress_type=zipfile.ZIP_STORED)
        archive.writestr('META-INF/container.xml', '<?xml version="1.0"?><container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="c.opf" media-type="application/oebps-package+xml"/></rootfiles></container>')
        archive.writestr('c.opf', '<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            f'<dc:title>{title}</dc:title><dc:creator>Ada Example</dc:creator><dc:language>en</dc:language><dc:identifier>urn:isbn:{isbn}</dc:identifier></metadata></package>')
        archive.writestr('text.xhtml', 'Fictional text. ' * 40)


class Playback:
    def __init__(self):
        self.paths = []
        self.calls = 0
        self.block_after = None

    def active_paths(self):
        self.calls += 1
        if self.block_after is not None and self.calls >= self.block_after:
            return list(self.paths)
        return []


class MoveEngine:
    def __init__(self, database, playback):
        self.database = Path(database)
        self.inventory = playback
        self.video_library_lock = __import__('threading').Lock()
        self.stop = __import__('threading').Event()

    def connection(self):
        db = sqlite3.connect(self.database, timeout=20)
        db.row_factory = sqlite3.Row
        return db


@unittest.skipUnless(os.name == 'posix', 'Folder moves use Linux directory checks')
class PagedMoveTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.base = Path(self.temp.name)
        self.root = self.base / 'library'
        self.root.mkdir()
        self.downloads = self.base / 'downloads'
        self.downloads.mkdir()
        self.config = {'data_dir': str(self.base), 'engine': {
            'library_root': str(self.root), 'existing_root': str(self.base / 'existing'),
            'downloads_root': str(self.downloads), 'import_mode': 'isolated', 'test_library': str(self.base / 'testing')}}
        (self.base / 'existing').mkdir()
        self.setup = LibrarySetup(self.config)
        self.db = sqlite3.connect(self.base / 'gather.sqlite3')
        self.db.row_factory = sqlite3.Row
        Library(self.db)
        Profiles(self.db)
        Jobs(self.db)
        self.db.execute('CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER)')
        self.db.execute('INSERT INTO gather_user VALUES(1,1,0,NULL)')
        self.db.commit()
        self.actor = Principal(1, is_admin=True)
        self.playback = Playback()
        self.engine = MoveEngine(self.base / 'gather.sqlite3', self.playback)
        self.moves = BulkMoves(self.setup, self.engine)
        self.source = self.root / 'Movies'
        self.destination = self.root / 'Films'
        self.source.mkdir()
        self.destination.mkdir()
        self.source_id = self._folder('Movies', self.source)
        self.destination_id = self._folder('Films', self.destination)

    def tearDown(self):
        self.db.close()
        self.temp.cleanup()

    def _folder(self, name, path):
        cursor = self.db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,NULL)', (name, str(path), 'movie'))
        self.db.commit()
        return cursor.lastrowid

    def allow(self):
        self.setup.save_storage(self.db, self.actor, {'mode': 'shared-library', 'allowLibraryWrites': True})

    def preview(self, **extra):
        body = {'sourceId': self.source_id, 'destinationId': self.destination_id, 'limit': extra.pop('limit', 50), 'offset': extra.pop('offset', 0)}
        body.update(extra)
        return self.moves.preview(self.db, self.actor, body)

    def test_paged_preview_lists_every_file_without_a_silent_cap(self):
        outside = self.base / 'outside.txt'
        outside.write_bytes(b'do not copy')
        for index in range(7):
            (self.source / f'clip-{index}.txt').write_bytes(f'fictional {index}'.encode())
        nested = self.source / 'Fictional Title'
        nested.mkdir()
        (nested / 'note.txt').write_bytes(b'fictional note')
        link = nested / 'linked.txt'
        link.symlink_to(outside)
        (self.destination / 'clip-0.txt').write_bytes(b'different fictional bytes')
        before = snapshot([*(self.source.rglob('*')), outside, self.destination / 'clip-0.txt'])
        first = self.preview(limit=3)
        self.assertFalse(first['limited'])
        self.assertFalse(first['truncated'])
        self.assertTrue(first['scanComplete'])
        self.assertEqual(first['total'], 8)
        self.assertEqual(first['files'], 8)
        self.assertEqual(len(first['entries']), 3)
        self.assertTrue(first['hasMore'])
        self.assertEqual(first['conflicts'], 1)
        self.assertEqual(first['unsupported'], 1)
        self.assertIn('clip-0.txt', first['examples'])
        seen = {row['path'] for row in first['entries']}
        offset = 3
        while True:
            page = self.moves.preview(self.db, self.actor, {'planId': first['planId'], 'limit': 3, 'offset': offset})
            self.assertEqual(page['total'], 8)
            self.assertFalse(page['truncated'])
            seen.update(row['path'] for row in page['entries'])
            if not page['hasMore']:
                break
            offset += 3
        self.assertEqual(seen, {f'clip-{index}.txt' for index in range(7)} | {'Fictional Title/note.txt'})
        self.assertEqual(snapshot([*(self.source.rglob('*')), outside, self.destination / 'clip-0.txt']), before)
        self.assertFalse((self.destination / 'clip-1.txt').exists())

    def test_preview_is_not_capped_at_five_thousand_files(self):
        for index in range(5001):
            (self.source / f'file-{index:04}.txt').write_bytes(b'x')
        plan = self.preview(limit=2)
        self.assertEqual(plan['total'], 5001)
        self.assertEqual(len(plan['entries']), 2)
        self.assertFalse(plan['limited'])
        self.assertFalse(plan['truncated'])
        last = self.moves.preview(self.db, self.actor, {'planId': plan['planId'], 'limit': 1, 'offset': 5000})
        self.assertEqual(len(last['entries']), 1)
        self.assertFalse(last['hasMore'])
        self.assertEqual(len(list(self.source.iterdir())), 5001)
        self.assertEqual(list(self.destination.iterdir()), [])

    def test_queued_move_verifies_copies_and_refuses_overwrites(self):
        self.allow()
        title = self.source / 'Fictional Title'
        title.mkdir()
        movie = title / 'movie.mkv'
        sidecar = title / 'movie.srt'
        movie.write_bytes(b'fictional movie bytes')
        sidecar.write_bytes(b'fictional subtitles')
        catalog = Library(self.db).catalog(kind='movie', provider='tmdb', provider_id='4242', title='Fictional Film', metadata={'title': 'Fictional Film'})
        self.db.execute("INSERT INTO request(owner_id,catalog_id,created_at) VALUES(1,?,?)", (catalog, '2026-01-01T00:00:00+00:00'))
        request_id = self.db.execute('SELECT id FROM request').fetchone()['id']
        requests_before = [tuple(row) for row in self.db.execute('SELECT * FROM request ORDER BY id')]
        imported = json.dumps({'root': 'library', 'existing': False, 'files': ['Movies/Fictional Title/movie.mkv', 'Movies/Fictional Title/movie.srt']})
        self.db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated,imported) VALUES(?,?,?,?,?,?,?)",
            (request_id, catalog, 'title', '{}', 'available', 'now', imported))
        self.db.execute("INSERT INTO engine_setting VALUES('recycle-retention',?)", (json.dumps({'retentionDays': 14, 'actor': 1}),))
        self.db.commit()
        plan = self.preview()
        (self.destination / 'Fictional Title').mkdir()
        occupied = self.destination / 'Fictional Title' / 'movie.mkv'
        occupied.write_bytes(b'already here')
        with self.assertRaises(ServiceError):
            self.moves.execute(self.db, self.actor, {'planId': plan['planId'], 'confirmation': 'Movies'})
        self.assertEqual(occupied.read_bytes(), b'already here')
        self.assertEqual(movie.read_bytes(), b'fictional movie bytes')
        self.assertFalse((self.destination / 'Fictional Title' / 'movie.srt').exists())
        occupied.unlink()
        (self.destination / 'Fictional Title').rmdir()
        fresh = self.preview()
        queue = BulkMoveQueue(self.moves)
        queued = queue.enqueue(self.db, self.actor, {'planId': fresh['planId'], 'confirmation': 'Movies'})
        self.assertEqual(queued['state'], 'executing')
        queue.executor.shutdown(wait=True)
        self.assertEqual((self.destination / 'Fictional Title' / 'movie.mkv').read_bytes(), b'fictional movie bytes')
        self.assertEqual((self.destination / 'Fictional Title' / 'movie.srt').read_bytes(), b'fictional subtitles')
        self.assertFalse(movie.exists())
        self.assertFalse(sidecar.exists())
        done = self.db.execute('SELECT state,moved_files FROM library_bulk_move WHERE id=?', (fresh['planId'],)).fetchone()
        self.assertEqual(tuple(done), ('complete', 2))
        phases = {(row['phase'], row['outcome']) for row in self.db.execute(
            'SELECT phase,outcome FROM library_bulk_move_journal WHERE plan_id=?', (fresh['planId'],))}
        self.assertTrue({('copy', 'ok'), ('link', 'ok'), ('verify', 'ok'), ('unlink', 'ok')} <= phases)
        updated = json.loads(self.db.execute('SELECT imported FROM acquisition_job').fetchone()['imported'])
        self.assertEqual(updated['files'], ['Films/Fictional Title/movie.mkv', 'Films/Fictional Title/movie.srt'])
        self.assertEqual([tuple(row) for row in self.db.execute('SELECT * FROM request ORDER BY id')], requests_before)
        self.assertEqual(json.loads(self.db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()['value'])['retentionDays'], 14)

    def test_cross_filesystem_move_keeps_download_hardlink_and_sidecar(self):
        alternate=Path('/dev/shm')
        if (not alternate.is_dir() or not os.access(alternate,os.W_OK)
                or alternate.stat().st_dev==self.source.stat().st_dev):
            self.skipTest('A second writable filesystem is required')
        with tempfile.TemporaryDirectory(prefix='soh-move-test-',dir=alternate) as other:
            destination=Path(other)
            # Use only the two disposable roots, not the common filesystem parent.
            self.config['engine'].update(library_root='/',import_mode='shared-library',
                                         library_write_roots=[str(self.source),str(destination)])
            self.destination_id=self._folder('Films on second volume',destination)
            title=self.source/'Fictional Film (2020)'
            title.mkdir()
            download=self.downloads/'fixture.mkv'
            video=b'checked fictional media bytes'
            download.write_bytes(video)
            movie=title/(title.name+'.mkv')
            os.link(download,movie)
            sidecar=movie.with_suffix('.en.srt')
            subtitles=b'1\n00:00:00,000 --> 00:00:01,000\nFixture\n'
            sidecar.write_bytes(subtitles)
            inode=download.stat().st_ino
            preview=self.preview()
            self.assertTrue(preview['writable'])
            self.assertFalse(preview['sameFilesystem'])
            self.assertEqual(preview['total'],2)
            self.assertEqual(download.stat().st_nlink,2)
            self.assertEqual(list(destination.iterdir()),[])
            result=self.moves.execute(self.db,self.actor,{'planId':preview['planId'],'confirmation':'Movies'})
            self.assertEqual((result['state'],result['movedFiles']),('complete',2))
            moved=destination/title.name
            self.assertEqual((moved/movie.name).read_bytes(),video)
            self.assertEqual((moved/sidecar.name).read_bytes(),subtitles)
            self.assertNotEqual((moved/movie.name).stat().st_dev,download.stat().st_dev)
            self.assertFalse(movie.exists())
            self.assertFalse(sidecar.exists())
            self.assertEqual(download.stat().st_ino,inode)
            self.assertEqual(download.read_bytes(),video)
            self.assertEqual(download.stat().st_nlink,1)
            self.assertFalse(list(destination.rglob('.stories-bulk-*')))

    def test_preview_does_not_cancel_a_queued_move(self):
        self.allow()
        original = self.source / 'Title.txt'
        original.write_bytes(b'fictional source')
        first = self.preview()
        identity = self.moves.claim(self.db, self.actor, first['planId'], 'Movies')
        self.assertEqual(self.moves.status(self.db, self.actor, identity)['state'], 'executing')
        second = self.preview()
        self.assertNotEqual(second['planId'], identity)
        self.assertEqual(self.moves.status(self.db, self.actor, identity)['state'], 'executing')
        self.assertEqual(original.read_bytes(), b'fictional source')
        self.assertFalse((self.destination / original.name).exists())
        result = self.moves.run_claimed(self.db, self.actor, identity)
        self.assertEqual(result['state'], 'complete')
        self.assertEqual((self.destination / original.name).read_bytes(), b'fictional source')

    def test_playback_guard_refuses_before_changing_files(self):
        self.allow()
        movie = self.source / 'playing.mkv'
        movie.write_bytes(b'fictional playing copy')
        self.playback.paths = [str(movie)]
        self.playback.block_after = 1
        plan = self.preview()
        with self.assertRaises(ServiceError) as raised:
            self.moves.execute(self.db, self.actor, {'planId': plan['planId'], 'confirmation': 'Movies'})
        self.assertIn('playing', str(raised.exception).casefold())
        self.assertEqual(movie.read_bytes(), b'fictional playing copy')
        self.assertEqual(list(self.destination.iterdir()), [])
        self.assertEqual(self.db.execute('SELECT state FROM library_bulk_move WHERE id=?', (plan['planId'],)).fetchone()['state'], 'preview')

    def test_restart_after_first_unlink_repairs_only_finished_catalogue_paths(self):
        self.allow()
        seed = self.downloads / 'seed.mkv'
        seed.write_bytes(b'fictional seed')
        original = self.source / 'movie.mkv'
        os.link(seed, original)
        sidecar = original.with_suffix('.srt')
        sidecar.write_bytes(b'fictional subtitles')
        catalog = Library(self.db).catalog(kind='movie', provider='tmdb', provider_id='4242', title='Fictional Film', metadata={'title': 'Fictional Film'})
        request = self.db.execute("INSERT INTO request(owner_id,catalog_id,created_at) VALUES(1,?,?)", (catalog, '2026-01-01T00:00:00+00:00')).lastrowid
        paths = ['Movies/movie.mkv', 'Movies/movie.srt']
        self.db.execute("INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated,imported) VALUES(?,?,?,?,?,?,?)",
                        (request, catalog, 'title', '{}', 'available', 'now', json.dumps(dict(files=paths, currentFiles=paths))))
        self.db.execute('CREATE TABLE IF NOT EXISTS inventory_item(source TEXT, identity TEXT, payload TEXT)')
        self.db.execute("INSERT INTO inventory_item(source,identity,payload) VALUES('manifest','fixture',?)",
                        (json.dumps(dict(kind='movie', refs=['movie:4242'], paths=[str(original), str(sidecar)])),))
        self.db.commit()
        inventory = self._cached_inventory()
        self.assertEqual(inventory.index['movie:4242'][0]['paths'][0], str(original))
        key = self.preview()['planId']
        self.moves.claim(self.db, self.actor, key, 'Movies')
        plan = self.moves._require_executing(self.db, key)
        self.moves._copy_all(self.db, plan)
        row = next(r for r in self.moves._file_rows(self.db, key) if r['relative_path'] == original.name)
        self.moves._mark(self.db, key, row['ordinal'], 'unlink', 'started', 'verified')
        original.unlink()
        for _ in range(2):
            BulkMoves(self.setup, self.engine).recover(self.db)
            self.assertEqual(self.moves._plan(self.db, key)['moved_files'], 1)
            imported = json.loads(self.db.execute('SELECT imported FROM acquisition_job').fetchone()[0])
            expected = ['Films/movie.mkv', 'Movies/movie.srt']
            self.assertEqual(imported, dict(files=expected, currentFiles=expected))
            payload = json.loads(self.db.execute("SELECT payload FROM inventory_item WHERE identity='fixture'").fetchone()[0])
            self.assertEqual(payload['paths'], [str(self.root / p) for p in expected])
            self.assertEqual((self.destination / original.name).read_bytes(), seed.read_bytes())
            self.assertEqual(sidecar.read_bytes(), b'fictional subtitles')
            self.assertFalse((self.destination / sidecar.name).exists())
            self.assertEqual(seed.stat().st_nlink, 1)

            self.assertEqual(inventory.index['movie:4242'][0]['paths'], payload['paths'])
        retry = self.preview()
        self.assertEqual(retry['total'], 1)
        result = self.moves.execute(self.db, self.actor, {'planId': retry['planId'], 'confirmation': 'Movies'})
        self.assertEqual(result['movedFiles'], 1)
        self.assertEqual((self.destination / sidecar.name).read_bytes(), b'fictional subtitles')
        self.assertEqual(inventory.index['movie:4242'][0]['paths'],
                         [str(self.destination / name) for name in ('movie.mkv', 'movie.srt')])
        self.assertEqual(seed.read_bytes(), b'fictional seed')

    def _cached_inventory(self):
        from storiesonhand_web.inventory import LibraryInventory
        inventory = LibraryInventory.__new__(LibraryInventory)
        inventory.database = self.engine.database
        inventory.reload()
        self.playback.reload = inventory.reload
        return inventory

    def test_live_failure_refreshes_finished_paths_without_a_restart(self):
        from unittest.mock import patch
        self.allow()
        files = [self.source / name for name in ('first.mkv', 'second.mkv')]
        for path in files:
            path.write_bytes(path.name.encode())
        self.db.execute('CREATE TABLE IF NOT EXISTS inventory_item(source TEXT, identity TEXT, payload TEXT)')
        self.db.execute("INSERT INTO inventory_item(source,identity,payload) VALUES('manifest','fixture',?)",
                        (json.dumps(dict(kind='movie', refs=['movie:1'], paths=list(map(str, files)))),))
        self.db.commit()
        inventory = self._cached_inventory()
        plan = self.preview()
        unlink = os.unlink
        removed = []

        def stop_after_first(path, *args, **kwargs):
            if Path(path) in files:
                if removed:
                    raise OSError('fixture interruption')
                removed.append(Path(path))
            return unlink(path, *args, **kwargs)

        with patch('storiesonhand_web.bulk_library.os.unlink', side_effect=stop_after_first):
            with self.assertRaises(ServiceError):
                self.moves.execute(self.db, self.actor, {'planId': plan['planId'], 'confirmation': 'Movies'})
        self.assertEqual(len(removed), 1)
        expected = [str(self.destination / p.name if p in removed else p) for p in files]
        self.assertEqual(inventory.index['movie:1'][0]['paths'], expected)
        self.assertTrue(all(Path(p).is_file() for p in expected))

    def test_recovery_preserves_identical_unrelated_destination_and_staging_file(self):
        self.allow()
        original = self.source / 'first.mkv'
        original.write_bytes(b'fictional first')
        key = self.preview()['planId']
        self.moves.claim(self.db, self.actor, key, 'Movies')
        plan = self.moves._require_executing(self.db, key)
        _, dest, temp = self.moves._locations(plan, self.moves._file_rows(self.db, key)[0])
        dest.write_bytes(original.read_bytes())
        temp.write_bytes(b'unrelated')
        BulkMoves(self.setup, self.engine).recover(self.db)
        self.assertEqual(dest.read_bytes(), original.read_bytes())
        self.assertEqual(temp.read_bytes(), b'unrelated')

    def test_replaced_destination_cannot_authorize_source_removal(self):
        self.allow()
        original = self.source / 'first.mkv'
        original.write_bytes(b'fictional first')
        key = self.preview()['planId']
        self.moves.claim(self.db, self.actor, key, 'Movies')
        plan = self.moves._require_executing(self.db, key)
        self.moves._copy_all(self.db, plan)
        dest = self.destination / original.name
        dest.unlink()
        dest.write_bytes(original.read_bytes())
        with self.assertRaises(ServiceError):
            self.moves._unlink_sources(self.db, plan)
        BulkMoves(self.setup, self.engine).recover(self.db)
        self.assertEqual(dest.read_bytes(), original.read_bytes())

    def interrupted_move(self):
        self.allow()
        source = self.source / 'fixture.mkv'
        source.write_bytes(b'fictional bytes')
        key = self.preview()['planId']
        self.moves.claim(self.db, self.actor, key, 'Movies')
        plan = self.moves._require_executing(self.db, key)
        self.moves._copy_all(self.db, plan)
        row = self.moves._file_rows(self.db, key)[0]
        self.moves._mark(self.db, key, row['ordinal'], 'unlink', 'started', 'verified')
        return key, self.moves._locations(plan, row)

    def test_restart_refuses_identical_destination_replacement_after_unlink(self):
        key, (source, dest, temp) = self.interrupted_move()
        source.unlink()
        dest.unlink()
        dest.write_bytes(temp.read_bytes())
        self.moves.recover(self.db)
        plan = self.moves._plan(self.db, key)
        self.assertEqual(plan['moved_files'], 0)
        self.assertIn('Files needing review: 1', plan['message'])
        self.assertFalse(dest.samefile(temp))
        self.assertEqual(temp.read_bytes(), b'fictional bytes')

    def test_restart_preserves_copies_if_original_was_replaced(self):
        key, (source, dest, temp) = self.interrupted_move()
        replacement = self.source / 'new.mkv'
        replacement.write_bytes(source.read_bytes())
        replacement.replace(source)
        self.moves.recover(self.db)
        self.assertIn('Files needing review: 1', self.moves._plan(self.db,key)['message'])
        self.assertTrue(dest.samefile(temp))
        self.assertEqual(source.read_bytes(),dest.read_bytes())

    def test_restart_retries_only_verified_recovery_cleanup(self):
        from unittest.mock import patch
        key, (source, dest, temp) = self.interrupted_move()
        source.unlink()
        with patch.object(self.moves, '_clear_temps'):
            self.moves.recover(self.db)
        self.assertTrue(dest.samefile(temp))
        BulkMoves(self.setup, self.engine).recover(self.db)
        self.assertFalse(temp.exists())
        self.assertEqual(dest.read_bytes(), b'fictional bytes')

    def test_review_retains_staging_even_after_source_unlink_was_logged(self):
        key, (source, dest, temp) = self.interrupted_move()
        self.moves._unlink_sources(self.db, self.moves._require_executing(self.db, key))
        source.write_bytes(b'replacement')
        for _ in range(2):
            self.moves.recover(self.db)
            self.assertTrue(dest.samefile(temp))
            self.assertEqual(source.read_bytes(), b'replacement')
            self.assertIn('Files needing review: 1', self.moves._plan(self.db, key)['message'])

    def test_second_interruption_keeps_publication_proof_until_commit(self):
        key, (source, dest, temp) = self.interrupted_move()
        source.unlink()
        self.assertEqual(self.moves._rollback(self.db,key)['kept'],1)
        self.assertTrue(dest.samefile(temp))
        BulkMoves(self.setup,self.engine).recover(self.db)
        self.assertFalse(temp.exists())
        self.assertEqual(self.moves._plan(self.db,key)['moved_files'],1)
        self.assertEqual(dest.read_bytes(),b'fictional bytes')

    def test_crash_during_copy_restores_originals_and_keeps_finished_copies(self):
        self.allow()
        first = self.source / 'first.mkv'
        second = self.source / 'second.mkv'
        first.write_bytes(b'fictional first')
        second.write_bytes(b'fictional second')
        plan = self.preview()
        self.moves.claim(self.db, self.actor, plan['planId'], 'Movies')
        self.moves._copy_all(self.db, self.moves._require_executing(self.db, plan['planId']))
        self.assertEqual((self.destination / 'first.mkv').read_bytes(), b'fictional first')
        self.assertTrue(first.exists())
        restarted = BulkMoves(self.setup, self.engine)
        restarted.recover(self.db)
        self.assertEqual(first.read_bytes(), b'fictional first')
        self.assertEqual(second.read_bytes(), b'fictional second')
        self.assertFalse((self.destination / 'first.mkv').exists())
        self.assertFalse((self.destination / 'second.mkv').exists())
        self.assertEqual(self.db.execute('SELECT state FROM library_bulk_move WHERE id=?', (plan['planId'],)).fetchone()['state'], 'recovered')
        again = self.preview()
        self.moves.claim(self.db, self.actor, again['planId'], 'Movies')
        current = self.moves._require_executing(self.db, again['planId'])
        self.moves._copy_all(self.db, current)
        first.unlink()
        self.db.execute("UPDATE library_bulk_move_file SET file_state='done' WHERE plan_id=? AND relative_path='first.mkv'", (again['planId'],))
        self.db.commit()
        BulkMoves(self.setup, self.engine).recover(self.db)
        self.assertEqual((self.destination / 'first.mkv').read_bytes(), b'fictional first')
        self.assertFalse(first.exists())
        self.assertEqual(second.read_bytes(), b'fictional second')
        self.assertFalse((self.destination / 'second.mkv').exists())


class ImportMatchingTests(unittest.TestCase):
    def test_only_one_to_one_filename_matches_are_importable(self):
        jobs = [
            {'id': 1, 'title': 'The Fictional Lighthouse', 'kind': 'book', 'unit_key': 'title', 'isbn': set()},
            {'id': 2, 'title': 'Paper Constellations', 'kind': 'book', 'unit_key': 'title', 'isbn': set()},
            {'id': 3, 'title': 'Fictional Station', 'kind': 'tv', 'unit_key': 's01e02', 'isbn': set()},
            {'id': 4, 'title': 'Fictional Station', 'kind': 'tv', 'unit_key': 's01e03', 'isbn': set()},
            {'id': 5, 'title': 'Fictional Harbor', 'kind': 'movie', 'unit_key': 'title', 'isbn': set()},
            {'id': 6, 'title': 'Fictional Harbor', 'kind': 'movie', 'unit_key': 'title', 'isbn': set()},
        ]
        items = classify_imports([
            'Drop/The Fictional Lighthouse - Ada Example.epub',
            'Drop/Paper Constellations.epub',
            'Drop/notes.txt',
            'Show/Fictional Station S01E02.mkv',
            'Show/Fictional Station S01E02 extra.mkv',
            'Films/Fictional Harbor.mkv',
        ], jobs)
        states = {item['relative_path']: item['match_state'] for item in items}
        self.assertEqual(states['Drop/The Fictional Lighthouse - Ada Example.epub'], 'matched')
        self.assertEqual(states['Drop/Paper Constellations.epub'], 'matched')
        self.assertEqual(states['Drop/notes.txt'], 'unmatched')
        self.assertEqual(states['Show/Fictional Station S01E02.mkv'], 'ambiguous')
        self.assertEqual(states['Show/Fictional Station S01E02 extra.mkv'], 'ambiguous')
        self.assertEqual(states['Films/Fictional Harbor.mkv'], 'ambiguous')


class BulkImportTests(unittest.TestCase):
    def setUp(self):
        from storiesonhand_web.app import create_app
        from test_web import FakeCatalog, FakeMedia
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        root = Path(self.temp.name)
        (root / 'downloads' / 'Drop').mkdir(parents=True)
        (root / 'testing').mkdir()
        self.staging = root / 'incoming'
        self.staging.mkdir()
        self.catalog = FakeCatalog()
        password = secrets.token_urlsafe(16)
        config = {'data_dir': str(root), 'public_url': 'https://gather.test', 'session_secret': secrets.token_urlsafe(40), 'disable_background': True,
            'engine': {'configured': True, 'downloads_root': str(root / 'downloads'), 'client_media_root': '/clientdata',
                'test_library': str(root / 'testing'), 'minimum_free_gb': 0, 'manual_import_root': str(self.staging)},
            'owner': {'username': 'owner', 'password_hash': generate_password_hash(password, method='pbkdf2:sha256:1000')}}
        self.app = create_app(config, catalog=self.catalog, media_auth=FakeMedia())
        self.client = self.app.test_client()
        csrf = self.client.get('/api/session', base_url='https://gather.test').json['csrf']
        self.csrf = self.client.post('/api/login', json={'username': 'owner', 'password': password}, base_url='https://gather.test', headers={'X-CSRF-Token': csrf}).json['csrf']
        self.books = [
            {'kind': 'book', 'provider': 'openlibrary', 'providerId': 'OL5W', 'title': 'The Fictional Lighthouse', 'ref': 'openlibrary:book:OL5W', 'destination': 'Books', 'authors': ['Ada Example'], 'language': 'en'},
            {'kind': 'book', 'provider': 'openlibrary', 'providerId': 'OL6W', 'title': 'Paper Constellations', 'ref': 'openlibrary:book:OL6W', 'destination': 'Books', 'authors': ['Ada Example'], 'language': 'en'},
        ]
        created = []
        for book in self.books:
            self.catalog.item = book
            from urllib.parse import quote
            found = self.client.get('/api/search?q=' + quote(book['title']), base_url='https://gather.test')
            self.assertEqual(found.status_code, 200, found.get_data(as_text=True)[:500])
            identity = found.json['items'][0]['catalogId']
            self.assertEqual(found.json['items'][0]['title'], book['title'])
            request_id = self.client.post('/api/requests', json={'catalogId': identity}, base_url='https://gather.test', headers={'X-CSRF-Token': self.csrf}).json['id']
            created.append((identity, request_id))
        self.db = sqlite3.connect(root / 'gather.sqlite3')
        self.db.row_factory = sqlite3.Row
        self.addCleanup(self.db.close)
        self.jobs = []
        for identity, request_id in created:
            job = Jobs(self.db).enqueue(request_id, identity)
            self.db.execute("UPDATE acquisition_job SET state='waiting' WHERE id=?", (job,))
            self.jobs.append(job)
        self.db.execute("INSERT INTO engine_setting VALUES('recycle-retention',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            (json.dumps({'retentionDays': 9, 'actor': 1}),))
        self.db.commit()
        self.files = []
        for book in self.books:
            path = self.staging / f"{book['title']} - Ada Example.epub"
            epub(path, book['title'])
            self.files.append(path)
        self.actor = Principal(1, is_admin=True)
        self.imports = BulkManualImport(self.app.extensions['library_setup'], self.app.extensions['engine'])

    def test_review_pages_are_bound_to_one_current_scan(self):
        scan = lambda **params: self.imports.preview(self.db, self.actor, params)
        first = scan(mount='staging', limit=1)
        batch = first['batchId']
        second = scan(batchId=batch, offset=1, limit=1)
        self.assertEqual(second['batchId'], batch)
        self.assertNotEqual(first['items'][0]['path'], second['items'][0]['path'])
        with self.assertRaises(ValueError):
            scan(batchId=batch, path='other')
        for field, value in [('actor_id', self.actor.id + 10), ('state', 'complete')]:
            with self.db:
                self.db.execute(f'UPDATE bulk_import_batch SET {field}=? WHERE id=?', (value,batch))
            with self.assertRaises(ValueError):
                scan(batchId=batch)
            batch = scan(mount='staging')['batchId']
        from unittest.mock import patch
        with patch('storiesonhand_web.bulk_library.time.time',return_value=9999999999):
            with self.assertRaises(ValueError):
                scan(batchId=batch)

    def test_preview_and_confirmed_batch_keep_sources_requests_and_retention(self):
        before = snapshot(self.files)
        requests_before = [tuple(row) for row in self.db.execute('SELECT * FROM request ORDER BY id')]
        retention = self.db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()['value']
        preview = self.imports.preview(self.db, self.actor, {'mount': 'staging', 'path': '', 'limit': 1, 'offset': 0})
        self.assertEqual(preview['matchCount'], 2)
        self.assertEqual(preview['total'], 2)
        self.assertEqual(len(preview['items']), 1)
        self.assertTrue(preview['hasMore'])
        self.assertFalse(preview['truncated'])
        self.assertEqual({row['state'] for row in self.db.execute('SELECT state FROM acquisition_job')}, {'waiting'})
        self.assertEqual(snapshot(self.files), before)
        result = self.imports.execute(self.db, self.actor, {'batchId': preview['batchId'], 'confirmation': 'IMPORT 2'})
        self.assertEqual(result['importedFiles'], 2)
        self.assertEqual(snapshot(self.files), before)
        self.assertEqual({row['state'] for row in self.db.execute('SELECT state FROM acquisition_job')}, {'available'})
        self.assertEqual(len(list(Path(self.temp.name, 'testing').rglob('*.epub'))), 2)
        self.assertEqual([tuple(row) for row in self.db.execute('SELECT * FROM request ORDER BY id')], requests_before)
        self.assertEqual(self.db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()['value'], retention)
        with self.assertRaises(ValueError):
            self.imports.execute(self.db, self.actor, {'batchId': preview['batchId'], 'confirmation': 'IMPORT 2'})

    def test_preview_and_startup_recovery_leave_a_live_import_alone(self):
        from storiesonhand_web.bulk_library import bulk_file_lock
        before = snapshot(self.files)
        active = self.imports.preview(self.db, self.actor, {'mount': 'staging', 'path': ''})
        with self.db:
            self.db.execute("UPDATE bulk_import_batch SET state='executing' WHERE id=?", (active['batchId'],))
        database = self.imports.setup.database
        with bulk_file_lock(database) as held:
            self.assertTrue(held)
            self.imports.recover(self.db)
            second = self.imports.preview(self.db, self.actor, {'mount': 'staging', 'path': ''})
            self.assertEqual(self.db.execute('SELECT state FROM bulk_import_batch WHERE id=?',
                                            (active['batchId'],)).fetchone()['state'], 'executing')
            with self.assertRaisesRegex(ServiceError, 'Another library file operation'):
                self.imports.execute(self.db, self.actor, {'batchId': second['batchId'], 'confirmation': 'IMPORT 2'})
        self.imports.recover(self.db)
        self.assertEqual(self.db.execute('SELECT state FROM bulk_import_batch WHERE id=?',
                                        (active['batchId'],)).fetchone()['state'], 'failed')
        self.assertEqual(snapshot(self.files), before)

    def test_existing_destination_is_not_overwritten(self):
        from storiesonhand_web.library_delivery import LibraryDelivery
        engine = self.app.extensions['engine']
        preview = self.imports.preview(self.db, self.actor, {'mount': 'staging', 'path': '', 'limit': 10})
        first = preview['items'][0]
        source = self.staging / first['path']
        job = dict(self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (first['jobId'],)).fetchone())
        item = engine.item(self.db, job)
        delivery = LibraryDelivery(engine.config)
        target = delivery.destination(item, job) / delivery.filename(source, item, job)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(b'different fictional edition')
        kept = source.read_bytes()
        with self.assertRaises(ServiceError):
            self.imports.execute(self.db, self.actor, {'batchId': preview['batchId'], 'confirmation': f"IMPORT {preview['matchCount']}"})
        self.assertEqual(target.read_bytes(), b'different fictional edition')
        self.assertEqual(source.read_bytes(), kept)
        self.assertEqual(self.db.execute('SELECT state FROM acquisition_job WHERE id=?', (first['jobId'],)).fetchone()['state'], 'waiting')


class DuplicateReportTests(unittest.TestCase):
    def test_groups_provider_ids_and_isbns_without_changing_files(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        base = Path(temp.name)
        library = base / 'library'
        movies = library / 'Movies'
        books = library / 'Books'
        movies.mkdir(parents=True)
        books.mkdir()
        extended = movies / 'Fictional Film Extended 1080p.mkv'
        theatrical = movies / 'Fictional Film Theatrical 2160p.mkv'
        extended.write_bytes(b'fictional extended')
        theatrical.write_bytes(b'fictional theatrical')
        (movies / 'Fictional Film Extended 1080p.nfo').write_text('<movie><title>Fictional Film</title><uniqueid type="tmdb" default="true">4242</uniqueid></movie>', encoding='utf-8')
        (movies / 'Fictional Film Theatrical 2160p.nfo').write_text('<movie><title>Fictional Film</title><uniqueid type="tmdb">4242</uniqueid></movie>', encoding='utf-8')
        extra_a = movies / 'Extra Cut 720p.mkv'
        extra_b = movies / 'Extra Cut 480p.mkv'
        extra_a.write_bytes(b'fictional extra a')
        extra_b.write_bytes(b'fictional extra b')
        first = books / 'The Fictional Lighthouse.epub'
        second = books / 'Paper Constellations.epub'
        epub(first, 'The Fictional Lighthouse')
        epub(second, 'Paper Constellations')
        config = {'data_dir': str(base), 'engine': {'library_root': str(library), 'existing_root': str(base / 'existing'), 'downloads_root': str(base / 'downloads'), 'test_library': str(base / 'testing')}}
        for path in (base / 'existing', base / 'downloads', base / 'testing'):
            path.mkdir()
        setup = LibrarySetup(config)
        db = sqlite3.connect(base / 'gather.sqlite3')
        db.row_factory = sqlite3.Row
        self.addCleanup(db.close)
        Library(db)
        Profiles(db)
        db.execute('CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER)')
        db.execute('INSERT INTO gather_user VALUES(1,1,0,NULL)')
        db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,NULL)', ('Movies', str(movies), 'movie'))
        db.execute('INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,NULL)', ('Books', str(books), 'book'))
        db.execute('CREATE TABLE IF NOT EXISTS inventory_item(source TEXT NOT NULL, identity TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY(source,identity))')
        db.execute('INSERT INTO inventory_item VALUES(?,?,?)', ('manifest', 'extra', json.dumps({
            'kind': 'movie', 'title': 'Extra Cut', 'refs': ['tvdb:movie:99'], 'paths': [str(extra_a), str(extra_b)], 'isbn': []})))
        db.commit()
        watched = [extended, theatrical, extra_a, extra_b, first, second, movies / 'Fictional Film Extended 1080p.nfo', movies / 'Fictional Film Theatrical 2160p.nfo']
        before = snapshot(watched)
        report = DuplicateEditionReport(setup).build(db, Principal(1, is_admin=True))
        self.assertEqual(snapshot(watched), before)
        self.assertEqual(report['deletedFiles'], 0)
        self.assertTrue(report['readOnly'])
        grouped = {group['provider'] + ':' + group['providerId']: group for group in report['groups']}
        self.assertEqual(grouped['tmdb:4242']['pathCount'], 2)
        editions = {Path(row['path']).name: (row['edition'], row['quality']) for row in grouped['tmdb:4242']['paths']}
        self.assertEqual(editions['Fictional Film Extended 1080p.mkv'], ('Extended Edition', '1080p'))
        self.assertIn('Theatrical', editions['Fictional Film Theatrical 2160p.mkv'][0])
        self.assertEqual(editions['Fictional Film Theatrical 2160p.mkv'][1], '2160p')
        self.assertEqual({Path(row['path']).name for row in grouped['tvdb:99']['paths']}, {'Extra Cut 720p.mkv', 'Extra Cut 480p.mkv'})
        self.assertEqual({Path(row['path']).name for row in grouped['isbn:9780306406157']['paths']}, {'The Fictional Lighthouse.epub', 'Paper Constellations.epub'})
        self.assertEqual(snapshot(watched), before)


class BulkRouteTests(unittest.TestCase):
    setUp = web_fixtures.WebTests.setUp
    tearDown = web_fixtures.WebTests.tearDown
    get = web_fixtures.WebTests.get
    post = web_fixtures.WebTests.post
    login = web_fixtures.WebTests.login

    def test_bulk_routes_require_an_administrator(self):
        self.assertEqual(self.get('/api/admin/library/duplicates').status_code, 401)
        self.assertEqual(self.post('/api/admin/library/bulk-import/preview', {}).status_code, 401)
        self.assertEqual(self.post('/api/admin/library/move/execute', {}).status_code, 401)
        self.login()
        with closing(sqlite3.connect(Path(self.temp.name) / 'gather.sqlite3')) as db, db:
            db.execute('UPDATE gather_user SET is_admin=0 WHERE id=1')
        self.assertEqual(self.get('/api/admin/library/duplicates').status_code, 403)
        self.assertEqual(self.post('/api/admin/library/bulk-import/execute', {}).status_code, 403)
