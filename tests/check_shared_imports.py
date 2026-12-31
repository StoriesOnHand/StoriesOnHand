"""Time ten seasons of fictional paired inventory and import references."""
from contextlib import closing
from pathlib import Path
import json
import sqlite3
import statistics
import tempfile
import time

from storiesonhand_web.availability import Availability


def main():
    item = dict(kind='tv', ref='tmdb:tv:9',
                seasonList=[dict(number=n, episodeCount=20) for n in range(1, 11)])
    with tempfile.TemporaryDirectory() as temp, closing(sqlite3.connect(':memory:')) as db:
        db.execute('CREATE TABLE request(catalog_id INTEGER)')
        inventory = {}
        jobs = []
        for season in range(1, 11):
            name = f'fixture{season}.mkv'
            (Path(temp) / name).write_bytes(b'fixture')
            for episode in range(1, 21):
                key = f's{season:02}e{episode:02}'
                if season % 2:
                    inventory[item['ref'] + ':' + key] = [name]
                else:
                    jobs.append((key, 'available', json.dumps(dict(root='library', files=[name]))))
        status = Availability(dict(engine=dict(existing_root=temp, library_root=temp),
                                   existing_inventory=inventory), db)
        status.native[9] = jobs
        times = []
        for _ in range(15):
            start = time.perf_counter()
            assert status.get(item, 9)['availability'] == 'available'
            times.append((time.perf_counter() - start) * 1000)
        (Path(temp) / 'fixture1.mkv').write_bytes(b'')
        (Path(temp) / 'fixture2.mkv').write_bytes(b'')
        assert len(status.video_units(item, 9)) == 160
        print('Median ms per lookup:', round(statistics.median(times), 2))


if __name__ == '__main__':
    main()
