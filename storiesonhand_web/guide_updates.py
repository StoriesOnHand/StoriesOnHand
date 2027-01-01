'''Opt-in upstream preset refresh. No profile or download mutations.'''
from contextlib import closing
from datetime import datetime, timezone
from io import BytesIO
import json
import re
import sqlite3
from threading import Thread
import time
from urllib.request import build_opener, HTTPRedirectHandler
from zipfile import ZipFile

from storiesonhand_core.library import Principal
from storiesonhand_core.profile_sizes import size_estimate
from . import guides


class Direct(HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


def fetch(url, limit):
    end = time.monotonic() + 90
    with build_opener(Direct()).open(url, timeout=12) as response:
        data = bytearray()
        while chunk := response.read(65536):
            data.extend(chunk)
            if len(data) > limit or time.monotonic() > end:
                raise ValueError('Guide download exceeded limits.')
        return data


def unpack(raw, rev, actor):
    root = f'Guides-{rev}/'
    files = {}
    total = 0
    with ZipFile(BytesIO(raw)) as archive:
        with archive.open(root+'LICENSE') as license_file:
            license_text = license_file.read(4096).decode()
        if not license_text.startswith('MIT License'):
            raise ValueError('Unrecognized guide license.')
        for entry in archive.infolist():
            path = entry.filename.removeprefix(root)
            if path == entry.filename or not re.fullmatch(
                    r'docs/json/(radarr|sonarr)/(quality-profiles|cf|cf-groups)/[^/]+\.json', path):
                continue
            total += entry.file_size
            if entry.file_size > 512000 or total > 10000000 or path in files:
                raise ValueError('Invalid guide archive.')
            value = json.loads(archive.read(entry))
            if not isinstance(value, dict):
                raise ValueError('Invalid guide entry.')
            files[path] = value
    data = dict(files=files, revision=rev, license='MIT', notice=license_text,
                retrieved=datetime.now(timezone.utc).date().isoformat())
    apps = set()
    for path, profile in guides.profiles(data)[1]:
        app = path.split('/')[2]
        size_estimate(profile, app)
        if not all(isinstance(profile[k], str) for k in ('name','cutoff')):
            raise ValueError('Invalid preset.')
        if not all(isinstance(i['name'], str) and 'allowed' in i for i in profile['items']):
            raise ValueError('Invalid quality.')
        guides.plan(actor, path, rev, data=data)
        apps.add(app)
    if apps != {'radarr','sonarr'}:
        raise ValueError('Incomplete guide catalog.')
    return data


def pull(current, actor):
    rev = json.loads(fetch('https://api.github.com/repos/TRaSH-Guides/Guides/commits/HEAD', 2000000))['sha']
    if not re.fullmatch('[0-9a-f]{40}', rev):
        raise ValueError('Invalid upstream revision.')
    if rev != current:
        return unpack(fetch('https://codeload.github.com/TRaSH-Guides/Guides/zip/'+rev, 64000000), rev, actor)


def read(db, key):
    row = db.execute('SELECT value FROM engine_setting WHERE key=?', (key,)).fetchone()
    return json.loads(row[0]) if row else {}


def save(db, key, obj):
    db.execute('INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value',
               (key, json.dumps(obj, allow_nan=False)))


def catalog(db):
    return read(db, 'guide-cache') or guides.snapshot()


def status(db):
    state = read(db, 'guide-update')
    return dict(interval=state.get('interval', 0), checked=state.get('checked'),
                nextCheck=state.get('next'), failed=state.get('failed', False),
                checking=state.get('lease', 0) > time.time() or (state.get('next') is not None and state['next'] <= time.time()))



def configure(db, actor, body):
    days = body.get('interval') if isinstance(body, dict) else None
    if type(days) is not int or days not in (0, 1, 7, 30) or type(body.get('check', False)) is not bool:
        raise ValueError('Choose a supported guide schedule.')
    with db:
        db.execute('BEGIN IMMEDIATE')
        state = read(db, 'guide-update')
        now = int(time.time())
        if body.get('check') and (state.get('lease', 0) > now or now < state.get('attempt', 0)+60):
            raise ValueError('Wait one minute before checking again.')
        due = max(now, state.get('attempt', 0)+60) if days or body.get('check') else None
        state.update(interval=days, owner=actor.id, next=due,
                     generation=state.get('generation', 0)+1)
        save(db, 'guide-update', state)


def tick(db):
    now = int(time.time())
    state = read(db, 'guide-update')
    if state.get('next') is None or state['next'] > now or state.get('lease', 0) > now:
        return
    with db:
        db.execute('BEGIN IMMEDIATE')
        if state != read(db, 'guide-update'):
            return
        state.update(lease=now+300, attempt=now)
        save(db, 'guide-update', state)
    try:
        candidate = pull(catalog(db)['revision'], Principal(state['owner'], is_admin=True))
        json.dumps(candidate, allow_nan=False)
        failed = False
    except Exception:
        candidate, failed = None, True
    with db:
        db.execute('BEGIN IMMEDIATE')
        latest = read(db, 'guide-update')
        if latest.get('lease') != state['lease']:
            return
        latest.pop('lease')
        if latest['generation'] == state['generation']:
            if candidate:
                save(db, 'guide-cache', candidate)
            finished = int(time.time())
            latest.update(checked=finished, failed=failed,
                          next=finished+86400*state['interval'] if state['interval'] else None)
        save(db, 'guide-update', latest)


def start(database):
    def worker():
        while True:
            try:
                with closing(sqlite3.connect(database.resolve().as_uri()+'?mode=rw', uri=True, timeout=10)) as db:
                    tick(db)
            except sqlite3.Error:
                pass
            time.sleep(30)
    Thread(target=worker, name='guide-refresh', daemon=True).start()
