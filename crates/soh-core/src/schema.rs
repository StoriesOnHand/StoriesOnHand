//! Ordered SQLite migrations shared with Python `storiesonhand_core.schema`.
//!
//! [`initialize`] mirrors `schema.apply`: numbered migrations are applied in
//! order and recorded in `schema_version`. The final migration reuses
//! [`crate::profiles::SCHEMA`] rather than maintaining a conflicting copy.
//! It also performs the `library_folder.routing_tags` reconciliation done by
//! Python's `Profiles` startup, so legacy Python databases are immediately safe
//! for Rust callers. Feature modules may still run their own `IF NOT EXISTS`
//! schemas; doing so before or after this initializer is harmless.

use rusqlite::{Connection, OptionalExtension, params};

pub const LATEST: i64 = 15;

const MIGRATION_1: &str = r#"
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
"#;

const MIGRATION_2: &str = r#"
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
"#;

const MIGRATION_3: &str = r#"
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
"#;

const MIGRATION_4: &str = r#"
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
"#;

const MIGRATION_5: &str = r#"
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
"#;

const MIGRATION_6: &str = r#"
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
"#;

const MIGRATION_7: &str = r#"
CREATE TABLE IF NOT EXISTS seerr_list_import (
  source TEXT NOT NULL,
  list_kind TEXT NOT NULL CHECK(list_kind IN ('watchlist','blocklist')),
  source_user_id INTEGER NOT NULL, media_type TEXT NOT NULL,
  tmdb_id TEXT NOT NULL,
  PRIMARY KEY(source,list_kind,source_user_id,media_type,tmdb_id)
) STRICT;
"#;

const NOTEBOOK_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS imported_reader_notebook (
  id INTEGER PRIMARY KEY,
  owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
  catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
  edition TEXT NOT NULL CHECK(length(edition)=64),
  digest TEXT NOT NULL CHECK(length(digest)=64),
  markdown TEXT NOT NULL,
  UNIQUE(owner_id,catalog_id,edition,digest)
) STRICT;
"#;

const MIGRATION_9: &str = r#"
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
"#;

const MIGRATION_10: &str = r#"
CREATE TABLE IF NOT EXISTS imported_reader_notebook (
  id INTEGER PRIMARY KEY,
  owner_id INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
  catalog_id INTEGER NOT NULL REFERENCES catalog(id) ON DELETE CASCADE,
  edition TEXT NOT NULL CHECK(length(edition)=64),
  digest TEXT NOT NULL CHECK(length(digest)=64),
  markdown TEXT NOT NULL,
  UNIQUE(owner_id,catalog_id,edition,digest)
) STRICT;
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
"#;

const MIGRATION_11: &str = r#"
CREATE TABLE IF NOT EXISTS arr_naming_migration (
  id TEXT PRIMARY KEY,
  actor INTEGER NOT NULL REFERENCES gather_user(id) ON DELETE CASCADE,
  source TEXT NOT NULL CHECK(source IN ('sonarr','radarr')),
  created INTEGER NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('preview','applied','undone')),
  changes TEXT NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS arr_naming_migration_actor ON arr_naming_migration(actor,created);
"#;

const MIGRATION_12: &str = r#"
CREATE TABLE IF NOT EXISTS import_list_exclusion (
  identity_type TEXT NOT NULL CHECK(identity_type IN ('tmdb-movie','tvdb-series')),
  external_id INTEGER NOT NULL CHECK(external_id BETWEEN 1 AND 2147483647),
  plan TEXT NOT NULL,
  PRIMARY KEY(identity_type,external_id)
) STRICT;
CREATE INDEX IF NOT EXISTS import_list_exclusion_plan ON import_list_exclusion(plan);
"#;

const MIGRATION_14: &str = r#"
CREATE TABLE IF NOT EXISTS release_profile(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL COLLATE NOCASE UNIQUE,
  must_contain TEXT NOT NULL DEFAULT '[]',
  must_not_contain TEXT NOT NULL DEFAULT '[]',
  preferred TEXT NOT NULL DEFAULT '[]',
  indexers TEXT NOT NULL DEFAULT '[]',
  tags TEXT NOT NULL DEFAULT '[]',
  created REAL NOT NULL,
  updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS quality_definition(
  quality TEXT PRIMARY KEY COLLATE NOCASE,
  minimum REAL NOT NULL,
  preferred REAL NOT NULL,
  maximum REAL NOT NULL,
  updated REAL NOT NULL
);
"#;

/// Release-date awareness: queryable release fields on `catalog`, per-title
/// release overrides, and an index for "is this title released yet?".
const MIGRATION_15: &str = r#"
CREATE TABLE IF NOT EXISTS catalog_release_override(
 catalog_id INTEGER PRIMARY KEY REFERENCES catalog(id) ON DELETE CASCADE,
 window TEXT NOT NULL DEFAULT '',
 date TEXT,
 note TEXT NOT NULL DEFAULT '',
 updated TEXT NOT NULL DEFAULT '');
"#;

const MIGRATIONS: [&str; 15] = [
    MIGRATION_1,
    MIGRATION_2,
    MIGRATION_3,
    MIGRATION_4,
    MIGRATION_5,
    MIGRATION_6,
    MIGRATION_7,
    NOTEBOOK_SCHEMA,
    MIGRATION_9,
    MIGRATION_10,
    MIGRATION_11,
    MIGRATION_12,
    crate::profiles::SCHEMA,
    MIGRATION_14,
    MIGRATION_15,
];

/// Return the Python migration version, or zero when it has never been stored.
pub fn version(conn: &Connection) -> rusqlite::Result<i64> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version')",
        [],
        |row| row.get(0),
    )?;
    if !exists {
        return Ok(0);
    }
    Ok(conn
        .query_row("SELECT version FROM schema_version WHERE id=1", [], |row| {
            row.get(0)
        })
        .optional()?
        .unwrap_or(0))
}

/// Apply missing numbered migrations in Python order.
pub fn migrate(conn: &Connection) -> rusqlite::Result<i64> {
    let mut current = version(conn)?;
    if current >= LATEST {
        return Ok(current);
    }
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS schema_version(
            id INTEGER PRIMARY KEY CHECK(id = 1),
            version INTEGER NOT NULL)",
    )?;
    current = version(conn)?;
    for (index, script) in MIGRATIONS.iter().enumerate() {
        let number = index as i64 + 1;
        if number <= current {
            continue;
        }
        conn.execute_batch(script)?;
        conn.execute(
            "INSERT INTO schema_version(id, version) VALUES(1, ?1)
             ON CONFLICT(id) DO UPDATE SET version=excluded.version",
            params![number],
        )?;
        current = number;
    }
    Ok(current)
}

/// Reconcile columns that Python feature initialization adds after migrations.
pub fn migrate_profile_columns(conn: &Connection) -> rusqlite::Result<()> {
    let table_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folder')",
        [],
        |row| row.get(0),
    )?;
    if !table_exists {
        return Ok(());
    }
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(library_folder)")?
        .query_map([], |row| row.get(1))?
        .collect::<rusqlite::Result<_>>()?;
    if !columns.iter().any(|name| name == "routing_tags") {
        conn.execute(
            "ALTER TABLE library_folder ADD COLUMN routing_tags TEXT NOT NULL DEFAULT '[]'",
            [],
        )?;
    }
    Ok(())
}

/// Idempotently seed the configured owner on a fresh database.
/// Existing rows, including an existing id=1, are never modified.
pub fn seed_owner(conn: &Connection, owner: &serde_json::Value) -> rusqlite::Result<()> {
    crate::accounts::ensure_schema(conn, owner).map_err(|error| {
        rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(
            error.message().to_string(),
        )))
    })
}

/// Initialize the shared schema and reconcile Python's legacy profile column.
/// Create every feature table the server uses. Core migrations above cover
/// the original schema; newer Rust ports of feature modules carry their own
/// idempotent `SCHEMA` constants. Running them here gives fresh installations
/// the same complete database Python's lazily-created tables provided.
pub fn ensure_feature_tables(conn: &Connection) -> rusqlite::Result<()> {
    let schemas: &[&str] = &[
        crate::import_lists::SCHEMA,
        crate::library::SCHEMA,
        crate::accounts::SCHEMA,
        crate::acquisition_jobs::SCHEMA,
        crate::arr_migration::SCHEMA,
        crate::audio_subtitle_web::AUDIO_SCHEMA,
        crate::audio_subtitle_web::SPEECH_SCHEMA,
        crate::audiobookshelf::SCHEMA,
        crate::book_annotations::SCHEMA,
        crate::book_reader::SCHEMA,
        crate::bulk_files::SCHEMA,
        crate::chapter_scope::SCHEMA,
        crate::community::SCHEMA,
        crate::engine::SCHEMA,
        crate::episode_numbering::SCHEMA,
        crate::history::SCHEMA,
        crate::inventory::SCHEMA,
        crate::library_ops_web::SCHEMA,
        crate::local_accounts::SCHEMA,
        crate::migration::SCHEMA,
        crate::native_reading::SCHEMA,
        crate::notifications::SCHEMA,
        crate::profiles::SCHEMA,
        crate::release_profiles::SCHEMA,
        crate::calendar::SCHEMA,
        crate::release_dates::SCHEMA,
        crate::reader_accounts::SCHEMA,
        crate::reading_access::SCHEMA,
        crate::reading_bundle::SCHEMA,
        crate::reading_history::SCHEMA,
        crate::reading_web::SCHEMA,
        crate::recycle_bin::SCHEMA,
        crate::request_options::SCHEMA,
        crate::request_add_options::SCHEMA,
        crate::metadata_profiles::SCHEMA,
        crate::metadata_refresh::SCHEMA,
        crate::saved_filters::SCHEMA,
        crate::request_policy::SCHEMA,
        crate::seasons::SCHEMA,
        crate::settings_ext::UPGRADE_SCHEMA,
        crate::subtitles::SCHEMA,
        crate::text_reader_web::OCR_SCHEMA,
        crate::video_library_actions::SCHEMA,
        crate::video_web_routes::VIDEO_OPERATION_SCHEMA,
    ];
    for schema in schemas {
        conn.execute_batch(schema)?;
    }
    // Release-date columns live on `catalog`, which only exists once the
    // library feature schema has run; add them here for fresh databases and
    // for existing ones migrating past 15.
    crate::release_dates::migrate_columns(conn)?;
    crate::diagnostics::Diagnostics
        .initialize(conn)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(())
}

pub fn initialize(conn: &Connection) -> rusqlite::Result<i64> {
    let current = migrate(conn)?;
    migrate_profile_columns(conn)?;
    Ok(current)
}

/// Initialize a brand-new database with both the migration baseline and every
/// feature table used by the Rust server.
pub fn initialize_full(conn: &Connection) -> rusqlite::Result<i64> {
    let current = initialize(conn)?;
    ensure_feature_tables(conn)?;
    Ok(current)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use std::collections::BTreeSet;

    fn object_names(conn: &Connection, kind: &str) -> BTreeSet<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type=? ORDER BY name")
            .unwrap();
        stmt.query_map([kind], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn columns(conn: &Connection, table: &str) -> Vec<String> {
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap();
        stmt.query_map([], |row| row.get(1))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    #[test]
    fn fresh_initialize_creates_python_schema() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(initialize(&conn).unwrap(), LATEST);

        let tables = object_names(&conn, "table");
        for name in [
            "arr_naming_migration",
            "audiobook_progress_snapshot",
            "book_annotation",
            "book_position",
            "bulk_import_batch",
            "bulk_import_item",
            "import_list_exclusion",
            "imported_reader_notebook",
            "imported_series_budget",
            "imported_video_policy",
            "library_bulk_move",
            "library_bulk_move_file",
            "library_bulk_move_journal",
            "library_folder",
            "library_scan_only",
            "native_audio_position",
            "native_source_check",
            "owner_session",
            "profile_default",
            "quality_profile",
            "reader_device",
            "reading_folder_grant",
            "reading_title_exception",
            "release_block",
            "release_history",
            "request_state",
            "schema_version",
            "seerr_list_import",
            "subtitle_folder_language",
            "taste_feedback",
        ] {
            assert!(tables.contains(name), "missing table {name}");
        }
        assert_eq!(
            columns(&conn, "library_folder"),
            ["id", "name", "path", "kind", "profile_id", "routing_tags"]
        );
        assert_eq!(
            columns(&conn, "native_audio_position"),
            [
                "owner_id",
                "catalog_id",
                "edition",
                "position",
                "duration",
                "finished",
                "revision",
                "updated"
            ]
        );

        let indexes = object_names(&conn, "index");
        for name in [
            "arr_naming_migration_actor",
            "book_annotation_scope",
            "book_bookmark_position",
            "bulk_import_batch_state",
            "import_list_exclusion_plan",
            "imported_series_budget_window",
            "library_bulk_move_state",
            "reading_folder_grant_folder",
            "reading_title_exception_catalog",
            "release_history_age",
            "release_history_event",
        ] {
            assert!(indexes.contains(name), "missing index {name}");
        }

        let triggers = object_names(&conn, "trigger");
        assert_eq!(
            triggers,
            [
                "reading_folder_grant_drop_devices",
                "reading_title_allow_removed_drop_devices",
                "reading_title_deny_drop_devices",
                "reading_title_deny_update_drop_devices",
            ]
            .into_iter()
            .map(str::to_string)
            .collect()
        );
        let strict_sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE type='table' AND name='book_annotation'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(strict_sql.ends_with("STRICT"));

        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY);
             INSERT INTO gather_user VALUES(1),(10),(11),(12),(13);
             INSERT INTO catalog VALUES(21),(22),(23);
             INSERT INTO library_folder(id,name,path,kind,profile_id,routing_tags)
               VALUES(20,'Movies','/movies','movie',NULL,'[]');
             INSERT INTO reader_device VALUES('d1',10,'reader','x',1);
             INSERT INTO reading_folder_grant VALUES(1,10,20,1,'now');
             DELETE FROM reading_folder_grant WHERE id=1;
             INSERT INTO reader_device VALUES('d2',11,'reader','x',1);
             INSERT INTO reading_title_exception VALUES(2,11,21,'deny',1,'now');
             INSERT INTO reader_device VALUES('d3',12,'reader','x',1);
             INSERT INTO reading_title_exception VALUES(3,12,22,'allow',1,'now');
             UPDATE reading_title_exception SET effect='deny' WHERE id=3;
             INSERT INTO reader_device VALUES('d4',13,'reader','x',1);
             INSERT INTO reading_title_exception VALUES(4,13,23,'allow',1,'now');
             DELETE FROM reading_title_exception WHERE id=4;",
        )
        .unwrap();
        let devices: i64 = conn
            .query_row("SELECT count(*) FROM reader_device", [], |row| row.get(0))
            .unwrap();
        assert_eq!(devices, 0);
    }

    #[test]
    fn seed_owner_is_idempotent_and_never_overwrites_existing_rows() {
        let conn = Connection::open_in_memory().unwrap();
        seed_owner(
            &conn,
            &serde_json::json!({"username":"owner","display_name":"Owner"}),
        )
        .unwrap();
        seed_owner(
            &conn,
            &serde_json::json!({"username":"changed","display_name":"Changed"}),
        )
        .unwrap();
        let row: (String, String, i64) = conn
            .query_row(
                "SELECT username,display_name,is_admin FROM gather_user WHERE id=1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, ("owner".into(), "Owner".into(), 1));
        conn.execute("INSERT INTO gather_user(id,username,display_name,is_admin) VALUES(2,'member','Member',0)",[]).unwrap();
        seed_owner(
            &conn,
            &serde_json::json!({"username":"owner","display_name":"Owner"}),
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM gather_user", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
    }

    #[test]
    fn initialize_twice_is_idempotent() {
        let conn = Connection::open_in_memory().unwrap();
        assert_eq!(initialize(&conn).unwrap(), LATEST);
        let before: Vec<(String, String, String)> = {
            let mut stmt = conn
                .prepare("SELECT type,name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type,name")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(initialize(&conn).unwrap(), LATEST);
        let after: Vec<(String, String, String)> = {
            let mut stmt = conn
                .prepare("SELECT type,name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type,name")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        assert_eq!(before, after);
        assert_eq!(version(&conn).unwrap(), LATEST);
    }

    #[test]
    fn migrates_python_legacy_schema_and_missing_profile_column() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE schema_version(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);
             INSERT INTO schema_version VALUES(1,11);
             CREATE TABLE library_folder(
               id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,
               kind TEXT NOT NULL,profile_id INTEGER);
             INSERT INTO library_folder(id,name,path,kind,profile_id)
               VALUES(7,'Movies','/media/movies','movie',NULL);",
        )
        .unwrap();

        assert_eq!(initialize(&conn).unwrap(), LATEST);
        assert_eq!(version(&conn).unwrap(), LATEST);
        assert_eq!(
            columns(&conn, "library_folder"),
            ["id", "name", "path", "kind", "profile_id", "routing_tags"]
        );
        let row: (String, String) = conn
            .query_row(
                "SELECT name,routing_tags FROM library_folder WHERE id=7",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, ("Movies".into(), "[]".into()));
        assert!(object_names(&conn, "table").contains("import_list_exclusion"));
    }
}
