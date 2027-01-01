"""Measure concurrent signed library paging against a refreshing fictional inventory."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from math import ceil
import os
from pathlib import Path
import secrets
import sqlite3
from statistics import median
from tempfile import TemporaryDirectory
from threading import Barrier
from time import perf_counter
from unittest.mock import Mock, patch

from owner_fixture import owner_proof
from storiesonhand_core.library import Library
from storiesonhand_web.app import create_app
from storiesonhand_web.inventory import LibraryInventory


def measure(root):
    origin = 'https://fictional.invalid'
    media = root / 'library'
    media.mkdir()
    manifest = root / 'inventory.json'
    config = dict(data_dir=str(root), public_url=origin, session_secret=secrets.token_urlsafe(40),
                  owner=dict(username='Fictional'), disable_background=True,
                  engine=dict(test_library=str(media), library_root=str(media)),
                  library_inventory=dict(manifest_file=str(manifest)))
    captured = []

    def capture(settings):
        captured.append(LibraryInventory(settings))
        return captured[-1]

    with patch('storiesonhand_web.app.LibraryInventory', capture):
        app = create_app(config, catalog=Mock())
    inventory, = captured
    try:
        records = []
        with closing(sqlite3.connect(root / 'gather.sqlite3')) as db, db:
            db.row_factory = sqlite3.Row
            library = Library(db)
            for i in range(1, 5001):
                item = dict(kind='movie', provider='tmdb', providerId=str(i),
                            title=f'Film {i:05}', ref=f'tmdb:movie:{i}')
                identity = library.catalog(kind='movie', provider='tmdb', provider_id=str(i),
                                           title=item['title'], metadata=item, commit=False)
                if i % 10 == 0:
                    db.execute("INSERT INTO blocked_title VALUES(?,?,'today')", (item['ref'], identity))
                sample = media / f'fixture-{i}.mkv'
                sample.write_bytes(b'fictional')
                records.append(dict(kind='movie', title=item['title'], refs=[item['ref']], paths=[str(sample)]))
        manifest.write_text(json.dumps(records))
        expected = [i for i in range(1, 5001) if i % 10]
        barrier = Barrier(5, timeout=90)

        def refresh():
            assert inventory.sync()
            with closing(inventory.connection()) as db:
                assert db.execute("SELECT ok,count FROM inventory_status WHERE source='manifest'").fetchone() == (1, 5000)

        def writer():
            intervals = []
            for _ in range(3):
                barrier.wait()
                start = perf_counter()
                refresh()
                intervals.append((start, perf_counter()))
            return intervals

        def reader(client):
            intervals = []
            cursor = None
            for page in range(1, 95):
                if page in (1, 32, 63):
                    barrier.wait()
                params = dict(view='available', per_page=48, page=page)
                if cursor:
                    params['cursor'] = cursor
                start = perf_counter()
                with client.get('/api/library', query_string=params, base_url=origin) as response:
                    assert response.status_code == 200, (page, response.status_code)
                    result = response.json
                intervals.append((start, perf_counter()))
                ids = [int(t['providerId']) for t in result['items']]
                assert ids == expected[48*(page-1):48*page], page
                cursor = result['nextCursor']
                assert bool(cursor) == result['hasMore'] == (page < 94)
            return intervals

        refresh()
        clients = [app.test_client() for _ in range(4)]
        for client in clients:
            with client.session_transaction(base_url=origin) as session:
                session.update(user_id=1, owner_session=owner_proof(config), csrf='fictional')
        def guarded(fn, *args):
            try:
                return fn(*args)
            except Exception:
                barrier.abort()
                raise

        with ThreadPoolExecutor(max_workers=5) as pool:
            readers = [pool.submit(guarded, reader, client) for client in clients]
            writes = pool.submit(guarded, writer)
            intervals = [pair for task in readers for pair in task.result()]
            scans = writes.result()
        overlap = sum(any(start < b and a < end for a, b in scans) for start, end in intervals)
        assert overlap
        with closing(inventory.connection()) as db:
            assert db.execute('PRAGMA integrity_check').fetchone() == ('ok',)
        times = sorted((end-start)*1000 for start, end in intervals)
        print(len(times), 'pages,', overlap, 'during refresh. Median, p95, max ms:',
              round(median(times)), round(times[ceil(.95*len(times))-1]), round(times[-1]))
        print('Refresh ms:', [round((b-a)*1000) for a, b in scans])
    finally:
        app.extensions['video_library_work'].executor.shutdown(wait=True)


if __name__ == '__main__':
    if not __debug__:
        raise RuntimeError('Assertions required')
    os.environ['STORIESONHAND_VIDEO_ONLY'] = '1'
    with TemporaryDirectory() as temp:
        measure(Path(temp))
