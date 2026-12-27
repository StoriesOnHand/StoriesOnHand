//! File and renaming polish: bulk rename preview/apply with link and
//! permission options, plus an unmapped-files listing for library folders.

use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS unmapped_file_match(
 path TEXT PRIMARY KEY,
 catalog_id INTEGER NOT NULL,
 created REAL NOT NULL
);
"#;

pub const MAX_BULK_ITEMS: usize = 500;
pub const MAX_UNMAPPED: usize = 1000;
const UNMAPPED_EXTENSIONS: &[&str] = &[
    ".mkv", ".mp4", ".m4v", ".avi", ".mov", ".webm", ".mp3", ".flac", ".ogg", ".srt", ".vtt", ".ass", ".ssa",
];

fn supported_unmapped(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    UNMAPPED_EXTENSIONS.iter().any(|ext| lower.ends_with(ext))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameItem {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RenameOptions {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub mode_bits: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameRow {
    pub source: String,
    pub target: String,
    pub state: String,
    pub message: String,
}

pub fn initialize(db: &Connection) -> Result<(), String> {
    db.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn link_mode(options: &RenameOptions) -> Result<&'static str, String> {
    match options.mode.as_deref().unwrap_or("move") {
        "move" => Ok("move"),
        "copy" => Ok("copy"),
        "hardlink" => Ok("hardlink"),
        _ => Err("Choose move, copy or hardlink for the rename.".into()),
    }
}

fn valid_mode_bits(options: &RenameOptions) -> Result<Option<u32>, String> {
    match options.mode_bits {
        None => Ok(None),
        Some(bits) if bits <= 0o777 => Ok(Some(bits)),
        Some(_) => Err("Choose file permissions between 0000 and 0777.".into()),
    }
}

/// Builds a rename preview. Never touches the filesystem.
pub fn preview(items: &[RenameItem], options: &RenameOptions) -> Result<Vec<RenameRow>, String> {
    link_mode(options)?;
    valid_mode_bits(options)?;
    if items.is_empty() {
        return Err("Choose at least one file to rename.".into());
    }
    if items.len() > MAX_BULK_ITEMS {
        return Err(format!("Choose at most {MAX_BULK_ITEMS} files at a time."));
    }
    let mut targets: HashSet<&str> = HashSet::new();
    let mut rows = Vec::with_capacity(items.len());
    for item in items {
        let source = item.source.trim();
        let target = item.target.trim();
        let (state, message) = if source.is_empty() || target.is_empty() {
            ("invalid", "Both the source and target filenames are required.".to_string())
        } else if source == target {
            ("unchanged", "The file already has this name.".to_string())
        } else if !targets.insert(target) {
            ("duplicate", "Two files would be renamed to the same target.".to_string())
        } else if !Path::new(source).is_file() {
            ("missing", "The source file is unavailable.".to_string())
        } else if Path::new(target).exists() {
            ("conflict", "A file already exists at the target name.".to_string())
        } else {
            ("ok", "Ready to rename.".to_string())
        };
        rows.push(RenameRow {
            source: source.to_string(),
            target: target.to_string(),
            state: state.to_string(),
            message,
        });
    }
    Ok(rows)
}

/// Applies a previously previewed rename batch. Refuses the whole batch when
/// any row is not ready, so nothing is overwritten.
pub fn apply(items: &[RenameItem], options: &RenameOptions) -> Result<Vec<RenameRow>, String> {
    let mode = link_mode(options)?;
    let bits = valid_mode_bits(options)?;
    let mut rows = preview(items, options)?;
    if let Some(blocked) = rows.iter().find(|row| row.state != "ok" && row.state != "unchanged") {
        return Err(format!(
            "Nothing was renamed: {} ({})",
            blocked.message, blocked.target
        ));
    }
    for row in rows.iter_mut() {
        if row.state != "ok" {
            continue;
        }
        let source = Path::new(&row.source);
        let target = Path::new(&row.target);
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| format!("Could not create folders: {e}"))?;
            }
        }
        let result = match mode {
            "move" => fs::rename(source, target).map_err(|e| e.to_string()),
            "copy" => fs::copy(source, target).map(|_| ()).map_err(|e| e.to_string()),
            _ => fs::hard_link(source, target).map_err(|e| e.to_string()),
        };
        if let Err(error) = result {
            return Err(format!("Could not rename {}: {error}", row.source));
        }
        if let Some(bits) = bits {
            if let Err(error) = fs::set_permissions(target, fs::Permissions::from_mode(bits)) {
                return Err(format!("Could not set permissions on {}: {error}", row.target));
            }
        }
        row.message = match mode {
            "copy" => "Copied to the new name.".to_string(),
            "hardlink" => "Hardlinked to the new name.".to_string(),
            _ => "Renamed.".to_string(),
        };
    }
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnmappedFile {
    pub path: String,
    pub folder: String,
    pub bytes: u64,
    pub extension: String,
}

fn known_paths(db: &Connection) -> Result<HashSet<String>, String> {
    let mut known = HashSet::new();
    let has_inventory: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='inventory_item'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_inventory.is_some() {
        let mut stmt = db
            .prepare("SELECT payload FROM inventory_item")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for raw in rows {
            let raw = raw.map_err(|e| e.to_string())?;
            let value: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            if let Some(paths) = value.get("paths").and_then(Value::as_array) {
                for path in paths.iter().filter_map(Value::as_str) {
                    known.insert(normalize_path(path));
                }
            }
            if let Some(path) = value.get("path").and_then(Value::as_str) {
                known.insert(normalize_path(path));
            }
        }
    }
    let has_jobs: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_jobs.is_some() {
        let mut stmt = db
            .prepare("SELECT imported FROM acquisition_job WHERE imported IS NOT NULL AND imported<>''")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for path in rows {
            known.insert(normalize_path(&path.map_err(|e| e.to_string())?));
        }
    }
    let has_matches: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='unmapped_file_match'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_matches.is_some() {
        let mut stmt = db
            .prepare("SELECT path FROM unmapped_file_match")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for path in rows {
            known.insert(normalize_path(&path.map_err(|e| e.to_string())?));
        }
    }
    Ok(known)
}

fn normalize_path(path: &str) -> String {
    Path::new(path)
        .components()
        .collect::<PathBuf>()
        .to_string_lossy()
        .to_string()
}

fn library_roots(db: &Connection, roots: &[String]) -> Result<Vec<(String, String)>, String> {
    if !roots.is_empty() {
        return Ok(roots.iter().map(|path| (path.clone(), path.clone())).collect());
    }
    let has_folders: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='library_folder'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_folders.is_none() {
        return Ok(Vec::new());
    }
    let mut stmt = db
        .prepare("SELECT name,path FROM library_folder WHERE kind IN ('movie','movies','tv','anime') ORDER BY name COLLATE NOCASE,id")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn walk(root: &Path, depth: usize, out: &mut Vec<PathBuf>, budget: &mut usize) {
    if depth > 8 || *budget == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if *budget == 0 {
            return;
        }
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with('.') {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            walk(&path, depth + 1, out, budget);
        } else if meta.is_file() {
            if supported_unmapped(&name) {
                out.push(path);
                *budget = budget.saturating_sub(1);
            }
        }
    }
}

/// Lists files in library folders that no inventory record, import job or
/// reviewed match points at.
pub fn unmapped_files(
    db: &Connection,
    roots: &[String],
) -> Result<Vec<UnmappedFile>, String> {
    db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let known = known_paths(db)?;
    let folders = library_roots(db, roots)?;
    let mut found: Vec<PathBuf> = Vec::new();
    let mut budget = MAX_UNMAPPED * 4;
    for (_, root) in &folders {
        walk(Path::new(root), 0, &mut found, &mut budget);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for path in found {
        let text = normalize_path(&path.to_string_lossy());
        if known.contains(&text) || !seen.insert(text.clone()) {
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        let folder = path
            .parent()
            .map(|parent| parent.to_string_lossy().to_string())
            .unwrap_or_default();
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .map(|value| value.to_ascii_lowercase())
            .unwrap_or_default();
        out.push(UnmappedFile {
            path: text,
            folder,
            bytes: meta.len(),
            extension,
        });
        if out.len() >= MAX_UNMAPPED {
            break;
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Records an administrator match between an unmapped file and a catalog title.
pub fn match_unmapped(
    db: &Connection,
    path: &str,
    catalog_id: i64,
    now: f64,
) -> Result<(), String> {
    db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let path = normalize_path(path.trim());
    if path.is_empty() || !Path::new(&path).is_file() {
        return Err("Choose an existing unmapped file.".into());
    }
    if !supported_unmapped(&path) {
        return Err("Choose video or a supported sidecar.".into());
    }
    let exists: Option<i64> = db
        .query_row("SELECT 1 FROM catalog WHERE id=? AND kind IN ('movie','movies','tv','anime')", [catalog_id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("Choose an existing title.".into());
    }
    db.execute(
        "INSERT INTO unmapped_file_match(path,catalog_id,created) VALUES(?,?,?)
         ON CONFLICT(path) DO UPDATE SET catalog_id=excluded.catalog_id,created=excluded.created",
        params![path, catalog_id, now],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn column_exists(db: &Connection, table: &str, column: &str) -> bool {
    db.prepare(&format!("PRAGMA table_info({table})"))
        .ok()
        .and_then(|mut stmt| {
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .ok()?;
            Some(rows.filter_map(Result::ok).any(|name| name == column))
        })
        .unwrap_or(false)
}

fn infer_missing_kind(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "mkv" | "mp4" | "m4v" | "avi" | "mov" | "webm" => Some("movie"),
        _ => None,
    }
}

fn title_from_filename(path: &str) -> String {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Untitled");
    let year = regex::Regex::new(r"(?i)[ ._\-\[]+(?:19|20)\d{2}(?:[ ._\-\]].*)?$").unwrap();
    let without_year = year.replace(stem, "").to_string();
    let noise = regex::Regex::new(
        r"(?i)[ ._\-]+(?:s\d{1,2}(?:e\d{1,3})?|\d{3,4}p|bluray|blu-ray|webrip|web-dl|hdtv|x264|x265|hevc).*$",
    )
    .unwrap();
    let cleaned = noise.replace(&without_year, "").to_string();
    let text = cleaned
        .replace(['.', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed: String = text.chars().take(200).collect();
    if trimmed.is_empty() {
        "Untitled".to_string()
    } else {
        trimmed
    }
}

/// "Add Missing": create (or reuse) a local catalog title and library request
/// for an unmapped library file, then record it as matched. The file itself is
/// never moved or modified.
pub fn add_missing_unmapped(
    db: &Connection,
    path: &str,
    actor_id: i64,
    now: f64,
) -> Result<Value, String> {
    db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let path = normalize_path(path.trim());
    if path.is_empty() || !Path::new(&path).is_file() {
        return Err("Choose an existing unmapped file.".into());
    }
    let known = known_paths(db)?;
    if known.contains(&path) {
        return Err("This file is already tracked in the library.".into());
    }
    let extension = Path::new(&path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let Some(kind) = infer_missing_kind(&extension) else {
        return Err("This file type needs manual matching to a title.".into());
    };
    if !db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='catalog')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .unwrap_or(false)
    {
        return Err("The catalog is unavailable.".into());
    }
    let has_provider = column_exists(db, "catalog", "provider");
    let mut catalog_id: Option<i64> = None;
    if has_provider {
        catalog_id = db
            .query_row(
                "SELECT id FROM catalog WHERE provider='unmapped' AND provider_id=?",
                [&path],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
    }
    let title = title_from_filename(&path);
    if catalog_id.is_none() && !has_provider {
        catalog_id = db
            .query_row(
                "SELECT id FROM catalog WHERE kind=? AND title=?",
                params![kind, title],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
    }
    let metadata = serde_json::json!({
        "kind": kind,
        "title": title,
        "provider": "unmapped",
        "providerId": path,
        "localPath": path,
        "source": "unmapped",
        "extension": extension,
    })
    .to_string();
    let catalog_id = match catalog_id {
        Some(id) => id,
        None => {
            if has_provider {
                db.execute(
                    "INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,?,?,?,?)",
                    params![kind, "unmapped", path, title, metadata],
                )
                .map_err(|e| e.to_string())?;
            } else {
                db.execute(
                    "INSERT INTO catalog(kind,title,metadata) VALUES(?,?,?)",
                    params![kind, title, metadata],
                )
                .map_err(|e| e.to_string())?;
            }
            db.last_insert_rowid()
        }
    };
    let existing_request: Option<i64> = db
        .query_row(
            "SELECT id FROM request WHERE owner_id=? AND catalog_id=? ORDER BY id LIMIT 1",
            params![actor_id, catalog_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let request_id = match existing_request {
        Some(id) => id,
        None => {
            let has_variant = column_exists(db, "request", "variant");
            let has_edition = column_exists(db, "request", "edition");
            let has_created_text = column_exists(db, "request", "created_at");
            let has_created_real = column_exists(db, "request", "created");
            let stamp_text = crate::acquisition::now();
            match (has_variant, has_edition, has_created_text, has_created_real) {
                (true, true, true, _) => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id,created_at,variant,edition) VALUES(?,?,?,'standard','any')",
                        params![actor_id, catalog_id, stamp_text],
                    )
                    .map_err(|e| e.to_string())?;
                }
                (true, true, false, true) => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id,created,variant,edition) VALUES(?,?,?,'standard','any')",
                        params![actor_id, catalog_id, now],
                    )
                    .map_err(|e| e.to_string())?;
                }
                (true, true, false, false) => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id,variant,edition) VALUES(?,?,'standard','any')",
                        params![actor_id, catalog_id],
                    )
                    .map_err(|e| e.to_string())?;
                }
                (_, _, true, _) => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?)",
                        params![actor_id, catalog_id, stamp_text],
                    )
                    .map_err(|e| e.to_string())?;
                }
                (_, _, false, true) => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id,created) VALUES(?,?,?)",
                        params![actor_id, catalog_id, now],
                    )
                    .map_err(|e| e.to_string())?;
                }
                _ => {
                    db.execute(
                        "INSERT INTO request(owner_id,catalog_id) VALUES(?,?)",
                        params![actor_id, catalog_id],
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            db.last_insert_rowid()
        }
    };
    db.execute(
        "INSERT INTO unmapped_file_match(path,catalog_id,created) VALUES(?,?,?)
         ON CONFLICT(path) DO UPDATE SET catalog_id=excluded.catalog_id,created=excluded.created",
        params![path, catalog_id, now],
    )
    .map_err(|e| e.to_string())?;
    let _ = crate::ops_log::write(
        db,
        "info",
        "library",
        &format!("Added missing library file as {kind}: {title}."),
        serde_json::json!({"path": path, "catalogId": catalog_id, "requestId": request_id, "actorId": actor_id}),
        now,
    );
    Ok(serde_json::json!({
        "ok": true,
        "catalogId": catalog_id,
        "requestId": request_id,
        "title": title,
        "kind": kind,
        "path": path,
        "message": format!("Added missing file as {kind}: {title}."),
    }))
}

/// Removes an unmapped file that an administrator explicitly selected.
pub fn delete_unmapped(db: &Connection, path: &str) -> Result<(), String> {
    let path = normalize_path(path.trim());
    if !supported_unmapped(&path) {
        return Err("Choose video or a supported sidecar.".into());
    }
    let known = known_paths(db)?;
    if known.contains(&path) {
        return Err("This file is already tracked in the library.".into());
    }
    let metadata = fs::symlink_metadata(&path).map_err(|_| "The file is unavailable.".to_string())?;
    if metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err("Only regular unmapped files can be deleted.".into());
    }
    fs::remove_file(&path).map_err(|e| format!("Could not delete the file: {e}"))?;
    Ok(())
}

/// Keeps tracked references in step with a completed bulk rename so renamed
/// files do not resurface as unmapped.
pub fn record_renames(db: &Connection, rows: &[RenameRow]) -> Result<(), String> {
    let renamed: Vec<(String, String)> = rows
        .iter()
        .filter(|row| row.state == "ok")
        .map(|row| (normalize_path(&row.source), normalize_path(&row.target)))
        .collect();
    if renamed.is_empty() {
        return Ok(());
    }
    fn replace_value(value: &mut Value, renamed: &[(String, String)]) {
        match value {
            Value::String(text) => {
                let normalized = normalize_path(text);
                if let Some((_, target)) = renamed.iter().find(|(source, _)| *source == normalized) {
                    *text = target.clone();
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| replace_value(item, renamed)),
            Value::Object(map) => map.values_mut().for_each(|item| replace_value(item, renamed)),
            _ => {}
        }
    }
    let has_inventory: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='inventory_item'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_inventory.is_some() {
        let mut collected: Vec<(String, String, String)> = Vec::new();
        {
            let mut stmt = db
                .prepare("SELECT source,identity,payload FROM inventory_item")
                .map_err(|e| e.to_string())?;
            let mapped = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .map_err(|e| e.to_string())?;
            for row in mapped {
                let (source, identity, raw) = row.map_err(|e| e.to_string())?;
                collected.push((source, identity, raw));
            }
        }
        for (source, identity, raw) in collected {
            let Ok(mut value) = serde_json::from_str::<Value>(&raw) else {
                continue;
            };
            let before = value.clone();
            replace_value(&mut value, &renamed);
            if value != before {
                db.execute(
                    "UPDATE inventory_item SET payload=? WHERE source=? AND identity=?",
                    params![value.to_string(), source, identity],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    let has_jobs: Option<i64> = db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if has_jobs.is_some() {
        for (source, target) in &renamed {
            db.execute(
                "UPDATE acquisition_job SET imported=? WHERE imported=?",
                params![target, source],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    if db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='unmapped_file_match'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some()
    {
        for (source, target) in &renamed {
            db.execute(
                "UPDATE unmapped_file_match SET path=? WHERE path=?",
                params![target, source],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::MetadataExt;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "soh-rename-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn bulk_rename_previews_conflicts_and_applies_with_permissions() {
        let dir = temp("bulk");
        let source = dir.join("old.mkv");
        fs::write(&source, b"video").unwrap();
        let existing = dir.join("taken.mkv");
        fs::write(&existing, b"keep").unwrap();
        let items = vec![
            RenameItem {
                source: source.to_string_lossy().to_string(),
                target: dir.join("new.mkv").to_string_lossy().to_string(),
            },
            RenameItem {
                source: existing.to_string_lossy().to_string(),
                target: dir.join("taken.mkv").to_string_lossy().to_string(),
            },
        ];
        let options = RenameOptions {
            mode: Some("move".into()),
            mode_bits: Some(0o640),
        };
        let rows = preview(&items, &options).unwrap();
        assert_eq!(rows[0].state, "ok");
        assert_eq!(rows[1].state, "unchanged");

        // A conflicting target blocks the whole batch without overwriting.
        let conflict_items = vec![RenameItem {
            source: source.to_string_lossy().to_string(),
            target: dir.join("taken.mkv").to_string_lossy().to_string(),
        }];
        let preview_rows = preview(&conflict_items, &options).unwrap();
        assert_eq!(preview_rows[0].state, "conflict");
        assert!(apply(&conflict_items, &options).is_err());
        assert_eq!(fs::read(&existing).unwrap(), b"keep");

        let applied = apply(&items, &options).unwrap();
        assert_eq!(applied[0].state, "ok");
        assert!(!source.exists());
        assert_eq!(fs::read(dir.join("new.mkv")).unwrap(), b"video");
        let mode = fs::metadata(dir.join("new.mkv")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bulk_rename_hardlink_and_copy_modes() {
        let dir = temp("link");
        let source = dir.join("book.epub");
        fs::write(&source, b"ebook").unwrap();
        let options = RenameOptions {
            mode: Some("hardlink".into()),
            mode_bits: None,
        };
        let items = vec![RenameItem {
            source: source.to_string_lossy().to_string(),
            target: dir.join("linked.epub").to_string_lossy().to_string(),
        }];
        apply(&items, &options).unwrap();
        let a = fs::metadata(&source).unwrap();
        let b = fs::metadata(dir.join("linked.epub")).unwrap();
        assert_eq!(a.ino(), b.ino());
        assert!(source.exists());
        let copy_items = vec![RenameItem {
            source: source.to_string_lossy().to_string(),
            target: dir.join("copied.epub").to_string_lossy().to_string(),
        }];
        apply(
            &copy_items,
            &RenameOptions {
                mode: Some("copy".into()),
                mode_bits: None,
            },
        )
        .unwrap();
        assert_ne!(
            fs::metadata(&source).unwrap().ino(),
            fs::metadata(dir.join("copied.epub")).unwrap().ino()
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unmapped_files_lists_untracked_files_and_supports_match_and_delete() {
        let dir = temp("unmapped");
        let tracked = dir.join("Tracked Film.mkv");
        let stray = dir.join("Stray Film.mkv");
        fs::write(&tracked, b"tracked").unwrap();
        fs::write(&stray, b"stray").unwrap();
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL,kind TEXT NOT NULL);
             CREATE TABLE inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));",
        )
        .unwrap();
        db.execute(
            "INSERT INTO library_folder VALUES(1,'Movies',?,'movie')",
            [dir.to_string_lossy().to_string()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO catalog VALUES(5,'Stray Film','movie','{}')",
            [],
        )
        .unwrap();
        let payload = json!({"paths": [tracked.to_string_lossy().to_string()]}).to_string();
        db.execute(
            "INSERT INTO inventory_item VALUES('files','1',?)",
            [payload],
        )
        .unwrap();
        initialize(&db).unwrap();
        let rows = unmapped_files(&db, &[]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].path, normalize_path(&stray.to_string_lossy()));
        assert_eq!(rows[0].extension, "mkv");
        // Matching hides the file from the unmapped list.
        match_unmapped(&db, &rows[0].path, 5, 10.0).unwrap();
        assert!(unmapped_files(&db, &[]).unwrap().is_empty());
        // Tracked files cannot be deleted through the unmapped endpoint.
        assert!(delete_unmapped(&db, &tracked.to_string_lossy()).is_err());
        let retired = dir.join("Other.epub");
        fs::write(&retired, b"retired").unwrap();
        assert!(match_unmapped(&db, &retired.to_string_lossy(), 5, 10.0).is_err());
        assert!(delete_unmapped(&db, &retired.to_string_lossy()).is_err());
        assert!(retired.exists());
        // A second stray video can be deleted.
        let other = dir.join("Other.mp4");
        fs::write(&other, b"other").unwrap();
        let listed = unmapped_files(&db, &[]).unwrap();
        assert_eq!(listed.len(), 1);
        delete_unmapped(&db, &listed[0].path).unwrap();
        assert!(!other.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
