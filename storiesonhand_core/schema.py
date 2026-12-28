"""Ordered SQLite migrations for gather.sqlite3.

New tables belong here. Route handlers must not CREATE TABLE. Each migration
runs once, in order, and is safe to retry: statements use IF NOT EXISTS.
"""
from __future__ import annotations

import sqlite3
from .profiles import PROFILE_SCHEMA

LATEST = 13

NOTEBOOK_SCHEMA = """
CREATE TABLE IF NOT EXISTS imported_reader_notebook (
  id INTEGER PRIMARY KEY,
  owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
  catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
  edition TEXT NOT NULL CHECK(length(edition)=64),
  digest TEXT NOT NULL CHECK(length(digest)=64),
  markdown TEXT NOT NULL,
  UNIQUE(owner_id,catalog_id,edition,digest)
) STRICT;
"""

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
    """
    CREATE TABLE IF NOT EXISTS library_bulk_move (
      id TEXT PRIMARY KEY CHECK(length(id)=32),
      actor_id INTEGER NOT NULL CHECK(actor_id>0),
      source_folder_id INTEGER NOT NULL CHECK(source_folder_id>0),
      destination_folder_id INTEGER NOT NULL CHECK(destination_folder_id>0),
      source_path TEXT NOT NULL CHECK(length(source_path) BETWEEN 1 AND 1000),
      destination_path TEXT NOT NULL CHECK(length(destination_path) BETWEEN 1 AND 1000),
      kind TEXT NOT NULL CHECK(kind IN ('movie','tv','anime','book','audiobook','manga','manhwa','comic','webtoon')),
      state TEXT NOT NULL CHECK(state IN ('preview','executing','complete','recovered','failed')),
      created_at REAL NOT NULL,
      expires_at REAL NOT NULL,
      total_files INTEGER NOT NULL CHECK(total_files>=0),
      total_bytes INTEGER NOT NULL CHECK(total_bytes>=0),
      conflict_count INTEGER NOT NULL CHECK(conflict_count>=0),
      unsupported_count INTEGER NOT NULL CHECK(unsupported_count>=0),
      same_filesystem INTEGER NOT NULL CHECK(same_filesystem IN (0,1)),
      writable INTEGER NOT NULL CHECK(writable IN (0,1)),
      free_bytes INTEGER NOT NULL CHECK(free_bytes>=0),
      moved_files INTEGER NOT NULL DEFAULT 0 CHECK(moved_files>=0),
      message TEXT NOT NULL DEFAULT ''
    ) STRICT;
    CREATE TABLE IF NOT EXISTS library_bulk_move_file (
      plan_id TEXT NOT NULL,
      ordinal INTEGER NOT NULL CHECK(ordinal>=0),
      relative_path TEXT NOT NULL CHECK(length(relative_path) BETWEEN 1 AND 1000),
      bytes INTEGER NOT NULL CHECK(bytes>=0),
      sha256 TEXT NOT NULL CHECK(length(sha256)=64),
      device INTEGER NOT NULL,
      inode INTEGER NOT NULL,
      mtime_ns INTEGER NOT NULL,
      conflict INTEGER NOT NULL CHECK(conflict IN (0,1)),
      file_state TEXT NOT NULL CHECK(file_state IN ('planned','copying','copied','linked','verified','source_removed','done','conflict')),
      PRIMARY KEY (plan_id, ordinal)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS library_bulk_move_journal (
      plan_id TEXT NOT NULL,
      ordinal INTEGER NOT NULL CHECK(ordinal>=0),
      phase TEXT NOT NULL CHECK(phase IN ('copy','link','verify','unlink','rollback')),
      outcome TEXT NOT NULL CHECK(outcome IN ('started','ok','refused','failed')),
      recorded_at REAL NOT NULL,
      PRIMARY KEY (plan_id, ordinal, phase)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS library_bulk_move_state ON library_bulk_move(state);
    CREATE TABLE IF NOT EXISTS bulk_import_batch (
      id TEXT PRIMARY KEY CHECK(length(id)=32),
      actor_id INTEGER NOT NULL CHECK(actor_id>0),
      mount TEXT NOT NULL CHECK(mount IN ('downloads','staging')),
      relative_path TEXT NOT NULL CHECK(length(relative_path)<=1000),
      state TEXT NOT NULL CHECK(state IN ('preview','executing','complete','failed')),
      created_at REAL NOT NULL,
      expires_at REAL NOT NULL,
      match_count INTEGER NOT NULL CHECK(match_count>=0),
      unmatched_count INTEGER NOT NULL CHECK(unmatched_count>=0),
      ambiguous_count INTEGER NOT NULL CHECK(ambiguous_count>=0),
      imported_count INTEGER NOT NULL DEFAULT 0 CHECK(imported_count>=0),
      message TEXT NOT NULL DEFAULT ''
    ) STRICT;
    CREATE TABLE IF NOT EXISTS bulk_import_item (
      batch_id TEXT NOT NULL,
      ordinal INTEGER NOT NULL CHECK(ordinal>=0),
      relative_path TEXT NOT NULL CHECK(length(relative_path) BETWEEN 1 AND 1000),
      job_id INTEGER,
      catalog_title TEXT NOT NULL DEFAULT '',
      unit_key TEXT NOT NULL DEFAULT '',
      match_state TEXT NOT NULL CHECK(match_state IN ('matched','unmatched','ambiguous','imported','failed','skipped')),
      detail TEXT NOT NULL DEFAULT '',
      PRIMARY KEY (batch_id, ordinal)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS bulk_import_batch_state ON bulk_import_batch(state);
    """,
    """
    CREATE TABLE IF NOT EXISTS book_annotation(
        id INTEGER PRIMARY KEY,
        owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
        catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
        edition TEXT NOT NULL CHECK(length(edition)=64),
        kind TEXT NOT NULL CHECK(kind IN ('bookmark', 'note')),
        chapter INTEGER NOT NULL CHECK(chapter>=0 AND chapter<2500),
        offset INTEGER NOT NULL CHECK(offset BETWEEN 0 AND 10000),
        text TEXT NOT NULL CHECK((kind='bookmark' AND text='') OR (kind='note' AND length(text) BETWEEN 1 AND 1000)),
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS book_annotation_scope ON book_annotation(owner_id,catalog_id,edition,id);
    CREATE UNIQUE INDEX IF NOT EXISTS book_bookmark_position
        ON book_annotation(owner_id,catalog_id,edition,chapter,offset) WHERE kind='bookmark';
    """,
    """
    CREATE TABLE IF NOT EXISTS subtitle_folder_language (
      folder_id INTEGER NOT NULL REFERENCES library_folder(id) ON DELETE CASCADE,
      language TEXT NOT NULL,
      ordinal INTEGER NOT NULL CHECK(ordinal BETWEEN 0 AND 4),
      PRIMARY KEY(folder_id, language), UNIQUE(folder_id, ordinal)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS audiobook_progress_snapshot (
      user_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
      source_key TEXT NOT NULL, item_id TEXT NOT NULL,
      position REAL NOT NULL CHECK(position >= 0),
      duration REAL NOT NULL CHECK(duration >= position),
      finished INTEGER NOT NULL CHECK(finished IN (0,1)),
      updated INTEGER NOT NULL CHECK(updated >= 0),
      PRIMARY KEY(user_id, source_key, item_id)
    ) STRICT;
    """,
    """
    CREATE TABLE IF NOT EXISTS release_block (
      fingerprint TEXT PRIMARY KEY CHECK(length(fingerprint)=64),
      catalog_id INTEGER NOT NULL, title TEXT NOT NULL, provider TEXT NOT NULL,
      protocol TEXT NOT NULL, created_at INTEGER NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS release_history (
      id INTEGER PRIMARY KEY AUTOINCREMENT, catalog_id INTEGER NOT NULL,
      job_id INTEGER NOT NULL, fingerprint TEXT NOT NULL,
      title TEXT NOT NULL, provider TEXT NOT NULL, protocol TEXT NOT NULL,
      event TEXT NOT NULL CHECK(event IN ('grabbed','imported','failed')),
      created_at INTEGER NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS release_history_age ON release_history(created_at);
    CREATE INDEX IF NOT EXISTS release_history_event ON release_history(event,id DESC);
    """,
    """
    CREATE TABLE IF NOT EXISTS seerr_list_import (
      source TEXT NOT NULL,
      list_kind TEXT NOT NULL CHECK(list_kind IN ('watchlist','blocklist')),
      source_user_id INTEGER NOT NULL, media_type TEXT NOT NULL,
      tmdb_id TEXT NOT NULL,
      PRIMARY KEY(source,list_kind,source_user_id,media_type,tmdb_id)
    ) STRICT;
    """,
    NOTEBOOK_SCHEMA,
    """
    CREATE TABLE IF NOT EXISTS native_audio_position (
      owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
      catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
      edition TEXT NOT NULL CHECK(length(edition)=64),
      position REAL NOT NULL CHECK(position>=0),
      duration REAL NOT NULL CHECK(duration>=position AND duration<=172800),
      finished INTEGER NOT NULL CHECK(finished IN (0,1)),
      revision TEXT NOT NULL CHECK(length(revision)=24),
      updated INTEGER NOT NULL,
      PRIMARY KEY(owner_id,catalog_id,edition)
    ) STRICT;
    """,
    # Also reconcile previews that used migration 8 for the Seerr tables.
    NOTEBOOK_SCHEMA + """
    CREATE TABLE IF NOT EXISTS imported_video_policy (
      owner_id INTEGER PRIMARY KEY REFERENCES gather_user(id) ON DELETE CASCADE,
      settings TEXT NOT NULL
    ) STRICT;
    CREATE TABLE IF NOT EXISTS imported_series_budget (
      owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
      created REAL NOT NULL,
      seasons INTEGER NOT NULL CHECK(seasons BETWEEN 1 AND 1001)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS imported_series_budget_window
      ON imported_series_budget(owner_id,created);
    """,
    """
    CREATE TABLE IF NOT EXISTS arr_naming_migration (
      id TEXT PRIMARY KEY,
      actor INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
      source TEXT NOT NULL CHECK(source IN ('sonarr','radarr')),
      created INTEGER NOT NULL,
      status TEXT NOT NULL CHECK(status IN ('preview','applied','undone')),
      changes TEXT NOT NULL
    ) STRICT;
    CREATE INDEX IF NOT EXISTS arr_naming_migration_actor ON arr_naming_migration(actor,created);
    """,
    """
    CREATE TABLE IF NOT EXISTS import_list_exclusion (
      identity_type TEXT NOT NULL CHECK(identity_type IN ('tmdb-movie','tvdb-series')),
      external_id INTEGER NOT NULL CHECK(external_id BETWEEN 1 AND 2147483647),
      plan TEXT NOT NULL,
      PRIMARY KEY(identity_type,external_id)
    ) STRICT;
    CREATE INDEX IF NOT EXISTS import_list_exclusion_plan ON import_list_exclusion(plan);
    """,
    PROFILE_SCHEMA,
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
    if current > LATEST:
        import os
        if (current != 15 or os.getenv('STORIESONHAND_STATE_MODE') != 'converted'
                or not connection.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name='python_bridge'").fetchone()):
            raise RuntimeError('state: unexpected schema version')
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
