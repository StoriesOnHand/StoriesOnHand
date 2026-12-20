//! Journaled, same-filesystem recycle-bin operations.
//!
//! Planning and SQLite bookkeeping are kept separate from the small filesystem
//! executors. Every path is relative to a configured library root, every parent
//! is checked without accepting symlinks, moves never replace a destination,
//! and deletes require an unchanged fingerprint.

use std::ffi::CString;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::auth::User;

pub const DIRECTORY: &str = ".storiesonhand-recycle";
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS media_recycle_batch(
 id TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL,actor_id INTEGER NOT NULL,
 title TEXT NOT NULL,root TEXT NOT NULL,created REAL NOT NULL,expires REAL NOT NULL,
 state TEXT NOT NULL,manifest TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS media_recycle_expiry ON media_recycle_batch(state,expires);
CREATE TABLE IF NOT EXISTS media_recycle_cleanup(batch_id TEXT PRIMARY KEY,last_attempt REAL NOT NULL);
CREATE TABLE IF NOT EXISTS media_recycle_inode(batch_id TEXT NOT NULL,device TEXT NOT NULL,inode TEXT NOT NULL,PRIMARY KEY(device,inode,batch_id));
"#;

#[derive(Debug, Clone, PartialEq)]
pub enum RecycleBinError {
    Forbidden(String),
    Invalid(String),
    Conflict(String),
    Internal(String),
}

impl RecycleBinError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(v) | Self::Invalid(v) | Self::Conflict(v) | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }
}
impl std::fmt::Display for RecycleBinError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for RecycleBinError {}
fn internal(e: impl std::fmt::Display) -> RecycleBinError {
    RecycleBinError::Internal(e.to_string())
}
fn review(message: &str) -> RecycleBinError {
    RecycleBinError::Internal(message.into())
}

type Result<T> = std::result::Result<T, RecycleBinError>;
pub type Fingerprint = [u64; 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    pub retention_days: u8,
    pub size_limit_bytes: Option<u64>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            retention_days: 7,
            size_limit_bytes: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecycleInput {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleEntry {
    pub path: String,
    pub stored: PathBuf,
    pub fingerprint: Fingerprint,
    pub stored_fingerprint: Option<Fingerprint>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecyclePlan {
    pub id: String,
    pub title: String,
    pub created: f64,
    pub expires: f64,
    pub entries: Vec<RecycleEntry>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleListItem {
    pub id: String,
    pub catalog_id: i64,
    pub title: String,
    pub deleted_at: f64,
    pub expires_at: f64,
    pub state: String,
    pub file_count: usize,
    pub bytes: u64,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecycleList {
    pub items: Vec<RecycleListItem>,
    pub has_more: bool,
    pub retention_days: u8,
    pub size_limit_bytes: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreResult {
    pub ok: bool,
    pub restored_files: usize,
    pub message: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PurgeResult {
    pub ok: bool,
    pub complete: bool,
    pub purged_files: usize,
    pub message: String,
}

#[derive(Debug, Clone)]
struct Batch {
    title: String,
    state: String,
    entries: Vec<RecycleEntry>,
}

pub struct RecycleBin<'a> {
    pub db: &'a Connection,
    root: PathBuf,
    approved: Vec<PathBuf>,
}

pub fn relative_path(value: &str) -> Result<PathBuf> {
    let path = Path::new(value);
    if value.is_empty()
        || path.is_absolute()
        || path == Path::new(".")
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(review("A recycle-bin path needs administrator review."));
    }
    Ok(path.to_path_buf())
}

pub fn fingerprint(path: &Path) -> Result<Fingerprint> {
    let meta = fs::symlink_metadata(path).map_err(internal)?;
    if !meta.file_type().is_file() || meta.file_type().is_symlink() {
        return Err(review(
            "A recycle-bin file changed; its contents were kept.",
        ));
    }
    let mtime_ns = (meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128) as u64;
    let ctime_ns = (meta.ctime() as i128 * 1_000_000_000 + meta.ctime_nsec() as i128) as u64;
    Ok([
        meta.dev(),
        meta.ino(),
        meta.size(),
        mtime_ns,
        ctime_ns,
        meta.nlink(),
    ])
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
fn live(entry: &RecycleEntry) -> bool {
    entry.state != "restored" && entry.state != "purged"
}
fn equivalent(before: Fingerprint, after: Fingerprint) -> bool {
    before[..4] == after[..4] && before[5] == after[5]
}

fn ensure_admin(db: &Connection, principal: &User) -> Result<()> {
    if !principal.is_admin {
        return Err(RecycleBinError::Forbidden(
            "Administrator access is required.".into(),
        ));
    }
    let exists: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name='gather_user'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if exists.is_some() {
        let row: Option<(bool, bool, Option<i64>)> = db
            .query_row(
                "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                params![principal.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        if !matches!(row, Some((true, false, None))) {
            return Err(RecycleBinError::Forbidden(
                "Administrator access changed.".into(),
            ));
        }
    }
    Ok(())
}

/// Check each existing component below `root` without following a linked folder.
fn checked_path(root: &Path, relative: &Path, allow_missing_leaf: bool) -> Result<PathBuf> {
    let relative = relative_path(
        relative
            .to_str()
            .ok_or_else(|| review("A recycle-bin path needs administrator review."))?,
    )?;
    let root_meta = fs::symlink_metadata(root).map_err(internal)?;
    if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
        return Err(review("Symbolic library folders cannot be changed."));
    }
    let mut current = root.to_path_buf();
    let count = relative.components().count();
    for (index, component) in relative.components().enumerate() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(review("Symbolic library folders cannot be changed."));
            }
            Ok(meta) if index + 1 < count && !meta.is_dir() => {
                return Err(review("Symbolic library folders cannot be changed."));
            }
            Ok(_) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && allow_missing_leaf
                    && index + 1 == count => {}
            Err(e) => return Err(internal(e)),
        }
    }
    Ok(current)
}

fn create_private_parents(root: &Path, relative: &Path) -> Result<()> {
    let parent = relative
        .parent()
        .ok_or_else(|| review("A recycle-bin path needs administrator review."))?;
    let mut current = root.to_path_buf();
    for component in parent.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(review("Symbolic library folders cannot be changed."));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(internal)?;
                fs::set_permissions(&current, fs::Permissions::from_mode(0o700))
                    .map_err(internal)?;
            }
            Err(e) => return Err(internal(e)),
        }
    }
    Ok(())
}

/// Execute one verified same-filesystem, no-replace move. Callers must plan and
/// journal separately; this function performs no database writes.
pub fn execute_move(
    root: &Path,
    source: &Path,
    destination: &Path,
    expected: Fingerprint,
) -> Result<Fingerprint> {
    let source_abs = checked_path(root, source, false)?;
    if fingerprint(&source_abs)? != expected {
        return Err(review(
            "A file changed after review. Its contents were kept.",
        ));
    }
    create_private_parents(root, destination)?;
    let destination_abs = checked_path(root, destination, true)?;
    if fs::symlink_metadata(&destination_abs).is_ok() {
        return Err(RecycleBinError::Conflict(
            "The destination already exists. No file was overwritten.".into(),
        ));
    }
    let source_c = CString::new(source_abs.as_os_str().as_bytes()).map_err(internal)?;
    let destination_c = CString::new(destination_abs.as_os_str().as_bytes()).map_err(internal)?;
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            source_c.as_ptr(),
            libc::AT_FDCWD,
            destination_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result != 0 {
        let error = std::io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(libc::EEXIST) => RecycleBinError::Conflict(
                "The destination already exists. No file was overwritten.".into(),
            ),
            Some(libc::EXDEV) => {
                review("The recycle bin must be on the same filesystem as the library file.")
            }
            _ => review("The file could not be moved safely. Review its folder permissions."),
        });
    }
    let actual = fingerprint(&destination_abs)?;
    if !equivalent(expected, actual) {
        return Err(review(
            "A moved file changed and needs review. No contents were deleted.",
        ));
    }
    Ok(actual)
}

/// Delete only an unchanged regular file below `root`.
pub fn execute_delete(root: &Path, path: &Path, expected: Fingerprint) -> Result<()> {
    let absolute = checked_path(root, path, false)?;
    if fingerprint(&absolute)? != expected {
        return Err(review("A retained file changed. It was kept for review."));
    }
    fs::remove_file(absolute).map_err(internal)
}

impl<'a> RecycleBin<'a> {
    pub fn new(db: &'a Connection, root: impl AsRef<Path>, approved: Vec<PathBuf>) -> Result<Self> {
        db.execute_batch(SCHEMA).map_err(internal)?;
        let root = fs::canonicalize(root).map_err(internal)?;
        let mut safe = Vec::new();
        for candidate in approved {
            let meta = match fs::symlink_metadata(&candidate) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if meta.file_type().is_symlink() || !meta.is_dir() {
                continue;
            }
            let candidate = match fs::canonicalize(candidate) {
                Ok(v) => v,
                Err(_) => continue,
            };
            if candidate.starts_with(&root) {
                safe.push(candidate);
            }
        }
        Ok(Self {
            db,
            root,
            approved: safe,
        })
    }

    pub fn policy(&self) -> Result<Policy> {
        let raw: Option<String> = self
            .db
            .query_row(
                "SELECT value FROM engine_setting WHERE key='recycle-retention'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        let Some(raw) = raw else {
            return Ok(Policy::default());
        };
        let value: Value = serde_json::from_str(&raw).map_err(internal)?;
        let days = value
            .get("days")
            .or_else(|| value.get("retentionDays"))
            .and_then(Value::as_u64)
            .unwrap_or(7)
            .min(30) as u8;
        let size = value
            .get("sizeLimitBytes")
            .or_else(|| value.get("size_limit_bytes"))
            .and_then(Value::as_u64);
        Ok(Policy {
            retention_days: days,
            size_limit_bytes: size,
        })
    }

    pub fn set_policy(&self, principal: &User, body: &Value) -> Result<Policy> {
        ensure_admin(self.db, principal)?;
        let object = body.as_object().ok_or_else(|| {
            RecycleBinError::Invalid(
                "Choose Delete immediately (0), or a whole number from 1 to 30 days.".into(),
            )
        })?;
        if object
            .keys()
            .any(|k| k != "retentionDays" && k != "sizeLimitBytes")
            || !object.contains_key("retentionDays")
        {
            return Err(RecycleBinError::Invalid(
                "Choose Delete immediately (0), or a whole number from 1 to 30 days.".into(),
            ));
        }
        let days = object["retentionDays"]
            .as_u64()
            .filter(|v| *v <= 30)
            .ok_or_else(|| {
                RecycleBinError::Invalid(
                    "Choose Delete immediately (0), or a whole number from 1 to 30 days.".into(),
                )
            })? as u8;
        let size = match object.get("sizeLimitBytes") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_u64().filter(|v| *v > 0).ok_or_else(|| {
                RecycleBinError::Invalid(
                    "Choose a positive recycle-bin size limit in bytes.".into(),
                )
            })?),
        };
        let stored =
            serde_json::json!({"days": days, "actor": principal.id, "sizeLimitBytes": size})
                .to_string();
        self.db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
        let changed = (|| {
            ensure_admin(self.db, principal)?;
            self.db.execute("INSERT INTO engine_setting(key,value) VALUES('recycle-retention',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![stored]).map_err(internal)?;
            self.db.execute("UPDATE media_recycle_batch SET expires=created+? WHERE state IN ('recycled','purging')", params![days as f64 * 86_400.0]).map_err(internal)?;
            Ok(())
        })();
        match changed {
            Ok(()) => self.db.execute_batch("COMMIT").map_err(internal)?,
            Err(e) => {
                let _ = self.db.execute_batch("ROLLBACK");
                return Err(e);
            }
        }
        Ok(Policy {
            retention_days: days,
            size_limit_bytes: size,
        })
    }

    fn location(&self, source: &Path) -> Result<PathBuf> {
        let source = fs::canonicalize(source).map_err(internal)?;
        let device = fs::metadata(&source).map_err(internal)?.dev();
        self.approved
            .iter()
            .filter(|p| {
                source.starts_with(p) && fs::metadata(p).map(|m| m.dev() == device).unwrap_or(false)
            })
            .max_by_key(|p| p.components().count())
            .map(|p| p.join(DIRECTORY))
            .ok_or_else(|| {
                review("No approved recycle-bin folder exists on this file’s filesystem.")
            })
    }

    pub fn plan_recycle(
        &self,
        days: u8,
        title: &str,
        manifest: &[RecycleInput],
        now: f64,
    ) -> Result<RecyclePlan> {
        if days > 30 {
            return Err(RecycleBinError::Invalid(
                "Choose Delete immediately (0), or a whole number from 1 to 30 days.".into(),
            ));
        }
        let id = random_id();
        let mut entries = Vec::new();
        for (index, input) in manifest.iter().enumerate() {
            let source_rel = relative_path(&input.path)?;
            let source = checked_path(&self.root, &source_rel, false)?;
            let expected = fingerprint(&source)?;
            let folder = self.location(&source)?;
            let suffix = source
                .extension()
                .map(|v| format!(".{}", v.to_string_lossy()))
                .unwrap_or_default();
            let stored = folder
                .join(&id)
                .join(format!("{index}{suffix}"))
                .strip_prefix(&self.root)
                .map_err(internal)?
                .to_path_buf();
            relative_path(
                stored
                    .to_str()
                    .ok_or_else(|| review("A recycle-bin path needs administrator review."))?,
            )?;
            entries.push(RecycleEntry {
                path: input.path.clone(),
                stored,
                fingerprint: expected,
                stored_fingerprint: None,
                state: "pending".into(),
            });
        }
        Ok(RecyclePlan {
            id,
            title: title.into(),
            created: now,
            expires: now + days as f64 * 86_400.0,
            entries,
        })
    }

    pub fn insert_plan(&self, principal: &User, catalog_id: i64, plan: &RecyclePlan) -> Result<()> {
        ensure_admin(self.db, principal)?;
        let manifest = serde_json::to_string(&plan.entries).map_err(internal)?;
        self.db
            .execute(
                "INSERT INTO media_recycle_batch VALUES(?,?,?,?,?,?,?,?,?)",
                params![
                    plan.id,
                    catalog_id,
                    principal.id,
                    plan.title,
                    self.root.to_string_lossy(),
                    plan.created,
                    plan.expires,
                    "moving",
                    manifest
                ],
            )
            .map_err(internal)?;
        for entry in &plan.entries {
            self.db
                .execute(
                    "INSERT OR IGNORE INTO media_recycle_inode VALUES(?,?,?)",
                    params![
                        plan.id,
                        entry.fingerprint[0].to_string(),
                        entry.fingerprint[1].to_string()
                    ],
                )
                .map_err(internal)?;
        }
        Ok(())
    }

    fn save(&self, id: &str, entries: &[RecycleEntry], state: &str) -> Result<()> {
        self.db
            .execute(
                "UPDATE media_recycle_batch SET manifest=?,state=? WHERE id=?",
                params![serde_json::to_string(entries).map_err(internal)?, state, id],
            )
            .map_err(internal)?;
        Ok(())
    }

    pub fn recycle(
        &self,
        principal: &User,
        catalog_id: i64,
        title: &str,
        manifest: &[RecycleInput],
        now: f64,
    ) -> Result<String> {
        ensure_admin(self.db, principal)?;
        let policy = self.policy()?;
        let mut plan = self.plan_recycle(policy.retention_days, title, manifest, now)?;
        self.insert_plan(principal, catalog_id, &plan)?;
        for index in 0..plan.entries.len() {
            ensure_admin(self.db, principal)?;
            if self.policy()? != policy {
                self.save(&plan.id, &plan.entries, "review")?;
                return Err(review(
                    "Retention changed. Review the remaining files before continuing.",
                ));
            }
            let entry = &mut plan.entries[index];
            match execute_move(
                &self.root,
                Path::new(&entry.path),
                &entry.stored,
                entry.fingerprint,
            ) {
                Ok(actual) => {
                    entry.stored_fingerprint = Some(actual);
                    entry.state = "stored".into();
                    self.save(&plan.id, &plan.entries, "moving")?;
                }
                Err(_) => {
                    self.save(&plan.id, &plan.entries, "review")?;
                    return Err(review(
                        "Library removal stopped. Moved files are retained in the recycle bin for review; no media contents were deleted.",
                    ));
                }
            }
        }
        self.save(&plan.id, &plan.entries, "recycled")?;
        Ok(plan.id)
    }

    fn batch(&self, principal: &User, id: &str) -> Result<Batch> {
        ensure_admin(self.db, principal)?;
        if !valid_id(id) {
            return Err(RecycleBinError::Invalid(
                "Choose an existing recycle-bin item.".into(),
            ));
        }
        let row = self
            .db
            .query_row(
                "SELECT title,root,state,manifest FROM media_recycle_batch WHERE id=?",
                params![id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(internal)?;
        let Some((title, root, state, manifest)) = row else {
            return Err(RecycleBinError::Invalid(
                "This recycle-bin item is unavailable.".into(),
            ));
        };
        if root != self.root.to_string_lossy() {
            return Err(review(
                "The configured library root changed. Review this recycle-bin item before proceeding.",
            ));
        }
        let entries = serde_json::from_str(&manifest).map_err(internal)?;
        Ok(Batch {
            title,
            state,
            entries,
        })
    }

    pub fn list(&self, principal: &User, offset: usize) -> Result<RecycleList> {
        ensure_admin(self.db, principal)?;
        if offset > 100_000 {
            return Err(RecycleBinError::Invalid(
                "Choose a valid recycle-bin page.".into(),
            ));
        }
        let mut stmt = self.db.prepare("SELECT id,catalog_id,title,created,expires,state,manifest FROM media_recycle_batch WHERE state NOT IN ('restored','purged') ORDER BY created DESC,id DESC").map_err(internal)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, f64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            })
            .map_err(internal)?;
        let mut all = Vec::new();
        for row in rows {
            let (id, catalog_id, title, created, expires, state, manifest) =
                row.map_err(internal)?;
            let entries: Vec<RecycleEntry> = serde_json::from_str(&manifest).map_err(internal)?;
            all.push(RecycleListItem {
                id,
                catalog_id,
                title,
                deleted_at: created,
                expires_at: expires,
                state,
                file_count: entries.iter().filter(|e| live(e)).count(),
                bytes: entries
                    .iter()
                    .filter(|e| live(e))
                    .map(|e| e.fingerprint[2])
                    .sum(),
            });
        }
        ensure_admin(self.db, principal)?;
        let selected: Vec<_> = all.into_iter().skip(offset).take(51).collect();
        let policy = self.policy()?;
        Ok(RecycleList {
            has_more: selected.len() > 50,
            items: selected.into_iter().take(50).collect(),
            retention_days: policy.retention_days,
            size_limit_bytes: policy.size_limit_bytes,
        })
    }

    pub fn restore(&self, principal: &User, id: &str, confirmation: &str) -> Result<RestoreResult> {
        let mut batch = self.batch(principal, id)?;
        if confirmation != batch.title {
            return Err(RecycleBinError::Invalid(
                "Type the title exactly to restore these files.".into(),
            ));
        }
        if batch.state == "restored" {
            return Ok(RestoreResult {
                ok: true,
                restored_files: batch.entries.len(),
                message: "These files are already restored. Restore does not resume acquisition."
                    .into(),
            });
        }
        if !matches!(batch.state.as_str(), "recycled" | "restoring" | "review") {
            return Err(review(
                "This recycle-bin item needs review before it can be restored.",
            ));
        }
        for entry in &batch.entries {
            if entry.state == "restored" {
                continue;
            }
            checked_path(&self.root, Path::new(&entry.path), true)?;
            if fs::symlink_metadata(self.root.join(&entry.path)).is_ok() {
                return Err(RecycleBinError::Conflict("An original filename is already in use. Nothing was overwritten; keep or move that copy first.".into()));
            }
            let expected = entry.stored_fingerprint.ok_or_else(|| {
                review("A retained file changed. Its contents were kept for review.")
            })?;
            if fingerprint(&checked_path(&self.root, &entry.stored, false)?)? != expected {
                return Err(review(
                    "A retained file changed. Its contents were kept for review.",
                ));
            }
        }
        self.save(id, &batch.entries, "restoring")?;
        for index in 0..batch.entries.len() {
            if batch.entries[index].state == "restored" {
                continue;
            }
            ensure_admin(self.db, principal)?;
            let entry = &mut batch.entries[index];
            let expected = entry.stored_fingerprint.unwrap();
            execute_move(&self.root, &entry.stored, Path::new(&entry.path), expected)?;
            entry.state = "restored".into();
            self.save(id, &batch.entries, "restoring")?;
        }
        self.save(id, &batch.entries, "restored")?;
        self.clean_dirs(&batch.entries);
        Ok(RestoreResult { ok:true,restored_files:batch.entries.len(),message:"Library files restored. Restore does not resume acquisition; history and recommendations were kept.".into() })
    }

    pub fn purge(
        &self,
        principal: &User,
        id: &str,
        confirmation: &str,
        limit: usize,
        automatic: bool,
        now: f64,
    ) -> Result<PurgeResult> {
        let mut batch = self.batch(principal, id)?;
        if confirmation != batch.title {
            return Err(RecycleBinError::Invalid(
                "Type the title exactly to permanently delete these files.".into(),
            ));
        }
        if !matches!(batch.state.as_str(), "recycled" | "purging") {
            return Err(review(
                "This recycle-bin item needs review before permanent deletion.",
            ));
        }
        if batch.state == "purging" {
            let mut missing: std::collections::BTreeMap<(u64, u64), (u64, Fingerprint)> =
                std::collections::BTreeMap::new();
            for entry in &mut batch.entries {
                if entry.state == "purged" {
                    continue;
                }
                let absolute = self.root.join(&entry.stored);
                if fs::symlink_metadata(&absolute)
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
                {
                    let prior = entry.stored_fingerprint.ok_or_else(|| {
                        review("A retained hardlink changed during interrupted cleanup.")
                    })?;
                    let value = missing.entry((prior[0], prior[1])).or_insert((0, prior));
                    value.0 += 1;
                    entry.state = "purged".into();
                }
            }
            for entry in batch.entries.iter_mut().filter(|e| e.state != "purged") {
                let prior = entry.stored_fingerprint.ok_or_else(|| {
                    review("A retained hardlink changed during interrupted cleanup.")
                })?;
                if let Some((removed, _)) = missing.get(&(prior[0], prior[1])) {
                    let current = fingerprint(&checked_path(&self.root, &entry.stored, false)?)?;
                    if current[..4] != prior[..4]
                        || current[5].checked_add(*removed) != Some(prior[5])
                    {
                        return Err(review(
                            "A retained hardlink changed during interrupted cleanup.",
                        ));
                    }
                    entry.stored_fingerprint = Some(current);
                }
            }
            self.save(id, &batch.entries, "purging")?;
        }
        for entry in batch.entries.iter().filter(|e| e.state != "purged") {
            let expected = entry
                .stored_fingerprint
                .ok_or_else(|| review("A retained file changed. It was kept for review."))?;
            if fingerprint(&checked_path(&self.root, &entry.stored, false)?)? != expected {
                return Err(review("A retained file changed. It was kept for review."));
            }
        }
        self.save(id, &batch.entries, "purging")?;
        let mut count = 0;
        for index in 0..batch.entries.len() {
            if batch.entries[index].state == "purged" || count >= limit {
                continue;
            }
            ensure_admin(self.db, principal)?;
            if automatic {
                let expires: Option<f64> = self
                    .db
                    .query_row(
                        "SELECT expires FROM media_recycle_batch WHERE id=?",
                        params![id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(internal)?;
                if expires.is_none_or(|v| v > now) && !self.over_size_limit()? {
                    break;
                }
            }
            let stored = batch.entries[index].stored.clone();
            let removed_fingerprint = batch.entries[index].stored_fingerprint.unwrap();
            execute_delete(&self.root, &stored, removed_fingerprint)?;
            batch.entries[index].state = "purged".into();
            count += 1;
            // Unlinking one hardlink changes ctime/nlink for retained names.
            for other in &mut batch.entries {
                if other.state == "purged" || other.fingerprint[..2] != removed_fingerprint[..2] {
                    continue;
                }
                let prior = other
                    .stored_fingerprint
                    .ok_or_else(|| review("A shared retained file changed."))?;
                let current = fingerprint(&checked_path(&self.root, &other.stored, false)?)?;
                if current[..4] != prior[..4] || current[5].checked_add(1) != Some(prior[5]) {
                    return Err(review("A shared retained file changed."));
                }
                other.stored_fingerprint = Some(current);
            }
            self.save(id, &batch.entries, "purging")?;
        }
        let complete = batch.entries.iter().all(|e| e.state == "purged");
        if complete {
            self.save(id, &batch.entries, "purged")?;
            self.clean_dirs(&batch.entries);
        }
        Ok(PurgeResult {
            ok: true,
            complete,
            purged_files: count,
            message: if complete {
                "Retained files permanently deleted."
            } else {
                "Expired files are being removed in small batches."
            }
            .into(),
        })
    }

    fn retained_bytes(&self) -> Result<u64> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT manifest FROM media_recycle_batch WHERE state NOT IN ('restored','purged')",
            )
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        let mut total = 0u64;
        for raw in rows {
            let entries: Vec<RecycleEntry> =
                serde_json::from_str(&raw.map_err(internal)?).map_err(internal)?;
            total = total.saturating_add(
                entries
                    .iter()
                    .filter(|e| live(e))
                    .map(|e| e.fingerprint[2])
                    .sum::<u64>(),
            );
        }
        Ok(total)
    }
    fn over_size_limit(&self) -> Result<bool> {
        Ok(self
            .policy()?
            .size_limit_bytes
            .is_some_and(|limit| self.retained_bytes().unwrap_or(0) > limit))
    }

    pub fn cleanup_expired(&self, now: f64) -> Result<Option<PurgeResult>> {
        let over = self.over_size_limit()?;
        let sql = if over {
            "SELECT id,title,actor_id FROM media_recycle_batch WHERE state IN ('recycled','purging') ORDER BY created,id LIMIT 1"
        } else {
            "SELECT id,title,actor_id FROM media_recycle_batch WHERE expires<=? AND state IN ('recycled','purging') ORDER BY expires,id LIMIT 1"
        };
        let row: Option<(String, String, i64)> = if over {
            self.db
                .query_row(sql, [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()
        } else {
            self.db
                .query_row(sql, params![now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                .optional()
        }
        .map_err(internal)?;
        let Some((id, title, actor)) = row else {
            return Ok(None);
        };
        self.db.execute("INSERT INTO media_recycle_cleanup VALUES(?,?) ON CONFLICT(batch_id) DO UPDATE SET last_attempt=excluded.last_attempt",params![id,now]).map_err(internal)?;
        let principal = User {
            id: actor,
            username: String::new(),
            display_name: String::new(),
            is_admin: true,
            can_request: false,
        };
        self.purge(&principal, &id, &title, 100, true, now)
            .map(Some)
    }

    fn clean_dirs(&self, entries: &[RecycleEntry]) {
        let mut folders: Vec<PathBuf> = entries
            .iter()
            .filter_map(|e| e.stored.parent().map(Path::to_path_buf))
            .collect();
        folders.sort();
        folders.dedup();
        for relative in folders {
            if let Ok(path) = checked_path(&self.root, &relative, false) {
                let _ = fs::remove_dir(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::{Connection, params};
    use serde_json::json;
    use std::fs;

    fn admin() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }
    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL); CREATE TABLE catalog(id INTEGER PRIMARY KEY,metadata TEXT NOT NULL); INSERT INTO catalog VALUES(7,'{\"title\":\"Example\"}');").unwrap();
        db
    }
    #[test]
    fn relative_paths_reject_escape_and_absolute_values() {
        assert_eq!(
            relative_path("Movies/a.mkv").unwrap(),
            PathBuf::from("Movies/a.mkv")
        );
        for bad in ["", ".", "../a", "Movies/../../a", "/etc/passwd"] {
            assert_eq!(relative_path(bad).unwrap_err().status(), 500, "{bad}");
        }
    }
    #[test]
    fn policy_round_trips_and_retimes_open_batches() {
        let mut db = database();
        let root = tempfile::tempdir().unwrap();
        let bin = RecycleBin::new(&mut db, root.path(), vec![root.path().to_path_buf()]).unwrap();
        assert_eq!(
            bin.policy().unwrap(),
            Policy {
                retention_days: 7,
                size_limit_bytes: None
            }
        );
        bin.db.execute("INSERT INTO media_recycle_batch VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',7,1,'Example',?,100,200,'recycled','[]')", params![root.path().canonicalize().unwrap().to_string_lossy()]).unwrap();
        let policy = bin
            .set_policy(
                &admin(),
                &json!({"retentionDays": 2, "sizeLimitBytes": 4096}),
            )
            .unwrap();
        assert_eq!(
            policy,
            Policy {
                retention_days: 2,
                size_limit_bytes: Some(4096)
            }
        );
        assert_eq!(
            bin.db
                .query_row("SELECT expires FROM media_recycle_batch", [], |r| r
                    .get::<_, f64>(0))
                .unwrap(),
            172900.0
        );
        assert!(
            bin.set_policy(&admin(), &json!({"retentionDays":31,"sizeLimitBytes":null}))
                .is_err()
        );
    }
    #[test]
    fn recycle_list_restore_and_purge_use_safe_plans() {
        let mut db = database();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(root.join("Movies/Example")).unwrap();
        fs::write(root.join("Movies/Example/a.mkv"), b"fictional video").unwrap();
        let bin = RecycleBin::new(&mut db, &root, vec![root.join("Movies")]).unwrap();
        let manifest = vec![RecycleInput {
            path: "Movies/Example/a.mkv".into(),
        }];
        let plan = bin.plan_recycle(7, "Example", &manifest, 1_000.0).unwrap();
        assert!(!plan.entries[0].stored.is_absolute());
        let id = bin
            .recycle(&admin(), 7, "Example", &manifest, 1_000.0)
            .unwrap();
        assert!(!root.join("Movies/Example/a.mkv").exists());
        assert_eq!(bin.list(&admin(), 0).unwrap().items.len(), 1);
        bin.restore(&admin(), &id, "Example").unwrap();
        assert!(root.join("Movies/Example/a.mkv").exists());
        let id = bin
            .recycle(&admin(), 7, "Example", &manifest, 2_000.0)
            .unwrap();
        let result = bin
            .purge(&admin(), &id, "Example", 100, false, 3_000.0)
            .unwrap();
        assert!(result.complete);
        assert!(!root.join("Movies/Example/a.mkv").exists());
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_parent_is_rejected_without_touching_outside_file() {
        let mut db = database();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("library");
        let outside = temp.path().join("outside");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("a.mkv"), b"keep").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("Movies")).unwrap();
        let bin = RecycleBin::new(&mut db, &root, vec![root.clone()]).unwrap();
        let error = bin
            .plan_recycle(
                7,
                "Example",
                &[RecycleInput {
                    path: "Movies/a.mkv".into(),
                }],
                1.0,
            )
            .unwrap_err();
        assert_eq!(error.status(), 500);
        assert_eq!(fs::read(outside.join("a.mkv")).unwrap(), b"keep");
    }
}
