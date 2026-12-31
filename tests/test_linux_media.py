"""Linux release checks. All files and databases are temporary and synthetic."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

from storiesonhand_web.subtitles import Subtitles


@unittest.skipUnless(sys.platform.startswith('linux'), 'Linux release image required')
class LinuxMediaChecks(unittest.TestCase):
    def test_move_recovers_before_retry_on_second_volume(self):
        from test_bulk_library import PagedMoveTests, BulkMoveQueue, BulkMoves

        if not os.access('/dev/shm', os.W_OK):
            self.skipTest('Needs writable shared memory')
        fixture = PagedMoveTests()
        fixture.setUp()
        self.addCleanup(fixture.tearDown)
        with tempfile.TemporaryDirectory(dir='/dev/shm') as other:
            dest = Path(other)
            if fixture.source.stat().st_dev == dest.stat().st_dev:
                self.skipTest('Needs two distinct filesystems')
            fixture.config['engine'].update(
                library_root='/', import_mode='shared-library',
                library_write_roots=[str(fixture.source), str(dest)])
            fixture.destination_id = fixture._folder('Films on second volume', dest)
            expected = {}
            for i in range(250):
                title = fixture.source / f'Fixture {i:03} (2026)'
                title.mkdir()
                download = fixture.downloads / f'{i}.mkv'
                download.write_bytes(f'fictional media {i} '.encode() * 2048)
                movie = title / (title.name + '.mkv')
                os.link(download, movie)
                sidecar = movie.with_suffix('.en.srt')
                sidecar.write_bytes(f'fictional caption {i}'.encode())
                for file in (movie, sidecar):
                    expected[file.relative_to(fixture.source)] = file.read_bytes()

            db, moves = fixture.db, fixture.moves
            preview = fixture.preview()
            self.assertTrue(preview['writable'])
            self.assertFalse(preview['sameFilesystem'])
            self.assertEqual(preview['total'], 500)
            plan = preview['planId']
            moves.claim(db, fixture.actor, plan, 'Movies')
            moves._copy_all(db, moves._require_executing(db, plan))
            # Simulate process loss after copy but before committing the move.
            BulkMoves(fixture.setup, fixture.engine).recover(db)
            for name, data in expected.items():
                self.assertEqual((fixture.source / name).read_bytes(), data)
            self.assertFalse(any(p.is_file() for p in dest.rglob('*')))

            retry = fixture.preview()['planId']
            queue = BulkMoveQueue(moves)
            try:
                queue.enqueue(db, fixture.actor, dict(planId=retry, confirmation='Movies'))
            finally:
                queue.executor.shutdown(wait=True)
            result = db.execute('SELECT state,moved_files FROM library_bulk_move WHERE id=?',
                                (retry,)).fetchone()
            self.assertEqual(tuple(result), ('complete', 500))
            for name, data in expected.items():
                self.assertEqual((dest / name).read_bytes(), data)
                self.assertFalse((fixture.source / name).exists())
            for i in range(250):
                self.assertEqual((fixture.downloads / f'{i}.mkv').read_bytes(),
                                 f'fictional media {i} '.encode() * 2048)
            self.assertEqual(db.execute('PRAGMA quick_check').fetchone()[0], 'ok')

    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'Needs FFmpeg')
    def test_english_full_forced_and_sdh_are_independent(self):
        with tempfile.TemporaryDirectory() as folder:
            video = Path(folder) / 'Fixture.S01E02.mkv'
            args = ['ffmpeg', '-nostdin', '-v', 'error', '-f', 'lavfi',
                    '-i', 'color=blue:s=160x120:d=2']
            tracks = [('fra', 'default', '.fr.srt'), ('eng', '0', '.eng.srt'),
                      ('eng', 'forced', '.en.forced.srt'), ('eng', 'hearing_impaired', '.en.sdh.srt')]
            for i, (_, _, suffix) in enumerate(tracks):
                caption = video.with_suffix(suffix)
                caption.write_text(f'1\n00:00:00,000 --> 00:00:01,000\nExample {i}\n')
                args.extend(['-i', str(caption)])
            for i in range(5):
                args.extend(['-map', str(i)])
            for i, (lang, disposition, _) in enumerate(tracks):
                args.extend([f'-metadata:s:s:{i}', 'language=' + lang,
                             f'-disposition:s:{i}', disposition])
            subprocess.run(args + ['-c:v', 'mpeg4', '-c:s', 'srt', str(video)],
                           check=True, timeout=30)
            with video.open('rb') as stream:
                found = Subtitles.embedded(stream, video)
            self.assertEqual([(t['language'], t['forced'], t['hearingImpaired']) for t in found],
                             [('fr', False, False), ('en', False, False),
                              ('en', True, False), ('en', False, True)])
            policy = dict(language='en', forced=False, hearing='exclude')
            self.assertTrue(Subtitles.existing_sidecar(video, policy))
            video.with_suffix('.eng.srt').unlink()
            self.assertFalse(Subtitles.existing_sidecar(video, policy))
            self.assertTrue(Subtitles.existing_sidecar(video, dict(policy, forced=True)))
            self.assertTrue(Subtitles.existing_sidecar(video, dict(policy, hearing='any')))
