"""Journaled same-filesystem library recovery; never copy or replace media."""
from contextlib import contextmanager
from pathlib import Path
import ctypes
import errno
import json
import os
import re
import secrets
import stat
import time

from .library_removal import fingerprint
from .services import ServiceError

DIRECTORY = '.storiesonhand-recycle'
SCHEMA = '''
CREATE TABLE IF NOT EXISTS media_recycle_batch(
 id TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL,actor_id INTEGER NOT NULL,
 title TEXT NOT NULL,root TEXT NOT NULL,created REAL NOT NULL,expires REAL NOT NULL,
 state TEXT NOT NULL,manifest TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS media_recycle_expiry ON media_recycle_batch(state,expires);
CREATE TABLE IF NOT EXISTS media_recycle_cleanup(batch_id TEXT PRIMARY KEY,last_attempt REAL NOT NULL);
CREATE TABLE IF NOT EXISTS media_recycle_inode(batch_id TEXT NOT NULL,device TEXT NOT NULL,inode TEXT NOT NULL,PRIMARY KEY(device,inode,batch_id));
'''


def relative(value):
    path = Path(value)
    if not isinstance(value, str) or not value or path.is_absolute() or '..' in path.parts or path == Path('.'):
        raise ServiceError('A recycle-bin path needs administrator review.')
    return path


@contextmanager
def parent(root, value, *, create=False):
    """Anchor every Linux parent lookup, including mkdir, without following links."""
    parts = relative(value).parts
    if os.open in os.supports_dir_fd:
        fd = os.open(root, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            for component in parts[:-1]:
                if create:
                    try: os.mkdir(component, 0o700, dir_fd=fd)
                    except FileExistsError: pass
                child = os.open(component, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=fd)
                os.close(fd)
                fd = child
            yield fd, parts[-1]
        finally:
            os.close(fd)
    else:
        current = root
        for component in parts[:-1]:
            current = current / component
            if create: current.mkdir(mode=0o700, exist_ok=True)
            if current.is_symlink() or not current.is_dir():
                raise ServiceError('Symbolic library folders cannot be changed.')
        yield None, root / value


def anchored_fingerprint(fd, name):
    value = os.stat(name, dir_fd=fd, follow_symlinks=False) if fd is not None else Path(name).lstat()
    if not stat.S_ISREG(value.st_mode): raise ServiceError('A recycle-bin file changed; its contents were kept.')
    return [value.st_dev, value.st_ino, value.st_size, value.st_mtime_ns, value.st_ctime_ns, value.st_nlink]


def move(root, source, destination, expected, *, check=None):
    """Atomic no-replace rename. Unsupported filesystems fail closed, without copying."""
    with parent(root, source) as (source_fd, source_name), parent(root, destination, create=True) as (target_fd, target_name):
        if anchored_fingerprint(source_fd, source_name) != expected:
            raise ServiceError('A file changed after review. Its contents were kept.')
        if check:check()
        if source_fd is None:
            # Windows rename refuses an existing destination.
            if os.name != 'nt': raise ServiceError('This system cannot safely recycle files.')
            os.rename(source_name, target_name)
        else:
            library = ctypes.CDLL(None, use_errno=True)
            rename = getattr(library, 'renameat2', None)
            if rename is None: raise ServiceError('This system does not support safe recycle-bin renames.')
            rename.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int, ctypes.c_char_p, ctypes.c_uint]
            rename.restype = ctypes.c_int
            if rename(source_fd, os.fsencode(source_name), target_fd, os.fsencode(target_name), 1):
                code = ctypes.get_errno()
                if code == errno.EEXIST: raise ServiceError('The destination already exists. No file was overwritten.')
                if code == errno.EXDEV: raise ServiceError('The recycle bin must be on the same filesystem as the library file.')
                raise ServiceError('The file could not be moved safely. Review its folder permissions.')
            os.fsync(source_fd)
            os.fsync(target_fd)
        actual = anchored_fingerprint(target_fd, target_name)
        if actual[:4] != expected[:4] or actual[5] != expected[5]:
            raise ServiceError('A moved file changed and needs review. No contents were deleted.')
        return actual


def retention_policy(db):
    row = db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()
    value = json.loads(row[0]) if row else {'days': 7, 'actor': None}
    return {'retentionDays': value['days']}


class RecycleBin:
    def __init__(self, guard):
        self.guard = guard
        self.db = guard.db
        self.root = guard.root
        self.db.executescript(SCHEMA)

    def policy(self):
        return retention_policy(self.db)

    def set_policy(self, principal, body):
        self.admin(principal)
        if not isinstance(body, dict) or set(body) != {'retentionDays'} or type(body['retentionDays']) is not int or not 0 <= body['retentionDays'] <= 30:
            raise ValueError('Choose Delete immediately (0), or a whole number from 1 to 30 days.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            self.admin(principal)
            self.db.execute("INSERT INTO engine_setting VALUES('recycle-retention',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                            (json.dumps({'days': body['retentionDays'], 'actor': principal.id}),))
            # A shorter policy applies to already retained files too. Cleanup is
            # journaled by the background worker, never a long settings request.
            self.db.execute("UPDATE media_recycle_batch SET expires=created+? WHERE state IN ('recycled','purging')", (body['retentionDays'] * 86400,))
        return self.policy()

    def admin(self, principal):
        if not principal.is_admin: raise PermissionError('Administrator access is required.')
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone():
            row = self.db.execute('SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?', (principal.id,)).fetchone()
            if not row or not row[0] or row[1] or row[2] is not None: raise PermissionError('Administrator access changed.')

    def _item(self, identity):
        row = self.db.execute('SELECT metadata FROM catalog WHERE id=?', (identity,)).fetchone()
        if not row: raise ServiceError('This recycle-bin title needs administrator review.')
        return json.loads(row[0])

    def _batch(self, principal, identity):
        self.admin(principal)
        if not isinstance(identity, str) or not re.fullmatch('[0-9a-f]{32}', identity): raise ValueError('Choose an existing recycle-bin item.')
        row = self.db.execute('SELECT * FROM media_recycle_batch WHERE id=?', (identity,)).fetchone()
        if not row: raise ValueError('This recycle-bin item is unavailable.')
        self.guard.authorize(principal, self._item(row['catalog_id']))
        if row['root'] != str(self.root): raise ServiceError('The configured library root changed. Review this recycle-bin item before proceeding.')
        return row, json.loads(row['manifest'])

    def _location(self, path):
        device = path.stat().st_dev
        roots = [p for p in self.guard.approved if p.is_dir() and path.is_relative_to(p) and p.is_relative_to(self.root) and p.stat().st_dev == device]
        if not roots: raise ServiceError('No approved recycle-bin folder exists on this file’s filesystem.')
        return max(roots, key=lambda p: len(p.parts)) / DIRECTORY

    def _private(self, folder, *, create=False):
        # Opening through a sentinel anchors the final directory too.
        value = str(folder.relative_to(self.root) / 'sentinel')
        with parent(self.root, value, create=create) as (fd, _):
            info = os.fstat(fd) if fd is not None else folder.lstat()
            if not stat.S_ISDIR(info.st_mode) or folder.is_symlink(): raise ServiceError('The recycle-bin folder is not a private directory.')
            if os.name == 'posix' and (info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) & 0o077):
                raise ServiceError('The recycle-bin folder must be private to the application account.')

    def _stored(self, entry, batch):
        path = self.root / relative(entry['stored'])
        original = self.root / relative(entry['path'])
        folder = self._location(original if original.exists() else path)
        if path.parent != folder / batch: raise ServiceError('The recycle-bin file location needs review.')
        self._private(folder)
        self._private(path.parent)
        return self.guard.safe(path, recycled=True)

    def recover(self, principal, identity):
        row, entries = self._batch(principal, identity)
        if row['state'] not in ('moving', 'restoring', 'review'): return row, entries
        for entry in entries:
            original = self.root / relative(entry['path'])
            stored = self.root / relative(entry['stored'])
            # A recorded inode and unchanged size/mtime are the only evidence
            # accepted after a crash between rename and journal commit.
            if stored.exists() or stored.is_symlink():
                actual = fingerprint(self._stored(entry, identity))
                expected = entry.get('storedFingerprint', entry['fingerprint'])
                if actual[:4] != expected[:4] or actual[5] != expected[5]: raise ServiceError('A retained file changed and needs review.')
                self._sync_peers(expected,actual,identity)
                entry.update(state='stored', storedFingerprint=actual)
            elif original.exists() and fingerprint(self.guard.safe(original))[:4] == entry['fingerprint'][:4]:
                if row['state']=='restoring':
                    actual=fingerprint(self.guard.safe(original))
                    expected=entry.get('storedFingerprint',entry['fingerprint'])
                    if actual[:4]!=expected[:4] or actual[5]!=expected[5]:raise ServiceError('A restored hardlink changed and needs review.')
                    self._sync_peers(expected,actual,identity)
                entry['state'] = 'restored' if row['state'] == 'restoring' or entry['state'] == 'restored' else 'unmoved'
            else:
                raise ServiceError('An interrupted recycle-bin operation needs administrator review. No files were deleted.')
        status = 'restored' if all(e['state'] == 'restored' for e in entries) else 'recycled' if all(e['state'] == 'stored' for e in entries) else 'review'
        self._save(identity, entries, status)
        return self._batch(principal, identity)

    def stage(self, principal, catalog_id, item, manifest, days, *, authorize=None):
        def check():
            self.guard.authorize(principal,item)
            if authorize:authorize()
        self.guard.authorize(principal, item)
        if authorize:authorize()
        identity = secrets.token_hex(16)
        entries = []
        for index, entry in enumerate(manifest):
            path = self.guard.safe(self.root / relative(entry['path']))
            folder = self._location(path)
            self._private(folder, create=True)
            self._private(folder / identity, create=True)
            entries.append(dict(entry, stored=str((folder / identity / (str(index) + path.suffix)).relative_to(self.root)), state='pending'))
        stamp = time.time()
        with self.db:
            self.db.execute('INSERT INTO media_recycle_batch VALUES(?,?,?,?,?,?,?,?,?)',
                            (identity, catalog_id, principal.id, item['title'], str(self.root), stamp, stamp + days * 86400, 'moving', json.dumps(entries)))
            self.db.executemany('INSERT OR IGNORE INTO media_recycle_inode VALUES(?,?,?)',[(identity,*map(str,entry['fingerprint'][:2])) for entry in entries])
        moved = {}
        try:
            for entry in entries:
                check()
                source = self.guard.safe(self.root / entry['path'])
                expected = entry['fingerprint']
                inode = tuple(expected[:2])
                if inode in moved:
                    current = fingerprint(source)
                    if current[:4] != expected[:4] or current[5] != expected[5]: raise ServiceError('A shared library file changed.')
                    expected = current
                with self.db:
                    self.db.execute('BEGIN IMMEDIATE')
                    check()
                    if self.policy()['retentionDays']!=days:raise ServiceError('Retention changed. Review the remaining files before continuing.')
                    entry['storedFingerprint'] = move(self.root, entry['path'], entry['stored'], expected,check=check)
                    self._sync_peers(expected,entry['storedFingerprint'],identity)
                    entry['state'] = 'stored'
                    moved[inode] = True
                    self._save(identity, entries, 'moving')
            # Renaming another name of a hardlinked inode can update its ctime.
            for entry in entries: entry['storedFingerprint'] = fingerprint(self._stored(entry, identity))
            self._save(identity, entries, 'recycled')
        except (OSError, ServiceError, PermissionError):
            self._save(identity, entries, 'review')
            raise ServiceError('Library removal stopped. Moved files are retained in the recycle bin for review; no media contents were deleted.') from None
        return identity

    def _save(self, identity, entries, state):
        with self.db: self.db.execute('UPDATE media_recycle_batch SET manifest=?,state=? WHERE id=?', (json.dumps(entries), state, identity))

    def _sync_peers(self,before,after,batch,*,removed=0):
        # A legitimate rename/unlink also changes fingerprints of retained names
        # in another batch. Update only names with the exact pre-operation record
        # and the exact resulting inode/size/mtime/link-count evidence.
        rows=self.db.execute("SELECT b.id,b.root,b.manifest FROM media_recycle_inode i JOIN media_recycle_batch b ON b.id=i.batch_id WHERE i.device=? AND i.inode=? AND b.id<>? AND b.state NOT IN ('purged','restored')",(*map(str,before[:2]),batch)).fetchall()
        for row in rows:
            if row['root']!=str(self.root):continue
            entries=json.loads(row['manifest']);changed=False
            for entry in entries:
                if entry['state']!='stored' or entry.get('storedFingerprint')!=before:continue
                actual=fingerprint(self._stored(entry,row['id']))
                valid=actual==after if after is not None else actual[:4]==before[:4] and actual[5]==before[5]-removed
                if not valid:raise ServiceError('A linked retained file changed and needs review.')
                entry['storedFingerprint']=actual;changed=True
            if changed:self.db.execute('UPDATE media_recycle_batch SET manifest=? WHERE id=?',(json.dumps(entries),row['id']))

    def list(self, principal, offset=0):
        self.admin(principal)
        if type(offset) is not int or not 0 <= offset <= 100000: raise ValueError('Choose a valid recycle-bin page.')
        from storiesonhand_core.content_policy import ContentPolicies
        policies = ContentPolicies(self.db)
        policy = policies.get(principal.id)
        items = []
        # Permission-filter before pagination so restricted titles and counts do
        # not leak to an administrator with a content limit.
        for row in self.db.execute("SELECT * FROM media_recycle_batch WHERE state NOT IN ('restored','purged') ORDER BY created DESC,id DESC"):
            if not policies.permits(policy, self._item(row['catalog_id'])): continue
            if offset: offset -= 1; continue
            entries = json.loads(row['manifest'])
            items.append({'id': row['id'], 'catalogId': row['catalog_id'], 'title': row['title'], 'deletedAt': row['created'], 'expiresAt': row['expires'],
                          'state': row['state'], 'fileCount': sum(e['state'] not in ('restored','purged') for e in entries),
                          'bytes': sum(e['fingerprint'][2] for e in entries if e['state'] not in ('restored','purged'))})
            if len(items) == 51: break
        self.admin(principal)
        if policies.get(principal.id)!=policy:raise PermissionError('Content permissions changed. Refresh the recycle bin.')
        return {'items': items[:50], 'hasMore': len(items) > 50, **self.policy()}

    def restore(self, principal, identity, confirmation):
        row, entries = self._batch(principal, identity)
        if confirmation != row['title']: raise ValueError('Type the title exactly to restore these files.')
        row, entries = self.recover(principal, identity)
        if row['state'] == 'restored':
            self._restore_status(principal,row,entries)
            return {'ok': True, 'restoredFiles': len(entries), 'message': 'These files are already restored. Restore does not resume acquisition.'}
        if row['state'] not in ('recycled','restoring','review'): raise ServiceError('This recycle-bin item needs review before it can be restored.')
        item = self._item(row['catalog_id'])
        if self.guard.active(row['catalog_id'], item): raise ServiceError('Wait for active downloads or imports before restoring this title.')
        # Check the entire plan before the first move. No existing destination
        # ever gets overwritten, including a newly imported replacement.
        for entry in entries:
            target = self.root / relative(entry['path'])
            if entry['state'] in ('restored','unmoved'):
                if fingerprint(self.guard.safe(target))[:4] != entry['fingerprint'][:4]: raise ServiceError('An already restored file changed. Review before continuing.')
                continue
            self.guard.safe(target, missing=True)
            if target.exists() or target.is_symlink(): raise ServiceError('An original filename is already in use. Nothing was overwritten; keep or move that copy first.')
            if fingerprint(self._stored(entry, identity)) != entry['storedFingerprint']: raise ServiceError('A retained file changed. Its contents were kept for review.')
        self._save(identity, entries, 'restoring')
        try:
            for entry in entries:
                if entry['state'] in ('restored','unmoved'): continue
                self.guard.authorize(principal, item)
                self.guard.safe(self.root / entry['path'], missing=True)
                source = self._stored(entry, identity)
                expected = fingerprint(source)
                if expected[:4] != entry['storedFingerprint'][:4] or expected[5] != entry['storedFingerprint'][5]: raise ServiceError('A retained file changed.')
                with self.db:
                    self.db.execute('BEGIN IMMEDIATE')
                    self.guard.authorize(principal,item)
                    if self.guard.active(row['catalog_id'],item):raise ServiceError('Wait for active downloads or imports before restoring this title.')
                    actual=move(self.root, entry['stored'], entry['path'], expected,check=lambda:self.guard.authorize(principal,item))
                    self._sync_peers(expected,actual,identity)
                    entry['state'] = 'restored'
                    self._save(identity, entries, 'restoring')
            self._restore_status(principal,row,entries)
            self._save(identity, entries, 'restored')
        except (OSError, ServiceError, PermissionError):
            raise ServiceError('Restore stopped safely. Restored files stay in place and the remaining files stay in the recycle bin. Review before retrying.') from None
        self._clean(entries)
        from .library_removal import retired
        return {'ok': True, 'restoredFiles': len(entries), 'monitoringPaused': retired(self.db,item['ref']), 'message': 'Library files restored. Restore does not resume acquisition; history and recommendations were kept.'}

    def _restore_status(self,principal,batch,entries):
        item=self._item(batch['catalog_id']);known={str(Path(e['path'])):e['fingerprint'] for e in entries}
        ids=self.guard.catalog_ids(batch['catalog_id'],item)
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            self.guard.authorize(principal,item)
            for job in self.db.execute("SELECT id,imported FROM acquisition_job WHERE catalog_id IN ("+','.join('?' for _ in ids)+") AND state='removed' AND imported IS NOT NULL AND detached=0",ids).fetchall():
                data=json.loads(job['imported'])
                if data.get('root')!='library' and not data.get('existing'):continue
                names=data.get('files',[])
                if not names:continue
                verified=True
                for name in names:
                    key=str(relative(name))
                    if key not in known:verified=False;break
                    try:actual=fingerprint(self.guard.safe(self.root/key))
                    except (OSError,ServiceError):verified=False;break
                    if actual[:4]!=known[key][:4]:verified=False;break
                if verified:
                    self.guard.authorize(principal,item)
                    self.db.execute("UPDATE acquisition_job SET state='available',progress=100,message='Library files restored. Restore does not resume automatic acquisition.' WHERE id=? AND state='removed'",(job['id'],))

    def purge(self, principal, identity, confirmation, *, limit=10000, automatic=False):
        row, entries = self._batch(principal, identity)
        if confirmation != row['title']: raise ValueError('Type the title exactly to permanently delete these files.')
        if row['state'] not in ('recycled','purging'): raise ServiceError('This recycle-bin item needs review before permanent deletion.')
        if row['state']=='purging':
            missing={};snapshots={}
            for entry in entries:
                if entry['state']=='purged':continue
                path=self.root/relative(entry['stored'])
                self._private(path.parent)
                if not path.exists() and not path.is_symlink():
                    key=tuple(entry['fingerprint'][:2]);missing[key]=missing.get(key,0)+1
                    snapshots[key]=entry['storedFingerprint']
                    entry['state']='purged'
            for entry in entries:
                if entry['state']=='purged':continue
                previous=entry['storedFingerprint'];count=missing.get(tuple(previous[:2]),0)
                if count:
                    current=fingerprint(self._stored(entry,identity))
                    if current[:4]!=previous[:4] or current[5]!=previous[5]-count:raise ServiceError('A retained hardlink changed during interrupted cleanup.')
                    entry['storedFingerprint']=current
            for key,count in missing.items():self._sync_peers(snapshots[key],None,identity,removed=count)
            self._save(identity,entries,'purging')
        for entry in entries:
            if entry['state'] == 'purged': continue
            if fingerprint(self._stored(entry, identity)) != entry['storedFingerprint']: raise ServiceError('A retained file changed. It was kept for review.')
        self._save(identity, entries, 'purging')
        count = 0
        item = self._item(row['catalog_id'])
        for entry in entries:
            if entry['state'] == 'purged': continue
            self.guard.authorize(principal, item)
            if automatic:
                fresh=self.db.execute('SELECT expires FROM media_recycle_batch WHERE id=?',(identity,)).fetchone()
                if not fresh or fresh[0]>time.time():break
            path = self._stored(entry, identity)
            def authorize_delete():
                self.guard.authorize(principal,item)
                if automatic and self.db.execute('SELECT expires FROM media_recycle_batch WHERE id=?',(identity,)).fetchone()[0]>time.time():
                    raise ServiceError('Retention was extended. Unexpired files were kept.')
            with self.db:
                self.db.execute('BEGIN IMMEDIATE')
                authorize_delete()
                self.guard.unlink_verified(self.root, str(path.relative_to(self.root)), entry['storedFingerprint'],check=authorize_delete)
                self._sync_peers(entry['storedFingerprint'],None,identity,removed=1)
                entry['state'] = 'purged'
                count += 1
                # Removing one name changes ctime/nlink for other retained hardlinks.
                for other in entries:
                    if other['state'] != 'purged' and other['fingerprint'][:2] == entry['fingerprint'][:2]:
                        current = fingerprint(self._stored(other, identity))
                        prior = other['storedFingerprint']
                        if current[:4] != prior[:4] or current[5] != prior[5] - 1: raise ServiceError('A shared retained file changed.')
                        other['storedFingerprint'] = current
                self._save(identity, entries, 'purging')
            if count >= limit: break
        complete = all(e['state'] == 'purged' for e in entries)
        if complete:
            self._save(identity, entries, 'purged')
            self._clean(entries)
        return {'ok': True, 'complete': complete, 'purgedFiles': count, 'message': 'Retained files permanently deleted.' if complete else 'Expired files are being removed in small batches.'}

    def cleanup_expired(self):
        row = self.db.execute("SELECT value FROM engine_setting WHERE key='recycle-retention'").fetchone()
        from storiesonhand_core.library import Principal
        batch = self.db.execute("SELECT b.id,b.title,b.actor_id FROM media_recycle_batch b LEFT JOIN media_recycle_cleanup c ON b.id=c.batch_id WHERE b.expires<=? AND b.state IN ('recycled','purging') ORDER BY COALESCE(c.last_attempt,0),b.expires LIMIT 1", (time.time(),)).fetchone()
        if batch:
            with self.db:self.db.execute('INSERT INTO media_recycle_cleanup VALUES(?,?) ON CONFLICT(batch_id) DO UPDATE SET last_attempt=excluded.last_attempt',(batch['id'],time.time()))
            actor = json.loads(row[0])['actor'] if row else batch['actor_id']
            self.purge(Principal(actor, is_admin=True), batch['id'], batch['title'], limit=100, automatic=True)

    def _clean(self, entries):
        for folder in { (self.root / e['stored']).parent for e in entries }:
            # Only remove this batch's empty directories; never the media root.
            try:
                self._private(folder)
                folder.rmdir()
            except (OSError, ServiceError): pass
