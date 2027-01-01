"""Queued folder moves, confirmed bulk import, and a read-only duplicate report.

File bytes are copied and verified before any original is removed. Destination
names that already exist are left untouched. The duplicate report never deletes
or merges files.
"""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from pathlib import Path
import errno
import hashlib
import os
import re
import secrets
import shutil
import sqlite3
import stat
import time

from flask import jsonify, request

from storiesonhand_core.library import KINDS, Principal
from storiesonhand_core.reading_identity import identifiers, isbn
from storiesonhand_core.schema import apply as apply_schema
from storiesonhand_core.video_editions import info as edition_info
from .services import ServiceError

PLAN_ID = re.compile(r'^[0-9a-f]{32}$')
EPISODE_KEY = re.compile(r'^s\d{2,}e\d{2,}$')
PROVIDERS = frozenset({'tmdb', 'tvdb', 'imdb', 'anidb', 'tvmaze'})
PROVIDER_TOKEN = re.compile(r'(?i)(?<![a-z0-9])(tmdb|tvdb|imdb|anidb|tvmaze)[\s._:\-]*((?:tt)?\d{2,12})(?![a-z0-9])')
QUALITY_TOKEN = re.compile(r'(?i)(?<![a-z0-9])(2160p|1080p|720p|576p|480p|bluray|blu-ray|web-dl|webdl|webrip|hdtv|dvdrip|remux)(?![a-z0-9])')
PAGE_DEFAULT = 50
PAGE_MAX = 200
VIDEO_SUFFIXES = ('.mkv', '.mp4', '.m4v', '.avi')




def digest(path):
    flags = os.O_RDONLY | getattr(os, 'O_NOFOLLOW', 0)
    handle = os.open(path, flags)
    with os.fdopen(handle, 'rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def page_bounds(limit, offset, *, default=PAGE_DEFAULT):
    if limit is None:
        limit = default
    if offset is None:
        offset = 0
    if isinstance(limit, str) and limit.isascii() and limit.isdigit():
        limit = int(limit)
    if isinstance(offset, str) and offset.isascii() and offset.isdigit():
        offset = int(offset)
    if type(limit) is not int or not 1 <= limit <= PAGE_MAX:
        raise ValueError('Choose a page size between 1 and 200.')
    if type(offset) is not int or offset < 0 or offset > 1_000_000:
        raise ValueError('Choose a valid page offset.')
    return limit, offset


def normalize(value):
    return ' '.join(re.findall(r'[a-z0-9]+', str(value).casefold()))


def compact(value):
    return re.sub(r'[^a-z0-9]', '', str(value).casefold())


def quality_label(name):
    labels = []
    for token in QUALITY_TOKEN.findall(name):
        text = token.casefold().replace('blu-ray', 'bluray').replace('web-dl', 'webdl')
        if text.endswith('p'):
            label = text
        elif text == 'bluray':
            label = 'Bluray'
        else:
            label = text.upper()
        if label not in labels:
            labels.append(label)
    return ' '.join(labels)


def edition_label(name):
    return edition_info(name).get('text') or ''


def temp_name(plan_id, ordinal):
    return f'.stories-bulk-{plan_id}-{ordinal}.partial'


def bulk_operation_active(db):
    """True when a folder move or import batch is still changing files."""
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='library_bulk_move'").fetchone():
        if db.execute("SELECT 1 FROM library_bulk_move WHERE state='executing' LIMIT 1").fetchone():
            return True
    if db.execute("SELECT 1 FROM sqlite_master WHERE name='bulk_import_batch'").fetchone():
        if db.execute("SELECT 1 FROM bulk_import_batch WHERE state='executing' LIMIT 1").fetchone():
            return True
    return False


def classify_imports(paths, jobs):
    """Pair staging paths with wanted jobs. Only one-to-one matches are importable."""
    hits = []
    for relative in paths:
        name = Path(relative).name
        folded = normalize(name)
        dense = compact(name)
        codes = identifiers(re.findall(r'(?i)\bisbn[-:\s]*([0-9Xx][0-9Xx\-]{8,20})', name))
        matched = []
        for job in jobs:
            if job['kind'] in ('tv', 'anime') and not EPISODE_KEY.fullmatch(job['unit_key']):
                continue
            if EPISODE_KEY.fullmatch(job['unit_key']) and job['unit_key'] not in dense:
                continue
            title = normalize(job['title'])
            title_hit = len(title) >= 3 and title in folded
            isbn_hit = bool(codes & job.get('isbn', set())) and job['kind'] not in ('movie', 'tv', 'anime')
            if title_hit or isbn_hit:
                matched.append(job)
        hits.append(matched)
    chosen = {}
    for index, matched in enumerate(hits):
        if len(matched) == 1:
            chosen.setdefault(matched[0]['id'], []).append(index)
    crowded = {job_id for job_id, indexes in chosen.items() if len(indexes) != 1}
    items = []
    for index, relative in enumerate(paths):
        matched = hits[index]
        if len(matched) == 1 and matched[0]['id'] not in crowded:
            job = matched[0]
            items.append({'relative_path': relative, 'job_id': job['id'], 'catalog_title': job['title'],
                          'unit_key': job['unit_key'], 'match_state': 'matched', 'detail': 'Matches one wanted item.'})
        elif matched:
            detail = 'More than one wanted item matches this file.' if len(matched) != 1 else 'Another file also matches this wanted item.'
            job = matched[0] if len(matched) == 1 else None
            items.append({'relative_path': relative, 'job_id': job['id'] if job else None,
                          'catalog_title': job['title'] if job else '', 'unit_key': job['unit_key'] if job else '',
                          'match_state': 'ambiguous', 'detail': detail})
        else:
            items.append({'relative_path': relative, 'job_id': None, 'catalog_title': '', 'unit_key': '',
                          'match_state': 'unmatched', 'detail': 'No single wanted item matches this filename.'})
    return items


@contextmanager
def bulk_file_lock(database):
    """Serialize bulk file writes and recovery across workers."""
    path = Path(database).parent / 'bulk-library-operations.lock'
    fd = os.open(path, os.O_RDWR | os.O_CREAT | getattr(os, 'O_NOFOLLOW', 0), 0o600)
    try:
        try:
            if os.name == 'nt':
                import msvcrt
                os.lseek(fd, 0, os.SEEK_SET)
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
            else:
                import fcntl
                fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as error:
            if error.errno not in (errno.EACCES, errno.EAGAIN, errno.EDEADLK):
                raise
            yield False
            return
        yield True
    finally:
        os.close(fd)


class BulkMoves:
    def __init__(self, setup, engine=None):
        self.setup = setup
        self.engine = engine

    def connect(self):
        if self.engine is not None:
            return self.engine.connection()
        db = sqlite3.connect(self.setup.database, timeout=20)
        db.row_factory = sqlite3.Row
        return db

    def ensure(self, db):
        db.row_factory = sqlite3.Row
        apply_schema(db)

    @contextmanager
    def exclusive(self):
        lock = getattr(self.engine, 'video_library_lock', None)
        acquired = lock is not None and lock.acquire(blocking=False)
        try:
            if lock is not None and not acquired:
                yield False
                return
            with bulk_file_lock(self.setup.database) as held:
                yield held
        finally:
            if acquired:
                lock.release()

    def _admin(self, db, actor):
        from .library_setup import LibrarySetup
        LibrarySetup.admin(db, actor)

    def preview(self, db, actor, body):
        """Scan every file in two registered folders and store a paged plan."""
        self.ensure(db)
        self._admin(db, actor)
        if not isinstance(body, dict):
            raise ValueError('Select two registered library folders.')
        limit, offset = page_bounds(body.get('limit'), body.get('offset'))
        if body.get('planId') and 'sourceId' not in body and 'destinationId' not in body:
            return self._page(db, actor, body.get('planId'), limit, offset)
        source, destination, source_row, destination_row = self._folders(db, body)
        writable = self._writable(db, source, destination)
        try:
            files, unsupported = self._walk(source, destination)
        except OSError:
            raise ServiceError('A folder changed or could not be read. Check the mounts and try again.') from None
        conflicts = [row for row in files if row['conflict']]
        plan_id = secrets.token_hex(16)
        now = time.time()
        with db:
            db.execute('BEGIN IMMEDIATE')
            self._admin(db, actor)
            db.execute('''INSERT INTO library_bulk_move(
                id,actor_id,source_folder_id,destination_folder_id,source_path,destination_path,kind,state,
                created_at,expires_at,total_files,total_bytes,conflict_count,unsupported_count,same_filesystem,
                writable,free_bytes,message)
                VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)''', (
                plan_id, actor.id, source_row['id'], destination_row['id'], str(source), str(destination), source_row['kind'],
                'preview', now, now + 1800, len(files), sum(row['bytes'] for row in files), len(conflicts), unsupported,
                int(source.stat().st_dev == destination.stat().st_dev), int(writable), shutil.disk_usage(destination).free,
                'Preview only. No files were moved.'))
            db.executemany('''INSERT INTO library_bulk_move_file(
                plan_id,ordinal,relative_path,bytes,sha256,device,inode,mtime_ns,conflict,file_state)
                VALUES(?,?,?,?,?,?,?,?,?,?)''', [
                (plan_id, index, row['relative_path'], row['bytes'], row['sha256'], row['device'], row['inode'],
                 row['mtime_ns'], int(row['conflict']), 'conflict' if row['conflict'] else 'planned')
                for index, row in enumerate(files)])
        self._admin(db, actor)
        return self._page(db, actor, plan_id, limit, offset)

    def claim(self, db, actor, plan_id, confirmation):
        self.ensure(db)
        self._admin(db, actor)
        if not isinstance(plan_id, str) or not PLAN_ID.fullmatch(plan_id):
            raise ValueError('Choose a folder move preview.')
        if not isinstance(confirmation, str) or not confirmation or len(confirmation) > 200:
            raise ValueError('Type the source folder name to confirm this move.')
        plan = self._owned(db, actor, plan_id)
        if plan['state'] != 'preview' or plan['expires_at'] < time.time():
            raise ValueError('This folder preview expired or was already used.')
        if plan['conflict_count']:
            raise ValueError('Resolve destination name conflicts before moving. Nothing was overwritten.')
        if plan['total_files'] < 1:
            raise ValueError('This preview contains no files to move.')
        source, destination = self._recheck(db, plan)
        if confirmation != self._folder_name(db, plan['source_folder_id'], source):
            raise ValueError('Type the source folder name exactly to confirm this move.')
        if not self._writable(db, source, destination):
            raise ServiceError('Approve writable shared-library folders before moving files. Nothing was moved.')
        rows = self._file_rows(db, plan_id)
        self._idle([source / row['relative_path'] for row in rows])
        with db:
            db.execute('BEGIN IMMEDIATE')
            self._admin(db, actor)
            if db.execute("SELECT 1 FROM library_bulk_move WHERE state='executing' LIMIT 1").fetchone():
                raise ValueError('A folder move is already running.')
            if db.execute("""UPDATE library_bulk_move SET state='executing', message=?
                    WHERE id=? AND actor_id=? AND state='preview' AND expires_at>?""",
                    ('Queued. Each file is copied and verified before the original is removed.', plan_id, actor.id, time.time())).rowcount != 1:
                raise ValueError('This folder preview expired or was already used.')
        return plan_id

    def execute(self, db, actor, body):
        if not isinstance(body, dict):
            raise ValueError('Confirm the folder name to move these files.')
        plan_id = self.claim(db, actor, body.get('planId'), body.get('confirmation'))
        return self.run_claimed(db, actor, plan_id)

    def run_claimed(self, db, actor, plan_id):
        self.ensure(db)
        with self.exclusive() as held:
            if not held:
                with db:
                    db.execute("""UPDATE library_bulk_move SET state='preview', message=?
                        WHERE id=? AND state='executing' AND moved_files=0""",
                        ('Another library file operation is finishing. Retry shortly.', plan_id))
                raise ServiceError('Another library file operation is finishing. Retry shortly.')
            try:
                self._admin(db, actor)
                plan = self._require_executing(db, plan_id)
                self._recheck(db, plan)
                self._copy_all(db, plan)
                rows = self._file_rows(db, plan_id)
                self._idle([Path(plan['source_path']) / row['relative_path'] for row in rows])
                mapping = self._unlink_sources(db, plan)
                with db:
                    self._remap(db, mapping)
                    db.execute("""UPDATE library_bulk_move SET state='complete', moved_files=?, message=? WHERE id=? AND state='executing'""",
                        (len(rows), f'Verified {len(rows)} files moved. Requests, downloads and seeding files were kept.', plan_id))
            except Exception as error:
                counts = self._rollback(db, plan_id)
                message = str(error) if isinstance(error, (ServiceError, ValueError)) else 'The move stopped and original files were restored where they could be verified.'
                if counts['kept']:
                    message = f'{message} {counts["kept"]} verified copies were kept at the destination because the originals were already removed.'
                if counts['review']:
                    message = f"Files needing review: {counts['review']}. Check both folders before retrying. " + message
                with db:
                    self._remap(db, counts['mapping'])
                    db.execute("""UPDATE library_bulk_move SET state='recovered', moved_files=?, message=? WHERE id=? AND state='executing'""",
                        (counts['kept'], message[:500], plan_id))
                self._clear_temps(db, plan_id)
                if counts['mapping']:
                    self._refresh_inventory()
                if isinstance(error, (ServiceError, ValueError)):
                    raise
                raise ServiceError('The move stopped and original files were restored where they could be verified.') from None
        self._clear_temps(db, plan_id)
        self._refresh_inventory()
        plan = self._plan(db, plan_id)
        return {'ok': True, 'planId': plan_id, 'state': plan['state'], 'movedFiles': plan['moved_files'], 'message': plan['message']}

    def _refresh_inventory(self):
        inventory = getattr(self.engine, 'inventory', None)
        if callable(getattr(inventory, 'reload', None)):
            inventory.reload()

    def recover(self, db):
        """Restore or keep verified bytes after a restart interrupted a move."""
        self.ensure(db)
        with self.exclusive() as held:
            if not held:
                return
            # A worker may exit after committing the remap but before cleanup.
            for plan in db.execute("SELECT id FROM library_bulk_move WHERE state IN ('complete','recovered') AND moved_files>0").fetchall():
                self._clear_temps(db, plan['id'])
            rows = db.execute("SELECT id FROM library_bulk_move WHERE state='executing'").fetchall()
            refresh = False
            for row in rows:
                counts = self._rollback(db, row['id'])
                message = 'The server restarted during this move. Verified originals were kept or restored. Preview again before retrying.'
                if counts['kept']:
                    message = 'The server restarted during this move. Verified moves were kept. Review both folders for remaining files and subtitles.'
                if counts['review']:
                    message = f"Files needing review: {counts['review']}. Check both folders before retrying. " + message
                with db:
                    self._remap(db, counts['mapping'])
                    db.execute("""UPDATE library_bulk_move SET state='recovered', moved_files=?, message=? WHERE id=? AND state='executing'""",
                        (counts['kept'], message, row['id']))
                self._clear_temps(db, row['id'])
                refresh = refresh or bool(counts['mapping'])
            if refresh:
                self._refresh_inventory()

    def status(self, db, actor, plan_id):
        self.ensure(db)
        self._admin(db, actor)
        limit, offset = 1, 0
        return self._page(db, actor, plan_id, limit, offset, entries=False)

    def _folders(self, db, body):
        if any(type(body.get(key)) is not int for key in ('sourceId', 'destinationId')):
            raise ValueError('Select two registered library folders.')
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone():
            raise ValueError('Register two library folders before previewing a move.')
        rows = {row['id']: dict(row) for row in db.execute(
            'SELECT id,name,kind,path FROM library_folder WHERE id IN (?,?)', (body['sourceId'], body['destinationId']))}
        source_row, destination_row = rows.get(body['sourceId']), rows.get(body['destinationId'])
        if not source_row or not destination_row or source_row['kind'] != destination_row['kind']:
            raise ValueError('Select two folders for the same media type.')
        if source_row['kind'] not in KINDS:
            raise ValueError('Select two folders for the same media type.')
        source, destination = (Path(row['path']).absolute() for row in (source_row, destination_row))
        self._separate(source, destination)
        return source, destination, source_row, destination_row

    def _separate(self, source, destination):
        from .library_setup import safe_directory
        try:
            for path in (source, destination):
                root = next((candidate for candidate in self.setup.roots() if path.is_relative_to(candidate)), None)
                if root is None:
                    raise ValueError('Both folders must be inside configured mounts.')
                safe_directory(root, path)
            if source.resolve().is_relative_to(destination.resolve()) or destination.resolve().is_relative_to(source.resolve()) or source.samefile(destination):
                raise ValueError('Choose separate folders that do not contain each other.')
            ancestors = lambda path: [parent for parent in path.parents if parent.is_dir()]
            if any(source.samefile(parent) for parent in ancestors(destination)) or any(destination.samefile(parent) for parent in ancestors(source)):
                raise ValueError('Choose folders that do not overlap through another mount.')
        except OSError:
            raise ServiceError('A folder changed or could not be read. Check the mounts and try again.') from None

    def _writable(self, db, source, destination):
        from storiesonhand_core.profiles import scan_only_path
        options = self.setup.config.get('engine', {})
        if options.get('import_mode') != 'shared-library':
            return False
        approved = self.setup.approved()
        return all(any(path.is_relative_to(root) for root in approved) and not scan_only_path(db, path) and os.access(path, os.W_OK)
                   for path in (source, destination))

    def _walk(self, source, destination):
        from .library_setup import directory_handle
        source_device = source.stat().st_dev
        files = []
        unsupported = 0
        pending = [(source, False)]
        while pending:
            folder, blocked = pending.pop()
            with directory_handle(source, folder) as fd:
                with os.scandir(folder if fd is None else fd) as children:
                    names = sorted((child.name for child in children), key=str.casefold)
            for name in names:
                if name.startswith('.stories-bulk-'):
                    continue
                current = folder / name
                info = current.lstat()
                relative = current.relative_to(source)
                if len(relative.parts) >= 64:
                    raise ValueError('A folder is nested too deeply to move safely. Move a shallower folder.')
                reparse = getattr(info, 'st_file_attributes', 0) & getattr(stat, 'FILE_ATTRIBUTE_REPARSE_POINT', 0)
                if reparse or stat.S_ISLNK(info.st_mode) or info.st_dev != source_device:
                    unsupported += 1
                    continue
                output = destination / relative
                existing = None
                if not blocked:
                    try:
                        existing = output.lstat()
                    except FileNotFoundError:
                        existing = None
                if stat.S_ISDIR(info.st_mode):
                    blocked_child = blocked or bool(existing and (not stat.S_ISDIR(existing.st_mode) or stat.S_ISLNK(existing.st_mode)))
                    pending.append((current, blocked_child))
                    continue
                if not stat.S_ISREG(info.st_mode) or len(relative.as_posix()) > 1000:
                    unsupported += 1
                    continue
                conflict = blocked or existing is not None
                files.append({'relative_path': relative.as_posix(), 'bytes': info.st_size, 'sha256': digest(current),
                              'device': info.st_dev, 'inode': info.st_ino, 'mtime_ns': info.st_mtime_ns, 'conflict': conflict})
        files.sort(key=lambda row: row['relative_path'].casefold())
        return files, unsupported

    def _page(self, db, actor, plan_id, limit, offset, *, entries=True):
        plan = self._owned(db, actor, plan_id)
        rows = []
        if entries:
            rows = db.execute('''SELECT relative_path, bytes, conflict, file_state FROM library_bulk_move_file
                WHERE plan_id=? ORDER BY ordinal LIMIT ? OFFSET ?''', (plan_id, limit, offset)).fetchall()
        examples = [row['relative_path'] for row in db.execute(
            "SELECT relative_path FROM library_bulk_move_file WHERE plan_id=? AND conflict=1 ORDER BY ordinal LIMIT 10", (plan_id,))]
        source_name = self._folder_name(db, plan['source_folder_id'], Path(plan['source_path']))
        return {'planId': plan['id'], 'state': plan['state'], 'source': plan['source_path'], 'destination': plan['destination_path'],
                'sourceName': source_name, 'kind': plan['kind'], 'files': plan['total_files'], 'bytes': plan['total_bytes'],
                'conflicts': plan['conflict_count'], 'unsupported': plan['unsupported_count'], 'examples': examples,
                'limited': False, 'truncated': False, 'scanComplete': True, 'sameFilesystem': bool(plan['same_filesystem']),
                'writable': bool(plan['writable']), 'freeBytes': plan['free_bytes'], 'movedFiles': plan['moved_files'],
                'total': plan['total_files'], 'limit': limit, 'offset': offset, 'hasMore': offset + limit < plan['total_files'],
                'entries': [{'path': row['relative_path'], 'bytes': row['bytes'], 'conflict': bool(row['conflict']), 'state': row['file_state']} for row in rows],
                'confirmName': source_name, 'message': plan['message'] or 'Every file in this folder is included. Choose another page to review the rest. Nothing was moved.'}

    def _owned(self, db, actor, plan_id):
        if not isinstance(plan_id, str) or not PLAN_ID.fullmatch(plan_id):
            raise ValueError('Choose a folder move preview.')
        plan = self._plan(db, plan_id)
        if plan is None or plan['actor_id'] != actor.id:
            raise ValueError('This folder preview is unavailable.')
        return plan

    def _plan(self, db, plan_id):
        return db.execute('SELECT * FROM library_bulk_move WHERE id=?', (plan_id,)).fetchone()

    def _require_executing(self, db, plan_id):
        plan = self._plan(db, plan_id)
        if plan is None or plan['state'] != 'executing':
            raise ServiceError('This folder move is no longer running.')
        return plan

    def _file_rows(self, db, plan_id):
        return db.execute('SELECT * FROM library_bulk_move_file WHERE plan_id=? ORDER BY ordinal', (plan_id,)).fetchall()

    def _folder_name(self, db, folder_id, path):
        row = db.execute('SELECT name, path FROM library_folder WHERE id=?', (folder_id,)).fetchone()
        if not row or Path(row['path']).absolute() != Path(path).absolute():
            raise ServiceError('The selected folder changed. Preview again.')
        return row['name']

    def _recheck(self, db, plan):
        source, destination = Path(plan['source_path']), Path(plan['destination_path'])
        self._folder_name(db, plan['source_folder_id'], source)
        self._folder_name(db, plan['destination_folder_id'], destination)
        self._separate(source, destination)
        return source, destination

    def _idle(self, paths):
        inventory = getattr(self.engine, 'inventory', None) if self.engine is not None else None
        if inventory is None or not hasattr(inventory, 'active_paths'):
            raise ServiceError('Connect verified playback status before changing existing library files.')
        try:
            active = {Path(value).resolve() for value in inventory.active_paths()}
        except Exception:
            raise ServiceError('Current playback could not be checked. Existing files were kept.') from None
        if self.engine is not None and getattr(self.engine, 'stop', None) is not None and self.engine.stop.is_set():
            raise ServiceError('The server is shutting down. Original files were kept.')
        if any(Path(path).resolve() in active for path in paths):
            raise ServiceError('A matched title is playing or paused. Retry after playback ends.')

    def _copy_all(self, db, plan):
        from .engine import copy_verified
        rows = self._file_rows(db, plan['id'])
        for row in rows:
            if row['conflict']:
                raise ServiceError('A destination filename already exists. Nothing was overwritten.')
            source, dest, temp = self._locations(plan, row)
            if dest.exists() or temp.exists():
                raise ServiceError('A destination filename already exists. Nothing was overwritten.')
            info = self._expect(source, row)
            parent = self._existing_parent(dest)
            if shutil.disk_usage(parent).free < info.st_size:
                raise ServiceError('The destination does not have enough free space. The original files were kept.')
        for row in rows:
            if self.engine is not None and getattr(self.engine, 'stop', None) is not None and self.engine.stop.is_set():
                raise ServiceError('The server is shutting down. Original files were kept.')
            source, dest, temp = self._locations(plan, row)
            info = self._expect(source, row)
            if digest(source) != row['sha256']:
                raise ServiceError('A file changed after preview. Preview again; nothing was changed.')
            self._mkdir(Path(plan['destination_path']), dest.parent)
            self._mark(db, plan['id'], row['ordinal'], 'copy', 'started', 'copying')
            copy_verified(source, temp, info)
            if digest(temp) != row['sha256']:
                raise ServiceError('The copied file could not be verified.')
            self._mark(db, plan['id'], row['ordinal'], 'copy', 'ok', 'copied')
            self._mark(db, plan['id'], row['ordinal'], 'link', 'started', 'copied')
            os.link(temp, dest, follow_symlinks=False)
            if not dest.samefile(temp) or digest(dest) != row['sha256']:
                raise ServiceError('The copied file could not be verified.')
            self._mark(db, plan['id'], row['ordinal'], 'link', 'ok', 'linked')
            if digest(dest) != row['sha256'] or digest(source) != row['sha256']:
                raise ServiceError('The copied file did not pass a read-back comparison.')
            self._mark(db, plan['id'], row['ordinal'], 'verify', 'ok', 'verified')
            # Keep the staging link until commit as evidence of which inode we published.

    @staticmethod
    def _published(temp, dest):
        try:
            return (not temp.is_symlink() and not dest.is_symlink()
                    and temp.is_file() and temp.samefile(dest))
        except OSError:
            return False

    def _unlink_sources(self, db, plan):
        library = self.setup.root
        mapping = {}
        rows = self._file_rows(db, plan['id'])
        located = []
        for row in rows:
            if row['file_state'] != 'verified':
                raise ServiceError('The move plan is incomplete. Original files were kept.')
            source, dest, _temp = self._locations(plan, row)
            self._expect(source, row)
            if not self._published(_temp, dest):
                raise ServiceError('The destination changed during the move. Review both folders.')
            if digest(source) != row['sha256'] or digest(dest) != row['sha256']:
                raise ServiceError('A file changed during playback verification. Original filenames were kept.')
            located.append((row, source, dest, _temp))
        for row, source, dest, temp in located:
            if self.engine is not None and getattr(self.engine, 'stop', None) is not None and self.engine.stop.is_set():
                raise ServiceError('The server is shutting down. Original files were kept.')
            self._expect(source, row)
            if digest(dest) != row['sha256']:
                raise ServiceError('A destination file changed after verification.')
            self._mark(db, plan['id'], row['ordinal'], 'unlink', 'started', 'verified')
            if not self._published(temp, dest):
                raise ServiceError('The destination changed during the move. Review both folders.')
            os.unlink(source)
            self._mark(db, plan['id'], row['ordinal'], 'unlink', 'ok', 'done')
            try:
                mapping[source.absolute().relative_to(library).as_posix()] = dest.absolute().relative_to(library).as_posix()
            except ValueError:
                continue
        return mapping

    def _rollback(self, db, plan_id):
        plan = self._plan(db, plan_id)
        mapping = {}
        restored = kept = 0
        files = self._file_rows(db, plan_id) if plan is not None else []
        if plan is None:
            return {'restored': restored, 'kept': kept, 'mapping': mapping, 'review': len(files) - kept - restored}
        removing = {entry['ordinal'] for entry in db.execute(
            "SELECT ordinal FROM library_bulk_move_journal WHERE plan_id=? AND phase='unlink' AND outcome IN ('started','ok')",
            (plan_id,))}
        for row in reversed(files):
            source, dest, temp = self._locations(plan, row)
            source_ok = self._matches(source, row)
            dest_ok = self._matches(dest, row)
            temp_ok = self._matches(temp, row)
            reserved = (temp.name == temp_name(plan_id, row['ordinal'])
                        and row['file_state'] in ('copied', 'linked', 'verified', 'done'))
            published = reserved and temp_ok and dest_ok and self._published(temp, dest)
            try:
                if source_ok:
                    # A new file with identical bytes is not the previewed source.
                    try:
                        self._expect(source, row)
                    except ServiceError:
                        self._mark(db, plan_id, row['ordinal'], 'rollback', 'refused', row['file_state'])
                        continue
                    if not published and (os.path.lexists(dest) or os.path.lexists(temp)):
                        self._mark(db, plan_id, row['ordinal'], 'rollback', 'refused', row['file_state'])
                        continue
                    if published and not source.samefile(dest):
                        dest.unlink()
                        temp.unlink()
                    self._mark(db, plan_id, row['ordinal'], 'rollback', 'ok', 'planned')
                    restored += 1
                    continue
                elif source.is_symlink() or (row['ordinal'] not in removing and row['file_state'] != 'done'):
                    self._mark(db, plan_id, row['ordinal'], 'rollback', 'refused', row['file_state'])
                    continue
                elif not source.exists() and published:
                    # Keep proof of publication until the catalog remap commits.
                    self._mark(db, plan_id, row['ordinal'], 'rollback', 'ok', 'done')
                    kept += 1
                elif not source.exists() and not dest.exists() and temp_ok and reserved:
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    if not dest.exists():
                        os.link(temp, dest, follow_symlinks=False)
                    if not self._published(temp, dest) or not self._matches(dest, row):
                        raise OSError('Destination changed during recovery.')
                    self._mark(db, plan_id, row['ordinal'], 'rollback', 'ok', 'done')
                    kept += 1
                else:
                    self._mark(db, plan_id, row['ordinal'], 'rollback', 'refused', row['file_state'])
                    continue
                try:
                    library = self.setup.root
                    mapping[source.absolute().relative_to(library).as_posix()] = dest.absolute().relative_to(library).as_posix()
                except ValueError:
                    continue
            except OSError:
                self._mark(db, plan_id, row['ordinal'], 'rollback', 'failed', row['file_state'])
        return {'restored': restored, 'kept': kept, 'mapping': mapping, 'review': len(files) - kept - restored}

    def _clear_temps(self, db, plan_id):
        plan = self._plan(db, plan_id)
        # 'done' alone can describe an unlink followed by a refused rollback.
        phase = 'rollback' if plan['state'] == 'recovered' else 'unlink'
        rows = db.execute('''SELECT f.* FROM library_bulk_move_file f
            JOIN library_bulk_move_journal j USING(plan_id,ordinal)
            WHERE f.plan_id=? AND f.file_state='done' AND j.phase=? AND j.outcome='ok' ''',
            (plan_id, phase))
        for row in rows:
            source, dest, temp = self._locations(plan, row)
            try:
                if not self._published(temp, dest) or os.path.lexists(source):
                    continue
                if dest.parent.resolve(strict=True) != dest.parent.absolute():
                    continue
                if self._matches(dest, row) and self._published(temp, dest):
                    temp.unlink()
            except (OSError, RuntimeError):
                continue

    def _locations(self, plan, row):
        relative = Path(row['relative_path'])
        if relative.is_absolute() or '..' in relative.parts:
            raise ServiceError('Invalid library operation path.')
        source = Path(plan['source_path']) / relative
        dest = Path(plan['destination_path']) / relative
        if not source.absolute().is_relative_to(Path(plan['source_path']).absolute()) or not dest.absolute().is_relative_to(Path(plan['destination_path']).absolute()):
            raise ServiceError('Invalid library operation path.')
        return source, dest, dest.parent / temp_name(plan['id'], row['ordinal'])

    def _expect(self, source, row):
        try:
            info = source.lstat()
        except OSError:
            raise ServiceError('A file changed after preview. Preview again; nothing was changed.') from None
        if not stat.S_ISREG(info.st_mode) or [info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns] != [row['device'], row['inode'], row['bytes'], row['mtime_ns']]:
            raise ServiceError('A file changed after preview. Preview again; nothing was changed.')
        return info

    def _matches(self, path, row):
        try:
            if not path.exists() or path.is_symlink():
                return False
            info = path.lstat()
            return stat.S_ISREG(info.st_mode) and info.st_size == row['bytes'] and digest(path) == row['sha256']
        except OSError:
            return False

    def _mkdir(self, root, path):
        path, root = path.absolute(), root.absolute()
        if path == root:
            return
        if not path.is_relative_to(root):
            raise ServiceError('The destination folder is outside the selected library folder.')
        current = root
        for part in path.relative_to(root).parts:
            current = current / part
            if current.is_symlink():
                raise ServiceError('Linked folders cannot receive moved files.')
            if current.exists() and not current.is_dir():
                raise ServiceError('A destination name is not a folder. Nothing was overwritten.')
            current.mkdir(exist_ok=True)

    def _existing_parent(self, path):
        current = path.parent
        root = Path(path.anchor)
        while current != root and not current.is_dir():
            current = current.parent
        return current

    def _mark(self, db, plan_id, ordinal, phase, outcome, file_state):
        with db:
            db.execute('''INSERT INTO library_bulk_move_journal(plan_id,ordinal,phase,outcome,recorded_at) VALUES(?,?,?,?,?)
                ON CONFLICT(plan_id,ordinal,phase) DO UPDATE SET outcome=excluded.outcome, recorded_at=excluded.recorded_at''',
                (plan_id, ordinal, phase, outcome, time.time()))
            db.execute('UPDATE library_bulk_move_file SET file_state=? WHERE plan_id=? AND ordinal=?', (file_state, plan_id, ordinal))

    def _remap(self, db, mapping):
        if not mapping:
            return
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='acquisition_job'").fetchone():
            for job in db.execute('SELECT id, imported FROM acquisition_job WHERE imported IS NOT NULL'):
                import json
                try:
                    value = json.loads(job['imported'])
                except (TypeError, ValueError):
                    continue
                if not isinstance(value, dict):
                    continue
                changed = False
                for field in ('files', 'currentFiles'):
                    if isinstance(value.get(field), list):
                        updated = [mapping.get(item, item) if isinstance(item, str) else item for item in value[field]]
                        if updated != value[field]:
                            value[field] = updated
                            changed = True
                if changed:
                    db.execute('UPDATE acquisition_job SET imported=? WHERE id=?', (json.dumps(value), job['id']))
        if db.execute("SELECT 1 FROM sqlite_master WHERE name='inventory_item'").fetchone():
            import json
            library = self.setup.root
            for entry in db.execute('SELECT source, identity, payload FROM inventory_item'):
                try:
                    value = json.loads(entry['payload'])
                except (TypeError, ValueError):
                    continue
                if not isinstance(value, dict) or not isinstance(value.get('paths'), list):
                    continue
                updated, changed = [], False
                for raw in value['paths']:
                    try:
                        relative = Path(raw).absolute().relative_to(library).as_posix()
                    except (TypeError, ValueError, OSError):
                        updated.append(raw)
                        continue
                    if relative in mapping:
                        updated.append(str((library / mapping[relative]).absolute()))
                        changed = True
                    else:
                        updated.append(raw)
                if changed:
                    value['paths'] = updated
                    db.execute('UPDATE inventory_item SET payload=? WHERE source=? AND identity=?', (json.dumps(value), entry['source'], entry['identity']))


class BulkMoveQueue:
    def __init__(self, moves):
        self.moves = moves
        self.executor = ThreadPoolExecutor(max_workers=1, thread_name_prefix='stories-bulk-library')

    def enqueue(self, db, actor, body):
        if not isinstance(body, dict):
            raise ValueError('Confirm the folder name to queue this move.')
        plan_id = self.moves.claim(db, actor, body.get('planId'), body.get('confirmation'))
        self.executor.submit(self._run, actor.id, plan_id)
        return {'planId': plan_id, 'state': 'executing',
                'message': 'The folder move is queued. Each file is copied and verified before the original is removed.'}

    def _run(self, actor_id, plan_id):
        db = self.moves.connect()
        try:
            self.moves.run_claimed(db, Principal(actor_id, is_admin=True), plan_id)
        except Exception:
            try:
                self.moves.recover(db)
            except Exception:
                return
        finally:
            db.close()


class BulkManualImport:
    """Match a staging folder to wanted jobs and import one confirmed batch."""

    def __init__(self, setup, engine):
        self.setup = setup
        self.engine = engine

    def ensure(self, db):
        db.row_factory = sqlite3.Row
        apply_schema(db)

    def recover(self, db):
        self.ensure(db)
        with bulk_file_lock(self.setup.database) as held:
            if not held:
                return
            with db:
                from .manual_match import recover
                recover(db)
                db.execute("""UPDATE bulk_import_batch SET state='failed', message=?
                    WHERE state='executing'""",
                    ('The server restarted during this batch. Review Wanted before importing again. Completed copies were kept.',))

    def preview(self, db, actor, body):
        from .operations import MISSING, ManualImport
        self.ensure(db)
        self._admin(db, actor)
        if not isinstance(body, dict):
            raise ValueError('Choose a folder in an approved import source.')
        limit, offset = page_bounds(body.get('limit'), body.get('offset'))
        if 'batchId' in body:
            identity = body['batchId']
            if (set(body) - {'batchId', 'limit', 'offset'} or not isinstance(identity, str)
                    or not PLAN_ID.fullmatch(identity) or not db.execute(
                        "SELECT 1 FROM bulk_import_batch WHERE id=? AND actor_id=? AND state='preview' AND expires_at>?",
                        (identity, actor.id, time.time())).fetchone()):
                raise ValueError('This import preview is unavailable. Scan the folder again.')
            return self._page(db, actor, identity, limit, offset)
        mount = body.get('mount', 'downloads')
        relative = body.get('path', '')
        importer = ManualImport(self.engine)
        root, folder = importer.resolve(relative, mount)
        if not folder.is_dir():
            raise ValueError('Choose a folder.')
        paths = self._scan(root, folder)
        jobs = self._jobs(db, MISSING)
        items = classify_imports(paths, jobs)
        batch_id = secrets.token_hex(16)
        now = time.time()
        counts = {state: sum(item['match_state'] == state for item in items) for state in ('matched', 'unmatched', 'ambiguous')}
        with db:
            db.execute('BEGIN IMMEDIATE')
            self._admin(db, actor)
            db.execute('''INSERT INTO bulk_import_batch(
                id,actor_id,mount,relative_path,state,created_at,expires_at,match_count,unmatched_count,ambiguous_count,message)
                VALUES(?,?,?,?,?,?,?,?,?,?,?)''', (
                batch_id, actor.id, mount, '' if folder == root else folder.relative_to(root).as_posix(), 'preview', now, now + 1800,
                counts['matched'], counts['unmatched'], counts['ambiguous'],
                'Preview only. Confirm one batch to import matched files. Nothing was imported.'))
            db.executemany('''INSERT INTO bulk_import_item(
                batch_id,ordinal,relative_path,job_id,catalog_title,unit_key,match_state,detail)
                VALUES(?,?,?,?,?,?,?,?)''', [
                (batch_id, index, item['relative_path'], item['job_id'], item['catalog_title'], item['unit_key'], item['match_state'], item['detail'])
                for index, item in enumerate(items)])
        return self._page(db, actor, batch_id, limit, offset)

    def execute(self, db, actor, body):
        self._admin(db, actor)
        with bulk_file_lock(self.setup.database) as held:
            if not held:
                raise ServiceError('Another library file operation is finishing. Retry shortly.')
            return self._execute(db, actor, body)

    def _execute(self, db, actor, body):
        from .operations import ManualImport
        self.ensure(db)
        self._admin(db, actor)
        if not isinstance(body, dict) or not isinstance(body.get('batchId'), str) or not PLAN_ID.fullmatch(body['batchId']):
            raise ValueError('Choose an import preview.')
        if not isinstance(body.get('confirmation'), str):
            raise ValueError('Type the confirmation shown on the preview before importing.')
        batch_id = body['batchId']
        with db:
            db.execute('BEGIN IMMEDIATE')
            self._admin(db, actor)
            if db.execute("SELECT 1 FROM bulk_import_batch WHERE state='executing' LIMIT 1").fetchone():
                raise ValueError('Finish the current import batch before starting another.')
            batch = db.execute('SELECT * FROM bulk_import_batch WHERE id=? AND actor_id=?', (batch_id, actor.id)).fetchone()
            if batch is None or batch['state'] != 'preview' or batch['expires_at'] < time.time():
                raise ValueError('This import preview expired or was already used.')
            expected = f"IMPORT {batch['match_count']}"
            if body['confirmation'] != expected or batch['match_count'] < 1:
                raise ValueError(f'Type {expected} to import this batch.' if batch['match_count'] else 'This preview has no one-to-one matches.')
            if db.execute("UPDATE bulk_import_batch SET state='executing', message=? WHERE id=? AND state='preview'",
                    ('Importing the confirmed batch.', batch_id)).rowcount != 1:
                raise ValueError('This import preview expired or was already used.')
            rows = db.execute("SELECT * FROM bulk_import_item WHERE batch_id=? AND match_state='matched' ORDER BY ordinal", (batch_id,)).fetchall()
        importer = ManualImport(self.engine)
        imported = 0
        try:
            for row in rows:
                try:
                    importer.run(db, actor, row['relative_path'], row['job_id'], batch['mount'])
                except Exception as error:
                    detail = str(error)[:300] or 'This file was not imported.'
                    with db:
                        db.execute("UPDATE bulk_import_item SET match_state='failed', detail=? WHERE batch_id=? AND ordinal=?", (detail, batch_id, row['ordinal']))
                        db.execute("""UPDATE bulk_import_item SET match_state='skipped', detail='Stopped after an earlier file in this batch.'
                            WHERE batch_id=? AND match_state='matched' AND ordinal>?""", (batch_id, row['ordinal']))
                        db.execute("""UPDATE bulk_import_batch SET state='failed', imported_count=?, message=? WHERE id=?""",
                            (imported, detail, batch_id))
                    raise ServiceError(detail) from None
                imported += 1
                with db:
                    db.execute("UPDATE bulk_import_item SET match_state='imported', detail='Imported. The source file was kept.' WHERE batch_id=? AND ordinal=?",
                        (batch_id, row['ordinal']))
                    db.execute('UPDATE bulk_import_batch SET imported_count=? WHERE id=?', (imported, batch_id))
        except ServiceError:
            raise
        with db:
            db.execute("""UPDATE bulk_import_batch SET state='complete', imported_count=?, message=? WHERE id=? AND state='executing'""",
                (imported, f'Imported {imported} files. Source files, request history and recycle retention were kept.', batch_id))
        return {'ok': True, 'batchId': batch_id, 'importedFiles': imported,
                'message': f'Imported {imported} files. Source files, request history and recycle retention were kept.'}

    def _scan(self, root, folder):
        found = []
        from .operations import SUPPORTED
        for current, dirs, names in os.walk(folder, followlinks=False):
            dirs[:] = sorted((name for name in dirs if not name.startswith('.') and not (Path(current) / name).is_symlink()), key=str.casefold)
            for name in sorted(names, key=str.casefold):
                if name.startswith('.'):
                    continue
                path = Path(current) / name
                if path.is_symlink() or not path.is_file() or path.suffix.lower() not in SUPPORTED:
                    continue
                if not path.resolve().is_relative_to(root):
                    continue
                found.append(path.relative_to(root).as_posix())
                if len(found) > 1000:
                    raise ValueError('This folder has more than 1000 importable files. Choose a smaller folder. Nothing was imported.')
        return found

    def _jobs(self, db, missing):
        import json
        from .operations import IMPORT_IN_PROGRESS
        marks = ','.join('?' * len(missing))
        rows = db.execute(f'''SELECT j.id, j.unit_key, j.state, j.message, j.client_id, c.title, c.kind, c.metadata
            FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id
            WHERE j.detached=0 AND j.client_id IS NULL AND j.state IN ({marks})
            ORDER BY j.id''', missing).fetchall()
        jobs = []
        for row in rows:
            if row['state'] in ('queued', 'searching', 'retrying'):
                continue
            if row['state'] == 'manual' and row['message'] in IMPORT_IN_PROGRESS:
                continue
            try:
                metadata = json.loads(row['metadata'] or '{}')
            except (TypeError, ValueError):
                metadata = {}
            jobs.append({'id': row['id'], 'title': row['title'], 'kind': row['kind'], 'unit_key': row['unit_key'],
                         'isbn': identifiers(metadata.get('isbn', []))})
        return jobs

    def _page(self, db, actor, batch_id, limit, offset):
        batch = db.execute('SELECT * FROM bulk_import_batch WHERE id=? AND actor_id=?', (batch_id, actor.id)).fetchone()
        if batch is None:
            raise ValueError('This import preview is unavailable.')
        total = batch['match_count'] + batch['unmatched_count'] + batch['ambiguous_count']
        rows = db.execute('''SELECT ordinal, relative_path, job_id, catalog_title, unit_key, match_state, detail
            FROM bulk_import_item WHERE batch_id=? ORDER BY ordinal LIMIT ? OFFSET ?''', (batch_id, limit, offset)).fetchall()
        return {'batchId': batch['id'], 'state': batch['state'], 'mount': batch['mount'], 'path': batch['relative_path'],
                'matchCount': batch['match_count'], 'unmatchedCount': batch['unmatched_count'], 'ambiguousCount': batch['ambiguous_count'],
                'importedCount': batch['imported_count'], 'total': total, 'limit': limit, 'offset': offset,
                'hasMore': offset + limit < total, 'truncated': False, 'confirmText': f"IMPORT {batch['match_count']}",
                'items': [{'ordinal': row['ordinal'], 'path': row['relative_path'], 'jobId': row['job_id'], 'title': row['catalog_title'], 'unit': row['unit_key'],
                           'state': row['match_state'], 'detail': row['detail']} for row in rows],
                'message': batch['message']}

    def _admin(self, db, actor):
        from .library_setup import LibrarySetup
        LibrarySetup.admin(db, actor)


class DuplicateEditionReport:
    """Read library paths that share a provider id or ISBN. Never changes files."""

    def __init__(self, setup):
        self.setup = setup

    def build(self, db, actor, limit=None, offset=None):
        from .library_setup import LibrarySetup
        LibrarySetup.admin(db, actor)
        limit, offset = page_bounds(limit, offset)
        groups = self.collect(db)
        page = groups[offset:offset + limit]
        return {'groups': page, 'total': len(groups), 'limit': limit, 'offset': offset,
                'hasMore': offset + limit < len(groups), 'readOnly': True, 'deletedFiles': 0,
                'message': 'This report only lists paths. It does not delete, merge or rename files.'}

    def collect(self, db):
        groups = {}
        self._from_inventory(db, groups)
        self._from_catalog(db, groups)
        self._from_folders(db, groups)
        result = []
        for key in sorted(groups):
            entry = groups[key]
            paths = [entry['paths'][path] for path in sorted(entry['paths'])]
            if len(paths) < 2:
                continue
            result.append({'provider': entry['provider'], 'providerId': entry['providerId'], 'kind': entry['kind'],
                           'pathCount': len(paths), 'paths': paths})
        return result

    def _add(self, groups, provider, kind, provider_id, path, title):
        provider = str(provider or '').casefold()
        if provider == 'isbn':
            code = isbn(provider_id)
            if not code:
                return
            provider_id = code
        elif provider not in PROVIDERS:
            return
        provider_id = str(provider_id).strip()
        if not provider_id or len(provider_id) > 40 or not path:
            return
        file = Path(path)
        try:
            if file.is_symlink() or not file.is_file():
                return
            file = file.absolute()
        except OSError:
            return
        if '.storiesonhand-recycle' in file.parts:
            return
        if not self._allowed(file):
            return
        key = ('isbn', provider_id) if provider == 'isbn' else (provider, (kind or '').casefold(), provider_id)
        bucket = groups.setdefault(key, {'provider': provider, 'providerId': provider_id, 'kind': (kind or '').casefold(), 'paths': {}})
        name = file.name
        current = bucket['paths'].get(str(file))
        record = {'path': str(file), 'kind': (kind or (current or {}).get('kind') or ''), 'title': title or (current or {}).get('title') or file.stem,
                  'edition': edition_label(name), 'quality': quality_label(name)}
        bucket['paths'][str(file)] = record

    def _allowed(self, path):
        options = self.setup.config.get('engine', {})
        roots = [self.setup.root, Path(options.get('existing_root', '/existing')).absolute(), Path(options.get('test_library', '/testing')).absolute()]
        return any(path.is_relative_to(root) for root in roots)

    def _from_inventory(self, db, groups):
        import json
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='inventory_item'").fetchone():
            return
        for _source, _identity, payload in db.execute('SELECT source, identity, payload FROM inventory_item'):
            try:
                entry = json.loads(payload)
            except (TypeError, ValueError):
                continue
            kind = entry.get('kind') if entry.get('kind') in KINDS else ''
            title = str(entry.get('title') or '')[:500]
            refs = list(entry.get('refs') or [])
            if entry.get('provider') in PROVIDERS and entry.get('providerId'):
                refs.append(f"{entry['provider']}:{kind}:{entry['providerId']}")
            for ref in refs:
                parsed = self._parse_ref(ref, kind)
                if parsed is None:
                    continue
                provider, ref_kind, provider_id = parsed
                for raw in entry.get('paths') or []:
                    self._add(groups, provider, ref_kind or kind, provider_id, raw, title)
            for code in identifiers(entry.get('isbn', [])):
                for raw in entry.get('paths') or []:
                    self._add(groups, 'isbn', kind, code, raw, title)

    def _from_catalog(self, db, groups):
        import json
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='acquisition_job'").fetchone():
            return
        options = self.setup.config.get('engine', {})
        library = self.setup.root
        existing = Path(options.get('existing_root', '/existing')).absolute()
        testing = Path(options.get('test_library', '/testing')).absolute()
        rows = db.execute('''SELECT c.kind, c.provider, c.provider_id, c.title, c.metadata, j.imported
            FROM catalog c JOIN acquisition_job j ON j.catalog_id=c.id
            WHERE j.detached=0 AND j.imported IS NOT NULL''')
        for row in rows:
            try:
                metadata = json.loads(row['metadata'] or '{}')
                imported = json.loads(row['imported'])
            except (TypeError, ValueError):
                continue
            if imported.get('existing'):
                base = existing
            elif imported.get('root') == 'library':
                base = library
            else:
                base = testing
            paths = []
            for relative in imported.get('files') or []:
                if not isinstance(relative, str):
                    continue
                paths.append(base / relative.lstrip('/'))
            for path in paths:
                if row['provider'] in PROVIDERS:
                    self._add(groups, row['provider'], row['kind'], row['provider_id'], path, row['title'])
                for code in identifiers(metadata.get('isbn', [])):
                    self._add(groups, 'isbn', row['kind'], code, path, row['title'])

    def _from_folders(self, db, groups):
        if not db.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone():
            return
        for kind, path in db.execute('SELECT kind, path FROM library_folder'):
            folder = Path(path)
            if folder.is_symlink() or not folder.is_dir():
                continue
            for current, dirs, names in os.walk(folder, followlinks=False):
                dirs[:] = [name for name in dirs if not name.startswith('.') and not (Path(current) / name).is_symlink() and '.storiesonhand-recycle' not in (Path(current) / name).parts]
                for name in names:
                    file = Path(current) / name
                    if file.is_symlink() or not file.is_file():
                        continue
                    self._note(groups, file, kind)

    def _note(self, groups, file, kind):
        suffix = file.suffix.lower()
        if suffix == '.nfo':
            target = self._sibling_video(file)
            for provider, provider_id in self._nfo_ids(file):
                self._add(groups, provider, kind, provider_id, target or file, (target or file).stem)
            return
        for provider, provider_id in PROVIDER_TOKEN.findall(file.name):
            self._add(groups, provider.casefold(), kind, provider_id, file, file.stem)
        if suffix == '.epub':
            record = self._epub(file, kind)
            if record:
                for code in identifiers(record.get('isbn', [])):
                    self._add(groups, 'isbn', kind, code, file, record.get('title') or file.stem)
        for raw in re.findall(r'(?i)\bisbn[-:\s]*([0-9Xx][0-9Xx\-]{8,20})', file.name):
            self._add(groups, 'isbn', kind, raw, file, file.stem)

    def _sibling_video(self, nfo):
        for suffix in VIDEO_SUFFIXES:
            candidate = nfo.with_suffix(suffix)
            if candidate.is_file() and not candidate.is_symlink():
                return candidate
        return None

    def _nfo_ids(self, path):
        from defusedxml import ElementTree as ET
        found = []
        try:
            if path.stat().st_size > 256 * 1024:
                return found
            root = ET.parse(path).getroot()
        except (OSError, ET.ParseError):
            return found
        for node in root.iter():
            label = node.tag.casefold()
            text = (node.text or '').strip()
            kind = (node.attrib.get('type') or '').casefold()
            if label == 'uniqueid' and kind in PROVIDERS and text:
                found.append((kind, text))
            elif label in ('tmdbid', 'tvdbid', 'imdbid') and text:
                found.append((label.removesuffix('id'), text))
        return found

    def _epub(self, path, kind):
        try:
            from .inventory import bibliographic
            return bibliographic(path, kind if kind in KINDS else 'book')
        except Exception:
            return None

    def _parse_ref(self, ref, fallback_kind):
        parts = str(ref).split(':')
        if not parts:
            return None
        provider = parts[0].casefold()
        if provider == 'isbn' and len(parts) >= 2:
            return 'isbn', fallback_kind, parts[-1]
        if provider not in PROVIDERS:
            return None
        if len(parts) == 3:
            return provider, parts[1].casefold(), parts[2]
        if len(parts) == 2:
            return provider, fallback_kind, parts[1]
        return None


def register(app, db, account, administrator, setup, engine):
    moves = BulkMoves(setup, engine)
    imports = BulkManualImport(setup, engine)
    from .manual_match import ReviewedImport
    reviewed = ReviewedImport(engine, app.secret_key)
    report = DuplicateEditionReport(setup)
    queue = BulkMoveQueue(moves)
    with closing(engine.connection()) as connection:
        moves.ensure(connection)
        imports.recover(connection)
        moves.recover(connection)
    app.extensions['bulk_moves'] = moves
    app.extensions['bulk_imports'] = imports
    app.extensions['duplicate_report'] = report
    app.extensions['bulk_move_queue'] = queue

    def result(operation, status=200):
        try:
            return jsonify(operation()), status
        except ValueError as error:
            return jsonify(message=str(error)), 400
        except ServiceError as error:
            return jsonify(message=str(error)), 422

    @app.post('/api/admin/library/move/execute')
    @administrator
    def move_execute():
        return result(lambda: queue.enqueue(db(), account(), request.get_json(silent=True)), 202)

    @app.get('/api/admin/library/move/<plan_id>')
    @administrator
    def move_status(plan_id):
        return result(lambda: moves.status(db(), account(), plan_id))

    @app.post('/api/admin/library/bulk-import/preview')
    @administrator
    def import_preview():
        return result(lambda: imports.preview(db(), account(), request.get_json(silent=True)))

    @app.post('/api/admin/library/bulk-import/execute')
    @administrator
    def import_execute():
        return result(lambda: imports.execute(db(), account(), request.get_json(silent=True)))

    @app.get('/api/admin/library/bulk-import/<batch_id>/<int:ordinal>/choices')
    @administrator
    def reviewed_choices(batch_id, ordinal):
        return result(lambda: reviewed.choices(db(), account(), batch_id, ordinal, request.args.get('q', '')))

    @app.post('/api/admin/library/bulk-import/<batch_id>/<int:ordinal>/match')
    @administrator
    def reviewed_match(batch_id, ordinal):
        body = request.get_json(silent=True)
        if not isinstance(body, dict) or set(body) not in ({'jobId'}, {'jobId','filenamePreset'}, {'preview'}):
            return jsonify(message='Preview a Wanted item, or confirm its reviewed import.'), 400
        if 'jobId' in body:
            return result(lambda: reviewed.preview(db(), account(), batch_id, ordinal, body['jobId'], body.get('filenamePreset','')))
        return result(lambda: reviewed.execute(db(), account(), batch_id, ordinal, body['preview']))

    @app.get('/api/admin/library/duplicates')
    @administrator
    def duplicates():
        return result(lambda: report.build(db(), account(), request.args.get('limit'), request.args.get('offset')))
