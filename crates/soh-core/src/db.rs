use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use r2d2_sqlite::SqliteConnectionManager;
use rusqlite::{Connection, OpenFlags};

use crate::error::{Error, Result};

const READ_POOL_SIZE: u32 = 8;
const READ_BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// The Python diagnostics writer used a 0.15 s busy timeout and lost problem
/// history under concurrent engine writes. The Rust writer waits far longer.
const WRITE_BUSY_TIMEOUT: Duration = Duration::from_secs(30);

/// Shared SQLite handle: one serialized writer plus a pool of WAL readers.
///
/// SQLite in WAL mode allows any number of concurrent readers with a single
/// writer, so serializing writes behind a mutex removes `SQLITE_BUSY` errors
/// between our own tasks while still letting HTTP reads proceed.
pub struct Db {
    path: PathBuf,
    pool: r2d2::Pool<SqliteConnectionManager>,
    writer: Mutex<Connection>,
}

impl Db {
    pub fn open(path: impl AsRef<Path>) -> Result<Db> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let manager = SqliteConnectionManager::file(&path).with_init(|conn| {
            conn.busy_timeout(READ_BUSY_TIMEOUT)?;
            conn.execute_batch("PRAGMA foreign_keys=ON;")
        });
        let pool = r2d2::Pool::builder()
            .max_size(READ_POOL_SIZE)
            .test_on_check_out(true)
            .build(manager)?;

        let writer = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        writer.busy_timeout(WRITE_BUSY_TIMEOUT)?;
        writer.execute_batch(
            "PRAGMA foreign_keys=ON;
             PRAGMA synchronous=NORMAL;
             PRAGMA temp_store=MEMORY;",
        )?;
        let mode: String = writer.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            // A brand new database starts in DELETE mode; WAL is persistent once set.
            let switched: String = writer.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
            if !switched.eq_ignore_ascii_case("wal") {
                return Err(Error::Database(rusqlite::Error::InvalidQuery));
            }
        }
        Ok(Db {
            path,
            pool,
            writer: Mutex::new(writer),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Open a database without creating or modifying anything (integrity audits).
    pub fn inspect(path: impl AsRef<Path>) -> Result<Db> {
        let path = path.as_ref().to_path_buf();
        let manager = SqliteConnectionManager::file(&path)
            .with_flags(OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
            .with_init(|conn| conn.busy_timeout(READ_BUSY_TIMEOUT));
        let pool = r2d2::Pool::builder()
            .max_size(2)
            .test_on_check_out(true)
            .build(manager)?;
        // Inspection uses read-only connections for everything; the writer is
        // a second read-only connection so no call site can mutate the file.
        let writer = Connection::open_with_flags(
            &path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        writer.busy_timeout(READ_BUSY_TIMEOUT)?;
        Ok(Db {
            path,
            pool,
            writer: Mutex::new(writer),
        })
    }

    /// Borrow a pooled read connection.
    pub fn read(&self) -> Result<r2d2::PooledConnection<SqliteConnectionManager>> {
        Ok(self.pool.get()?)
    }

    /// Borrow the single writer connection under its mutex for callers that
    /// manage their own transaction (including legacy `BEGIN IMMEDIATE`
    /// helpers shared with the embedded core).
    pub fn lock_writer(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.writer
            .lock()
            .map_err(|_| Error::Database(rusqlite::Error::InvalidQuery))
    }

    /// Run a closure inside a `BEGIN IMMEDIATE` transaction on the single
    /// writer. Rolls back on error, commits on success.
    pub fn write<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let mut guard = self
            .writer
            .lock()
            .map_err(|_| Error::Database(rusqlite::Error::InvalidQuery))?;
        let tx = guard.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let value = f(&tx)?;
        tx.commit()?;
        Ok(value)
    }

    /// Schema version stored by `storiesonhand_core.schema.apply` (0 = absent).
    pub fn schema_version(&self) -> Result<i64> {
        let conn = self.read()?;
        let has_table: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='schema_version')",
                [],
                |row| row.get(0),
            )?;
        if !has_table {
            return Ok(0);
        }
        let version: Option<i64> = conn
            .query_row("SELECT version FROM schema_version WHERE id=1", [], |row| row.get(0))
            .map(Some)
            .or_else(|e| match e {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                other => Err(other),
            })?;
        Ok(version.unwrap_or(0))
    }

    pub fn table_names(&self) -> Result<Vec<String>> {
        let conn = self.read()?;
        let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        Ok(names)
    }

    pub fn table_exists(&self, name: &str) -> Result<bool> {
        let conn = self.read()?;
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?1)",
            [name],
            |row| row.get(0),
        )?;
        Ok(exists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("soh-core-test-{}-{}", std::process::id(), name));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("gather.sqlite3")
    }

    #[test]
    fn creates_wal_database_and_writes() {
        let path = temp_db("create");
        let db = Db::open(&path).unwrap();
        db.write(|conn| {
            conn.execute_batch(
                "CREATE TABLE schema_version(id INTEGER PRIMARY KEY CHECK(id=1), version INTEGER NOT NULL);
                 INSERT INTO schema_version(id, version) VALUES(1, 17);
                 CREATE TABLE note(id INTEGER PRIMARY KEY, body TEXT NOT NULL);",
            )?;
            conn.execute("INSERT INTO note(body) VALUES(?1)", ["hello"])?;
            Ok(())
        })
        .unwrap();
        assert_eq!(db.schema_version().unwrap(), 17);
        let body: String = db
            .read()
            .unwrap()
            .query_row("SELECT body FROM note WHERE id=1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(body, "hello");
        let mode: String = db.read().unwrap().query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        assert!(db.table_exists("note").unwrap());
        drop(db);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn write_rolls_back_on_error() {
        let path = temp_db("rollback");
        let db = Db::open(&path).unwrap();
        db.write(|conn| Ok(conn.execute("CREATE TABLE t(v INTEGER)", [])?)).unwrap();
        let result: Result<()> = db.write(|conn| {
            conn.execute("INSERT INTO t(v) VALUES(1)", [])?;
            Err(Error::Invalid("boom".into()))
        });
        assert!(result.is_err());
        let count: i64 = db.read().unwrap().query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0);
        drop(db);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn inspect_never_creates_the_file() {
        let missing = std::env::temp_dir().join(format!("soh-missing-{}.sqlite3", std::process::id()));
        let _ = std::fs::remove_file(&missing);
        assert!(Db::inspect(&missing).is_err());
        assert!(!missing.exists());
    }
}
