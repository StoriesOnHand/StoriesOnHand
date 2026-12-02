"""Folder grants and per-title exceptions for shared reading.

Age, category, and administrator blocks are a hard deny. A folder grant or a
per-title allow cannot override them. Revoking a grant or an allow, and saving
a deny, drops that member's OPDS device credentials.
"""
from __future__ import annotations

import sqlite3
from datetime import datetime, timezone
from pathlib import Path

from .content_policy import ContentPolicies
from .profiles import Profiles
from .schema import apply

READING_KINDS = ('book', 'audiobook', 'manga', 'manhwa', 'comic', 'webtoon')


def _now():
    return datetime.now(timezone.utc).replace(microsecond=0).isoformat()


class ReadingAccess:
    def __init__(self, db: sqlite3.Connection):
        self.db = db
        apply(db)

    def gate(self, principal, item, catalog_id):
        """'denied', 'title' (any matched file), or 'limited' (own file or a granted folder)."""
        if not self._account_open(principal) or not self._policy_allows(principal, item) or self._blocked(item):
            return 'denied'
        if self.effect(principal.id, catalog_id) == 'deny':
            return 'denied'
        if principal.is_admin or self.effect(principal.id, catalog_id) == 'allow':
            return 'title'
        return 'limited'

    def can_read(self, principal, item, catalog_id, *, path=None, request_owner=False, from_own_job=False, gate=None):
        """One file decision. Age and a per-title deny win over every allow."""
        gate = gate or self.gate(principal, item, catalog_id)
        if gate == 'denied':
            return False
        if gate == 'title' or request_owner or from_own_job:
            return True
        return path is not None and self.covers(principal.id, path)

    def has_grant(self, user_id):
        return self.db.execute(
            'SELECT 1 FROM reading_folder_grant WHERE user_id=? LIMIT 1', (user_id,)).fetchone() is not None

    def effect(self, user_id, catalog_id):
        row = self.db.execute(
            'SELECT effect FROM reading_title_exception WHERE user_id=? AND catalog_id=?',
            (user_id, catalog_id)).fetchone()
        return row[0] if row else None

    def covers(self, user_id, path):
        """True when path is a file inside a folder granted to this member."""
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='library_folder'").fetchone() is None:
            return False
        try:
            resolved = Path(path).resolve(strict=False)
        except OSError:
            return False
        rows = self.db.execute(
            """SELECT f.path FROM reading_folder_grant g
               JOIN library_folder f ON f.id=g.folder_id
               WHERE g.user_id=?""", (user_id,))
        for (folder,) in rows:
            try:
                root = Path(folder).resolve(strict=False)
            except OSError:
                continue
            if resolved != root and resolved.is_relative_to(root):
                return True
        return False

    def overview(self, actor):
        self._admin(actor)
        self._folders_ready()
        folders = [{'id': row[0], 'name': row[1], 'path': row[2], 'kind': row[3]}
                   for row in self.db.execute(
                       f"""SELECT id, name, path, kind FROM library_folder
                           WHERE kind IN ({','.join('?' for _ in READING_KINDS)})
                           ORDER BY name, id""", READING_KINDS)]
        users = [{'id': row[0], 'username': row[1], 'displayName': row[2]}
                 for row in self.db.execute(
                     """SELECT id, username, display_name FROM gather_user
                        WHERE disabled=0 AND merged_into IS NULL
                        ORDER BY display_name, id LIMIT 300""")]
        grants = [{'id': row[0], 'userId': row[1], 'folderId': row[2], 'createdAt': row[3]}
                  for row in self.db.execute(
                      """SELECT id, user_id, folder_id, created_at FROM reading_folder_grant
                         ORDER BY id LIMIT 200""")]
        exceptions = [{'id': row[0], 'userId': row[1], 'catalogId': row[2], 'title': row[3],
                       'effect': row[4], 'createdAt': row[5]}
                      for row in self.db.execute(
                          """SELECT e.id, e.user_id, e.catalog_id, c.title, e.effect, e.created_at
                             FROM reading_title_exception e JOIN catalog c ON c.id=e.catalog_id
                             ORDER BY e.id LIMIT 200""")]
        return {'folders': folders, 'users': users, 'grants': grants, 'exceptions': exceptions}

    def grant_folder(self, actor, user_id, folder_id):
        self._admin(actor)
        self._member(user_id)
        folder = self._reading_folder(folder_id)
        if self.db.execute(
                'SELECT 1 FROM reading_folder_grant WHERE user_id=? AND folder_id=?',
                (user_id, folder_id)).fetchone():
            raise ValueError('This member already has access to that folder.')
        stamp = _now()
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            if not self._account_open_id(actor.id) or not actor.is_admin:
                raise PermissionError('Only an active administrator can grant reading access.')
            identity = self.db.execute(
                """INSERT INTO reading_folder_grant(user_id, folder_id, created_by, created_at)
                   VALUES(?,?,?,?)""",
                (user_id, folder_id, actor.id, stamp)).lastrowid
        return {'id': identity, 'userId': user_id, 'folderId': folder_id,
                'folderName': folder[0], 'createdAt': stamp,
                'message': 'Folder access saved. It does not override age limits or a title deny.'}

    def revoke_folder(self, actor, grant_id):
        self._admin(actor)
        if type(grant_id) is not int or grant_id < 1:
            raise ValueError('Choose a folder grant.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            row = self.db.execute(
                'SELECT user_id, folder_id FROM reading_folder_grant WHERE id=?', (grant_id,)).fetchone()
            if row is None:
                raise ValueError('That folder grant is no longer active.')
            removed = self._drop_devices(row[0])
            self.db.execute('DELETE FROM reading_folder_grant WHERE id=?', (grant_id,))
        return {'ok': True, 'userId': row[0], 'folderId': row[1], 'devicesRevoked': removed,
                'message': 'Folder access removed. That member\'s phone reading apps were signed out.'}

    def save_exception(self, actor, user_id, catalog_id, effect):
        self._admin(actor)
        self._member(user_id)
        if effect not in ('allow', 'deny'):
            raise ValueError('Choose allow or deny for this title.')
        title = self._reading_title(catalog_id)
        previous = self.effect(user_id, catalog_id)
        stamp = _now()
        tightened = effect == 'deny' and previous != 'deny'
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            removed = self._drop_devices(user_id) if tightened else 0
            self.db.execute(
                """INSERT INTO reading_title_exception(user_id, catalog_id, effect, created_by, created_at)
                   VALUES(?,?,?,?,?)
                   ON CONFLICT(user_id, catalog_id) DO UPDATE SET
                     effect=excluded.effect, created_by=excluded.created_by, created_at=excluded.created_at""",
                (user_id, catalog_id, effect, actor.id, stamp))
            identity = self.db.execute(
                'SELECT id FROM reading_title_exception WHERE user_id=? AND catalog_id=?',
                (user_id, catalog_id)).fetchone()[0]
        message = ('Title denied. Phone reading apps for this member were signed out.'
                   if tightened else 'Title exception saved. Age limits still apply.')
        return {'id': identity, 'userId': user_id, 'catalogId': catalog_id, 'title': title,
                'effect': effect, 'devicesRevoked': removed, 'message': message}

    def revoke_exception(self, actor, exception_id):
        self._admin(actor)
        if type(exception_id) is not int or exception_id < 1:
            raise ValueError('Choose a title exception.')
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            row = self.db.execute(
                'SELECT user_id, catalog_id, effect FROM reading_title_exception WHERE id=?',
                (exception_id,)).fetchone()
            if row is None:
                raise ValueError('That title exception is no longer active.')
            removed = self._drop_devices(row[0]) if row[2] == 'allow' else 0
            self.db.execute('DELETE FROM reading_title_exception WHERE id=?', (exception_id,))
        return {'ok': True, 'userId': row[0], 'catalogId': row[1], 'effect': row[2],
                'devicesRevoked': removed,
                'message': 'Title exception removed.' + (
                    ' That member\'s phone reading apps were signed out.' if removed else '')}

    def _drop_devices(self, user_id):
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='reader_device'").fetchone() is None:
            return 0
        return self.db.execute('DELETE FROM reader_device WHERE owner_id=?', (user_id,)).rowcount

    def _policy_allows(self, principal, item):
        policies = ContentPolicies(self.db)
        return policies.permits(policies.get(principal.id), item)

    def _blocked(self, item):
        ref = item.get('ref')
        if not ref or self.db.execute("SELECT 1 FROM sqlite_master WHERE name='blocked_title'").fetchone() is None:
            return False
        return self.db.execute('SELECT 1 FROM blocked_title WHERE ref=?', (ref,)).fetchone() is not None

    def _account_open(self, principal):
        return self._account_open_id(principal.id)

    def _account_open_id(self, user_id):
        if self.db.execute("SELECT 1 FROM sqlite_master WHERE name='gather_user'").fetchone() is None:
            return True
        user = self.db.execute(
            'SELECT disabled, merged_into FROM gather_user WHERE id=?', (user_id,)).fetchone()
        # A domain principal used by tests may have a request without an account row.
        if user is None:
            return True
        return not user[0] and user[1] is None

    def _admin(self, actor):
        if not getattr(actor, 'is_admin', False):
            raise PermissionError('Only administrators can manage reading access.')

    def _member(self, user_id):
        if type(user_id) is not int or user_id < 1:
            raise ValueError('Choose a member.')
        row = self.db.execute(
            'SELECT disabled, merged_into FROM gather_user WHERE id=?', (user_id,)).fetchone()
        if row is None or row[0] or row[1] is not None:
            raise ValueError('Choose an active member.')

    def _folders_ready(self):
        Profiles(self.db)

    def _reading_folder(self, folder_id):
        if type(folder_id) is not int or folder_id < 1:
            raise ValueError('Choose a reading folder.')
        self._folders_ready()
        row = self.db.execute(
            'SELECT name, kind FROM library_folder WHERE id=?', (folder_id,)).fetchone()
        if row is None or row[1] not in READING_KINDS:
            raise ValueError('Choose a book, audiobook, or illustrated reading folder.')
        return row

    def _reading_title(self, catalog_id):
        if type(catalog_id) is not int or catalog_id < 1:
            raise ValueError('Choose a title.')
        row = self.db.execute('SELECT title, kind FROM catalog WHERE id=?', (catalog_id,)).fetchone()
        if row is None or row[1] not in READING_KINDS:
            raise ValueError('Choose a book, audiobook, or illustrated title.')
        return row[0]
