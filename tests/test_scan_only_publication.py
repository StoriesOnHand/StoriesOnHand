"""Scan-only boundaries use fictional temporary files and no external services."""
from contextlib import closing, contextmanager
import json
import sqlite3
import unittest
from unittest.mock import patch
from zipfile import ZipFile

import test_video_workflows as fixtures
from storiesonhand_core.profiles import scan_only_path
from storiesonhand_web.library_delivery import LibraryDelivery
from storiesonhand_web.native_chapters import NativeChapters
from storiesonhand_web.public_imports import import_state_signature
from storiesonhand_web.services import ServiceError
from storiesonhand_web.video_library_actions import VideoLibraryActions


class ScanOnlyPublicationTests(unittest.TestCase):
    # Reuse fixture construction without exposing its TestCase to discovery.
    def setUp(self):
        fixtures.VideoWorkflowTests.setUp(self)
        self.config['engine']['minimum_free_gb']=0
    request = fixtures.VideoWorkflowTests.request
    native_file = fixtures.VideoWorkflowTests.native_file

    def folder(self, path, name='Protected fixture', kind='movie'):
        identity = self.profiles.save_folder(self.admin, name=name, path='/fictional-folder', kind=kind)
        with self.db:
            self.db.execute('UPDATE library_folder SET path=? WHERE id=?', (str(path), identity))
        return identity

    def protect(self, identity):
        # A separate application connection commits while the importer copies.
        with closing(sqlite3.connect(self.engine.database)) as other, other:
            other.execute('INSERT INTO library_scan_only VALUES(?)', (identity,))

    def test_ordinary_import_rechecks_nested_role_after_copy_before_publication(self):
        original, job_id = self.native_file()
        original_bytes = original.read_bytes()
        self.jobs.update(job_id, state='importing')
        job = self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (job_id,)).fetchone()
        item = self.engine.with_profile(self.db, self.engine.item(self.db, job))
        delivery = LibraryDelivery(self.config)
        destination = delivery.destination(item, dict(job))
        destination.mkdir(parents=True, exist_ok=True)
        protected = self.folder(destination)
        source = self.downloads/'Fictional.Movie.2024.mkv'
        source.write_bytes(b'fictional downloaded video')
        expected = destination/delivery.filename(source, item, dict(job), video_source=source)
        checks = []

        def cancelled():
            if not checks:
                self.protect(protected)
            current = self.engine.current_job(self.db, job, item, states=('importing',), require_enabled=False)
            checks.append(bool(current))
            return not current

        @contextmanager
        def publication():
            with self.engine.publication_guard(self.db, job, item, states=('importing',), require_enabled=False):
                yield

        with patch('socket.socket.connect', side_effect=AssertionError('Offline fixture only')):
            with patch.object(self.engine, 'validate_file', return_value=self.record), self.assertRaises(ServiceError) as caught:
                self.engine.import_files(job, '', item, local_source=source, cancelled=cancelled, publication_guard=publication)
        self.assertEqual(checks, [True],str(caught.exception))  # Parent routing stayed valid; the actual target must be checked.
        self.assertTrue(scan_only_path(self.db, expected))
        self.assertFalse(expected.exists())
        self.assertEqual(list(destination.iterdir()), [])
        self.assertEqual(source.read_bytes(), b'fictional downloaded video')
        self.assertEqual(original.read_bytes(), original_bytes)

    def test_native_chapter_role_change_invalidates_transfer_and_keeps_source(self):
        item = {'kind':'comic', 'title':'Fictional Series', 'provider':'native',
                'providerId':'fictional', 'ref':'native:fictional', 'destination':'Comics'}
        identity = self.lib.catalog(kind=item['kind'], provider=item['provider'], provider_id=item['providerId'], title=item['title'], metadata=item)
        request = self.lib.request(self.admin, identity)
        unit = {'key':'chapter-fictional', 'number':'1', 'chapterId':'fictional', '_native':{'source':'webtoon'}}
        job_id = self.jobs.enqueue(request, identity, unit)
        job = self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (job_id,)).fetchone()
        folder = self.library/'Comics'
        folder.mkdir()
        protected = self.folder(folder, name='Comics', kind='comic')
        staging = self.root/'native-chapters'/'fictional'
        staging.mkdir(parents=True)
        source = staging/'chapter.cbz'
        with ZipFile(source, 'w') as archive:
            archive.writestr('page.png', b'fictional image fixture')
        source_bytes = source.read_bytes()
        signature = import_state_signature(self.engine, self.db, identity)
        changes = []

        def cancelled():
            if not changes:
                self.protect(protected)
                changes.append(True)
            return import_state_signature(self.engine, self.db, identity) != signature

        @contextmanager
        def publication():
            with self.engine.publication_guard(self.db, job, item, states=('queued',), require_enabled=False):
                if import_state_signature(self.engine, self.db, identity) != signature:
                    raise ServiceError('The destination changed during the fictional transfer.')
                yield

        with patch('socket.socket.connect', side_effect=AssertionError('Offline fixture only')):
            with patch.object(self.engine, 'validate_file', return_value=None), self.assertRaises(ServiceError):
                self.engine.import_chapter(job, str(source), item, cancelled=cancelled, publication_guard=publication)
        self.assertEqual(changes, [True])
        self.assertNotEqual(signature, import_state_signature(self.engine, self.db, identity))
        self.assertEqual(source.read_bytes(), source_bytes)
        self.assertFalse(list(folder.rglob('*.cbz')))
        self.assertTrue((staging/'import-candidate.json').is_file())

    def test_interrupted_chapter_recovery_preserves_protected_candidate_and_ledger(self):
        identity = self.db.execute('SELECT id FROM library_folder LIMIT 1').fetchone()[0]
        self.protect(identity)
        staging = self.root/'native-chapters'/('7-'+'a'*32)
        staging.mkdir(parents=True)
        candidate = self.movies/('.stories-chapter-7-'+'b'*32+'.cbz')
        candidate.write_bytes(b'fictional interrupted candidate')
        pages = candidate.with_name(candidate.stem+'-pages.cbz')
        pages.write_bytes(b'fictional interrupted pages')
        ledger = staging/'import-candidate.json'
        ledger.write_text(json.dumps({'candidate':str(candidate)}))
        ledger_bytes = ledger.read_bytes()
        with patch('socket.socket.connect', side_effect=AssertionError('Offline fixture only')):
            NativeChapters(self.engine).recover_staging()
        self.assertEqual(candidate.read_bytes(), b'fictional interrupted candidate')
        self.assertEqual(pages.read_bytes(), b'fictional interrupted pages')
        self.assertEqual(ledger.read_bytes(), ledger_bytes)

    def test_writable_parent_cannot_publish_or_link_into_scan_only_child(self):
        source, job_id = self.native_file()
        job = self.db.execute('SELECT * FROM acquisition_job WHERE id=?', (job_id,)).fetchone()
        delivery = LibraryDelivery(self.config)
        destination = delivery.destination(self.item, dict(job))
        destination.mkdir(parents=True, exist_ok=True)
        self.protect(self.folder(destination))
        target = destination/'fictional-linked.srt'
        relative = str(target.relative_to(self.library))
        actions = VideoLibraryActions(self.engine, self.db)
        with self.assertRaises(ServiceError):delivery.destination(self.item, dict(job))
        with self.assertRaises(ServiceError):actions._path(relative, exists=False)
        with self.assertRaises(ServiceError):actions._link(str(source.relative_to(self.library)), relative)
        self.assertFalse(target.exists())
        self.assertEqual(list(destination.iterdir()), [])
        self.assertTrue(source.is_file())
