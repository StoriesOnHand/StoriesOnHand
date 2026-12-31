"""Compare direct page numbers and signed continuations in an isolated library.

Run from the repository root with PYTHONPATH=. and server dependencies installed.
The measured interval includes Flask response parsing but excludes fixture creation.
"""
from contextlib import closing
import os
from pathlib import Path
import secrets
import sqlite3
from statistics import median
from tempfile import TemporaryDirectory
from time import perf_counter
from unittest.mock import Mock

from owner_fixture import owner_proof
from storiesonhand_core.library import Library
from storiesonhand_web.app import create_app


def measure(root):
    origin = 'https://fictional.invalid'
    inventory = {f'tmdb:movie:{i}': ['sample.mkv'] for i in range(1, 5001)}
    config = dict(data_dir=str(root), public_url=origin, session_secret=secrets.token_urlsafe(40),
                  owner=dict(username='Fictional'), disable_background=True,
                  engine=dict(test_library=str(root), existing_root=str(root)), existing_inventory=inventory)
    (root / 'sample.mkv').write_bytes(b'fixture')
    app = create_app(config, catalog=Mock())
    try:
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
        client = app.test_client()
        with client.session_transaction(base_url=origin) as session:
            session.update(user_id=1, owner_session=owner_proof(config), csrf='fictional')
        expected = [i for i in range(1, 5001) if i % 10]
        cursor = None
        for page in range(1, 95):
            benchmark = page in (1, 10, 50)
            for use_cursor in ((False, True) if benchmark else (True,)):
                params = dict(view='available', per_page=48, page=page)
                if use_cursor and cursor:
                    params['cursor'] = cursor
                times = []
                for _ in range(3 if benchmark else 1):
                    start = perf_counter()
                    with client.get('/api/library', query_string=params, base_url=origin) as response:
                        assert response.status_code == 200
                        result = response.json
                    times.append(perf_counter() - start)
                    ids = [int(t['providerId']) for t in result['items']]
                    assert ids == expected[48 * (page - 1):48 * page]
                    assert bool(result['nextCursor']) == result['hasMore'] == (page < 94)
                if benchmark:
                    print(page, 'continue' if use_cursor else 'direct', round(median(times) * 1000), 'ms')
            cursor = result['nextCursor']
    finally:
        app.extensions['video_library_work'].executor.shutdown(wait=True)


if __name__ == '__main__':
    os.environ['STORIESONHAND_VIDEO_ONLY'] = '1'
    with TemporaryDirectory() as temp:
        measure(Path(temp))
