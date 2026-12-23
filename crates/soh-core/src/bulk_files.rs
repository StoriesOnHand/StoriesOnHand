//! Safe, journaled filesystem bulk moves, copies/imports, and read-only duplicate reports.
//!
//! All filesystem entry points require explicit approved roots. Plans contain only
//! canonical roots plus normal relative paths; apply revalidates both before I/O.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use rand::RngCore;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use thiserror::Error;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS bulk_file_plan(
 id TEXT PRIMARY KEY,source_root TEXT NOT NULL,destination_root TEXT NOT NULL,
 mode TEXT NOT NULL,state TEXT NOT NULL,created_at REAL NOT NULL,expires_at REAL NOT NULL,
 manifest TEXT NOT NULL,total_files INTEGER NOT NULL,total_bytes INTEGER NOT NULL,
 conflict_count INTEGER NOT NULL,message TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS bulk_file_journal(
 plan_id TEXT NOT NULL,ordinal INTEGER NOT NULL,phase TEXT NOT NULL,outcome TEXT NOT NULL,
 recorded_at REAL NOT NULL,PRIMARY KEY(plan_id,ordinal,phase));
CREATE INDEX IF NOT EXISTS bulk_file_plan_state ON bulk_file_plan(state);
"#;

#[derive(Debug, Error)]
pub enum BulkFilesError {
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Unprocessable(String),
    #[error("{0}")]
    Internal(String),
}

impl BulkFilesError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::Unprocessable(_) => 422,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(v)
            | Self::Invalid(v)
            | Self::Conflict(v)
            | Self::Unprocessable(v)
            | Self::Internal(v) => v,
        }
    }
}

type Result<T> = std::result::Result<T, BulkFilesError>;
fn internal(error: impl std::fmt::Display) -> BulkFilesError {
    BulkFilesError::Internal(error.to_string())
}
fn changed() -> BulkFilesError {
    BulkFilesError::Conflict(
        "A file changed after preview. Preview again; nothing was overwritten.".into(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferMode {
    Move,
    Copy,
    Import,
}
impl TransferMode {
    fn name(self) -> &'static str {
        match self {
            Self::Move => "move",
            Self::Copy => "copy",
            Self::Import => "import",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "move" => Self::Move,
            "copy" => Self::Copy,
            "import" => Self::Import,
            _ => return None,
        })
    }
    fn removes_source(self) -> bool {
        self == Self::Move
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub relative_path: String,
    pub bytes: u64,
    pub sha256: String,
    pub device: u64,
    pub inode: u64,
    pub modified_ns: i128,
    pub conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferPlan {
    pub id: String,
    pub source_root: PathBuf,
    pub destination_root: PathBuf,
    pub mode: TransferMode,
    pub state: String,
    pub created_at: f64,
    pub expires_at: f64,
    pub files: Vec<FileEntry>,
    pub total_bytes: u64,
    pub conflicts: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub ok: bool,
    pub plan_id: String,
    pub changed_files: usize,
    pub state: String,
}

pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA).map_err(internal)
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
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn safe_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1000
        && !Path::new(value).is_absolute()
        && Path::new(value)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
fn canonical_directory(path: &Path) -> Result<PathBuf> {
    let value = fs::canonicalize(path)
        .map_err(|_| BulkFilesError::Invalid("Choose an existing readable folder.".into()))?;
    if !value.is_dir() {
        return Err(BulkFilesError::Invalid("Choose a folder.".into()));
    }
    if fs::symlink_metadata(path)
        .map_err(internal)?
        .file_type()
        .is_symlink()
    {
        return Err(BulkFilesError::Invalid(
            "Linked folders cannot be used for bulk file operations.".into(),
        ));
    }
    Ok(value)
}
fn canonical_roots(roots: &[PathBuf]) -> Result<Vec<PathBuf>> {
    if roots.is_empty() {
        return Err(BulkFilesError::Forbidden(
            "Configure an approved filesystem root.".into(),
        ));
    }
    roots.iter().map(|p| canonical_directory(p)).collect()
}
fn allowed(path: &Path, roots: &[PathBuf]) -> bool {
    roots
        .iter()
        .any(|root| path == root || path.starts_with(root))
}
fn validate_roots(
    source: &Path,
    destination: &Path,
    roots: &[PathBuf],
) -> Result<(PathBuf, PathBuf)> {
    let roots = canonical_roots(roots)?;
    let source = canonical_directory(source)?;
    let destination = canonical_directory(destination)?;
    if !allowed(&source, &roots) || !allowed(&destination, &roots) {
        return Err(BulkFilesError::Forbidden(
            "Both folders must be inside approved roots.".into(),
        ));
    }
    if source == destination || source.starts_with(&destination) || destination.starts_with(&source)
    {
        return Err(BulkFilesError::Invalid(
            "Choose separate folders that do not contain each other.".into(),
        ));
    }
    Ok((source, destination))
}

#[cfg(unix)]
fn identity(meta: &fs::Metadata) -> (u64, u64, i128) {
    use std::os::unix::fs::MetadataExt;
    (
        meta.dev(),
        meta.ino(),
        meta.mtime() as i128 * 1_000_000_000 + meta.mtime_nsec() as i128,
    )
}
#[cfg(not(unix))]
fn identity(meta: &fs::Metadata) -> (u64, u64, i128) {
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i128)
        .unwrap_or(0);
    (0, 0, modified)
}
fn sha256(path: &Path) -> Result<String> {
    let meta = fs::symlink_metadata(path).map_err(|_| changed())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(changed());
    }
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .map_err(|_| changed())?
    };
    #[cfg(not(unix))]
    let mut file = std::fs::File::open(path).map_err(|_| changed())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buffer).map_err(internal)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}
fn inspect(path: &Path, relative: &Path, destination: &Path) -> Result<FileEntry> {
    let meta = fs::symlink_metadata(path).map_err(internal)?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(BulkFilesError::Invalid(
            "Only regular files can be transferred.".into(),
        ));
    }
    let relative_path = relative.to_string_lossy().replace('\\', "/");
    if !safe_relative(&relative_path) {
        return Err(BulkFilesError::Invalid(
            "Invalid library operation path.".into(),
        ));
    }
    let (device, inode, modified_ns) = identity(&meta);
    Ok(FileEntry {
        relative_path,
        bytes: meta.len(),
        sha256: sha256(path)?,
        device,
        inode,
        modified_ns,
        conflict: fs::symlink_metadata(destination.join(relative)).is_ok(),
    })
}
fn walk(source: &Path, destination: &Path) -> Result<Vec<FileEntry>> {
    fn visit(
        root: &Path,
        current: &Path,
        destination: &Path,
        depth: usize,
        out: &mut Vec<FileEntry>,
    ) -> Result<()> {
        if depth >= 64 {
            return Err(BulkFilesError::Invalid(
                "A folder is nested too deeply to move safely.".into(),
            ));
        }
        let mut entries = fs::read_dir(current)
            .map_err(internal)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(internal)?;
        entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(".stories-bulk-") {
                continue;
            }
            let meta = fs::symlink_metadata(&path).map_err(internal)?;
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                visit(root, &path, destination, depth + 1, out)?;
            } else if meta.is_file() {
                let rel = path.strip_prefix(root).map_err(internal)?;
                out.push(inspect(&path, rel, destination)?);
            }
        }
        Ok(())
    }
    let mut files = Vec::new();
    visit(source, source, destination, 0, &mut files)?;
    files.sort_by_key(|f| f.relative_path.to_lowercase());
    Ok(files)
}
fn store_plan(db: &Connection, plan: &TransferPlan) -> Result<()> {
    db.execute(
        "INSERT INTO bulk_file_plan VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
        params![
            plan.id,
            plan.source_root.to_string_lossy(),
            plan.destination_root.to_string_lossy(),
            plan.mode.name(),
            plan.state,
            plan.created_at,
            plan.expires_at,
            serde_json::to_string(&plan.files).map_err(internal)?,
            plan.files.len() as i64,
            plan.total_bytes as i64,
            plan.conflicts as i64,
            plan.message
        ],
    )
    .map_err(internal)?;
    Ok(())
}

/// Scan two approved roots and persist a dry-run plan. No destination bytes are written.
pub fn plan_transfer(
    db: &Connection,
    source: &Path,
    destination: &Path,
    mode: TransferMode,
    roots: &[PathBuf],
    now: f64,
) -> Result<TransferPlan> {
    initialize(db)?;
    let (source, destination) = validate_roots(source, destination, roots)?;
    let files = walk(&source, &destination)?;
    let plan = TransferPlan {
        id: random_id(),
        source_root: source,
        destination_root: destination,
        mode,
        state: "preview".into(),
        created_at: now,
        expires_at: now + 1800.0,
        total_bytes: files.iter().map(|f| f.bytes).sum(),
        conflicts: files.iter().filter(|f| f.conflict).count(),
        files,
        message: "Preview only. No files were changed.".into(),
    };
    store_plan(db, &plan)?;
    Ok(plan)
}

/// Plan selected import paths. Sources are copied and retained when applied.
pub fn plan_import(
    db: &Connection,
    source: &Path,
    destination: &Path,
    relative_paths: &[&str],
    roots: &[PathBuf],
    now: f64,
) -> Result<TransferPlan> {
    initialize(db)?;
    let (source, destination) = validate_roots(source, destination, roots)?;
    if relative_paths.is_empty() || relative_paths.len() > 1000 {
        return Err(BulkFilesError::Invalid(
            "Choose 1 to 1000 importable files.".into(),
        ));
    }
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for value in relative_paths {
        if !safe_relative(value) || !seen.insert(*value) {
            return Err(BulkFilesError::Invalid(
                "Invalid or duplicate import path.".into(),
            ));
        }
        let relative = Path::new(value);
        files.push(inspect(&source.join(relative), relative, &destination)?);
    }
    files.sort_by_key(|f| f.relative_path.to_lowercase());
    let plan = TransferPlan {
        id: random_id(),
        source_root: source,
        destination_root: destination,
        mode: TransferMode::Import,
        state: "preview".into(),
        created_at: now,
        expires_at: now + 1800.0,
        total_bytes: files.iter().map(|f| f.bytes).sum(),
        conflicts: files.iter().filter(|f| f.conflict).count(),
        files,
        message: "Preview only. Confirmed imports copy bytes and keep source files.".into(),
    };
    store_plan(db, &plan)?;
    Ok(plan)
}

fn load_plan(db: &Connection, id: &str) -> Result<TransferPlan> {
    if !valid_id(id) {
        return Err(BulkFilesError::Invalid(
            "Choose a bulk file preview.".into(),
        ));
    }
    let row: Option<(String,String,String,String,f64,f64,String,String)> = db.query_row("SELECT source_root,destination_root,mode,state,created_at,expires_at,manifest,message FROM bulk_file_plan WHERE id=?", [id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?))).optional().map_err(internal)?;
    let Some((source, destination, mode, state, created_at, expires_at, manifest, message)) = row
    else {
        return Err(BulkFilesError::Invalid(
            "This bulk file preview is unavailable.".into(),
        ));
    };
    let files: Vec<FileEntry> = serde_json::from_str(&manifest).map_err(internal)?;
    Ok(TransferPlan {
        id: id.into(),
        source_root: source.into(),
        destination_root: destination.into(),
        mode: TransferMode::parse(&mode).ok_or_else(|| internal("Unknown transfer mode"))?,
        state,
        created_at,
        expires_at,
        total_bytes: files.iter().map(|f| f.bytes).sum(),
        conflicts: files.iter().filter(|f| f.conflict).count(),
        files,
        message,
    })
}
fn mark(db: &Connection, id: &str, ordinal: usize, phase: &str, outcome: &str) -> Result<()> {
    db.execute("INSERT INTO bulk_file_journal VALUES(?,?,?,?,strftime('%s','now')) ON CONFLICT(plan_id,ordinal,phase) DO UPDATE SET outcome=excluded.outcome,recorded_at=excluded.recorded_at", params![id, ordinal as i64, phase, outcome]).map_err(internal)?;
    Ok(())
}
fn verify_entry(path: &Path, entry: &FileEntry) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(|_| changed())?;
    let (device, inode, modified_ns) = identity(&meta);
    if meta.file_type().is_symlink()
        || !meta.is_file()
        || meta.len() != entry.bytes
        || device != entry.device
        || inode != entry.inode
        || modified_ns != entry.modified_ns
        || sha256(path)? != entry.sha256
    {
        return Err(changed());
    }
    Ok(())
}
fn safe_parent(root: &Path, path: &Path) -> Result<()> {
    let relative = path.strip_prefix(root).map_err(|_| {
        BulkFilesError::Forbidden("The destination is outside the selected root.".into())
    })?;
    let mut current = root.to_path_buf();
    for part in relative.components() {
        let Component::Normal(part) = part else {
            return Err(BulkFilesError::Invalid(
                "Invalid library operation path.".into(),
            ));
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(BulkFilesError::Conflict(
                    "A destination name is not a folder. Nothing was overwritten.".into(),
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&current).map_err(internal)?
            }
            Err(e) => return Err(internal(e)),
        }
    }
    Ok(())
}
fn copy_verified(source: &Path, temp: &Path, entry: &FileEntry) -> Result<()> {
    #[cfg(unix)]
    let mut input = {
        use std::os::unix::fs::OpenOptionsExt;
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(source)
            .map_err(|_| changed())?
    };
    #[cfg(not(unix))]
    let mut input = std::fs::File::open(source).map_err(|_| changed())?;
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp)
        .map_err(|_| {
            BulkFilesError::Conflict(
                "A destination filename already exists. Nothing was overwritten.".into(),
            )
        })?;
    std::io::copy(&mut input, &mut output).map_err(internal)?;
    output.flush().map_err(internal)?;
    output.sync_all().map_err(internal)?;
    if fs::metadata(temp).map_err(internal)?.len() != entry.bytes || sha256(temp)? != entry.sha256 {
        let _ = fs::remove_file(temp);
        return Err(BulkFilesError::Unprocessable(
            "The copied file could not be verified.".into(),
        ));
    }
    Ok(())
}
fn remove_empty_parents(mut path: PathBuf, root: &Path) {
    while path != root {
        if fs::remove_dir(&path).is_err() {
            break;
        }
        let Some(parent) = path.parent() else { break };
        path = parent.to_path_buf();
    }
}

/// Revalidate and apply a persisted plan. Existing names are never overwritten.
pub fn apply_transfer(
    db: &Connection,
    plan_id: &str,
    roots: &[PathBuf],
    library_root: Option<&Path>,
) -> Result<ApplyResult> {
    initialize(db)?;
    let mut plan = load_plan(db, plan_id)?;
    if plan.state != "preview" {
        return Err(BulkFilesError::Conflict(
            "This bulk file preview was already used.".into(),
        ));
    }
    let (source, destination) = validate_roots(&plan.source_root, &plan.destination_root, roots)?;
    if source != plan.source_root || destination != plan.destination_root {
        return Err(changed());
    }
    if plan.files.is_empty() {
        return Err(BulkFilesError::Invalid(
            "This preview contains no files.".into(),
        ));
    }
    if plan.conflicts > 0 {
        return Err(BulkFilesError::Conflict(
            "Resolve destination name conflicts first. Nothing was overwritten.".into(),
        ));
    }
    for entry in &plan.files {
        if !safe_relative(&entry.relative_path) {
            return Err(BulkFilesError::Invalid(
                "Invalid library operation path.".into(),
            ));
        }
        let relative = Path::new(&entry.relative_path);
        let src = source.join(relative);
        let dst = destination.join(relative);
        verify_entry(&src, entry)?;
        if fs::symlink_metadata(&dst).is_ok()
            || fs::symlink_metadata(
                dst.parent()
                    .unwrap()
                    .join(format!(".stories-bulk-{plan_id}-{}.partial", entry.inode)),
            )
            .is_ok()
        {
            return Err(BulkFilesError::Conflict(
                "A destination filename already exists. Nothing was overwritten.".into(),
            ));
        }
    }
    if db.execute("UPDATE bulk_file_plan SET state='executing',message='Copying and verifying files.' WHERE id=? AND state='preview'",[plan_id]).map_err(internal)? != 1 { return Err(BulkFilesError::Conflict("This bulk file preview was already used.".into())); }
    let mut created: Vec<(usize, PathBuf, String)> = Vec::new();
    let work = (|| -> Result<()> {
        for (ordinal, entry) in plan.files.iter().enumerate() {
            let relative = Path::new(&entry.relative_path);
            let src = source.join(relative);
            let dst = destination.join(relative);
            safe_parent(&destination, dst.parent().unwrap())?;
            let temp = dst
                .parent()
                .unwrap()
                .join(format!(".stories-bulk-{plan_id}-{ordinal}.partial"));
            mark(db, plan_id, ordinal, "copy", "started")?;
            copy_verified(&src, &temp, entry)?;
            mark(db, plan_id, ordinal, "copy", "ok")?;
            mark(db, plan_id, ordinal, "link", "started")?;
            fs::hard_link(&temp, &dst).map_err(|e| {
                let _ = fs::remove_file(&temp);
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    BulkFilesError::Conflict(
                        "A destination filename already exists. Nothing was overwritten.".into(),
                    )
                } else {
                    internal(e)
                }
            })?;
            let _ = fs::remove_file(&temp);
            if sha256(&dst)? != entry.sha256 {
                return Err(BulkFilesError::Unprocessable(
                    "The copied file could not be verified.".into(),
                ));
            }
            mark(db, plan_id, ordinal, "link", "ok")?;
            mark(db, plan_id, ordinal, "verify", "ok")?;
            created.push((ordinal, dst, entry.sha256.clone()));
        }
        if plan.mode.removes_source() {
            for (ordinal, entry) in plan.files.iter().enumerate() {
                let src = source.join(&entry.relative_path);
                verify_entry(&src, entry)?;
                if sha256(&created[ordinal].1)? != entry.sha256 {
                    return Err(changed());
                }
                mark(db, plan_id, ordinal, "unlink", "started")?;
                fs::remove_file(&src).map_err(internal)?;
                mark(db, plan_id, ordinal, "unlink", "ok")?;
            }
        }
        Ok(())
    })();
    if let Err(error) = work {
        for (ordinal, path, digest) in created.iter().rev() {
            if !plan.mode.removes_source()
                || source.join(&plan.files[*ordinal].relative_path).exists()
            {
                if sha256(path).ok().as_deref() == Some(digest) {
                    let _ = fs::remove_file(path);
                }
            }
            let _ = mark(db, plan_id, *ordinal, "rollback", "ok");
        }
        let _ = db.execute(
            "UPDATE bulk_file_plan SET state='recovered',message=? WHERE id=?",
            params![error.to_string(), plan_id],
        );
        return Err(error);
    }
    let mapping: Vec<(PathBuf, PathBuf)> = plan
        .files
        .iter()
        .map(|e| {
            (
                source.join(&e.relative_path),
                destination.join(&e.relative_path),
            )
        })
        .collect();
    if let Some(root) = library_root {
        remap_bookkeeping(db, &mapping, root)?;
    }
    db.execute(
        "UPDATE bulk_file_plan SET state='complete',message=? WHERE id=? AND state='executing'",
        params![
            format!("Verified {} files transferred.", plan.files.len()),
            plan_id
        ],
    )
    .map_err(internal)?;
    if plan.mode.removes_source() {
        for entry in &plan.files {
            if let Some(parent) = source.join(&entry.relative_path).parent() {
                remove_empty_parents(parent.to_path_buf(), &source);
            }
        }
    }
    plan.state = "complete".into();
    Ok(ApplyResult {
        ok: true,
        plan_id: plan_id.into(),
        changed_files: plan.files.len(),
        state: plan.state,
    })
}

fn table_exists(db: &Connection, name: &str) -> Result<bool> {
    db.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|v| v.is_some())
    .map_err(internal)
}
fn remap_bookkeeping(
    db: &Connection,
    mapping: &[(PathBuf, PathBuf)],
    library: &Path,
) -> Result<()> {
    let absolute: BTreeMap<String, String> = mapping
        .iter()
        .map(|(a, b)| {
            (
                a.to_string_lossy().into_owned(),
                b.to_string_lossy().into_owned(),
            )
        })
        .collect();
    let relative: BTreeMap<String, String> = mapping
        .iter()
        .filter_map(|(a, b)| {
            Some((
                a.strip_prefix(library)
                    .ok()?
                    .to_string_lossy()
                    .replace('\\', "/"),
                b.strip_prefix(library)
                    .ok()?
                    .to_string_lossy()
                    .replace('\\', "/"),
            ))
        })
        .collect();
    if table_exists(db, "acquisition_job")? {
        let mut stmt = db
            .prepare("SELECT id,imported FROM acquisition_job WHERE imported IS NOT NULL")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(internal)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(internal)?;
        drop(stmt);
        for (id, raw) in rows {
            let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let mut touched = false;
            for field in ["files", "currentFiles"] {
                if let Some(items) = value.get_mut(field).and_then(Value::as_array_mut) {
                    for item in items {
                        if let Some(old) = item.as_str() {
                            if let Some(new) = relative.get(old) {
                                *item = json!(new);
                                touched = true;
                            }
                        }
                    }
                }
            }
            if touched {
                db.execute(
                    "UPDATE acquisition_job SET imported=? WHERE id=?",
                    params![value.to_string(), id],
                )
                .map_err(internal)?;
            }
        }
    }
    if table_exists(db, "inventory_item")? {
        let mut stmt = db
            .prepare("SELECT source,identity,payload FROM inventory_item")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(internal)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(internal)?;
        drop(stmt);
        for (source, identity, raw) in rows {
            let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let mut touched = false;
            if let Some(paths) = value.get_mut("paths").and_then(Value::as_array_mut) {
                for path in paths {
                    if let Some(old) = path.as_str() {
                        if let Some(new) = absolute.get(old) {
                            *path = json!(new);
                            touched = true;
                        }
                    }
                }
            }
            if touched {
                db.execute(
                    "UPDATE inventory_item SET payload=? WHERE source=? AND identity=?",
                    params![value.to_string(), source, identity],
                )
                .map_err(internal)?;
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportJob {
    pub id: i64,
    pub title: String,
    pub kind: String,
    pub unit_key: String,
    pub isbn: BTreeSet<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportMatch {
    pub relative_path: String,
    pub job_id: Option<i64>,
    pub catalog_title: String,
    pub unit_key: String,
    pub match_state: String,
    pub detail: String,
}
fn normalized(value: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z0-9]+").unwrap());
    RE.find_iter(&value.to_lowercase())
        .map(|m| m.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
fn compact(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}
pub fn classify_imports(paths: &[String], jobs: &[ImportJob]) -> Vec<ImportMatch> {
    static EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^s\d{2,}e\d{2,}$").unwrap());
    let episode = &*EPISODE;
    let isbn_re = Regex::new(r"(?i)isbn[-:\s]*([0-9X][0-9X-]{8,20})").unwrap();
    let hits: Vec<Vec<&ImportJob>> = paths
        .iter()
        .map(|path| {
            let name = Path::new(path)
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("");
            let folded = normalized(name);
            let dense = compact(name);
            let codes: BTreeSet<String> = isbn_re
                .captures_iter(name)
                .filter_map(|c| crate::reading_identity::isbn(&json!(c.get(1)?.as_str())))
                .collect();
            jobs.iter()
                .filter(|job| {
                    if matches!(job.kind.as_str(), "tv" | "anime")
                        && !episode.is_match(&job.unit_key)
                    {
                        return false;
                    }
                    if episode.is_match(&job.unit_key) && !dense.contains(&job.unit_key) {
                        return false;
                    }
                    let title = normalized(&job.title);
                    (title.len() >= 3 && folded.contains(&title))
                        || (!matches!(job.kind.as_str(), "movie" | "tv" | "anime")
                            && !codes.is_disjoint(&job.isbn))
                })
                .collect()
        })
        .collect();
    let mut chosen: BTreeMap<i64, usize> = BTreeMap::new();
    for hit in &hits {
        if hit.len() == 1 {
            *chosen.entry(hit[0].id).or_default() += 1;
        }
    }
    paths
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let hit = &hits[i];
            if hit.len() == 1 && chosen.get(&hit[0].id) == Some(&1) {
                ImportMatch {
                    relative_path: path.clone(),
                    job_id: Some(hit[0].id),
                    catalog_title: hit[0].title.clone(),
                    unit_key: hit[0].unit_key.clone(),
                    match_state: "matched".into(),
                    detail: "Matches one wanted item.".into(),
                }
            } else if !hit.is_empty() {
                let one = (hit.len() == 1).then_some(hit[0]);
                ImportMatch {
                    relative_path: path.clone(),
                    job_id: one.map(|j| j.id),
                    catalog_title: one.map(|j| j.title.clone()).unwrap_or_default(),
                    unit_key: one.map(|j| j.unit_key.clone()).unwrap_or_default(),
                    match_state: "ambiguous".into(),
                    detail: if hit.len() == 1 {
                        "Another file also matches this wanted item."
                    } else {
                        "More than one wanted item matches this file."
                    }
                    .into(),
                }
            } else {
                ImportMatch {
                    relative_path: path.clone(),
                    job_id: None,
                    catalog_title: String::new(),
                    unit_key: String::new(),
                    match_state: "unmatched".into(),
                    detail: "No single wanted item matches this filename.".into(),
                }
            }
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicatePath {
    pub path: String,
    pub kind: String,
    pub title: String,
    pub edition: String,
    pub quality: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateGroup {
    pub provider: String,
    pub provider_id: String,
    pub kind: String,
    pub path_count: usize,
    pub paths: Vec<DuplicatePath>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateReport {
    pub groups: Vec<DuplicateGroup>,
    pub total: usize,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
    pub read_only: bool,
    pub deleted_files: usize,
    pub message: String,
}
type DuplicateMap = BTreeMap<(String, String, String), BTreeMap<String, DuplicatePath>>;
fn quality(name: &str) -> String {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^|[^a-z0-9])(2160p|1080p|720p|576p|480p|bluray|blu-ray|web-dl|webdl|webrip|hdtv|dvdrip|remux)(?:$|[^a-z0-9])").unwrap()
    });
    let mut out = Vec::new();
    for c in RE.captures_iter(name) {
        let raw = c[1]
            .to_lowercase()
            .replace("blu-ray", "bluray")
            .replace("web-dl", "webdl");
        let label = if raw.ends_with('p') {
            raw
        } else if raw == "bluray" {
            "Bluray".into()
        } else {
            raw.to_uppercase()
        };
        if !out.contains(&label) {
            out.push(label)
        }
    }
    out.join(" ")
}
fn add_duplicate(
    groups: &mut DuplicateMap,
    roots: &[PathBuf],
    provider: &str,
    kind: &str,
    id: &str,
    path: &Path,
    title: &str,
) {
    let provider = provider.to_lowercase();
    let id = if provider == "isbn" {
        crate::reading_identity::isbn(&json!(id)).unwrap_or_default()
    } else {
        id.trim().to_string()
    };
    if !(provider == "isbn"
        || ["tmdb", "tvdb", "imdb", "anidb", "tvmaze"].contains(&provider.as_str()))
        || id.is_empty()
        || id.len() > 40
    {
        return;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return;
    }
    let Ok(file) = fs::canonicalize(path) else {
        return;
    };
    if !allowed(&file, roots)
        || file
            .components()
            .any(|c| c.as_os_str() == ".storiesonhand-recycle")
    {
        return;
    }
    let key = (
        provider.clone(),
        if provider == "isbn" {
            "".into()
        } else {
            kind.to_lowercase()
        },
        id.clone(),
    );
    let name = file.file_name().and_then(|v| v.to_str()).unwrap_or("");
    groups.entry(key).or_default().insert(
        file.to_string_lossy().into_owned(),
        DuplicatePath {
            path: file.to_string_lossy().into_owned(),
            kind: kind.into(),
            title: if title.is_empty() {
                file.file_stem()
                    .and_then(|v| v.to_str())
                    .unwrap_or("")
                    .into()
            } else {
                title.into()
            },
            edition: crate::video_editions::info(name, None, None)
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or("")
                .into(),
            quality: quality(name),
        },
    );
}
fn parse_ref(value: &str, fallback: &str) -> Option<(String, String, String)> {
    let parts: Vec<_> = value.split(':').collect();
    match parts.as_slice() {
        ["isbn", id] => Some(("isbn".into(), fallback.into(), (*id).into())),
        [provider, id] if ["tmdb", "tvdb", "imdb", "anidb", "tvmaze"].contains(provider) => {
            Some(((*provider).into(), fallback.into(), (*id).into()))
        }
        [provider, kind, id] if ["tmdb", "tvdb", "imdb", "anidb", "tvmaze"].contains(provider) => {
            Some(((*provider).into(), (*kind).into(), (*id).into()))
        }
        _ => None,
    }
}
fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Build a read-only provider/ISBN duplicate report from DB evidence and approved folders.
pub fn duplicate_report(
    db: &Connection,
    roots: &[PathBuf],
    folders: &[(String, PathBuf)],
    limit: usize,
    offset: usize,
) -> Result<DuplicateReport> {
    if !(1..=200).contains(&limit) || offset > 1_000_000 {
        return Err(BulkFilesError::Invalid(
            "Choose a page size between 1 and 200.".into(),
        ));
    }
    let all = duplicate_groups(db, roots, folders)?;
    let total = all.len();
    let page = all.into_iter().skip(offset).take(limit).collect();
    Ok(DuplicateReport {
        groups: page,
        total,
        limit,
        offset,
        has_more: offset + limit < total,
        read_only: true,
        deleted_files: 0,
        message: "This report only lists paths. It does not delete, merge or rename files.".into(),
    })
}

/// Collect every duplicate group (unpaginated) from DB evidence and approved
/// folders. Callers that page or cache results should slice this list.
pub fn duplicate_groups(
    db: &Connection,
    roots: &[PathBuf],
    folders: &[(String, PathBuf)],
) -> Result<Vec<DuplicateGroup>> {
    let roots = canonical_roots(roots)?;
    let mut groups = DuplicateMap::new();
    if table_exists(db, "inventory_item")? {
        let mut stmt = db
            .prepare("SELECT payload FROM inventory_item")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(internal)?;
        for raw in rows {
            let Ok(value) = serde_json::from_str::<Value>(&raw.map_err(internal)?) else {
                continue;
            };
            let kind = value.get("kind").and_then(Value::as_str).unwrap_or("");
            let title = value.get("title").and_then(Value::as_str).unwrap_or("");
            let mut refs = strings(value.get("refs"));
            if let (Some(p), Some(id)) = (
                value.get("provider").and_then(Value::as_str),
                value.get("providerId").and_then(Value::as_str),
            ) {
                refs.push(format!("{p}:{kind}:{id}"));
            }
            for reference in refs {
                if let Some((p, k, id)) = parse_ref(&reference, kind) {
                    for path in strings(value.get("paths")) {
                        add_duplicate(&mut groups, &roots, &p, &k, &id, Path::new(&path), title);
                    }
                }
            }
            for code in
                crate::reading_identity::identifiers(value.get("isbn").unwrap_or(&Value::Null))
            {
                for path in strings(value.get("paths")) {
                    add_duplicate(
                        &mut groups,
                        &roots,
                        "isbn",
                        kind,
                        &code,
                        Path::new(&path),
                        title,
                    );
                }
            }
        }
    }
    if table_exists(db, "catalog")? && table_exists(db, "acquisition_job")? {
        let mut stmt=db.prepare("SELECT c.kind,c.provider,c.provider_id,c.title,c.metadata,j.imported FROM catalog c JOIN acquisition_job j ON j.catalog_id=c.id WHERE j.detached=0 AND j.imported IS NOT NULL").map_err(internal)?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(internal)?;
        for row in rows {
            let (kind, provider, id, title, metadata, imported) = row.map_err(internal)?;
            let Ok(imported) = serde_json::from_str::<Value>(&imported) else {
                continue;
            };
            let metadata = serde_json::from_str::<Value>(&metadata).unwrap_or(Value::Null);
            for raw in strings(imported.get("files")) {
                let path = if Path::new(&raw).is_absolute() {
                    PathBuf::from(raw)
                } else {
                    roots[0].join(raw.trim_start_matches('/'))
                };
                add_duplicate(&mut groups, &roots, &provider, &kind, &id, &path, &title);
                for code in crate::reading_identity::identifiers(
                    metadata.get("isbn").unwrap_or(&Value::Null),
                ) {
                    add_duplicate(&mut groups, &roots, "isbn", &kind, &code, &path, &title);
                }
            }
        }
    }
    static PROVIDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)(?:^|[^a-z0-9])(tmdb|tvdb|imdb|anidb|tvmaze)[\s._:-]*((?:tt)?\d{2,12})(?:$|[^a-z0-9])").unwrap());
    static ISBN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)isbn[-:\s]*([0-9X][0-9X-]{8,20})").unwrap());
    static NFO_IDS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
        ["tmdb", "tvdb", "imdb"]
            .into_iter()
            .map(|provider| (provider, Regex::new(&format!(r"(?is)<{provider}id>\s*([^<\s]+)")).unwrap()))
            .collect()
    });
    let provider_re=&*PROVIDER;
    let isbn_re = &*ISBN;
    fn scan(
        folder: &Path,
        kind: &str,
        roots: &[PathBuf],
        groups: &mut DuplicateMap,
        provider_re: &Regex,
        isbn_re: &Regex,
    ) -> Result<()> {
        for entry in fs::read_dir(folder).map_err(internal)? {
            let entry = entry.map_err(internal)?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path).map_err(internal)?;
            let name = entry.file_name().to_string_lossy().to_string();
            if meta.file_type().is_symlink()
                || name.starts_with('.')
                || path
                    .components()
                    .any(|c| c.as_os_str() == ".storiesonhand-recycle")
            {
                continue;
            }
            if meta.is_dir() {
                scan(&path, kind, roots, groups, provider_re, isbn_re)?
            } else if meta.is_file() {
                for c in provider_re.captures_iter(&name) {
                    add_duplicate(
                        groups,
                        roots,
                        &c[1],
                        kind,
                        &c[2],
                        &path,
                        path.file_stem().and_then(|v| v.to_str()).unwrap_or(""),
                    );
                }
                for c in isbn_re.captures_iter(&name) {
                    add_duplicate(
                        groups,
                        roots,
                        "isbn",
                        kind,
                        &c[1],
                        &path,
                        path.file_stem().and_then(|v| v.to_str()).unwrap_or(""),
                    );
                }
                if path
                    .extension()
                    .and_then(|v| v.to_str())
                    .is_some_and(|v| v.eq_ignore_ascii_case("nfo"))
                {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    for (provider, re) in NFO_IDS.iter() {
                        let provider: &str = provider;
                        for c in re.captures_iter(&text) {
                            let target = ["mkv", "mp4", "m4v", "avi"]
                                .iter()
                                .map(|s| path.with_extension(s))
                                .find(|p| p.is_file())
                                .unwrap_or_else(|| path.clone());
                            add_duplicate(
                                groups,
                                roots,
                                provider,
                                kind,
                                c[1].trim(),
                                &target,
                                target.file_stem().and_then(|v| v.to_str()).unwrap_or(""),
                            );
                        }
                    }
                }
            }
        }
        Ok(())
    }
    for (kind, folder) in folders {
        let canonical = canonical_directory(folder)?;
        if !allowed(&canonical, &roots) {
            return Err(BulkFilesError::Forbidden(
                "Duplicate scans are limited to approved roots.".into(),
            ));
        }
        scan(
            &canonical,
            kind,
            &roots,
            &mut groups,
            &provider_re,
            &isbn_re,
        )?;
    }
    let mut all = Vec::new();
    for ((provider, kind, id), paths) in groups {
        if paths.len() < 2 {
            continue;
        }
        let paths: Vec<_> = paths.into_values().collect();
        all.push(DuplicateGroup {
            provider,
            provider_id: id,
            kind,
            path_count: paths.len(),
            paths,
        });
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::{Value, json};
    use std::fs;
    use tempfile::tempdir;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, imported TEXT);\
             CREATE TABLE inventory_item(source TEXT, identity TEXT, payload TEXT, PRIMARY KEY(source,identity));",
        ).unwrap();
        db
    }

    #[test]
    fn move_preview_is_dry_run_then_apply_moves_and_remaps() {
        let temp = tempdir().unwrap();
        let library = temp.path().join("library");
        let source = library.join("old");
        let destination = library.join("new");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("nested/movie.mkv"), b"verified bytes").unwrap();
        let db = db();
        db.execute("INSERT INTO acquisition_job VALUES(1,?)", [json!({"root":"library","files":["old/nested/movie.mkv"],"currentFiles":["old/nested/movie.mkv"]}).to_string()]).unwrap();
        db.execute(
            "INSERT INTO inventory_item VALUES('scan','one',?)",
            [json!({"paths":[source.join("nested/movie.mkv")] }).to_string()],
        )
        .unwrap();

        let plan = plan_transfer(
            &db,
            &source,
            &destination,
            TransferMode::Move,
            std::slice::from_ref(&library),
            100.0,
        )
        .unwrap();
        assert!(source.join("nested/movie.mkv").exists());
        assert!(!destination.join("nested/movie.mkv").exists());
        assert_eq!(plan.files.len(), 1);
        assert_eq!(plan.conflicts, 0);

        let result = apply_transfer(
            &db,
            &plan.id,
            std::slice::from_ref(&library),
            Some(&library),
        )
        .unwrap();
        assert_eq!(result.changed_files, 1);
        assert!(!source.join("nested/movie.mkv").exists());
        assert_eq!(
            fs::read(destination.join("nested/movie.mkv")).unwrap(),
            b"verified bytes"
        );
        let imported: String = db
            .query_row("SELECT imported FROM acquisition_job", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&imported).unwrap()["files"][0],
            "new/nested/movie.mkv"
        );
        let payload: String = db
            .query_row("SELECT payload FROM inventory_item", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&payload).unwrap()["paths"][0],
            destination
                .join("nested/movie.mkv")
                .to_string_lossy()
                .as_ref()
        );
        let phases: i64 = db
            .query_row(
                "SELECT count(*) FROM bulk_file_journal WHERE plan_id=?",
                [&plan.id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(phases >= 4);
    }

    #[test]
    fn copy_import_keeps_source_and_rejects_escape_paths() {
        let temp = tempdir().unwrap();
        let staging = temp.path().join("staging");
        let library = temp.path().join("library");
        fs::create_dir_all(&staging).unwrap();
        fs::create_dir_all(&library).unwrap();
        fs::write(staging.join("book.epub"), b"book").unwrap();
        let db = db();
        let plan = plan_import(
            &db,
            &staging,
            &library,
            &["book.epub"],
            &[temp.path().to_path_buf()],
            10.0,
        )
        .unwrap();
        apply_transfer(&db, &plan.id, &[temp.path().to_path_buf()], Some(&library)).unwrap();
        assert!(staging.join("book.epub").exists());
        assert_eq!(fs::read(library.join("book.epub")).unwrap(), b"book");
        let error = plan_import(
            &db,
            &staging,
            &library,
            &["../secret"],
            &[temp.path().to_path_buf()],
            11.0,
        )
        .unwrap_err();
        assert_eq!(error.status(), 400);
    }

    #[test]
    fn copy_mode_keeps_source_and_creates_verified_destination() {
        let temp = tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("copy.pdf"), b"copy bytes").unwrap();
        let db = db();
        let roots = [temp.path().to_path_buf()];
        let plan =
            plan_transfer(&db, &source, &destination, TransferMode::Copy, &roots, 1.0).unwrap();
        apply_transfer(&db, &plan.id, &roots, None).unwrap();
        assert_eq!(fs::read(source.join("copy.pdf")).unwrap(), b"copy bytes");
        assert_eq!(
            fs::read(destination.join("copy.pdf")).unwrap(),
            b"copy bytes"
        );
    }

    #[test]
    fn collisions_are_reported_and_never_overwritten() {
        let temp = tempdir().unwrap();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("same.mkv"), b"source").unwrap();
        fs::write(destination.join("same.mkv"), b"destination").unwrap();
        let db = db();
        let plan = plan_transfer(
            &db,
            &source,
            &destination,
            TransferMode::Move,
            &[temp.path().to_path_buf()],
            1.0,
        )
        .unwrap();
        assert_eq!(plan.conflicts, 1);
        let error = apply_transfer(&db, &plan.id, &[temp.path().to_path_buf()], None).unwrap_err();
        assert_eq!(error.status(), 409);
        assert_eq!(
            fs::read(destination.join("same.mkv")).unwrap(),
            b"destination"
        );
        assert_eq!(fs::read(source.join("same.mkv")).unwrap(), b"source");
    }

    #[test]
    fn duplicate_report_reads_catalog_import_bookkeeping() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("one.mkv"), b"one").unwrap();
        fs::write(root.join("two.mkv"), b"two").unwrap();
        let db = db();
        db.execute_batch("CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT); DROP TABLE acquisition_job; CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,detached INTEGER,imported TEXT);").unwrap();
        db.execute(
            "INSERT INTO catalog VALUES(1,'movie','tmdb','77','Catalog Film','{}')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO acquisition_job VALUES(1,1,0,?)",
            [json!({"root":"library","files":["one.mkv","two.mkv"]}).to_string()],
        )
        .unwrap();
        let report = duplicate_report(&db, std::slice::from_ref(&root), &[], 50, 0).unwrap();
        assert_eq!(report.total, 1);
        assert_eq!(report.groups[0].provider_id, "77");
        assert_eq!(report.groups[0].path_count, 2);
    }

    #[test]
    fn duplicate_report_combines_inventory_and_filename_evidence_read_only() {
        let temp = tempdir().unwrap();
        let root = temp.path().join("library");
        fs::create_dir_all(&root).unwrap();
        let first = root.join("Film.tmdb-42.1080p.mkv");
        let second = root.join("Film.tmdb.42.Extended.2160p.mkv");
        fs::write(&first, b"one").unwrap();
        fs::write(&second, b"two").unwrap();
        let db = db();
        db.execute("INSERT INTO inventory_item VALUES('scan','film',?)", [json!({"kind":"movie","title":"Film","provider":"tmdb","providerId":"42","paths":[first,second]}).to_string()]).unwrap();

        let report = duplicate_report(
            &db,
            std::slice::from_ref(&root),
            &[("movie".into(), root.clone())],
            50,
            0,
        )
        .unwrap();
        assert_eq!(report.total, 1);
        assert!(report.read_only);
        assert_eq!(report.groups[0].provider, "tmdb");
        assert_eq!(report.groups[0].provider_id, "42");
        assert_eq!(report.groups[0].paths.len(), 2);
        assert!(
            report.groups[0]
                .paths
                .iter()
                .any(|p| p.quality.contains("2160p"))
        );
        assert!(second.exists());
    }
}
