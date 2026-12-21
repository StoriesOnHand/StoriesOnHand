//! DB-backed web operations for library removal/delivery and catalog helpers.
//! Filesystem and provider/network work are supplied by callers.

use std::collections::{BTreeSet, HashSet};
use std::path::{Component, Path, PathBuf};

use rand::RngCore;
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::auth::User;
use crate::reading_identity::edition_metadata;
use crate::series_identity::{base_title, compatible, evidence};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS media_retirement(ref TEXT PRIMARY KEY,catalog_id INTEGER NOT NULL,actor_id INTEGER NOT NULL,created REAL NOT NULL);
CREATE TABLE IF NOT EXISTS media_removal_plan(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,title TEXT NOT NULL,manifest TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LibraryOpsError {
    Forbidden(String),
    Invalid(String),
    Conflict(String),
    NotFound(String),
    Internal(String),
}
impl LibraryOpsError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(v)
            | Self::Invalid(v)
            | Self::Conflict(v)
            | Self::NotFound(v)
            | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Conflict(_) => 409,
            Self::NotFound(_) => 404,
            Self::Internal(_) => 500,
        }
    }
}
impl std::fmt::Display for LibraryOpsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for LibraryOpsError {}
type Result<T> = std::result::Result<T, LibraryOpsError>;
fn internal(error: impl std::fmt::Display) -> LibraryOpsError {
    LibraryOpsError::Internal(error.to_string())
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
pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA).map_err(internal)
}
fn ensure_admin(db: &Connection, principal: &User) -> Result<()> {
    if !principal.is_admin {
        return Err(LibraryOpsError::Forbidden(
            "Only administrators can manage library media.".into(),
        ));
    }
    if table_exists(db, "gather_user")? {
        let live: Option<(bool, bool, Option<i64>)> = db
            .query_row(
                "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                [principal.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        if !matches!(live, Some((true, false, None))) {
            return Err(LibraryOpsError::Forbidden(
                "Administrator access changed before the operation.".into(),
            ));
        }
    }
    Ok(())
}
fn random_id() -> String {
    let mut bytes = [0u8; 24];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|v| format!("{v:02x}")).collect()
}
fn valid_relative(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && !Path::new(value).is_absolute()
        && Path::new(value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}
fn catalog_ids(db: &Connection, catalog_id: i64, reference: &str) -> Result<Vec<i64>> {
    let parts: Vec<&str> = reference.splitn(3, ':').collect();
    if parts.len() == 3 && matches!(parts[1], "tv" | "anime") && table_exists(db, "catalog")? {
        let mut stmt = db.prepare("SELECT id FROM catalog WHERE provider=? AND provider_id=? AND kind IN ('tv','anime')").map_err(internal)?;
        let ids = stmt
            .query_map(params![parts[0], parts[2]], |r| r.get(0))
            .map_err(internal)?
            .collect::<std::result::Result<Vec<i64>, _>>()
            .map_err(internal)?;
        if !ids.is_empty() {
            return Ok(ids);
        }
    }
    Ok(vec![catalog_id])
}
fn active(db: &Connection, ids: &[i64]) -> Result<bool> {
    if !table_exists(db, "acquisition_job")? {
        return Ok(false);
    }
    let placeholders = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT 1 FROM acquisition_job WHERE catalog_id IN ({placeholders}) AND detached=0 AND state IN ('submitting','uncertain','downloading','importing') LIMIT 1"
    );
    let values: Vec<&dyn rusqlite::ToSql> = ids.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    Ok(db
        .query_row(&sql, values.as_slice(), |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalFile {
    pub path: String,
    pub fingerprint: [u64; 6],
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalPreview {
    pub plan_id: String,
    pub title: String,
    pub files: Vec<Value>,
    pub file_count: usize,
    pub bytes: u64,
    pub estimated_reclaimed_bytes: u64,
    pub retention_days: u8,
    pub active_downloads: usize,
    pub can_delete: bool,
    pub monitoring_paused: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovalResult {
    pub ok: bool,
    pub removed_files: usize,
    pub recycle_id: Option<String>,
    pub retention_days: u8,
    pub history_preserved: bool,
    pub monitoring_paused: bool,
}
pub fn retired(db: &Connection, reference: &str) -> Result<bool> {
    if !table_exists(db, "media_retirement")? {
        return Ok(false);
    }
    let mut aliases = vec![reference.to_string()];
    let parts: Vec<&str> = reference.splitn(3, ':').collect();
    if parts.len() == 3 && matches!(parts[1], "tv" | "anime") {
        aliases.push(format!(
            "{}:{}:{}",
            parts[0],
            if parts[1] == "tv" { "anime" } else { "tv" },
            parts[2]
        ));
    }
    for value in aliases {
        if db
            .query_row(
                "SELECT 1 FROM media_retirement WHERE ref=?",
                [value],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some()
        {
            return Ok(true);
        }
    }
    Ok(false)
}
pub fn preview_removal(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    reference: &str,
    title: &str,
    files: Vec<RemovalFile>,
    retention_days: u8,
    now: f64,
) -> Result<RemovalPreview> {
    initialize(db)?;
    ensure_admin(db, principal)?;
    if title.is_empty() || files.is_empty() || files.len() > 10_000 || retention_days > 30 {
        return Err(LibraryOpsError::Invalid(
            "No matched files were found for removal.".into(),
        ));
    }
    let mut paths = HashSet::new();
    if files
        .iter()
        .any(|f| !valid_relative(&f.path) || !paths.insert(f.path.clone()))
    {
        return Err(LibraryOpsError::Invalid(
            "A removal path is invalid or duplicated.".into(),
        ));
    }
    let ids = catalog_ids(db, catalog_id, reference)?;
    if active(db, &ids)? {
        return Err(LibraryOpsError::Conflict(
            "This title has an active download or import.".into(),
        ));
    }
    let plan_id = random_id();
    let manifest = json!({"files": files, "retentionDays": retention_days});
    db.execute("DELETE FROM media_removal_plan WHERE expires<?", [now])
        .map_err(internal)?;
    db.execute(
        "INSERT INTO media_removal_plan VALUES(?,?,?,?,?,?, 'preview')",
        params![
            plan_id,
            principal.id,
            catalog_id,
            title,
            manifest.to_string(),
            now + 600.0
        ],
    )
    .map_err(internal)?;
    let files = manifest["files"].as_array().unwrap();
    let bytes = files
        .iter()
        .map(|f| f["fingerprint"][2].as_u64().unwrap_or(0))
        .sum();
    let result_files = files.iter().map(|f| json!({"name":f["path"],"bytes":f["fingerprint"][2],"sharedLink":f["fingerprint"][5].as_u64().unwrap_or(0)>1})).collect();
    Ok(RemovalPreview {
        plan_id,
        title: title.into(),
        files: result_files,
        file_count: files.len(),
        bytes,
        estimated_reclaimed_bytes: if retention_days == 0 {
            files
                .iter()
                .filter(|f| f["fingerprint"][5] == 1)
                .map(|f| f["fingerprint"][2].as_u64().unwrap_or(0))
                .sum()
        } else {
            0
        },
        retention_days,
        active_downloads: 0,
        can_delete: true,
        monitoring_paused: retired(db, reference)?,
    })
}
pub fn execute_removal<F>(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    reference: &str,
    title: &str,
    plan_id: &str,
    confirmation: &str,
    now: f64,
    mut execute: F,
) -> Result<RemovalResult>
where
    F: FnMut(&[RemovalFile], u8) -> Result<Option<String>>,
{
    ensure_admin(db, principal)?;
    if confirmation != title {
        return Err(LibraryOpsError::Invalid(
            "Type the title exactly to confirm library removal.".into(),
        ));
    }
    let row: Option<(i64,i64,String,String,f64,String)> = db.query_row("SELECT actor_id,catalog_id,title,manifest,expires,state FROM media_removal_plan WHERE id=?", [plan_id], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?))).optional().map_err(internal)?;
    let Some((actor, stored_id, stored_title, raw, expires, state)) = row else {
        return Err(LibraryOpsError::NotFound(
            "This removal preview is unavailable.".into(),
        ));
    };
    if actor != principal.id
        || stored_id != catalog_id
        || stored_title != title
        || expires < now
        || state != "preview"
    {
        return Err(LibraryOpsError::Conflict(
            "This removal preview expired or was already used. Preview again.".into(),
        ));
    }
    let ids = catalog_ids(db, catalog_id, reference)?;
    if active(db, &ids)? {
        return Err(LibraryOpsError::Conflict(
            "This title has an active download or import.".into(),
        ));
    }
    let manifest: Value = serde_json::from_str(&raw).map_err(internal)?;
    let files: Vec<RemovalFile> =
        serde_json::from_value(manifest["files"].clone()).map_err(internal)?;
    let days = manifest["retentionDays"]
        .as_u64()
        .ok_or_else(|| internal("invalid retention"))? as u8;
    if files.is_empty() {
        return Err(LibraryOpsError::Invalid(
            "No matched files were found for removal.".into(),
        ));
    }
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let prepared = (|| {
        ensure_admin(db, principal)?;
        if active(db, &ids)? {
            return Err(LibraryOpsError::Conflict(
                "This title has an active download or import.".into(),
            ));
        }
        if db
            .execute(
                "UPDATE media_removal_plan SET state='executing' WHERE id=? AND state='preview'",
                [plan_id],
            )
            .map_err(internal)?
            != 1
        {
            return Err(LibraryOpsError::Conflict(
                "This removal was already started.".into(),
            ));
        }
        db.execute("INSERT INTO media_retirement VALUES(?,?,?,?) ON CONFLICT(ref) DO UPDATE SET actor_id=excluded.actor_id,created=excluded.created", params![reference,catalog_id,principal.id,now]).map_err(internal)?;
        if table_exists(db, "acquisition_job")? {
            let placeholders = std::iter::repeat_n("?", ids.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "UPDATE acquisition_job SET state='removed',message='Removed from library by an administrator. Automatic acquisition is off.',progress=0 WHERE catalog_id IN ({placeholders}) AND detached=0"
            );
            let values: Vec<&dyn rusqlite::ToSql> =
                ids.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
            db.execute(&sql, values.as_slice()).map_err(internal)?;
        }
        Ok(())
    })();
    if let Err(e) = prepared {
        let _ = db.execute_batch("ROLLBACK");
        return Err(e);
    }
    db.execute_batch("COMMIT").map_err(internal)?;
    match execute(&files, days) {
        Ok(recycle_id) => {
            db.execute(
                "UPDATE media_removal_plan SET state='complete' WHERE id=?",
                [plan_id],
            )
            .map_err(internal)?;
            Ok(RemovalResult {
                ok: true,
                removed_files: files.len(),
                recycle_id,
                retention_days: days,
                history_preserved: true,
                monitoring_paused: true,
            })
        }
        Err(error) => {
            let _ = db.execute(
                "UPDATE media_removal_plan SET state='partial' WHERE id=?",
                [plan_id],
            );
            Err(error)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRoots {
    pub library_root: PathBuf,
    pub test_root: PathBuf,
    pub existing_root: PathBuf,
    pub approved: Vec<PathBuf>,
    pub shared: bool,
}
pub fn component(value: &str, fallback: &str) -> String {
    let invalid = Regex::new(r"[^\w .()\[\]-]").unwrap();
    let out: String = invalid
        .replace_all(value, "_")
        .chars()
        .take(140)
        .collect::<String>()
        .trim_matches(['.', ' '])
        .into();
    if out.is_empty() { fallback.into() } else { out }
}
pub fn delivery_folder(db: &Connection, roots: &DeliveryRoots, item: &Value) -> Result<PathBuf> {
    if !roots.shared {
        return Ok(roots.test_root.clone());
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let destination = item
        .get("destination")
        .and_then(Value::as_str)
        .unwrap_or("");
    let folder: Option<String> = db
        .query_row(
            "SELECT path FROM library_folder WHERE kind=? AND name=?",
            params![kind, destination],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let path = folder.map(PathBuf::from).ok_or_else(|| {
        LibraryOpsError::Invalid("Configure one matching library folder before importing.".into())
    })?;
    if !path.is_absolute()
        || !path.starts_with(&roots.library_root)
        || !roots.approved.iter().any(|p| path.starts_with(p))
    {
        return Err(LibraryOpsError::Invalid(
            "The library folder is outside the approved writable mounts.".into(),
        ));
    }
    Ok(path)
}
pub fn request_library_label<F>(
    db: &Connection,
    roots: &DeliveryRoots,
    request_id: i64,
    kind: &str,
    fallback: Option<String>,
    mut exists: F,
) -> Result<Option<String>>
where
    F: FnMut(&Path) -> bool,
{
    if !roots.shared
        || !table_exists(db, "job_subscription")?
        || !table_exists(db, "library_folder")?
    {
        return Ok(fallback);
    }
    let mut stmt = db
        .prepare("SELECT name,path FROM library_folder WHERE kind=?")
        .map_err(internal)?;
    let folders = stmt
        .query_map([kind], |r| {
            Ok((
                r.get::<_, String>(0)?,
                PathBuf::from(r.get::<_, String>(1)?),
            ))
        })
        .map_err(internal)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(internal)?;
    let mut stmt=db.prepare("SELECT j.imported FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 AND j.state='available' AND j.imported IS NOT NULL").map_err(internal)?;
    let rows = stmt
        .query_map([request_id], |r| r.get::<_, String>(0))
        .map_err(internal)?;
    let mut labels = BTreeSet::new();
    for raw in rows {
        let Ok(data) = serde_json::from_str::<Value>(&raw.map_err(internal)?) else {
            continue;
        };
        let root = if data["existing"] == true {
            &roots.existing_root
        } else if data["root"] == "library" {
            &roots.library_root
        } else {
            &roots.test_root
        };
        for relative in data["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if !valid_relative(relative) {
                continue;
            }
            let path = root.join(relative);
            if !exists(&path) {
                continue;
            }
            if let Some((name, _)) = folders
                .iter()
                .filter(|(_, f)| path.starts_with(f))
                .max_by_key(|(_, f)| f.components().count())
            {
                labels.insert(name.clone());
            }
        }
    }
    Ok(if labels.is_empty() {
        fallback
    } else {
        Some(labels.into_iter().collect::<Vec<_>>().join(" · "))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IllustratedFormat {
    Manga,
    Comic,
}
fn genre_rows(value: &Value) -> Vec<Value> {
    let parsed = match value {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        v => v.clone(),
    };
    let list = match parsed {
        Value::Object(o) => o.get("Genre").cloned().unwrap_or(Value::Null),
        v => v,
    };
    list.as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(json!({"tag":s,"count":1})),
            Value::Object(_) => Some(v),
            _ => None,
        })
        .collect()
}
pub fn illustrated_format(value: &Value) -> Option<IllustratedFormat> {
    let rows = genre_rows(value);
    let highest = rows
        .iter()
        .filter_map(|r| r["count"].as_i64())
        .max()
        .unwrap_or(0);
    let threshold = std::cmp::max(3, (highest * 3 + 3) / 4);
    let labels: BTreeSet<String> = rows
        .iter()
        .filter(|r| r["count"].as_i64().unwrap_or(0) >= threshold)
        .filter_map(|r| r["tag"].as_str().map(str::to_lowercase))
        .collect();
    if labels
        .iter()
        .any(|v| matches!(v.as_str(), "manga" | "manhwa" | "manhua"))
    {
        Some(IllustratedFormat::Manga)
    } else if labels.iter().any(|v| {
        matches!(
            v.as_str(),
            "comics"
                | "graphic novels"
                | "comics & graphic novels"
                | "graphic novel"
                | "comic books"
                | "comic strips"
        )
    }) {
        Some(IllustratedFormat::Comic)
    } else {
        None
    }
}
pub fn parse_subject_query(query: &str) -> Option<String> {
    let re = Regex::new(r#"^subject:(?:\"([^\"]+)\"|(\S+))$"#).unwrap();
    let c = re.captures(query)?;
    Some(c.get(1).or_else(|| c.get(2))?.as_str().into())
}
pub fn book_items<F>(rows: &[Value], kind: &str, mut convert: F) -> Vec<Value>
where
    F: FnMut(&Value, &str) -> Value,
{
    let mut out = Vec::new();
    for row in rows {
        let form = illustrated_format(row.get("cached_tags").unwrap_or(&Value::Null));
        if (kind == "comic" && form != Some(IllustratedFormat::Comic))
            || (kind != "comic" && form.is_some())
        {
            continue;
        }
        let mut item = convert(row, kind).as_object().cloned().unwrap_or_default();
        let mut seen = HashSet::new();
        let isbns: Vec<String> = row["editions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e["compilation"] != true)
            .flat_map(|e| [e["isbn_13"].as_str(), e["isbn_10"].as_str()])
            .flatten()
            .filter(|s| seen.insert((*s).to_string()))
            .map(str::to_string)
            .collect();
        item.insert("isbn".into(), json!(isbns));
        item.insert(
            "editions".into(),
            json!(edition_metadata(
                row["editions"].as_array().map(Vec::as_slice).unwrap_or(&[])
            )),
        );
        item.insert(
            "workRef".into(),
            json!(format!("hardcover:work:{}", row["id"])),
        );
        if let Some(id) = row
            .pointer("/featured_book_series/series/id")
            .filter(|v| !v.is_null())
        {
            item.insert("seriesRef".into(), json!(format!("hardcover:series:{id}")));
            item.insert(
                "seriesTitle".into(),
                row.pointer("/featured_book_series/series/name")
                    .cloned()
                    .unwrap_or(Value::Null),
            );
        }
        out.push(Value::Object(item));
    }
    out
}

fn claim_values<'a>(
    entity: &'a Value,
    property: &str,
) -> impl Iterator<Item = (&'a Value, &'a Value)> {
    entity["claims"][property]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["rank"] != "deprecated")
        .filter_map(|c| Some((c, c.pointer("/mainsnak/datavalue/value")?)))
}
fn entity_ids(entity: &Value, property: &str) -> Vec<String> {
    let q = Regex::new(r"^Q\d+$").unwrap();
    claim_values(entity, property)
        .filter_map(|(_, v)| v["id"].as_str())
        .filter(|v| q.is_match(v))
        .map(str::to_string)
        .collect()
}
fn entity_titles(entity: &Value) -> Vec<String> {
    let mut seen = HashSet::new();
    entity["labels"]
        .as_object()
        .into_iter()
        .flat_map(|o| o.values())
        .chain(
            entity["aliases"]
                .as_object()
                .into_iter()
                .flat_map(|o| o.values().flat_map(|v| v.as_array().into_iter().flatten())),
        )
        .filter_map(|v| v["value"].as_str())
        .filter(|v| seen.insert((*v).to_string()))
        .take(80)
        .map(str::to_string)
        .collect()
}
pub fn confirm_series(
    title: &str,
    origin: &Value,
    search: &[Value],
    roots: &Value,
    entities: &Value,
) -> Result<Option<Value>> {
    if search.len() > 5 {
        return Err(LibraryOpsError::Invalid(
            "Corroboration request budget exceeded".into(),
        ));
    }
    let q = Regex::new(r"^Q\d+$").unwrap();
    let candidates: Vec<&str> = search
        .iter()
        .filter(|r| base_title(r["label"].as_str().unwrap_or("")) == base_title(title))
        .filter_map(|r| r["id"].as_str())
        .filter(|id| q.is_match(id))
        .collect();
    let origin_titles=evidence(&json!({"title":origin["title"],"alternative_titles":origin["aliases"],"editions":origin["editions"]})).titles;
    let origin_authors = origin["authors"].as_array().cloned().unwrap_or_default();
    let mut matches = Vec::new();
    for series_id in candidates {
        let root = &roots[series_id];
        let authors = entity_ids(root, "P50");
        if authors.is_empty() {
            continue;
        }
        let author_names: Vec<Value> = authors
            .iter()
            .flat_map(|id| entity_titles(&entities[id]))
            .map(Value::String)
            .collect();
        if !compatible(&origin_authors, &author_names) {
            continue;
        }
        let mut slots = Map::new();
        let mut ambiguous = HashSet::new();
        let mut root_found = false;
        for (claim, value) in claim_values(root, "P527") {
            let Some(id) = value["id"].as_str().filter(|v| q.is_match(v)) else {
                continue;
            };
            let book = &entities[id];
            let names = entity_titles(book);
            if names.is_empty() {
                continue;
            }
            let book_ids = entity_ids(book, "P50");
            if !book_ids.is_empty() && !book_ids.iter().any(|v| authors.contains(v)) {
                continue;
            }
            let positions: HashSet<i64> = claim["qualifiers"]["P1545"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.pointer("/datavalue/value")?.as_str()?.parse().ok())
                .filter(|n| (1..=999).contains(n))
                .collect();
            if positions.len() != 1 {
                continue;
            }
            let position = *positions.iter().next().unwrap();
            let key = position.to_string();
            if slots.get(&key).is_some_and(|v| v["id"] != id) {
                ambiguous.insert(key);
                continue;
            }
            let names_base: BTreeSet<String> = names.iter().map(|v| base_title(v)).collect();
            if !origin_titles.is_disjoint(&names_base) {
                root_found = true
            }
            let book_authors = if book_ids.is_empty() {
                author_names.clone()
            } else {
                book_ids
                    .iter()
                    .flat_map(|a| entity_titles(&entities[a]))
                    .map(Value::String)
                    .collect()
            };
            slots.insert(key, json!({"id":id,"titles":names,"authors":book_authors}));
        }
        for key in ambiguous {
            slots.remove(&key);
        }
        if root_found && !slots.is_empty() {
            matches.push(json!({"slots":slots,"source":format!("https://www.wikidata.org/wiki/{series_id}")}));
        }
    }
    Ok(if matches.len() == 1 {
        matches.pop()
    } else {
        None
    })
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VideoDiscoveryPlan {
    pub endpoint: String,
    pub params: Map<String, Value>,
    pub kind: String,
    pub page: u64,
    pub region: String,
}
fn integer(value: Option<&Value>, name: &str, minimum: u64, maximum: u64) -> Result<u64> {
    let raw = value
        .unwrap_or(&json!(1))
        .as_str()
        .map(str::to_string)
        .or_else(|| value.and_then(Value::as_u64).map(|v| v.to_string()))
        .unwrap_or_default();
    if raw.is_empty() || raw.len() > 8 || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(LibraryOpsError::Invalid(format!("Choose a valid {name}.")));
    }
    let n = raw
        .parse()
        .map_err(|_| LibraryOpsError::Invalid(format!("Choose a valid {name}.")))?;
    if !(minimum..=maximum).contains(&n) {
        return Err(LibraryOpsError::Invalid(format!("Choose a valid {name}.")));
    }
    Ok(n)
}
fn region(value: &str) -> Result<String> {
    if value.len() == 2 && value.bytes().all(|b| b.is_ascii_uppercase()) {
        Ok(value.into())
    } else {
        Err(LibraryOpsError::Invalid(
            "Choose a two-letter country code.".into(),
        ))
    }
}
pub fn video_discovery_plan(args: &Value) -> Result<VideoDiscoveryPlan> {
    let obj = args
        .as_object()
        .ok_or_else(|| LibraryOpsError::Invalid("Choose supported discovery filters.".into()))?;
    let allowed = [
        "kind", "page", "genre", "language", "yearFrom", "yearTo", "sort", "region", "provider",
        "company", "network",
    ];
    if obj.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(LibraryOpsError::Invalid(
            "Choose supported discovery filters.".into(),
        ));
    }
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("movie");
    if !matches!(kind, "movie" | "tv" | "anime") {
        return Err(LibraryOpsError::Invalid("Choose a video category.".into()));
    }
    let source = if kind == "movie" { "movie" } else { "tv" };
    let page = integer(obj.get("page"), "page", 1, 100)?;
    let country = region(obj.get("region").and_then(Value::as_str).unwrap_or("US"))?;
    let sort = obj.get("sort").and_then(Value::as_str).unwrap_or("popular");
    let mut sort_by = match sort {
        "popular" => "popularity.desc",
        "rating" => "vote_average.desc",
        "newest" => "primary_release_date.desc",
        "oldest" => "primary_release_date.asc",
        _ => {
            return Err(LibraryOpsError::Invalid(
                "Choose a supported sort order.".into(),
            ));
        }
    }
    .to_string();
    if source == "tv" {
        sort_by = sort_by.replace("primary_release_date", "first_air_date")
    }
    let mut params = Map::from_iter([
        ("include_adult".into(), json!("false")),
        ("include_video".into(), json!("false")),
        ("sort_by".into(), json!(sort_by)),
        ("page".into(), json!(page)),
    ]);
    if sort == "rating" {
        params.insert("vote_count.gte".into(), json!(100));
    }
    for (key, target) in [
        ("genre", "with_genres"),
        ("provider", "with_watch_providers"),
        ("company", "with_companies"),
        ("network", "with_networks"),
    ] {
        if let Some(value) = obj.get(key).filter(|v| !v.is_null()) {
            if key == "network" && source == "movie" {
                return Err(LibraryOpsError::Invalid(
                    "Networks apply to television.".into(),
                ));
            }
            params.insert(
                target.into(),
                json!(integer(Some(value), key, 1, 10_000_000)?),
            );
        }
    }
    if let Some(language) = obj
        .get("language")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        if language.len() != 2 || !language.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(LibraryOpsError::Invalid(
                "Choose a two-letter language code.".into(),
            ));
        }
        params.insert("with_original_language".into(), json!(language));
    }
    let start = obj
        .get("yearFrom")
        .filter(|v| !v.as_str().unwrap_or("").is_empty())
        .map(|v| integer(Some(v), "start year", 1870, 2100))
        .transpose()?;
    let end = obj
        .get("yearTo")
        .filter(|v| !v.as_str().unwrap_or("").is_empty())
        .map(|v| integer(Some(v), "end year", 1870, 2100))
        .transpose()?;
    if start.zip(end).is_some_and(|(a, b)| a > b) {
        return Err(LibraryOpsError::Invalid(
            "Start year must precede end year.".into(),
        ));
    }
    let date_key = if source == "movie" {
        "primary_release_date"
    } else {
        "first_air_date"
    };
    if let Some(v) = start {
        params.insert(format!("{date_key}.gte"), json!(format!("{v}-01-01")));
    }
    if let Some(v) = end {
        params.insert(format!("{date_key}.lte"), json!(format!("{v}-12-31")));
    }
    if params.contains_key("with_watch_providers") {
        params.insert("watch_region".into(), json!(country));
    }
    if kind == "anime" {
        if params
            .get("with_original_language")
            .is_some_and(|v| v != "ja")
        {
            return Err(LibraryOpsError::Invalid(
                "Anime discovery uses Japanese animation.".into(),
            ));
        }
        params.insert("with_original_language".into(), json!("ja"));
        let genre = params.get("with_genres").and_then(Value::as_u64);
        params.insert(
            "with_genres".into(),
            json!(
                genre
                    .filter(|v| *v != 16)
                    .map(|v| format!("16,{v}"))
                    .unwrap_or_else(|| "16".into())
            ),
        );
    }
    Ok(VideoDiscoveryPlan {
        endpoint: format!("discover/{source}"),
        params,
        kind: kind.into(),
        page,
        region: country,
    })
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodePage {
    pub items: Vec<Value>,
    pub page: u64,
    pub has_more: bool,
    pub season: u64,
    pub total: usize,
}
fn plain(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .chars()
        .take(500)
        .collect()
}
pub fn normalize_episodes(
    season: u64,
    page: u64,
    today: &str,
    data: &Value,
) -> Result<EpisodePage> {
    if data["season_number"].as_u64() != Some(season) {
        return Err(LibraryOpsError::NotFound(
            "Season metadata is unavailable.".into(),
        ));
    }
    let date_re = Regex::new(r"^\d{4}-\d{2}-\d{2}$").unwrap();
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for row in data["episodes"]
        .as_array()
        .into_iter()
        .flatten()
        .take(10_000)
    {
        let Some(number) = row["episode_number"]
            .as_u64()
            .filter(|n| (1..=10_000).contains(n))
        else {
            continue;
        };
        if row["season_number"].as_u64() != Some(season) || !seen.insert(number) {
            continue;
        }
        let air = row["air_date"].as_str().filter(|v| date_re.is_match(v));
        rows.push(json!({"number":number,"season":season,"name":plain(row.get("name")),"description":plain(row.get("overview")),"airDate":air,"aired":air.is_some_and(|v|v<=today),"runtime":row["runtime"].as_i64()}));
    }
    rows.sort_by_key(|r| r["number"].as_u64());
    let total = rows.len();
    let offset = ((page.saturating_sub(1)) * 50) as usize;
    let items = rows.into_iter().skip(offset).take(50).collect();
    Ok(EpisodePage {
        items,
        page,
        has_more: offset + 50 < total,
        season,
        total,
    })
}
pub fn normalize_watch_providers(country: &str, data: &Value) -> Value {
    let found = &data["results"][country];
    let mut groups = Vec::new();
    for (key, label) in [
        ("flatrate", "Subscription"),
        ("rent", "Rent"),
        ("buy", "Buy"),
        ("free", "Free"),
        ("ads", "With ads"),
    ] {
        let mut seen = HashSet::new();
        let names: Vec<String> = found[key]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["provider_name"].as_str())
            .map(plain_str)
            .filter(|v| !v.is_empty() && seen.insert(v.clone()))
            .take(40)
            .collect();
        if !names.is_empty() {
            groups.push(json!({"type":key,"label":label,"names":names}));
        }
    }
    let link = found["link"].as_str().filter(|v| {
        Regex::new(r"^https://www\.themoviedb\.org/(?:movie|tv)/[A-Za-z0-9_/?=&.\-]+$")
            .unwrap()
            .is_match(v)
    });
    json!({"groups":groups,"region":country,"link":link,"attribution":"Availability data from JustWatch via TMDB. Offers can change; verify with the provider."})
}
fn plain_str(value: &str) -> String {
    value.trim().chars().take(500).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::Connection;
    use serde_json::json;

    fn admin() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER,merged_into INTEGER); INSERT INTO gather_user VALUES(1,1,0,NULL); CREATE TABLE catalog(id INTEGER PRIMARY KEY,provider TEXT,provider_id TEXT,kind TEXT,title TEXT); INSERT INTO catalog VALUES(7,'tmdb','10','tv','Show'),(8,'tmdb','10','anime','Show'); CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,state TEXT,detached INTEGER DEFAULT 0,imported TEXT,message TEXT,progress REAL); CREATE TABLE release_selection(job_id INTEGER); CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT);").unwrap();
        initialize(&db).unwrap();
        db
    }

    #[test]
    fn library_ops_web_removal_plans_and_bookkeeps_through_callback() {
        let db = db();
        let files = vec![RemovalFile {
            path: "TV/Show/S01E01.mkv".into(),
            fingerprint: [1, 2, 100, 4, 5, 1],
        }];
        let preview =
            preview_removal(&db, &admin(), 7, "tmdb:tv:10", "Show", files, 7, 100.0).unwrap();
        assert_eq!(preview.file_count, 1);
        assert_eq!(preview.bytes, 100);
        let mut called = false;
        let result = execute_removal(
            &db,
            &admin(),
            7,
            "tmdb:tv:10",
            "Show",
            &preview.plan_id,
            "Show",
            101.0,
            |rows, days| {
                called = true;
                assert_eq!(days, 7);
                assert_eq!(rows.len(), 1);
                Ok(Some("recycle".into()))
            },
        )
        .unwrap();
        assert!(called);
        assert_eq!(result.removed_files, 1);
        assert!(retired(&db, "tmdb:anime:10").unwrap());
        assert_eq!(
            db.query_row("SELECT state FROM media_removal_plan", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "complete"
        );
    }

    #[test]
    fn library_ops_web_removal_rejects_member_busy_and_expired_plans() {
        let db = db();
        let member = User {
            is_admin: false,
            ..admin()
        };
        assert_eq!(
            preview_removal(&db, &member, 7, "tmdb:tv:10", "Show", vec![], 0, 1.0)
                .unwrap_err()
                .status(),
            403
        );
        db.execute(
            "INSERT INTO acquisition_job(id,catalog_id,state,detached) VALUES(1,8,'downloading',0)",
            [],
        )
        .unwrap();
        let error = preview_removal(
            &db,
            &admin(),
            7,
            "tmdb:tv:10",
            "Show",
            vec![RemovalFile {
                path: "a".into(),
                fingerprint: [1; 6],
            }],
            0,
            1.0,
        )
        .unwrap_err();
        assert_eq!(error.status(), 409);
    }

    #[test]
    fn library_ops_web_delivery_validates_folder_and_labels_existing_request() {
        let db = db();
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        let movies = library.join("Movies");
        std::fs::create_dir_all(&movies).unwrap();
        std::fs::write(movies.join("Film.mkv"), b"fixture").unwrap();
        db.execute_batch("CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT); CREATE TABLE job_subscription(request_id INTEGER,job_id INTEGER);").unwrap();
        db.execute(
            "INSERT INTO library_folder VALUES(1,'Movies',?,'movie')",
            [movies.to_string_lossy().as_ref()],
        )
        .unwrap();
        db.execute("INSERT INTO acquisition_job(id,catalog_id,state,detached,imported) VALUES(2,7,'available',0,'{\"root\":\"library\",\"files\":[\"Movies/Film.mkv\"]}')", []).unwrap();
        db.execute("INSERT INTO job_subscription VALUES(9,2)", [])
            .unwrap();
        let roots = DeliveryRoots {
            library_root: library.clone(),
            test_root: temp.path().join("testing"),
            existing_root: temp.path().join("existing"),
            approved: vec![movies.clone()],
            shared: true,
        };
        let folder =
            delivery_folder(&db, &roots, &json!({"kind":"movie","destination":"Movies"})).unwrap();
        assert_eq!(folder, movies);
        assert_eq!(
            request_library_label(&db, &roots, 9, "movie", None, Path::is_file).unwrap(),
            Some("Movies".into())
        );
        assert_eq!(component("A/B: C", "Title"), "A_B_ C");
    }

    #[test]
    fn library_ops_web_books_filter_formats_and_build_catalog_items() {
        let tags = json!({"Genre":[{"tag":"Manga","count":2},{"tag":"Fiction","count":10}]});
        assert_eq!(illustrated_format(&tags), None);
        let tags =
            json!({"Genre":[{"tag":"Graphic Novels","count":8},{"tag":"Fiction","count":9}]});
        assert_eq!(illustrated_format(&tags), Some(IllustratedFormat::Comic));
        let rows = vec![
            json!({"id":12,"title":"Panels","cached_tags":tags,"editions":[{"isbn_13":"9780306406157","title":"Panels","language":{"code2":"en"}}],"featured_book_series":{"position":1,"series":{"id":3,"name":"Set"}}}),
        ];
        let items = book_items(
            &rows,
            "comic",
            |row, kind| json!({"id":row["id"],"kind":kind}),
        );
        assert_eq!(items[0]["workRef"], "hardcover:work:12");
        assert_eq!(items[0]["seriesRef"], "hardcover:series:3");
        assert_eq!(items[0]["isbn"], json!(["9780306406157"]));
        assert_eq!(
            parse_subject_query("subject:\"science fiction\""),
            Some("science fiction".into())
        );
    }

    #[test]
    fn library_ops_web_series_confirmation_is_bounded_and_fixture_driven() {
        let search = vec![json!({"id":"Q1","label":"Dune"})];
        let roots = json!({"Q1":{"labels":{"en":{"value":"Dune"}},"claims":{"P50":[{"mainsnak":{"datavalue":{"value":{"id":"Q2"}}}}],"P527":[{"mainsnak":{"datavalue":{"value":{"id":"Q3"}}},"qualifiers":{"P1545":[{"datavalue":{"value":"1"}}]}}]}}});
        let related = json!({"Q2":{"labels":{"en":{"value":"Frank Herbert"}}},"Q3":{"labels":{"en":{"value":"Dune"}},"claims":{"P50":[{"mainsnak":{"datavalue":{"value":{"id":"Q2"}}}}]}}});
        let found = confirm_series(
            "Dune",
            &json!({"title":"Dune","authors":["Frank Herbert"]}),
            &search,
            &roots,
            &related,
        )
        .unwrap()
        .unwrap();
        assert_eq!(found["slots"]["1"]["id"], "Q3");
        assert_eq!(found["source"], "https://www.wikidata.org/wiki/Q1");
        assert_eq!(
            confirm_series(
                "Dune",
                &json!({}),
                &vec![json!({"id":"bad","label":"Dune"})],
                &json!({}),
                &json!({})
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn library_ops_web_video_tools_plan_filters_and_normalize_responses() {
        let plan = video_discovery_plan(&json!({"kind":"anime","page":"2","sort":"rating","region":"US","yearFrom":"2020","genre":"18"})).unwrap();
        assert_eq!(plan.endpoint, "discover/tv");
        assert_eq!(plan.params["with_original_language"], "ja");
        assert_eq!(plan.params["with_genres"], "16,18");
        assert_eq!(plan.params["vote_count.gte"], 100);
        assert_eq!(
            video_discovery_plan(&json!({"kind":"movie","network":1}))
                .unwrap_err()
                .status(),
            400
        );
        let episodes = normalize_episodes(1, 1, "2026-12-20", &json!({"season_number":1,"episodes":[{"episode_number":2,"season_number":1,"name":" Two ","overview":"x","air_date":"2020-01-01","runtime":44},{"episode_number":2,"season_number":1},{"episode_number":1,"season_number":1,"name":"One","air_date":"bad"}]})).unwrap();
        assert_eq!(episodes.total, 2);
        assert_eq!(episodes.items[0]["number"], 1);
        assert_eq!(episodes.items[1]["aired"], true);
        let offers = normalize_watch_providers(
            "US",
            &json!({"results":{"US":{"link":"https://www.themoviedb.org/tv/10/watch","flatrate":[{"provider_name":"A"},{"provider_name":"A"}],"rent":[{"provider_name":"B"}]}}}),
        );
        assert_eq!(offers["groups"][0]["names"], json!(["A"]));
    }
}
