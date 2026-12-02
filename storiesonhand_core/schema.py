"""Ordered SQLite migrations for gather.sqlite3.

New tables belong here. Route handlers must not CREATE TABLE. Each migration
runs once, in order, and is safe to retry: statements use IF NOT EXISTS.
"""
from __future__ import annotations

import sqlite3

LATEST = 2

MIGRATIONS: tuple[str, ...] = (
    """
    CREATE TABLE IF NOT EXISTS book_position(
        owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
        catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
        edition TEXT NOT NULL,
        chapter INTEGER NOT NULL,
        offset INTEGER NOT NULL,
        PRIMARY KEY(owner_id, catalog_id, edition)
    );
    CREATE TABLE IF NOT EXISTS reader_device(
        id TEXT PRIMARY KEY,
        owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
        label TEXT NOT NULL,
        digest TEXT NOT NULL,
        expires INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS native_source_check(
        owner_id INTEGER PRIMARY KEY REFERENCES gather_user(id) ON DELETE CASCADE,
        checked REAL NOT NULL
    );
    CREATE TABLE IF NOT EXISTS taste_feedback(
        user_id INTEGER NOT NULL,
        catalog_id INTEGER NOT NULL,
        value INTEGER NOT NULL CHECK(value IN (-1, 1)),
        PRIMARY KEY(user_id, catalog_id)
    );
    CREATE TABLE IF NOT EXISTS request_state(
        request_id INTEGER PRIMARY KEY REFERENCES request(id),
        state TEXT NOT NULL,
        origin TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS owner_session(
        token_hash TEXT PRIMARY KEY,
        created REAL NOT NULL,
        seen REAL NOT NULL
    );
    """,
    """
    CREATE TABLE IF NOT EXISTS reading_folder_grant(
        id INTEGER PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
        folder_id INTEGER NOT NULL REFERENCES library_folder(id) ON DELETE CASCADE,
        created_by INTEGER NOT NULL REFERENCES gather_user(id),
        created_at TEXT NOT NULL,
        UNIQUE(user_id, folder_id)
    );
    CREATE INDEX IF NOT EXISTS reading_folder_grant_folder ON reading_folder_grant(folder_id);
    CREATE TABLE IF NOT EXISTS reading_title_exception(
        id INTEGER PRIMARY KEY,
        user_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
        catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
        effect TEXT NOT NULL CHECK(effect IN ('allow', 'deny')),
        created_by INTEGER NOT NULL REFERENCES gather_user(id),
        created_at TEXT NOT NULL,
        UNIQUE(user_id, catalog_id)
    );
    CREATE INDEX IF NOT EXISTS reading_title_exception_catalog ON reading_title_exception(catalog_id);
    CREATE TRIGGER IF NOT EXISTS reading_folder_grant_drop_devices
    AFTER DELETE ON reading_folder_grant
    BEGIN
        DELETE FROM reader_device WHERE owner_id = OLD.user_id;
    END;
    CREATE TRIGGER IF NOT EXISTS reading_title_deny_drop_devices
    AFTER INSERT ON reading_title_exception
    WHEN NEW.effect = 'deny'
    BEGIN
        DELETE FROM reader_device WHERE owner_id = NEW.user_id;
    END;
    CREATE TRIGGER IF NOT EXISTS reading_title_deny_update_drop_devices
    AFTER UPDATE OF effect ON reading_title_exception
    WHEN NEW.effect = 'deny' AND OLD.effect <> 'deny'
    BEGIN
        DELETE FROM reader_device WHERE owner_id = NEW.user_id;
    END;
    CREATE TRIGGER IF NOT EXISTS reading_title_allow_removed_drop_devices
    AFTER DELETE ON reading_title_exception
    WHEN OLD.effect = 'allow'
    BEGIN
        DELETE FROM reader_device WHERE owner_id = OLD.user_id;
    END;
    """,
)


def version(connection: sqlite3.Connection) -> int:
    row = connection.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version'").fetchone()
    if row is None:
        return 0
    stored = connection.execute('SELECT version FROM schema_version WHERE id=1').fetchone()
    return int(stored[0]) if stored else 0


def apply(connection: sqlite3.Connection) -> int:
    """Apply any missing migrations. A current database only reads its version."""
    current = version(connection)
    if current >= LATEST:
        return current
    connection.execute(
        """CREATE TABLE IF NOT EXISTS schema_version(
            id INTEGER PRIMARY KEY CHECK(id = 1),
            version INTEGER NOT NULL)""")
    current = version(connection)
    for number, script in enumerate(MIGRATIONS, start=1):
        if number <= current:
            continue
        connection.executescript(script)
        connection.execute(
            """INSERT INTO schema_version(id, version) VALUES(1, ?)
               ON CONFLICT(id) DO UPDATE SET version=excluded.version""",
            (number,))
        connection.commit()
        current = number
    return current
