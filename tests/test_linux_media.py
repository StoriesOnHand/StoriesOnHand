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
    @unittest.skipUnless(shutil.which('ffmpeg') and shutil.which('ffprobe'), 'Needs FFmpeg')
    def test_reviewed_cross_season_library_delivery(self):
        from contextlib import closing
        import sqlite3
        from storiesonhand_core.acquisition import Jobs
        from storiesonhand_core.library import Library, Principal
        from storiesonhand_core.profiles import Profiles
        from storiesonhand_web.engine import Engine
        from storiesonhand_web.season_packs import SeasonPacks
        from storiesonhand_web.services import InvalidDownload

        for kind, specials, dual in (('tv', False, False), ('anime', False, False), ('tv', True, False), ('anime', False, True)):
            with self.subTest(kind=kind, specials=specials, dual=dual), tempfile.TemporaryDirectory() as directory, \
                    closing(sqlite3.connect(Path(directory)/'gather.sqlite3')) as db:
                root = Path(directory)
                folder = root/'downloads'/'pack'
                target = root/'library'/'video'/kind
                folder.mkdir(parents=True)
                target.mkdir(parents=True)
                lib = Library(db)
                jobs = Jobs(db)
                actor = Principal(1, is_admin=True)
                Profiles(db).save_folder(actor, name='Series', path=str(target), kind=kind)
                item = dict(kind=kind, title='Fictional Show', year=2026, provider='tmdb',
                            providerId='1', ref='tmdb:tv:1', destination='Series')
                cid = lib.catalog(kind=kind, provider='tmdb', provider_id='1', title=item['title'], metadata=item)
                request = lib.request(actor, cid)
                if specials:
                    from storiesonhand_core.seasons import SeasonRequests
                    SeasonRequests(db).merge(request,dict(mode='all',includeSpecials=True))
                manifest = []
                expected = {}
                for i in range(4):
                    s, n = i//2+(0 if specials else 1), i%2+1
                    row = dict(season=s, episode=n, runtime=24)
                    if specials:
                        name = f'Fictional.Show.S{s:02}E{n:02}.mkv'
                    elif kind == 'anime':
                        row.update(absolute=13+i, absoluteVerified=True)
                        name = f'{13+i:03}.mkv'
                        if dual:
                            row.update(scene=dict(season=s+3, episode=n+2), _numberingScheme='alternate')
                            name = f'Fictional.Show.S{s+3:02}E{n+2:02} [Episode {13+i:03}].mkv'
                    else:
                        row.update(scene=dict(season=s+3, episode=n+2), _numberingScheme='alternate')
                        name = f'Fictional.Show.S{s+3:02}E{n+2:02}.mkv'
                    manifest.append(row)
                    source = folder/name
                    subprocess.run(['ffmpeg', '-nostdin', '-loglevel', 'error', '-f', 'lavfi',
                                    '-i', 'color=blue:s=1280x720:r=1:d=35', '-f', 'lavfi', '-i', 'anullsrc',
                                    '-shortest', '-c:v', 'mpeg4', '-c:a', 'aac', '-metadata', f'title={name}',
                                    str(source)], check=True, timeout=30)
                    expected[source] = target/'Fictional Show (2026)'/f'Season {s:02}'/f'Fictional Show (2026) - S{s:02}E{n:02}.mkv'
                parent = jobs.enqueue(request, cid, dict(key='season-pack:0-1' if specials else 'season-pack:1-2',
                                                        season=manifest[0]['season'], _pack=manifest,
                                                        _packSeasons=[0,1] if specials else [1,2], _anime=kind=='anime'))
                jobs.update(parent, state='importing')
                label = 'Episodes.13-16' if kind=='anime' else 'S04E03-E04 + S05E03-E04'
                if dual:
                    label = 'S04E03-E04 + S05E03-E04 [Episodes 013-016]'
                if specials:
                    label = 'S00E01-E02 + S01E01-E02'
                jobs.releases(parent, [dict(provider='fixture', guid='fixture-pack', protocol='usenet',
                                            title=f'Fictional.Show.{label}.720p.WEB-DL', size=2**30)])
                rid = db.execute('SELECT id FROM acquisition_release WHERE job_id=?',(parent,)).fetchone()[0]
                jobs.update(parent, selected_release=rid)
                for row in manifest:
                    jobs.enqueue(request, cid, dict(row, key='s%02de%02d'%(row['season'],row['episode'])))
                engine = Engine(dict(data_dir=directory, engine=dict(
                    downloads_root=str(root/'downloads'), import_mode='shared-library',
                    library_root=str(root/'library'), library_write_roots=[str(target)], minimum_free_gb=0)), None)
                job = db.execute('SELECT * FROM acquisition_job WHERE id=?',(parent,)).fetchone()
                packs = SeasonPacks(engine)
                if specials:
                    wrong = (folder/'Fictional.Show.S00E01.mkv').rename(folder/'Fictional.Show.S01E03.mkv')
                    with self.assertRaises(InvalidDownload):
                        packs.import_pack(db, job, '/data/downloads/pack', item)
                    self.assertFalse(list(target.rglob('*.mkv')))
                    wrong.rename(folder/'Fictional.Show.S00E01.mkv')
                elif dual:
                    source = folder/'Fictional.Show.S05E04 [Episode 016].mkv'
                    wrong = source.rename(folder/'Fictional.Show.S05E04 [Episode 013].mkv')
                    with self.assertRaises(InvalidDownload):
                        packs.import_pack(db, job, '/data/downloads/pack', item)
                    self.assertFalse(list(target.rglob('*.mkv')))
                    wrong.rename(source)
                elif kind=='anime':
                    wrong = (folder/'016.mkv').rename(folder/'S02E02 [Episode 013].mkv')
                    with self.assertRaises(InvalidDownload):
                        packs.import_pack(db, job, '/data/downloads/pack', item)
                    self.assertFalse(list(target.rglob('*.mkv')))
                    wrong.rename(folder/'016.mkv')
                else:
                    source = folder/'Fictional.Show.S05E04.mkv'
                    for label in ('S05E04 [Episode 03]', 'Season 04 S05E04', 'S00E01'):
                        wrong = source.rename(folder/(label+'.mkv'))
                        with self.assertRaises(InvalidDownload):
                            packs.import_pack(db, job, '/data/downloads/pack', item)
                        self.assertFalse(list(target.rglob('*.mkv')))
                        wrong.rename(source)
                    extra = folder/'Fictional.Show.S00E01.mkv'
                    os.link(source, extra)
                    with self.assertRaises(InvalidDownload):
                        packs.import_pack(db, job, '/data/downloads/pack', item)
                    self.assertFalse(list(target.rglob('*.mkv')))
                    extra.unlink()
                packs.import_pack(db, job, '/data/downloads/pack', item)
                self.assertEqual(jobs.summary(request)['ready'], 4)
                self.assertEqual(set(target.rglob('*.mkv')), set(expected.values()))
                for src, dest in expected.items():
                    self.assertEqual(src.read_bytes(), dest.read_bytes())

    def test_process_exit_after_recovery_commit_on_second_volume(self):
        import json
        from test_bulk_library import PagedMoveTests, BulkMoves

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
            fixture.destination_id = fixture._folder('Second volume', dest)
            download = fixture.downloads / 'fictional.mkv'
            download.write_bytes(b'fictional video')
            os.link(download, fixture.source / download.name)
            db, moves = fixture.db, fixture.moves
            key = fixture.preview()['planId']
            moves.claim(db, fixture.actor, key, 'Movies')
            plan = moves._require_executing(db, key)
            moves._copy_all(db, plan)
            moves._unlink_sources(db, plan)
            _, target, staging = moves._locations(plan, moves._file_rows(db, key)[0])
            # Stop a separate worker after its remap commits, before staging cleanup.
            worker = '''
import json, os, sys
from storiesonhand_web.bulk_library import BulkMoves
from storiesonhand_web.library_setup import LibrarySetup
moves = BulkMoves(LibrarySetup(json.load(sys.stdin)))
moves._clear_temps = lambda db, plan: os._exit(73)
moves.recover(moves.connect())
'''
            child = subprocess.run([sys.executable, '-B', '-c', worker],
                                   input=json.dumps(fixture.config), text=True, timeout=30)
            self.assertEqual(child.returncode, 73)
            self.assertEqual(moves._plan(db, key)['state'], 'recovered')
            self.assertTrue(target.samefile(staging))
            for _ in range(2):
                BulkMoves(fixture.setup, fixture.engine).recover(db)
                self.assertFalse(staging.exists())
                self.assertEqual(target.read_bytes(), b'fictional video')
                self.assertEqual(download.read_bytes(), b'fictional video')
                self.assertEqual(moves._plan(db, key)['moved_files'], 1)
                self.assertEqual(db.execute('PRAGMA integrity_check').fetchone()[0], 'ok')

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
