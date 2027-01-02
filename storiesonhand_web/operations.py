"""Library operations Radarr/Sonarr users expect: Wanted, Cutoff Unmet, Calendar and backups.

Everything here reads the native engine's own state. Searches are triggered by
re-queueing existing jobs, so identity, quality, language and approval rules
stay exactly the same as for any other acquisition.
"""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from datetime import date, datetime, timedelta, timezone
from pathlib import Path, PurePosixPath
import json
import os
import re
import sqlite3
import tarfile
import tempfile
import threading
import time

from flask import jsonify, request, send_file

from storiesonhand_core.acquisition import Jobs, assess, now
from storiesonhand_core.content_policy import ContentPolicies
from storiesonhand_core.privileges import active
from storiesonhand_core.privileges import allows as privilege

# Jobs that still need a copy. 'monitoring' (waiting for future episodes) and
# 'expanded' (a parent that only schedules children) are not missing.
MISSING = ('waiting', 'failed', 'blocked', 'manual', 'paused', 'queued', 'searching', 'retrying')
SEARCHABLE = ('waiting', 'failed', 'blocked', 'paused')
MANUAL_IMPORT_MESSAGE = 'Manual import in progress'
REVIEWED_IMPORT_MESSAGE = 'Reviewed staging import in progress'
IMPORT_IN_PROGRESS = (MANUAL_IMPORT_MESSAGE, REVIEWED_IMPORT_MESSAGE)
UNIT = re.compile(r's(\d{2,})e(\d{2,})')


def unit_label(unit_key):
    match = UNIT.fullmatch(unit_key or '')
    if match:return f'S{int(match[1]):02}E{int(match[2]):02}'
    if (unit_key or '').startswith('chapter:'):return 'Chapter ' + unit_key.split(':', 1)[1]
    return None


def visible(db, principal, metadata):
    """Local, fail-closed visibility, including policies changed since requesting."""
    if not active(db, principal):return False
    item = json.loads(metadata) if isinstance(metadata, str) else metadata
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() and db.execute(
            'SELECT 1 FROM blocked_title WHERE ref=?', (item.get('ref'),)).fetchone():return False
    policies = ContentPolicies(db)
    return policies.permits(policies.get(principal.id), item)


class Wanted:
    def __init__(self, engine):
        self.engine = engine

    def set_removed(self, db, principal, ids, tab, removed):
        if (tab not in ('missing','cutoff') or type(removed) is not bool or
                not isinstance(ids,list) or not 1<=len(ids)<=500 or
                any(type(i) is not int or not 0<i<2**63 for i in ids) or len(set(ids))!=len(ids)):
            raise ValueError('Choose between 1 and 500 distinct items from one tab.')
        with db:
            db.execute('BEGIN IMMEDIATE')
            if not all(privilege(db, principal, p) for p in ('requests.manage','requests.view')):
                raise PermissionError('Managing household requests is required.')
            marks=','.join('?' for _ in ids)
            selected=db.execute(f'''SELECT j.id,j.state,c.metadata FROM acquisition_job j
                JOIN catalog c ON c.id=j.catalog_id WHERE j.id IN ({marks})
                AND j.detached=0 AND j.unit_key NOT LIKE 'season-pack:%' ''',ids).fetchall()
            states=MISSING if tab=='missing' else ('available',)
            if len(selected)!=len(ids) or any((removed and row['state'] not in states) or not visible(db,principal,row['metadata']) for row in selected):
                raise ValueError('Your selection has changed. Refresh Wanted and try again.')
            keys=[(f'wanted-removed:{tab}:{i}',) for i in ids]
            if removed:
                db.executemany("INSERT OR IGNORE INTO engine_setting(key,value) VALUES(?,'true')",keys)
            else:
                db.executemany("DELETE FROM engine_setting WHERE key=?",keys)
        return len(ids)

    def held(self, db, principal, tab, page, size, kind):
        # A file may arrive while an item is held. Keep Restore available
        # even when the job no longer matches its original list.
        items=[]
        total=0
        start=(page-1)*size
        for row in db.execute('''SELECT j.*,c.title,c.kind,c.metadata FROM acquisition_job j
                JOIN catalog c ON c.id=j.catalog_id JOIN engine_setting h ON h.key=?||j.id
                WHERE j.detached=0 ORDER BY j.updated DESC,j.id DESC''',(f'wanted-removed:{tab}:',)):
            if (kind and row['kind']!=kind) or not visible(db,principal,row['metadata']):continue
            if start<=total<start+size:
                items.append(dict(self.row(row),message='Automatic searches paused until restored.',state='removed'))
            total+=1
        return dict(items=items,total=total,page=page,perPage=size,hasMore=start+size<total)

    def missing(self, db, principal, page=1, size=50, kind=None, *, removed=False):
        if removed:return self.held(db,principal,'missing',page,size,kind)
        where = "j.detached=0 AND j.state IN (%s) AND j.unit_key NOT LIKE 'season-pack:%%'" % ','.join('?' * len(MISSING))
        where += " AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id))"
        params = [*MISSING]
        if kind:where += ' AND c.kind=?';params.append(kind)
        rows = db.execute("""SELECT j.id,j.catalog_id,j.unit_key,j.state,j.message,j.updated,c.title,c.kind,c.metadata
            FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE """ + where + ' ORDER BY j.updated DESC,j.id DESC', params)
        # Filter before counting and paging; hidden titles must not affect totals.
        items, total = [], 0
        start = (page - 1) * size
        for row in rows:
            if not visible(db, principal, row['metadata']):continue
            if start <= total < start + size:items.append(self.row(row))
            total += 1
        return {'items': items, 'total': total, 'page': page, 'perPage': size, 'hasMore': start + size < total}

    def cutoff(self, db, principal, page=1, size=50, kind=None, catalog_id=None, *, removed=False):
        """Available copies the active profile would still upgrade (same rule the upgrade worker uses)."""
        from storiesonhand_core.quality_policy import baseline, can_improve
        from storiesonhand_core.profiles import Profiles
        if removed:return self.held(db,principal,'cutoff',page,size,kind)
        # Schema and defaults are installed at startup. Never promote an open
        # cutoff cursor to a writer while another connection imports a file.
        reader = Profiles(db, initialize=False)
        rows = db.execute('''SELECT j.*,c.title,c.kind,c.metadata,r.payload FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
            JOIN acquisition_release r ON r.id=j.selected_release AND r.job_id=j.id
            WHERE j.detached=0 AND j.state='available'
            AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN ('wanted-removed:missing:'||j.id,'wanted-removed:cutoff:'||j.id))
            AND c.kind IN ('movie','tv','anime')''' + (' AND c.kind=?' if kind else '') +
                          (' AND j.catalog_id=?' if catalog_id is not None else '') +
                          ' ORDER BY j.updated DESC,j.id DESC',
                          ((kind,) if kind else ()) + ((catalog_id,) if catalog_id is not None else ()))
        result = []
        total = 0
        start = (page - 1) * size
        for row in rows:
            try:
                imported = json.loads(row['imported'] or '{}')
                if not isinstance(imported,dict) or imported.get('existing') or not imported.get('files'):continue
                if not visible(db, principal, row['metadata']):continue
                item = self.engine.with_profile(db, self.engine.item(db, row), profile_reader=reader)
                definition = item.get('_quality', {})
                current = baseline(definition, assess(json.loads(row['payload']), item, json.loads(row['unit'])))
                if not can_improve(definition, current):continue
                total += 1
                if not start < total <= start + size:continue
                entry = self.row(row)
                entry.update(currentQuality=current.get('quality') or (f"{current['resolution']}p" if current.get('resolution') else None),
                             customFormatScore=current.get('customFormatScore', 0),
                             cutoff=definition.get('profile', {}).get('cutoff'), cutoffFormatScore=definition.get('profile', {}).get('cutoffFormatScore'))
                result.append(entry)
            except (ValueError, TypeError, KeyError):
                continue  # a profile that cannot be evaluated is not guessed as "unmet"
        return {'items': result, 'total': total, 'page': page, 'perPage': size, 'hasMore': start + size < total}

    @staticmethod
    def row(row):
        metadata = json.loads(row['metadata'])
        return {'jobId': row['id'], 'catalogId': row['catalog_id'], 'title': row['title'], 'kind': row['kind'], 'cover': metadata.get('cover'),
                'year': metadata.get('year'), 'unit': unit_label(row['unit_key']), 'state': row['state'], 'message': row['message'], 'updated': row['updated']}

    def search(self, db, principal, job_ids=None, kind=None):
        """Queue a fresh search for missing jobs (all, or the selected ones). Manual holds are kept."""
        params = [*SEARCHABLE];where = "detached=0 AND client_id IS NULL AND state IN (%s) AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN ('wanted-removed:missing:'||acquisition_job.id,'wanted-removed:cutoff:'||acquisition_job.id))" % ','.join('?' * len(SEARCHABLE))
        if job_ids is not None:
            if not job_ids:return 0
            where += ' AND id IN (%s)' % ','.join('?' * len(job_ids));params += job_ids
        if kind:where += ' AND catalog_id IN (SELECT id FROM catalog WHERE kind=?)';params.append(kind)
        with db:
            db.execute('BEGIN IMMEDIATE')
            if not privilege(db, principal, 'requests.manage'):raise PermissionError('This permission is required.')
            rows = db.execute('SELECT * FROM acquisition_job WHERE ' + where, params).fetchall()
            selected = [row['id'] for row in rows if visible(db, principal, self.engine.item(db, row))]
            changed = 0
            for identity in selected:
                changed += db.execute("UPDATE acquisition_job SET state='queued',message='Search requested from Wanted',updated=? WHERE id=? AND client_id IS NULL",
                                      (now(), identity)).rowcount
        self.engine.wake.set()
        return changed

    def search_upgrades(self, db, principal, job_ids):
        if not job_ids:return 0
        marks = ','.join('?' * len(job_ids))
        with db:
            db.execute('BEGIN IMMEDIATE')
            if not privilege(db, principal, 'requests.manage'):raise PermissionError('This permission is required.')
            rows = db.execute(f"SELECT * FROM acquisition_job WHERE id IN ({marks}) AND detached=0 AND state='available' AND NOT EXISTS(SELECT 1 FROM engine_setting WHERE key IN ('wanted-removed:missing:'||acquisition_job.id,'wanted-removed:cutoff:'||acquisition_job.id))", job_ids).fetchall()
            selected = [row['id'] for row in rows if visible(db, principal, self.engine.item(db, row))]
            from .upgrades import UpgradeMonitor
            UpgradeMonitor.request_checks(db,principal,selected)
            for identity in selected:
                db.execute('INSERT INTO acquisition_upgrade(job_id,next_check) VALUES(?,0) ON CONFLICT(job_id) DO UPDATE SET next_check=0', (identity,))
        self.engine.wake.set()
        return len(selected)


class Calendar:
    """Upcoming and recent episodes and movie releases for requested titles (TMDB metadata)."""

    PAGE_SIZE = 200

    def __init__(self, catalogs):
        self.catalogs = catalogs

    def tmdb(self, key, path):
        if not hasattr(self.catalogs, 'tmdb'):return {}
        try:return self.catalogs.cached(('calendar', key, path), lambda: self.catalogs.tmdb(path), ttl=21600) or {}
        except Exception:return {}  # one unavailable title must not hide the rest of the calendar

    def entries(self, db, principal, owner_id, start, days, *, page=1, paging=None):
        end = start + timedelta(days=days)
        scope = '' if owner_id is None else ' AND r.owner_id=?'
        titles = db.execute('''SELECT DISTINCT c.id,c.kind,c.provider_id,c.title,c.metadata FROM request r JOIN catalog c ON c.id=r.catalog_id
            WHERE c.provider IN ('tmdb','cinemeta') AND c.kind IN ('movie','tv','anime')''' + scope + ' ORDER BY c.id DESC',
                            () if owner_id is None else (owner_id,)).fetchall()
        titles = [row for row in titles if visible(db, principal, row['metadata'])]
        # Paginate only after applying visibility. Each batch bounds provider lookups.
        offset = (page - 1) * self.PAGE_SIZE
        if paging is not None:
            paging.update(page=page, hasMore=len(titles) > offset + self.PAGE_SIZE)
        titles = titles[offset:offset + self.PAGE_SIZE]
        # Readiness belongs to subscribed request variants/languages, not every
        # copy of the same catalog title in another account's queue.
        available = {(row[0], row[1]) for row in db.execute("""SELECT DISTINCT j.catalog_id,j.unit_key
            FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id JOIN request r ON r.id=s.request_id
            WHERE j.detached=0 AND j.state='available'""" + scope, () if owner_id is None else (owner_id,))}

        def collect(row):
            metadata = json.loads(row['metadata']);found = []
            base = {'catalogId': row['id'], 'title': row['title'], 'kind': row['kind'], 'cover': metadata.get('cover')}
            if metadata.get('provider')=='cinemeta':
                from .keyless import fetch
                kind='movie' if row['kind']=='movie' else 'series'
                if not re.fullmatch(r'tt[0-9]{6,12}',row['provider_id']):return []
                try:
                    data=self.catalogs.cached(('airings',kind,row['provider_id']),lambda:fetch('meta/'+kind+'/'+row['provider_id']).get('meta',{}),ttl=21600)
                except Exception:return []
                for v in ([data] if kind=='movie' else data.get('videos') or []):
                    when=str(v.get('released') or v.get('firstAired') or '')[:10]
                    if start.isoformat()<=when<end.isoformat():
                        found.append(dict(base,date=when,season=v.get('season'),episode=v.get('episode'),
                                          episodeTitle=v.get('name') if kind!='movie' else None,
                                          status='upcoming' if when>date.today().isoformat() else 'released'))
                return found
            if row['kind'] == 'movie':
                data = self.tmdb(row['provider_id'], 'movie/' + row['provider_id'])
                when = data.get('release_date')
                if when and start.isoformat() <= when < end.isoformat():
                    found.append(dict(base, date=when, label='Release', status='downloaded' if (row['id'], 'title') in available else 'released' if when <= date.today().isoformat() else 'upcoming'))
                return found
            show = self.tmdb(row['provider_id'], 'tv/' + row['provider_id'])
            seasons = {episode.get('season_number') for episode in (show.get('last_episode_to_air') or {}, show.get('next_episode_to_air') or {}) if type(episode.get('season_number')) is int}
            for number in sorted(seasons):
                season = self.tmdb(row['provider_id'], f"tv/{row['provider_id']}/season/{number}")
                for episode in season.get('episodes', []):
                    when = episode.get('air_date')
                    if not when or not start.isoformat() <= when < end.isoformat():continue
                    key = f"s{int(episode.get('season_number', number)):02}e{int(episode.get('episode_number', 0)):02}"
                    found.append(dict(base, date=when, label=unit_label(key), episodeTitle=episode.get('name'),
                                      status='downloaded' if (row['id'], key) in available else 'missing' if when <= date.today().isoformat() else 'upcoming'))
            return found

        with ThreadPoolExecutor(max_workers=4) as pool:
            items = [entry for group in pool.map(collect, titles) for entry in group]
        if owner_id is None and not privilege(db, principal, 'requests.view'):raise PermissionError('This permission is required.')
        current = {row['id'] for row in titles if visible(db, principal, row['metadata'])}
        return sorted((entry for entry in items if entry['catalogId'] in current), key=lambda entry: (entry['date'], entry['title'], entry.get('label') or ''))


SUPPORTED = {'.mkv', '.mp4', '.m4v', '.avi', '.epub', '.pdf', '.cbz', '.m4b', '.mp3', '.flac'}


class ManualImport:
    """Import a file an operator placed in the downloads folder into a missing item.

    The target is an existing job from Wanted, so the file is checked against
    that title with the engine's normal identity, media, language and space
    rules, and published with the same copy-and-verify path as a download.
    """

    def __init__(self, engine):
        self.engine = engine

    def resolve(self, relative, mount='downloads'):
        from .download_paths import manual_source_mounts
        mounts=manual_source_mounts(self.engine.config)
        if not isinstance(mount,str) or mount not in mounts:
            raise ValueError('Choose a mounted import source.')
        if not isinstance(relative,str) or len(relative)>1000 or '\0' in relative:
            raise ValueError('Choose a file or folder in this import source.')
        prefix=Path(relative.lstrip('/'))
        if prefix.is_absolute() or any(part.startswith('.') for part in prefix.parts):
            raise ValueError('Choose a visible entry inside the import source.')
        root=mounts[mount]
        path=root
        for part in prefix.parts:
            path=path/part
            if path.is_symlink():raise ValueError('Linked entries cannot be imported.')
        if not path.resolve().is_relative_to(root) or not path.exists():
            raise ValueError('Choose an entry inside the mounted import source.')
        return root,path

    def browse(self, relative='', mount='downloads', page=1):
        from .download_paths import manual_source_mounts
        if type(page) is not int or page<1:raise ValueError('Choose a positive folder page.')
        root,folder=self.resolve(relative,mount)
        if not folder.is_dir():raise ValueError('Choose a folder.')
        # Sort all visible names consistently, fetching sizes only for this page.
        names=[]
        with os.scandir(folder) as children:
            for child in children:
                if child.name.startswith('.') or child.is_symlink():continue
                directory=child.is_dir(follow_symlinks=False)
                if directory or (Path(child.name).suffix.lower() in SUPPORTED and child.is_file(follow_symlinks=False)):
                    names.append((not directory,child.name))
        names.sort(key=lambda pair:(pair[0],pair[1].casefold(),pair[1]))
        total=len(names);pages=max(1,(total+499)//500);page=min(page,pages)
        entries=[]
        for file,name in names[(page-1)*500:page*500]:
            child=folder/name
            entry=dict(name=name,path=str(child.relative_to(root)),type='file' if file else 'folder')
            try:
                if child.is_symlink():continue
                if file:entry['size']=child.stat(follow_symlinks=False).st_size
            except FileNotFoundError:continue
            entries.append(entry)
        parent=None if folder==root else str(folder.parent.relative_to(root))
        return {'path':'' if folder==root else str(folder.relative_to(root)), 'parent':parent, 'items':entries,
                'page':page,'totalPages':pages,'total':total,
                'mount':mount,'mounts':list(manual_source_mounts(self.engine.config))}

    @staticmethod
    def administrator(db, principal):
        user = db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?', (principal.id,)).fetchone()
        if not user or not user[0] or user[1] or user[2] is not None:
            raise PermissionError('Only active administrators can import files.')

    def run(self, db, principal, relative, job_id, mount='downloads', *, review=None):
        from .services import ServiceError, InvalidDownload
        from .engine import JobChanged
        from .library_delivery import LibraryDelivery
        from .public_imports import PublicImports, import_state_signature
        root, path = self.resolve(relative,mount)
        if path.is_symlink() or (path.is_file() and path.suffix.lower() not in SUPPORTED):raise ValueError('Choose a supported media file or folder.')
        jobs = Jobs(db)
        # Reserve only an idle job. A client identity may represent an active,
        # completed, or ambiguous submission and must never be imported around.
        with self.engine.lock:
            self.administrator(db, principal)
            initial = db.execute('SELECT * FROM acquisition_job WHERE id=? AND detached=0', (job_id,)).fetchone()
            if not initial:raise ValueError('Choose an existing Wanted item.')
            # Profile constructors may initialize defaults and commit. Complete
            # that work before entering the reservation transaction.
            initial_signature = import_state_signature(self.engine, db, initial['catalog_id'])
            item = self.engine.with_profile(db, self.engine.item(db, initial))
        with self.engine.lock, db:
            db.execute('BEGIN IMMEDIATE')
            self.administrator(db, principal)
            job = self.engine.current_job(db, initial, item, states=(initial['state'],), require_enabled=False)
            if not job or job['state'] not in MISSING or job['client_id'] is not None or job['state'] in ('queued', 'searching', 'retrying'):
                raise ValueError('Choose an idle item from Wanted without a download client job.')
            if review is not None:
                from .manual_match import job_fingerprint
                if self.engine.video_operation_busy(db,job['catalog_id']):
                    raise ValueError('A library file operation is still running for this title.')
                if job_fingerprint(job)!=review['job'] or initial_signature.hex()!=review['routing']:
                    raise ValueError('The wanted item or naming settings changed. Preview this import again.')
            if job['state'] == 'manual' and job['message'] in IMPORT_IN_PROGRESS:raise ValueError('This item is already being imported.')
            from .season_packs import covers_active_pack
            if covers_active_pack(db,job):raise ValueError('A season pack is managing this episode. Finish or cancel its work before importing manually.')
            if initial_signature != import_state_signature(self.engine, db, job['catalog_id']):raise ValueError('Import settings changed. Choose the item again.')
            if not visible(db, principal, item) or not self.engine.permitted(db, job, item, local_only=True):raise PermissionError('This request no longer permits importing.')
            if job['unit_key'] == 'title' and db.execute("""SELECT 1 FROM acquisition_job WHERE catalog_id=? AND unit_key<>'title'
                    AND scope_key=? AND language_key=? AND detached=0""", (job['catalog_id'], job['scope_key'], job['language_key'])).fetchone():
                raise ValueError('Choose the specific episode or chapter from Wanted.')
            if item.get('provider') == 'free-source' and not PublicImports(self.engine).consent(db, job, item):
                raise PermissionError('This edition no longer has current source consent.')
            signature = import_state_signature(self.engine, db, job['catalog_id'])
            previous = {'state': job['state'], 'message': job['message']}
            marker=MANUAL_IMPORT_MESSAGE
            if review is not None:
                from .manual_match import claim
                claim(db,principal,review,job['id'])
                marker=REVIEWED_IMPORT_MESSAGE
            db.execute("UPDATE acquisition_job SET state='manual',message=?,updated=? WHERE id=?", (marker,now(),job['id']))
            snapshot = dict(db.execute('SELECT * FROM acquisition_job WHERE id=?', (job['id'],)).fetchone())

        def current():
            self.administrator(db, principal)
            row = self.engine.current_job(db, snapshot, item, states=('manual',), require_enabled=False)
            if not row or any(row[key] != snapshot[key] for key in ('state', 'message', 'updated')):return False
            if review is not None and self.engine.video_operation_busy(db,row['catalog_id']):return False
            if not visible(db, principal, item) or signature != import_state_signature(self.engine, db, snapshot['catalog_id']):return False
            return item.get('provider') != 'free-source' or PublicImports(self.engine).consent(db, row, item)

        def cancelled():
            try:return self.engine.stop.is_set() or not current()
            except PermissionError:return True

        @contextmanager
        def guard():
            with self.engine.publication_guard(db, snapshot, item, states=('manual',), require_enabled=False):
                if self.engine.stop.is_set() or not current():raise JobChanged('This import or its permissions changed. The source was kept.')
                yield

        try:
            source_options={'local_mount':mount} if mount!='downloads' else {}
            if review is not None:
                source_options['review_digest']=review['digest']
                source_options['filename_preset']=review.get('filenamePreset','')
            files = self.engine.import_files(snapshot,None,item,local_source=path,cancelled=cancelled,
                                             publication_guard=guard,**source_options)
            with guard():
                shared = LibraryDelivery(self.engine.config).enabled
                db.execute("""UPDATE acquisition_job SET state='available',progress=100,message=?,imported=?,updated=? WHERE id=?""",
                           ('Imported manually; the source file was kept.', json.dumps({'existing': False, 'root': 'library' if shared else 'test', 'files': files}), now(), snapshot['id']))
                from storiesonhand_core.notifications import job_event
                job_event(db, snapshot['id'], 'available')
                if review is not None:
                    from .manual_match import complete
                    complete(db,review)
            return files
        except Exception as error:
            # Roll back only our exact reservation while it remains authorized.
            # Never restore a detached/canceled/reconfigured or otherwise newer job.
            try:
                with guard():
                    db.execute('UPDATE acquisition_job SET state=?,message=?,updated=? WHERE id=?',
                               (previous['state'], previous['message'], now(), snapshot['id']))
            except (ServiceError, PermissionError):pass
            if isinstance(error, (InvalidDownload, ServiceError, ValueError)):
                raise ServiceError(str(error) or 'The file did not pass validation for this title.') from None
            raise


LIST_IDENTIFIERS = {'tmdb': re.compile(r'\d{1,10}'), 'trakt': re.compile(r'[A-Za-z0-9_-]{1,64}/(?:watchlist|[A-Za-z0-9_-]{1,100})'),
                    'imdb': re.compile(r'(?:ls|ur)\d{6,12}'), 'hardcover': re.compile(r'[1-9]\d{0,8}')}
LIST_SCHEMA = """CREATE TABLE IF NOT EXISTS import_list(id INTEGER PRIMARY KEY,source TEXT NOT NULL,identifier TEXT NOT NULL,name TEXT NOT NULL,
  kind TEXT NOT NULL DEFAULT 'both',owner_id INTEGER NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,last_sync REAL,last_result TEXT,UNIQUE(source,identifier))"""


class ImportLists:
    """External lists become ordinary requests with normal quotas, approvals and deduplication."""

    def __init__(self, config, catalogs, engine):
        self.config, self.catalogs, self.engine = config, catalogs, engine
        self.lock = threading.Lock(); self.thread = None
        self.queue_lock = threading.Lock(); self.pending = set(); self.wake = threading.Event()

    @staticmethod
    def get(url, headers=None, maximum=4 * 1024 ** 2):
        import requests
        try:
            with requests.get(url, headers={'User-Agent': 'Stories on Hand/0.1', **(headers or {})}, timeout=(3, 15), stream=True, allow_redirects=False) as response:
                if response.status_code != 200:raise ValueError(f'The list service answered {response.status_code}. Check the list is public.')
                content = bytearray(); deadline = time.monotonic() + 30
                for chunk in response.iter_content(65536):
                    if time.monotonic() >= deadline:raise ValueError('The list service took too long. Try again later.')
                    content.extend(chunk)
                    if len(content) > maximum:raise ValueError('The list is too large to import.')
                return bytes(content)
        except requests.RequestException:raise ValueError('The list service did not respond.') from None

    def entries(self, db, row, *, deadline=None):
        """Return [(media, tmdb_id)] for a list. Only fixed service hosts are contacted."""
        source, identifier = row['source'], row['identifier']
        deadline = deadline if deadline is not None else time.monotonic() + 120
        def checkpoint():
            if self.engine.stop.is_set() or time.monotonic() >= deadline:raise ValueError('List sync stopped at its time limit. Retry to continue.')
        if source == 'hardcover':
            from .books import Books
            from .catalog import CatalogUnavailable
            books=Books(self.config,self.catalogs)
            found={}
            query="""query($id:Int!,$offset:Int!){
              lists(where:{id:{_eq:$id}}){
                id list_books(limit:50,offset:$offset,order_by:{id:asc}){book_id}
              }
            }"""
            try:
                for offset in range(0,500,50):
                    checkpoint()
                    listed=books.api.hardcover(query,{'id':int(identifier),'offset':offset}).get('lists')
                    if not isinstance(listed,list) or len(listed)!=1 or listed[0].get('id')!=int(identifier):
                        raise ValueError('Hardcover did not return this list. Check the numeric ID and API key access.')
                    rows=listed[0].get('list_books')
                    if not isinstance(rows,list) or len(rows)>50:
                        raise ValueError('Hardcover returned an invalid list page.')
                    for row in rows:
                        book=row.get('book_id') if isinstance(row,dict) else None
                        if type(book) is int and book>0:found.setdefault(book,None)
                    if len(rows)<50:break
            except CatalogUnavailable:
                raise ValueError('The Hardcover list could not be read. Check the Hardcover connection.') from None
            return [('book',book) for book in found]
        if source == 'tmdb':
            if not hasattr(self.catalogs, 'tmdb'):return []
            found = []
            # Stop at 500 records or 25 pages even if upstream repeats or
            # advertises an unreasonable page count.
            for page in range(1, 26):
                checkpoint()
                data = self.catalogs.tmdb('list/' + identifier, page=page) or {}
                if not isinstance(data, dict):raise ValueError('The list service returned invalid data.')
                items = data.get('items') or []
                if not isinstance(items, list):raise ValueError('The list service returned invalid items.')
                found.extend((item.get('media_type'), item.get('id')) for item in items[:500 - len(found)] if isinstance(item, dict))
                pages = data.get('total_pages', 1)
                if len(found) >= 500 or not items or type(pages) is not int or page >= pages:break
            return found
        if source == 'trakt':
            setting = db.execute("SELECT value FROM engine_setting WHERE key='trakt-client-id'").fetchone()
            if not setting:raise ValueError('Add a Trakt client ID under Import lists first.')
            user, slug = identifier.split('/')
            path = f'users/{user}/watchlist' if slug == 'watchlist' else f'users/{user}/lists/{slug}/items'
            rows = json.loads(self.get('https://api.trakt.tv/' + path, {'trakt-api-version': '2', 'trakt-api-key': setting[0], 'Content-Type': 'application/json'}))
            found = []
            for entry in rows[:500] if isinstance(rows, list) else []:
                if not isinstance(entry, dict):continue
                media = 'movie' if entry.get('type') == 'movie' else 'tv' if entry.get('type') == 'show' else None
                record = entry.get('movie' if media == 'movie' else 'show')
                ids = record.get('ids') if isinstance(record, dict) else None
                tmdb = ids.get('tmdb') if isinstance(ids, dict) else None
                if media and tmdb:found.append((media, tmdb))
            return found
        if source == 'imdb':
            import csv, io
            url = f'https://www.imdb.com/list/{identifier}/export' if identifier.startswith('ls') else f'https://www.imdb.com/user/{identifier}/watchlist/export'
            found = []
            from itertools import islice
            for record in islice(csv.DictReader(io.StringIO(self.get(url).decode('utf-8-sig', errors='replace'))), 500):
                checkpoint()
                const = record.get('Const', '')
                if not re.fullmatch(r'tt\d{6,10}', const) or not hasattr(self.catalogs, 'tmdb'):continue
                match = self.catalogs.cached(('imdb-find', const), lambda const=const: self.catalogs.tmdb('find/' + const, external_source='imdb_id'), ttl=86400) or {}
                for media, key in (('movie', 'movie_results'), ('tv', 'tv_results')):
                    if match.get(key):found.append((media, match[key][0].get('id')));break
            return found
        raise ValueError('Choose a supported list source.')

    def sync(self, db, list_id):
        from storiesonhand_core.library import Library, Principal
        from storiesonhand_core.request_policy import allowed
        from .catalog import CatalogUnavailable
        row = db.execute('SELECT * FROM import_list WHERE id=?', (list_id,)).fetchone()
        if not row or not row['enabled']:raise ValueError('Choose an enabled import list.')
        counts = {'added': 0, 'existing': 0, 'skipped': 0}
        excluded = deferred = unavailable = 0
        exclusions_available = bool(db.execute("SELECT 1 FROM sqlite_master WHERE name='import_list_exclusion'").fetchone())
        deadline = time.monotonic() + 120
        hardcover_key=self.config.get('hardcover_key') if row['source']=='hardcover' else None
        try:
            entries = list(dict.fromkeys((media, remote_id) for media,remote_id in self.entries(db,row,deadline=deadline)
                       if media in ('movie','tv','book') and type(remote_id) is int and remote_id > 0 and row['kind'] in ('both',media)))[:500]
            shelf_books={}
            if row['source']=='hardcover':
                from .books import Books
                books=Books(self.config,self.catalogs)
                try:
                    for offset in range(0,len(entries),25):
                        if self.engine.stop.is_set() or time.monotonic()>=deadline:
                            raise ValueError('List sync stopped at its time limit. Retry to continue.')
                        batch=[book for _,book in entries[offset:offset+25]]
                        records=books.records({'id':{'_in':batch},'canonical_id':{'_is_null':True}},len(batch))
                        shelf_books.update({int(item['providerId']):item for item in books.items(records,'book')})
                except CatalogUnavailable:
                    raise ValueError('Hardcover book metadata could not be read. Check the connection and try again.') from None
            library = Library(db); owner = db.execute('SELECT id,is_admin FROM gather_user WHERE id=? AND disabled=0', (row['owner_id'],)).fetchone()
            if not owner:raise ValueError('The list owner is no longer active.')
            principal = Principal(owner[0], True, bool(owner[1]))
            captured = {key: row[key] for key in ('id', 'source', 'identifier', 'kind', 'owner_id', 'enabled')}
            predicate = ' AND '.join(key + '=' + db.execute('SELECT quote(?)', (value,)).fetchone()[0] for key, value in captured.items())
            def current():
                return db.execute('SELECT 1 FROM import_list WHERE ' + predicate).fetchone()
            for media, remote_id in entries:
                if self.engine.stop.is_set() or time.monotonic() >= deadline:raise ValueError('List sync stopped at its time limit. Retry to continue.')
                if not current():raise ValueError('The import list changed. No more requests were added.')
                if row['source']=='hardcover' and self.config.get('hardcover_key')!=hardcover_key:
                    raise ValueError('The Hardcover connection changed. Sync the list again.')
                try:
                    exclusion_guard = ''
                    if exclusions_available and media=='movie':
                        exclusion_guard = f"EXISTS(SELECT 1 FROM import_list_exclusion WHERE identity_type='tmdb-movie' AND external_id={remote_id})"
                    check_series = (exclusions_available and media=='tv' and db.execute(
                        "SELECT 1 FROM import_list_exclusion WHERE identity_type='tvdb-series' LIMIT 1").fetchone())
                    if exclusion_guard and db.execute('SELECT '+exclusion_guard).fetchone()[0]:
                        counts['skipped']+=1;excluded+=1;continue
                    if media=='book':
                        item=shelf_books.get(remote_id)
                    else:
                        if check_series:
                            try:
                                details = self.catalogs.cached(('list-title-with-tvdb',remote_id), lambda:
                                    self.catalogs.tmdb(f'tv/{remote_id}',append_to_response='external_ids'), ttl=86400) or {}
                            except CatalogUnavailable:
                                counts['skipped']+=1;deferred+=1;continue
                        else:
                            details = self.catalogs.cached(('list-title', media, remote_id),
                                lambda: self.catalogs.tmdb(f'{media}/{remote_id}'), ttl=86400) or {}
                        if exclusions_available and media=='tv':
                            external = details.get('external_ids') if check_series and isinstance(details,dict) and details.get('id')==remote_id else None
                            tvdb = external.get('tvdb_id') if isinstance(external,dict) else None
                            exact = type(tvdb) is int and 0 < tvdb <= 2147483647
                            match = f' AND external_id={tvdb}' if exact else ''
                            exclusion_guard = "EXISTS(SELECT 1 FROM import_list_exclusion WHERE identity_type='tvdb-series'"+match+")"
                            if db.execute('SELECT '+exclusion_guard).fetchone()[0]:
                                counts['skipped']+=1
                                if exact:excluded+=1
                                else:deferred+=1
                                continue
                        field = 'title' if media == 'movie' else 'name'
                        if (not isinstance(details, dict) or type(details.get('id')) is not int
                                or details['id'] != remote_id or details.get('media_type', media) != media
                                or not isinstance(details.get(field), str) or not details[field].strip()):
                            counts['skipped'] += 1
                            unavailable += 1
                            continue
                        details = dict(details, genre_ids=details.get('genre_ids') or [g.get('id') for g in details.get('genres', []) if isinstance(g, dict)])
                        item = self.catalogs.video(details, media)
                    if not item:counts['skipped'] += 1;continue
                    identity = library.catalog(kind=item['kind'], provider=item['provider'], provider_id=item['providerId'], title=item['title'], metadata=item)
                    if db.execute("SELECT 1 FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any'", (principal.id, identity)).fetchone():
                        counts['existing'] += 1;continue
                    with self.engine.lock:
                        # This connection-local trigger runs inside Library.request's
                        # own BEGIN IMMEDIATE, after its live actor/policy/quota checks.
                        # Deletion, reassignment or a newly accepted exclusion
                        # cannot race request creation.
                        db.execute('CREATE TEMP TRIGGER import_list_request_guard BEFORE INSERT ON main.request '
                                   'WHEN NOT EXISTS(SELECT 1 FROM import_list WHERE ' + predicate + ')'
                                   + (' OR '+exclusion_guard if exclusion_guard else '')
                                   + " BEGIN SELECT RAISE(ABORT,'The import list or its exclusions changed.'); END")
                        try:request_id = library.request(principal, identity)
                        finally:db.execute('DROP TRIGGER IF EXISTS temp.import_list_request_guard')
                        with db:db.execute("INSERT INTO request_state VALUES(?,'saved','gather-test') ON CONFLICT DO NOTHING", (request_id,))
                        if Jobs(db).enabled() and allowed(db, request_id):self.engine.enqueue(request_id, dict(item, catalogId=identity))
                    counts['added'] += 1
                except CatalogUnavailable:
                    counts['skipped'] += 1
                    unavailable += 1
                except (PermissionError, ValueError, KeyError, TypeError, sqlite3.IntegrityError):
                    counts['skipped'] += 1  # quota, content policy or missing metadata: never forced
            result = {'ok': True, **counts, 'message': f"{counts['added']} added, {counts['existing']} already requested, {counts['skipped']} skipped"}
        except CatalogUnavailable:
            result = {'ok': False, **counts, 'message': 'List service unavailable. Retry the sync later.'}
        except ValueError as error:
            result = {'ok': False, **counts, 'message': str(error)}
        if unavailable:result['message']+=f'. Unavailable or unverified titles: {unavailable}'
        if excluded:result['message']+=f'. Excluded by an imported rule: {excluded}'
        if deferred:result['message']+=f'. Skipped without a verified TVDB ID: {deferred}'
        # A deleted/reassigned list must not receive a stale completion result.
        with db:
            saved=db.execute('UPDATE import_list SET last_sync=?,last_result=? WHERE id=? AND source=? AND identifier=? AND kind=? AND owner_id=? AND enabled=?',
                           (time.time(), json.dumps(result), list_id, row['source'], row['identifier'], row['kind'], row['owner_id'], row['enabled'])).rowcount
            if saved and not result['ok'] and db.execute('SELECT 1 FROM gather_user WHERE id=? AND disabled=0',(row['owner_id'],)).fetchone() and not self.engine.stop.is_set():
                self.engine.events.record('list.failed',component='lists',action='list',db=db)
        return result

    def schedule(self, db, list_id):
        row = db.execute('SELECT enabled FROM import_list WHERE id=?', (list_id,)).fetchone()
        if not row or not row[0]:raise ValueError('Choose an enabled import list.')
        with self.queue_lock:
            if len(self.pending) >= 32 and list_id not in self.pending:raise ValueError('The list sync queue is full. Try again later.')
            self.pending.add(list_id)
            result = {'ok': True, 'queued': True, 'message': 'List sync queued. Refresh the list to see its result.'}
            with db:db.execute('UPDATE import_list SET last_result=? WHERE id=?', (json.dumps(result), list_id))
        self.start(manual=True)
        self.wake.set()
        return result

    def start(self, *, manual=False):
        with self.queue_lock:
            if self.thread or not manual and (self.config.get('disable_background') or self.config.get('testing')):return
            self.thread = threading.Thread(target=self.loop, name='storiesonhand-lists', daemon=True); self.thread.start()

    def loop(self):
        self.wake.wait(300)
        while not self.engine.stop.is_set():
            self.wake.clear()
            try:
                with closing(sqlite3.connect(Path(self.config.get('data_dir', '/data')) / 'gather.sqlite3', timeout=30)) as db:
                    db.row_factory = sqlite3.Row
                    with self.queue_lock:
                        queued = list(self.pending); self.pending.clear()
                    automatic = not (self.config.get('disable_background') or self.config.get('testing'))
                    due = [r[0] for r in db.execute('SELECT id FROM import_list WHERE enabled=1 AND coalesce(last_sync,0)<? LIMIT 32', (time.time() - 21600,))] if automatic else []
                    for identity in dict.fromkeys([*queued, *due]):
                        if self.engine.stop.is_set():break
                        if not db.execute('SELECT 1 FROM import_list WHERE id=? AND enabled=1', (identity,)).fetchone():continue
                        try:
                            with self.lock:self.sync(db, identity)
                        except ValueError:continue  # deleted or disabled after the scheduling check
            except Exception as error:
                self.engine.events.record('list.failed',error,component='lists',action='list')
                import logging
                logging.getLogger('storiesonhand.lists').warning('List sync failed: %s', type(error).__name__)
            self.wake.wait(1800)


BACKUP_NAME = re.compile(r'storiesonhand-\d{8}-\d{6}\.tar\.gz')


class Backups:
    """Consistent SQLite snapshots plus encrypted settings files, kept in <data>/backups."""

    def __init__(self, config):
        self.config = config
        self.data = Path(config.get('data_dir', '/data'))
        self.folder = self.data / 'backups'
        self.lock = threading.Lock()
        self.thread = None

    def settings(self, db):
        row = db.execute("SELECT value FROM engine_setting WHERE key='backup-settings'").fetchone()
        value = {'enabled': False, 'intervalHours': 24, 'keep': 7}
        if row:value.update(json.loads(row[0]))
        return value

    def save_settings(self, db, body):
        if not isinstance(body, dict) or set(body) - {'enabled', 'intervalHours', 'keep'}:raise ValueError('Check the backup settings.')
        value = self.settings(db)
        if 'enabled' in body:
            if type(body['enabled']) is not bool:raise ValueError('Choose whether scheduled backups run.')
            value['enabled'] = body['enabled']
        for key, low, high in (('intervalHours', 1, 720), ('keep', 1, 60)):
            if key in body:
                if type(body[key]) is not int or not low <= body[key] <= high:raise ValueError(f'{key} must be between {low} and {high}.')
                value[key] = body[key]
        with db:db.execute("INSERT INTO engine_setting VALUES('backup-settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", (json.dumps(value),))
        return value

    def list(self):
        if not self.folder.is_dir():return []
        rows = [path for path in self.folder.iterdir() if BACKUP_NAME.fullmatch(path.name) and path.is_file()]
        return [{'name': path.name, 'size': path.stat().st_size, 'created': path.stat().st_mtime} for path in sorted(rows, reverse=True)]

    def path(self, name):
        if not isinstance(name, str) or not BACKUP_NAME.fullmatch(name):raise ValueError('Choose an existing backup.')
        path = self.folder / name
        if not path.is_file():raise ValueError('Choose an existing backup.')
        return path

    def create(self, keep=None):
        with self.lock:
            self.folder.mkdir(mode=0o700, exist_ok=True)
            stamp = datetime.now(timezone.utc).strftime('%Y%m%d-%H%M%S')
            target = self.folder / f'storiesonhand-{stamp}.tar.gz'
            with tempfile.TemporaryDirectory(dir=self.folder, prefix='.pending-') as work:
                snapshot = Path(work) / 'gather.sqlite3'
                # The online backup API gives a consistent copy while the app keeps running.
                with closing(sqlite3.connect(self.data / 'gather.sqlite3', timeout=30)) as source, closing(sqlite3.connect(snapshot)) as copy:
                    source.backup(copy)
                partial = Path(work) / target.name
                fd = os.open(partial, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
                with os.fdopen(fd, 'wb') as handle, tarfile.open(fileobj=handle, mode='w:gz') as archive:
                    archive.add(snapshot, arcname='gather.sqlite3')
                    for extra in sorted(self.data.glob('*.enc')):
                        if extra.is_file():archive.add(extra, arcname=extra.name)
                os.replace(partial, target)
            if keep:
                for old in self.list()[keep:]:(self.folder / old['name']).unlink(missing_ok=True)
            return {'name': target.name, 'size': target.stat().st_size, 'created': target.stat().st_mtime}

    def start(self):
        if self.thread or self.config.get('disable_background') or self.config.get('testing'):return
        self.thread = threading.Thread(target=self.loop, name='storiesonhand-backups', daemon=True)
        self.thread.start()

    def due(self, db):
        settings = self.settings(db)
        if not settings['enabled']:return None
        newest = self.list()
        if newest and time.time() - newest[0]['created'] < settings['intervalHours'] * 3600:return None
        return settings

    def loop(self):
        time.sleep(120)  # let start-up and migrations finish first
        while True:
            try:
                with closing(sqlite3.connect(self.data / 'gather.sqlite3', timeout=30)) as db:
                    settings = self.due(db)
                if settings:self.create(keep=settings['keep'])
            except Exception as error:  # never stop the application because a backup failed
                from .diagnostics import Diagnostics
                Diagnostics(self.data/'gather.sqlite3').record('backup.failed',error,component='backups',action='backup')
                import logging
                logging.getLogger('storiesonhand.backups').warning('Scheduled backup failed: %s', type(error).__name__)
            time.sleep(3600)


def register(app, config, db, account, authenticated, administrator, engine, catalogs):
    wanted, calendar, backups, manual = Wanted(engine), Calendar(catalogs), Backups(config), ManualImport(engine)
    kinds = ('movie', 'tv', 'anime', 'book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon')

    def page_args():
        page, size = int(request.args.get('page', 1)), int(request.args.get('per_page', 50))
        if not 1 <= page <= 10000 or not 1 <= size <= 100:raise ValueError('Choose a valid page.')
        kind = request.args.get('kind') or None
        if kind and kind not in kinds:raise ValueError('Choose a media type.')
        return page, size, kind

    def require(capability):
        if not privilege(db(), account(), capability):raise PermissionError('This permission is required.')

    @app.get('/api/wanted/missing')
    @authenticated
    def wanted_missing():
        require('requests.view');page, size, kind = page_args()
        Jobs(db());return jsonify(wanted.missing(db(), account(), page, size, kind, removed=request.args.get('removed')=='1'))

    @app.get('/api/wanted/cutoff')
    @authenticated
    def wanted_cutoff():
        require('requests.view');page, size, kind = page_args()
        identity = request.args.get('catalog_id')
        if identity is not None:
            if not re.fullmatch(r'[1-9][0-9]{0,18}', identity) or int(identity) >= 2**63:
                raise ValueError('Choose a valid catalog title.')
            identity = int(identity)
        Jobs(db());return jsonify(wanted.cutoff(db(), account(), page, size, kind, identity, removed=request.args.get('removed')=='1'))

    @app.post('/api/wanted/removal')
    @authenticated
    def wanted_removal():
        require('requests.manage')
        require('requests.view')
        body=request.get_json(silent=True)
        if not isinstance(body,dict) or set(body)!={'jobIds','tab','removed'}:
            raise ValueError('Select items and choose Remove or Restore.')
        count=wanted.set_removed(db(),account(),body['jobIds'],body['tab'],body['removed'])
        return jsonify(ok=True,count=count)

    @app.post('/api/wanted/search')
    @authenticated
    def wanted_search():
        require('requests.manage')
        body = request.get_json(silent=True) or {}
        if set(body) - {'jobIds', 'all', 'kind', 'upgrades'}:raise ValueError('Choose what to search.')
        ids = body.get('jobIds')
        if ids is not None and (not isinstance(ids, list) or len(ids) > 500 or any(type(i) is not int for i in ids)):raise ValueError('Choose up to 500 items.')
        if body.get('upgrades') is True:
            count = wanted.search_upgrades(db(), account(), ids or [])
            return jsonify(ok=True, count=count, message=f'Upgrade check scheduled for {count} item(s). Existing files are kept until a better copy is verified.')
        if ids is None and body.get('all') is not True:raise ValueError('Choose items or confirm searching all missing items.')
        if not Jobs(db()).enabled():raise ValueError('Downloads are paused. Resume them in Connections first.')
        kind = body.get('kind')
        if kind is not None and kind not in kinds:raise ValueError('Choose a media type.')
        count = wanted.search(db(), account(), ids, kind)
        return jsonify(ok=True, count=count, message=f'{count} missing item(s) queued for a new search.')

    @app.get('/api/calendar')
    @authenticated
    def calendar_view():
        try:start = date.fromisoformat(request.args.get('start') or date.today().isoformat())
        except ValueError:raise ValueError('Choose a valid start date.') from None
        days = int(request.args.get('days', 14))
        if not 1 <= days <= 62:raise ValueError('Choose between 1 and 62 days.')
        principal = account()
        everyone = request.args.get('scope') == 'all' and privilege(db(), principal, 'requests.view')
        page = int(request.args.get('page', 1))
        if not 1 <= page <= 10000:raise ValueError('Choose a valid calendar page.')
        paging = {}
        items = calendar.entries(db(), principal, None if everyone else principal.id, start, days,
                                 page=page, paging=paging)
        return jsonify(start=start.isoformat(), days=days, items=items, **paging)

    @app.get('/api/admin/backups')
    @administrator
    def backup_list():
        return jsonify(items=backups.list(), settings=backups.settings(db()), folder='backups (inside the data folder)')

    @app.post('/api/admin/backups')
    @administrator
    def backup_now():
        made = backups.create(keep=backups.settings(db())['keep'])
        return jsonify(ok=True, backup=made, message='Backup created. Copy it off this server to protect against disk loss.'), 201

    @app.post('/api/admin/backups/settings')
    @administrator
    def backup_settings():
        return jsonify(ok=True, settings=backups.save_settings(db(), request.get_json(silent=True)), message='Backup schedule saved.')

    @app.get('/api/admin/backups/<name>')
    @administrator
    def backup_download(name):
        return send_file(backups.path(name), as_attachment=True, download_name=name, mimetype='application/gzip')

    @app.get('/api/admin/manual-import')
    @administrator
    def manual_browse():
        return jsonify(manual.browse(request.args.get('path',''),request.args.get('mount','downloads'),int(request.args.get('page','1'))))

    @app.post('/api/admin/manual-import')
    @administrator
    def manual_run():
        body = request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body)-{'path','jobId','mount'} or type(body.get('jobId')) is not int:raise ValueError('Choose a file and a Wanted item.')
        files = manual.run(db(),account(),body.get('path'),body['jobId'],body.get('mount','downloads'))
        return jsonify(ok=True, files=files, message=f'Imported {len(files)} file(s). The source file was kept.')

    lists = ImportLists(config, catalogs, engine)
    with closing(sqlite3.connect(Path(config.get('data_dir', '/data')) / 'gather.sqlite3')) as connection:
        connection.execute(LIST_SCHEMA); connection.commit()

    def list_rows():
        setting = db().execute("SELECT 1 FROM engine_setting WHERE key='trakt-client-id'").fetchone()
        rows = [dict(row, last_result=json.loads(row['last_result']) if row['last_result'] else None) for row in db().execute('SELECT * FROM import_list ORDER BY id')]
        exclusions=dict(db().execute('SELECT identity_type,count(*) FROM import_list_exclusion GROUP BY identity_type'))
        return jsonify(items=rows,traktConfigured=bool(setting),hardcoverConfigured=bool(config.get('hardcover_key')),
                       importedExclusions={'movies':exclusions.get('tmdb-movie',0),'shows':exclusions.get('tvdb-series',0)})

    @app.get('/api/admin/lists')
    @administrator
    def lists_index():
        Jobs(db());return list_rows()

    @app.post('/api/admin/lists')
    @administrator
    def lists_create():
        body = request.get_json(silent=True) or {}
        if not isinstance(body,dict) or set(body) - {'source', 'identifier', 'name', 'kind'}:raise ValueError('Check the list fields.')
        source, identifier, kind = body.get('source'), str(body.get('identifier', '')).strip(), body.get('kind', 'both')
        if not isinstance(source,str):raise ValueError('Choose a list source.')
        if source not in LIST_IDENTIFIERS or not LIST_IDENTIFIERS[source].fullmatch(identifier):
            raise ValueError({'tmdb': 'Enter the numeric TMDB list ID.', 'trakt': 'Enter user/list-slug or user/watchlist.', 'imdb': 'Enter an IMDb list ID (ls…) or user ID (ur…) for a watchlist.', 'hardcover':'Enter the numeric Hardcover list ID.'}.get(source, 'Choose a list source.'))
        if source=='hardcover':
            if not config.get('hardcover_key'):raise ValueError('Connect Hardcover before adding a book list.')
            if kind!='book':raise ValueError('Choose Books for a Hardcover list.')
        elif kind not in ('both', 'movie', 'tv'):raise ValueError('Choose movies, shows or both.')
        name = str(body.get('name') or f'{source.upper()} {identifier}').strip()[:80]
        try:
            with db():identity = db().execute('INSERT INTO import_list(source,identifier,name,kind,owner_id) VALUES(?,?,?,?,?)', (source, identifier, name, kind, account().id)).lastrowid
        except sqlite3.IntegrityError:raise ValueError('This list is already added.') from None
        return jsonify(ok=True, id=identity, message='List added. Sync it now or wait for the next automatic sync.'), 201

    @app.post('/api/admin/lists/<int:identity>/sync')
    @administrator
    def lists_sync(identity):
        Jobs(db())
        return jsonify(lists.schedule(db(), identity)), 202

    @app.delete('/api/admin/lists/<int:identity>')
    @administrator
    def lists_delete(identity):
        with db():db().execute('DELETE FROM import_list WHERE id=?', (identity,))
        return jsonify(ok=True, message='List removed. Requests it already created are kept.')

    @app.post('/api/admin/lists/settings')
    @administrator
    def lists_settings():
        body = request.get_json(silent=True) or {}
        value = body.get('traktClientId')
        Jobs(db())
        if set(body) != {'traktClientId'} or not isinstance(value, str) or not re.fullmatch(r'[A-Za-z0-9]{20,128}', value.strip()):raise ValueError('Enter the Client ID from your Trakt API application.')
        with db():db().execute("INSERT INTO engine_setting VALUES('trakt-client-id',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", (value.strip(),))
        return jsonify(ok=True, message='Trakt client ID saved.')

    lists.start()
    backups.start()
    app.extensions['backups'] = backups
    app.extensions['import_lists'] = lists
    return wanted, calendar, backups
