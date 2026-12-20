//! DB-backed video library actions.
//!
//! This module ports the transactional boundary of Python
//! `video_library_actions.py`. It plans and validates operations, owns durable
//! state transitions, and rewrites library bookkeeping. Actual hashing,
//! playback checks, renames, copies, and recycle-bin moves stay in the caller
//! and are supplied to [`apply_plan`] as a callback.

use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path};

use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::auth::User;
use crate::profiles::Profiles;
use crate::recycle_bin::{Fingerprint, RecycleInput};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS video_file_plan(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,title TEXT NOT NULL,
 operation TEXT NOT NULL,manifest TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS video_file_plan_catalog ON video_file_plan(catalog_id,state);
CREATE TABLE IF NOT EXISTS video_library_rescan(
 catalog_id INTEGER PRIMARY KEY,actor_id INTEGER NOT NULL,requested REAL NOT NULL,state TEXT NOT NULL);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionError {
    Forbidden(String),
    Invalid(String),
    Conflict(String),
    NotFound(String),
    Internal(String),
}
impl ActionError {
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
impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for ActionError {}
type Result<T> = std::result::Result<T, ActionError>;
fn internal(e: impl std::fmt::Display) -> ActionError {
    ActionError::Internal(e.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Operation {
    Rename,
    Move,
    Replace,
    Adopt,
    Delete,
}
impl Operation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Rename => "rename",
            Self::Move => "move",
            Self::Replace => "replace",
            Self::Adopt => "adopt",
            Self::Delete => "delete",
        }
    }
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "rename" => Self::Rename,
            "move" => Self::Move,
            "replace" => Self::Replace,
            "adopt" => Self::Adopt,
            "delete" => Self::Delete,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanEntry {
    pub source: String,
    pub target: Option<String>,
    pub fingerprint: Fingerprint,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_stage: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_folder: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub move_root: Option<String>,
}
impl PlanEntry {
    pub fn new(
        source: impl Into<String>,
        target: Option<impl Into<String>>,
        fingerprint: Fingerprint,
        sha256: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            target: target.map(Into::into),
            fingerprint,
            sha256: sha256.into(),
            stage: None,
            copy_stage: None,
            move_folder: None,
            move_root: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionPlan {
    pub id: String,
    pub actor_id: i64,
    pub catalog_id: i64,
    pub title: String,
    pub operation: Operation,
    pub entries: Vec<PlanEntry>,
    pub expires: f64,
    pub state: String,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub ok: bool,
    pub operation: Operation,
    pub changed_files: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoPolicy {
    pub replace_upgrades: bool,
    pub hardlink_imports: bool,
    pub write_nfo: bool,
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
fn random_id() -> String {
    let mut value = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut value);
    value.iter().map(|b| format!("{b:02x}")).collect()
}
fn valid_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn initialize(db: &Connection) -> Result<()> {
    db.execute_batch(SCHEMA).map_err(internal)
}

fn ensure_admin(db: &Connection, principal: &User) -> Result<()> {
    if !principal.is_admin {
        return Err(ActionError::Forbidden(
            "Only administrators can change existing library files.".into(),
        ));
    }
    if table_exists(db, "gather_user")? {
        let row: Option<(bool, bool, Option<i64>)> = db
            .query_row(
                "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
                [principal.id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        if !matches!(row, Some((true, false, None))) {
            return Err(ActionError::Forbidden(
                "Administrator access is required.".into(),
            ));
        }
    }
    Ok(())
}
fn busy(db: &Connection, catalog_id: i64) -> Result<()> {
    if !table_exists(db, "acquisition_job")? {
        return Ok(());
    }
    let found = db.query_row(
        "SELECT 1 FROM acquisition_job WHERE catalog_id=? AND detached=0 AND state IN ('downloading','importing','submitting','uncertain') LIMIT 1",
        [catalog_id], |_| Ok(()),
    ).optional().map_err(internal)?.is_some();
    if found {
        Err(ActionError::Conflict(
            "Wait for this title’s active downloads and imports to finish.".into(),
        ))
    } else {
        Ok(())
    }
}
fn valid_relative(value: &str) -> bool {
    let path = Path::new(value);
    !value.is_empty()
        && value.len() <= 4096
        && !path.is_absolute()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}
fn catalog(db: &Connection, catalog_id: i64) -> Result<(String, String)> {
    db.query_row(
        "SELECT title,kind FROM catalog WHERE id=?",
        [catalog_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()
    .map_err(internal)?
    .ok_or_else(|| ActionError::NotFound("Choose an existing video title.".into()))
}

pub fn policy(db: &Connection) -> Result<VideoPolicy> {
    let read = |key: &str| -> Result<bool> {
        if !table_exists(db, "engine_setting")? {
            return Ok(false);
        }
        Ok(db
            .query_row("SELECT value FROM engine_setting WHERE key=?", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .map_err(internal)?
            .as_deref()
            == Some("true"))
    };
    Ok(VideoPolicy {
        replace_upgrades: read("video-replace-upgrades")?,
        hardlink_imports: read("video-hardlink-imports")?,
        write_nfo: read("video-write-nfo")?,
    })
}

pub fn set_policy(db: &Connection, principal: &User, body: &Value) -> Result<VideoPolicy> {
    ensure_admin(db, principal)?;
    let object = body.as_object().filter(|v| !v.is_empty()).ok_or_else(|| {
        ActionError::Invalid("Choose explicit video import and replacement settings.".into())
    })?;
    let allowed = ["replaceUpgrades", "hardlinkImports", "writeNfo"];
    if object
        .iter()
        .any(|(k, v)| !allowed.contains(&k.as_str()) || !v.is_boolean())
    {
        return Err(ActionError::Invalid(
            "Choose explicit video import and replacement settings.".into(),
        ));
    }
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let changed = (|| {
        ensure_admin(db, principal)?;
        for (name, key) in [
            ("replaceUpgrades", "video-replace-upgrades"),
            ("hardlinkImports", "video-hardlink-imports"),
            ("writeNfo", "video-write-nfo"),
        ] {
            if let Some(value) = object.get(name) {
                db.execute("INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", params![key, if value == &Value::Bool(true) { "true" } else { "false" }]).map_err(internal)?;
            }
        }
        Ok(())
    })();
    match changed {
        Ok(()) => db.execute_batch("COMMIT").map_err(internal)?,
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            return Err(e);
        }
    }
    policy(db)
}

pub fn create_plan(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    title: &str,
    operation: Operation,
    mut entries: Vec<PlanEntry>,
    now: f64,
) -> Result<ActionPlan> {
    initialize(db)?;
    ensure_admin(db, principal)?;
    let (current, kind) = catalog(db, catalog_id)?;
    if current != title || !matches!(kind.as_str(), "movie" | "tv" | "anime") {
        return Err(ActionError::Invalid(
            "The title changed. Preview again before changing files.".into(),
        ));
    }
    if !matches!(
        operation,
        Operation::Rename
            | Operation::Move
            | Operation::Replace
            | Operation::Adopt
            | Operation::Delete
    ) {
        return Err(ActionError::Invalid(
            "Choose a supported library operation.".into(),
        ));
    }
    busy(db, catalog_id)?;
    if entries.len() > 20 {
        return Err(ActionError::Invalid(
            "Review at most 20 files in one library operation.".into(),
        ));
    }
    let id = random_id();
    let mut sources = HashSet::new();
    let mut targets = HashSet::new();
    for (index, entry) in entries.iter_mut().enumerate() {
        if !valid_relative(&entry.source)
            || !sources.insert(entry.source.clone())
            || entry.sha256.len() > 128
            || entry.sha256.is_empty()
        {
            return Err(ActionError::Invalid(
                "Invalid or duplicate library operation path.".into(),
            ));
        }
        if let Some(target) = &entry.target {
            if !valid_relative(target) {
                return Err(ActionError::Invalid(
                    "Invalid library operation path.".into(),
                ));
            }
            if target == &entry.source || !targets.insert(target.clone()) {
                return Err(ActionError::Conflict(
                    "A proposed filename already exists or is ambiguous. No files were changed."
                        .into(),
                ));
            }
        } else if matches!(operation, Operation::Rename | Operation::Move) {
            return Err(ActionError::Invalid(
                "A rename or move needs a destination.".into(),
            ));
        }
        if entry.stage.is_none() {
            entry.stage = Some(format!(".stories-file-{id}-{index}"));
        }
    }
    let plan = ActionPlan {
        id,
        actor_id: principal.id,
        catalog_id,
        title: title.into(),
        operation,
        entries,
        expires: now + 600.0,
        state: "preview".into(),
    };
    db.execute(
        "INSERT INTO video_file_plan VALUES(?,?,?,?,?,?,?,?)",
        params![
            plan.id,
            plan.actor_id,
            plan.catalog_id,
            plan.title,
            plan.operation.as_str(),
            serde_json::to_string(&plan.entries).map_err(internal)?,
            plan.expires,
            plan.state
        ],
    )
    .map_err(internal)?;
    Ok(plan)
}

pub fn load_plan(db: &Connection, id: &str) -> Result<ActionPlan> {
    if !valid_id(id) {
        return Err(ActionError::Invalid(
            "Choose a current library operation preview.".into(),
        ));
    }
    let row: Option<(i64,i64,String,String,String,f64,String)> = db.query_row(
        "SELECT actor_id,catalog_id,title,operation,manifest,expires,state FROM video_file_plan WHERE id=?", [id],
        |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)),
    ).optional().map_err(internal)?;
    let Some((actor_id, catalog_id, title, operation, manifest, expires, state)) = row else {
        return Err(ActionError::NotFound(
            "This library operation preview is unavailable.".into(),
        ));
    };
    Ok(ActionPlan {
        id: id.into(),
        actor_id,
        catalog_id,
        title,
        operation: Operation::parse(&operation)
            .ok_or_else(|| ActionError::Internal("Unknown stored library operation.".into()))?,
        entries: serde_json::from_str(&manifest).map_err(internal)?,
        expires,
        state,
    })
}

pub fn apply_plan<F>(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    title: &str,
    plan_id: &str,
    confirmation: &str,
    now: f64,
    library_root: &str,
    mut execute: F,
) -> Result<ApplyResult>
where
    F: FnMut(&[PlanEntry]) -> Result<Vec<(String, Option<String>)>>,
{
    ensure_admin(db, principal)?;
    busy(db, catalog_id)?;
    if confirmation != title {
        return Err(ActionError::Invalid(
            "Type the title exactly to confirm its new filenames.".into(),
        ));
    }
    let plan = load_plan(db, plan_id)?;
    if plan.actor_id != principal.id
        || plan.catalog_id != catalog_id
        || plan.title != title
        || plan.state != "preview"
        || plan.expires < now
        || plan.entries.is_empty()
    {
        return Err(ActionError::Conflict(
            "This filename preview expired or was already used.".into(),
        ));
    }
    let (current, _) = catalog(db, catalog_id)?;
    if current != title {
        return Err(ActionError::Conflict(
            "The title changed. Preview again before changing files.".into(),
        ));
    }
    let changed = db
        .execute(
            "UPDATE video_file_plan SET state='executing' WHERE id=? AND state='preview'",
            [plan_id],
        )
        .map_err(internal)?;
    if changed != 1 {
        return Err(ActionError::Conflict(
            "This operation was already started.".into(),
        ));
    }
    let mapping = match execute(&plan.entries) {
        Ok(value) => value,
        Err(error) => {
            let _ = db.execute(
                "UPDATE video_file_plan SET state='recovered' WHERE id=?",
                [plan_id],
            );
            return Err(error);
        }
    };
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let saved = (|| {
        remap(db, Some(catalog_id), &mapping, library_root)?;
        db.execute(
            "UPDATE video_file_plan SET state='complete' WHERE id=? AND state='executing'",
            [plan_id],
        )
        .map_err(internal)?;
        Ok(())
    })();
    match saved {
        Ok(()) => db.execute_batch("COMMIT").map_err(internal)?,
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            return Err(e);
        }
    }
    Ok(ApplyResult {
        ok: true,
        operation: plan.operation,
        changed_files: plan.entries.len(),
    })
}

fn translated(
    value: &str,
    mapping: &BTreeMap<String, Option<String>>,
    root: &str,
) -> Option<String> {
    if let Some(found) = mapping.get(value) {
        return found.clone();
    }
    let prefix = format!("{}/", root.trim_end_matches('/'));
    if let Some(relative) = value.strip_prefix(&prefix) {
        return mapping
            .get(relative)
            .map(|v| v.as_ref().map(|n| format!("{prefix}{n}")))
            .unwrap_or_else(|| Some(value.into()));
    }
    Some(value.into())
}
fn remap(
    db: &Connection,
    catalog_id: Option<i64>,
    pairs: &[(String, Option<String>)],
    root: &str,
) -> Result<()> {
    let mapping: BTreeMap<_, _> = pairs.iter().cloned().collect();
    if mapping.is_empty() {
        return Ok(());
    }
    if table_exists(db, "acquisition_job")? {
        let sql = if catalog_id.is_some() {
            "SELECT id,imported FROM acquisition_job WHERE imported IS NOT NULL AND catalog_id=?"
        } else {
            "SELECT id,imported FROM acquisition_job WHERE imported IS NOT NULL AND ? IS NULL"
        };
        let mut stmt = db.prepare(sql).map_err(internal)?;
        let rows = stmt
            .query_map(params![catalog_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(internal)?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(internal)?;
        drop(stmt);
        for (id, raw) in rows {
            let mut value: Value = serde_json::from_str(&raw).map_err(internal)?;
            if value.get("existing").and_then(Value::as_bool) == Some(true)
                || value.get("root").and_then(Value::as_str) != Some("library")
            {
                continue;
            }
            for field in ["files", "currentFiles"] {
                if let Some(items) = value.get_mut(field).and_then(Value::as_array_mut) {
                    *items = items
                        .iter()
                        .filter_map(|v| {
                            v.as_str()
                                .and_then(|s| translated(s, &mapping, root))
                                .map(Value::String)
                        })
                        .collect();
                }
            }
            db.execute(
                "UPDATE acquisition_job SET imported=? WHERE id=?",
                params![value.to_string(), id],
            )
            .map_err(internal)?;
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
            let mut value: Value = serde_json::from_str(&raw).map_err(internal)?;
            let mut touched = false;
            if let Some(paths) = value.get_mut("paths").and_then(Value::as_array_mut) {
                let next: Vec<Value> = paths
                    .iter()
                    .filter_map(|v| {
                        let s = v.as_str()?;
                        let n = translated(s, &mapping, root);
                        touched |= n.as_deref() != Some(s);
                        n.map(Value::String)
                    })
                    .collect();
                *paths = next;
            }
            if let Some(video) = value.get_mut("video").and_then(Value::as_object_mut) {
                let old = std::mem::take(video);
                for (key, data) in old {
                    if let Some(next) = translated(&key, &mapping, root) {
                        touched |= next != key;
                        video.insert(next, data);
                    } else {
                        touched = true;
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

pub fn record_recycled(db: &Connection, catalog_id: i64, paths: &[String]) -> Result<()> {
    let pairs = paths.iter().cloned().map(|p| (p, None)).collect::<Vec<_>>();
    remap(db, Some(catalog_id), &pairs, "/library")
}
pub fn recycle_inputs(entries: &[PlanEntry]) -> Vec<RecycleInput> {
    entries
        .iter()
        .map(|e| RecycleInput {
            path: e.source.clone(),
        })
        .collect()
}
pub fn shared_baseline(db: &Connection, job_id: i64, paths: &[String]) -> Result<bool> {
    if paths.is_empty() || !table_exists(db, "acquisition_job")? {
        return Ok(false);
    }
    let mut stmt=db.prepare("SELECT id,imported FROM acquisition_job WHERE id<>? AND detached=0 AND imported IS NOT NULL").map_err(internal)?;
    let rows = stmt
        .query_map([job_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(internal)?;
    for row in rows {
        let (_, raw) = row.map_err(internal)?;
        let v: Value = serde_json::from_str(&raw).map_err(internal)?;
        if v.get("root").and_then(Value::as_str) == Some("library")
            && v.get("existing").and_then(Value::as_bool) != Some(true)
            && v.get("files").and_then(Value::as_array).is_some_and(|a| {
                a.iter().any(|p| {
                    p.as_str()
                        .is_some_and(|p| paths.iter().any(|wanted| wanted == p))
                })
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdoptionInput {
    pub file_id: usize,
    pub request_id: i64,
    pub unit_key: String,
    pub unit: Value,
    pub language_key: String,
    pub scope_key: String,
    pub quality: String,
    pub measured_resolution: i64,
    pub monitor_upgrades: bool,
}

/// Commit administrator-reviewed existing copies as acquisition baselines.
/// Media probing, edition/episode matching, and fingerprint rechecks are done
/// by the caller before entering this short transaction.
pub fn adopt_baselines(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    title: &str,
    plan_id: &str,
    confirmation: &str,
    now: f64,
    selections: &[AdoptionInput],
) -> Result<usize> {
    ensure_admin(db, principal)?;
    busy(db, catalog_id)?;
    if confirmation != title || selections.is_empty() || selections.len() > 20 {
        return Err(ActionError::Invalid(
            "Confirm the exact title and choose reviewed baseline qualities.".into(),
        ));
    }
    let plan = load_plan(db, plan_id)?;
    if plan.operation != Operation::Adopt
        || plan.actor_id != principal.id
        || plan.catalog_id != catalog_id
        || plan.title != title
        || plan.state != "preview"
        || plan.expires < now
    {
        return Err(ActionError::Conflict(
            "This baseline preview expired or was already used.".into(),
        ));
    }
    let mut files = HashSet::new();
    let mut slots = HashSet::new();
    for selection in selections {
        if selection.file_id >= plan.entries.len()
            || !files.insert(selection.file_id)
            || !slots.insert((
                selection.request_id,
                selection.unit_key.clone(),
                selection.language_key.clone(),
                selection.scope_key.clone(),
            ))
            || selection.quality.is_empty()
            || selection.quality.chars().count() > 100
            || !(240..=4320).contains(&selection.measured_resolution)
            || !selection.unit.is_object()
        {
            return Err(ActionError::Invalid(
                "The chosen baseline is not in this preview.".into(),
            ));
        }
        let request = db
            .query_row(
                "SELECT 1 FROM request WHERE id=? AND catalog_id=?",
                params![selection.request_id, catalog_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if !request {
            return Err(ActionError::Forbidden(
                "The original request is no longer approved.".into(),
            ));
        }
    }
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let result = (|| {
        ensure_admin(db, principal)?;
        if db
            .query_row(
                "SELECT state FROM video_file_plan WHERE id=?",
                [plan_id],
                |r| r.get::<_, String>(0),
            )
            .map_err(internal)?
            != "preview"
        {
            return Err(ActionError::Conflict(
                "This baseline was already adopted.".into(),
            ));
        }
        for selection in selections {
            let entry = &plan.entries[selection.file_id];
            let active: Option<i64> = db
                .query_row(
                    "SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=? AND scope_key=? AND detached=0 AND (client_id IS NOT NULL OR state IN ('downloading','importing','submitting','uncertain'))",
                    params![catalog_id, selection.unit_key, selection.language_key, selection.scope_key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            if active.is_some() {
                return Err(ActionError::Conflict(
                    "A download or submission is active for this copy.".into(),
                ));
            }
            let existing: Option<i64> = db
                .query_row(
                    "SELECT id FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND language_key=? AND scope_key=? AND detached=0 ORDER BY id LIMIT 1",
                    params![catalog_id, selection.unit_key, selection.language_key, selection.scope_key],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            let mut unit = selection.unit.as_object().cloned().unwrap_or_default();
            unit.insert("key".into(), json!(selection.unit_key));
            unit.insert("manual".into(), json!(!selection.monitor_upgrades));
            unit.insert("_adoptedBaseline".into(), json!(true));
            unit.insert("_monitorUpgrades".into(), json!(selection.monitor_upgrades));
            let unit = Value::Object(unit);
            let job_id = if let Some(id) = existing {
                id
            } else {
                db.execute(
                    "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated,language_key,scope_key) VALUES(?,?,?,?,?,?,?,?)",
                    params![selection.request_id, catalog_id, selection.unit_key, unit.to_string(), "available", now.to_string(), selection.language_key, selection.scope_key],
                )
                .map_err(internal)?;
                db.last_insert_rowid()
            };
            let guid = format!("adopted:{plan_id}:{}", selection.file_id);
            let release = json!({
                "title": format!("{title} {}", selection.quality),
                "provider": "Administrator-reviewed library copy",
                "guid": guid,
                "protocol": "usenet",
                "size": entry.fingerprint[2],
                "fetched": now,
                "baselineOnly": true,
                "adoptedVerified": true,
                "adoptionEvidence": {
                    "qualityReviewed": selection.quality,
                    "measuredResolution": selection.measured_resolution,
                    "sha256": entry.sha256,
                }
            });
            let fingerprint = format!(
                "{:x}",
                Sha256::digest(format!("Administrator-reviewed library copy\0{guid}").as_bytes())
            );
            db.execute(
                "INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?)",
                params![job_id, fingerprint, release.to_string()],
            )
            .map_err(internal)?;
            let release_id = db.last_insert_rowid();
            let imported = json!({"root":"library","existing":false,"adoptedVerified":true,"files":[entry.source],"currentFiles":[entry.source]});
            let message = format!(
                "Existing copy adopted with administrator-reviewed quality; upgrade monitoring {}.",
                if selection.monitor_upgrades {
                    "enabled"
                } else {
                    "off"
                }
            );
            db.execute(
                "UPDATE acquisition_job SET request_id=?,unit=?,state='available',selected_release=?,client_id=NULL,imported=?,progress=100,message=?,updated=? WHERE id=?",
                params![selection.request_id, unit.to_string(), release_id, imported.to_string(), message, now.to_string(), job_id],
            )
            .map_err(internal)?;
            db.execute(
                "INSERT INTO job_subscription(request_id,job_id) VALUES(?,?) ON CONFLICT DO NOTHING",
                params![selection.request_id, job_id],
            )
            .map_err(internal)?;
        }
        db.execute(
            "UPDATE video_file_plan SET state='finished' WHERE id=? AND state='preview'",
            [plan_id],
        )
        .map_err(internal)?;
        Ok(())
    })();
    match result {
        Ok(()) => db.execute_batch("COMMIT").map_err(internal)?,
        Err(error) => {
            let _ = db.execute_batch("ROLLBACK");
            return Err(error);
        }
    }
    Ok(selections.len())
}

pub fn reidentify(db: &Connection, principal: &User, job_id: i64, catalog_id: i64) -> Result<()> {
    ensure_admin(db, principal)?;
    let (_, new_kind) = catalog(db, catalog_id)?;
    let row:Option<(i64,Option<i64>)>=db.query_row("SELECT catalog_id,request_id FROM acquisition_job WHERE id=? AND detached=0 AND state NOT IN ('downloading','importing','submitting','uncertain')",[job_id],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
    let Some((old, request_id)) = row else {
        return Err(ActionError::Conflict(
            "A download or submission is active for this copy.".into(),
        ));
    };
    let (_, old_kind) = catalog(db, old)?;
    if old_kind != new_kind {
        return Err(ActionError::Invalid(
            "Re-identification must keep the same media type.".into(),
        ));
    }
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let result = (|| {
        db.execute(
            "UPDATE acquisition_job SET catalog_id=? WHERE id=?",
            params![catalog_id, job_id],
        )
        .map_err(internal)?;
        if let Some(request) = request_id {
            db.execute(
                "UPDATE request SET catalog_id=? WHERE id=?",
                params![catalog_id, request],
            )
            .map_err(internal)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => db.execute_batch("COMMIT").map_err(internal),
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestTarget {
    pub profile_id: Option<i64>,
    pub folder_id: Option<i64>,
}
pub fn update_request_target(
    db: &Connection,
    principal: &User,
    request_id: i64,
    kind: &str,
    profile_id: Option<i64>,
    folder_id: Option<i64>,
) -> Result<RequestTarget> {
    ensure_admin(db, principal)?;
    busy(
        db,
        db.query_row(
            "SELECT catalog_id FROM request WHERE id=?",
            [request_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?
        .ok_or_else(|| ActionError::NotFound("Choose an existing request.".into()))?,
    )?;
    if let Some(profile) = profile_id {
        Profiles { db }
            .validate(kind, Some(profile))
            .map_err(|e| match e.status() {
                403 => ActionError::Forbidden(e.message().into()),
                400 => ActionError::Invalid(e.message().into()),
                _ => ActionError::Internal(e.message().into()),
            })?;
    }
    if let Some(folder) = folder_id {
        let ok = db
            .query_row(
                "SELECT 1 FROM library_folder WHERE id=? AND kind=?",
                params![folder, kind],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if !ok {
            return Err(ActionError::Invalid(
                "Choose a configured destination for this media type.".into(),
            ));
        }
    }
    let value = json!({"variant":db.query_row("SELECT variant FROM request WHERE id=?",[request_id],|r|r.get::<_,String>(0)).unwrap_or_else(|_|"standard".into()),"profileId":profile_id,"folderId":folder_id});
    db.execute("INSERT INTO request_options(request_id,settings) VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET settings=excluded.settings",params![request_id,value.to_string()]).map_err(internal)?;
    Ok(RequestTarget {
        profile_id,
        folder_id,
    })
}
pub fn manual_import_target(
    db: &Connection,
    request_id: i64,
    catalog_id: i64,
    kind: &str,
) -> Result<RequestTarget> {
    let exists = db
        .query_row(
            "SELECT 1 FROM request WHERE id=? AND catalog_id=?",
            params![request_id, catalog_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if !exists {
        return Err(ActionError::Invalid(
            "Choose an existing approved request for this title.".into(),
        ));
    }
    busy(db, catalog_id)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT settings FROM request_options WHERE request_id=?",
            [request_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let value = raw
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .unwrap_or_else(|| json!({}));
    let profile_id = value.get("profileId").and_then(Value::as_i64);
    let folder_id = value.get("folderId").and_then(Value::as_i64);
    if let Some(profile) = profile_id {
        Profiles { db }
            .validate(kind, Some(profile))
            .map_err(|e| ActionError::Invalid(e.message().into()))?;
    }
    if let Some(folder) = folder_id {
        if db
            .query_row(
                "SELECT 1 FROM library_folder WHERE id=? AND kind=?",
                params![folder, kind],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_none()
        {
            return Err(ActionError::Invalid(
                "The manual import destination changed.".into(),
            ));
        }
    }
    Ok(RequestTarget {
        profile_id,
        folder_id,
    })
}
pub fn request_rescan(
    db: &Connection,
    principal: &User,
    catalog_id: i64,
    now: f64,
) -> Result<bool> {
    ensure_admin(db, principal)?;
    catalog(db, catalog_id)?;
    busy(db, catalog_id)?;
    initialize(db)?;
    let changed=db.execute("INSERT INTO video_library_rescan VALUES(?,?,?,'pending') ON CONFLICT(catalog_id) DO NOTHING",params![catalog_id,principal.id,now]).map_err(internal)?;
    Ok(changed > 0)
}
pub fn finish_rescan(db: &Connection, catalog_id: i64, succeeded: bool) -> Result<bool> {
    let state = if succeeded { "complete" } else { "failed" };
    Ok(db
        .execute(
            "UPDATE video_library_rescan SET state=? WHERE catalog_id=? AND state='pending'",
            params![state, catalog_id],
        )
        .map_err(internal)?
        > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::{Connection, params};
    use serde_json::json;

    fn admin(id: i64) -> User {
        User {
            id,
            username: "admin".into(),
            display_name: "Admin".into(),
            is_admin: true,
            can_request: true,
        }
    }

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);\
             INSERT INTO gather_user VALUES(1,1,0,NULL);\
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);\
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT NOT NULL,kind TEXT NOT NULL,metadata TEXT NOT NULL);\
             INSERT INTO catalog VALUES(7,'Film','movie','{\"kind\":\"movie\",\"title\":\"Film\"}');\
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,request_id INTEGER,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,selected_release INTEGER,client_id TEXT,imported TEXT,detached INTEGER DEFAULT 0,updated TEXT DEFAULT '',language_key TEXT DEFAULT '',scope_key TEXT DEFAULT '',progress REAL DEFAULT 0,message TEXT DEFAULT '');\
             CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,job_id INTEGER,fingerprint TEXT,payload TEXT);\
             CREATE TABLE job_subscription(request_id INTEGER,job_id INTEGER,PRIMARY KEY(request_id,job_id));\
             CREATE TABLE inventory_item(source TEXT,identity TEXT,payload TEXT,PRIMARY KEY(source,identity));\
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT,path TEXT,kind TEXT,profile_id INTEGER);\
             INSERT INTO library_folder VALUES(3,'Movies','/library/Movies','movie',NULL);\
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT,media_types TEXT,definition TEXT);\
             INSERT INTO quality_profile VALUES(5,'local','[\"movie\"]','{\"acquisitionReady\":true}');\
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT DEFAULT 'standard');\
             INSERT INTO request VALUES(11,1,7,'standard');\
             CREATE TABLE request_options(request_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);"
        ).unwrap();
        initialize(&db).unwrap();
        db
    }

    #[test]
    fn policy_is_explicit_admin_only_and_partial() {
        let db = db();
        assert_eq!(policy(&db).unwrap(), VideoPolicy::default());
        let member = User {
            is_admin: false,
            ..admin(2)
        };
        assert_eq!(
            set_policy(&db, &member, &json!({"replaceUpgrades":true}))
                .unwrap_err()
                .status(),
            403
        );
        assert_eq!(
            set_policy(&db, &admin(1), &json!({})).unwrap_err().status(),
            400
        );
        assert_eq!(
            set_policy(
                &db,
                &admin(1),
                &json!({"replaceUpgrades":true,"hardlinkImports":false})
            )
            .unwrap(),
            VideoPolicy {
                replace_upgrades: true,
                hardlink_imports: false,
                write_nfo: false
            }
        );
        assert_eq!(
            set_policy(&db, &admin(1), &json!({"writeNfo":true,"extra":false}))
                .unwrap_err()
                .status(),
            400
        );
    }

    #[test]
    fn rename_plan_validates_paths_targets_and_busy_titles() {
        let db = db();
        let entries = vec![PlanEntry::new(
            "Movies/Old.mkv",
            Some("Movies/Film (2024).mkv"),
            [1, 2, 3, 4, 5, 1],
            "abc",
        )];
        let plan = create_plan(
            &db,
            &admin(1),
            7,
            "Film",
            Operation::Rename,
            entries.clone(),
            100.0,
        )
        .unwrap();
        assert_eq!(plan.entries[0].source, entries[0].source);
        assert_eq!(plan.entries[0].target, entries[0].target);
        assert!(plan.entries[0].stage.is_some());
        assert_eq!(plan.expires, 700.0);
        let duplicate = vec![
            PlanEntry::new(
                "Movies/A.mkv",
                Some("Movies/Same.mkv"),
                [1, 1, 1, 1, 1, 1],
                "a",
            ),
            PlanEntry::new(
                "Movies/B.mkv",
                Some("Movies/Same.mkv"),
                [1, 2, 1, 1, 1, 1],
                "b",
            ),
        ];
        assert_eq!(
            create_plan(&db, &admin(1), 7, "Film", Operation::Move, duplicate, 100.0)
                .unwrap_err()
                .status(),
            409
        );
        assert_eq!(
            create_plan(
                &db,
                &admin(1),
                7,
                "Film",
                Operation::Rename,
                vec![PlanEntry::new(
                    "../escape.mkv",
                    Some("Movies/X.mkv"),
                    [1; 6],
                    "x"
                )],
                100.0
            )
            .unwrap_err()
            .status(),
            400
        );
        db.execute(
            "INSERT INTO acquisition_job(id,catalog_id,state,detached) VALUES(1,7,'downloading',0)",
            [],
        )
        .unwrap();
        assert_eq!(
            create_plan(&db, &admin(1), 7, "Film", Operation::Rename, entries, 100.0)
                .unwrap_err()
                .status(),
            409
        );
    }

    #[test]
    fn applying_plan_remaps_jobs_and_inventory_without_filesystem_coupling() {
        let db = db();
        db.execute("INSERT INTO acquisition_job(id,catalog_id,state,imported,detached) VALUES(1,7,'available',?,0)",
                   [json!({"root":"library","existing":false,"files":["Movies/Old.mkv"],"currentFiles":["Movies/Old.mkv"]}).to_string()]).unwrap();
        db.execute("INSERT INTO inventory_item VALUES('manifest','x',?)",
                   [json!({"paths":["/library/Movies/Old.mkv"],"video":{"/library/Movies/Old.mkv":{"height":1080}}}).to_string()]).unwrap();
        let plan = create_plan(
            &db,
            &admin(1),
            7,
            "Film",
            Operation::Rename,
            vec![PlanEntry::new(
                "Movies/Old.mkv",
                Some("Movies/New.mkv"),
                [1; 6],
                "sha",
            )],
            10.0,
        )
        .unwrap();
        let result = apply_plan(
            &db,
            &admin(1),
            7,
            "Film",
            &plan.id,
            "Film",
            20.0,
            "/library",
            |entries| {
                assert_eq!(entries.len(), 1);
                Ok(entries
                    .iter()
                    .map(|e| (e.source.clone(), e.target.clone()))
                    .collect())
            },
        )
        .unwrap();
        assert_eq!(result.changed_files, 1);
        let imported: String = db
            .query_row("SELECT imported FROM acquisition_job", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&imported).unwrap()["files"],
            json!(["Movies/New.mkv"])
        );
        let payload: String = db
            .query_row("SELECT payload FROM inventory_item", [], |r| r.get(0))
            .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(payload["paths"], json!(["/library/Movies/New.mkv"]));
        assert!(payload["video"].get("/library/Movies/New.mkv").is_some());
        assert_eq!(
            apply_plan(
                &db,
                &admin(1),
                7,
                "Film",
                &plan.id,
                "Film",
                21.0,
                "/library",
                |_| Ok(vec![])
            )
            .unwrap_err()
            .status(),
            409
        );
    }

    #[test]
    fn recycle_bookkeeping_removes_only_owned_library_references() {
        let db = db();
        db.execute("INSERT INTO acquisition_job(id,catalog_id,state,imported,detached) VALUES(1,7,'available',?,0),(2,7,'available',?,0)", params![
            json!({"root":"library","existing":false,"files":["Movies/A.mkv","Movies/B.mkv"]}).to_string(),
            json!({"root":"external","existing":true,"files":["Movies/A.mkv"]}).to_string()
        ]).unwrap();
        record_recycled(&db, 7, &["Movies/A.mkv".into()]).unwrap();
        let first: String = db
            .query_row("SELECT imported FROM acquisition_job WHERE id=1", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&first).unwrap()["files"],
            json!(["Movies/B.mkv"])
        );
        let second: String = db
            .query_row("SELECT imported FROM acquisition_job WHERE id=2", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&second).unwrap()["files"],
            json!(["Movies/A.mkv"])
        );
    }

    #[test]
    fn adoption_records_reviewed_quality_without_touching_files() {
        let db = db();
        let plan = create_plan(
            &db,
            &admin(1),
            7,
            "Film",
            Operation::Adopt,
            vec![PlanEntry::new(
                "Movies/Existing.mkv",
                None::<String>,
                [9; 6],
                "reviewed-sha",
            )],
            10.0,
        )
        .unwrap();
        let adopted = adopt_baselines(
            &db,
            &admin(1),
            7,
            "Film",
            &plan.id,
            "Film",
            20.0,
            &[AdoptionInput {
                file_id: 0,
                request_id: 11,
                unit_key: "title".into(),
                unit: json!({"key":"title"}),
                language_key: "en".into(),
                scope_key: "standard".into(),
                quality: "WEBDL-1080p".into(),
                measured_resolution: 1080,
                monitor_upgrades: false,
            }],
        )
        .unwrap();
        assert_eq!(adopted, 1);
        let row: (String, String, String) = db.query_row(
            "SELECT j.state,j.imported,r.payload FROM acquisition_job j JOIN acquisition_release r ON r.id=j.selected_release",
            [], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?))).unwrap();
        assert_eq!(row.0, "available");
        assert_eq!(
            serde_json::from_str::<Value>(&row.1).unwrap()["files"],
            json!(["Movies/Existing.mkv"])
        );
        assert_eq!(
            serde_json::from_str::<Value>(&row.2).unwrap()["adoptionEvidence"]["qualityReviewed"],
            "WEBDL-1080p"
        );
        assert_eq!(load_plan(&db, &plan.id).unwrap().state, "finished");
    }

    #[test]
    fn reidentify_profile_rescan_and_manual_target_are_guarded() {
        let db = db();
        db.execute("INSERT INTO catalog VALUES(8,'Other','movie','{\"kind\":\"movie\",\"title\":\"Other\"}')", []).unwrap();
        db.execute("INSERT INTO acquisition_job(id,request_id,catalog_id,unit_key,unit,state,imported,detached) VALUES(2,11,7,'title','{}','available','{}',0)", []).unwrap();
        reidentify(&db, &admin(1), 2, 8).unwrap();
        assert_eq!(
            db.query_row(
                "SELECT catalog_id FROM acquisition_job WHERE id=2",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            8
        );
        assert_eq!(
            update_request_target(&db, &admin(1), 11, "movie", Some(5), Some(3)).unwrap(),
            RequestTarget {
                profile_id: Some(5),
                folder_id: Some(3)
            }
        );
        let check = manual_import_target(&db, 11, 8, "movie").unwrap();
        assert_eq!((check.folder_id, check.profile_id), (Some(3), Some(5)));
        assert!(request_rescan(&db, &admin(1), 8, 123.0).unwrap());
        assert!(!request_rescan(&db, &admin(1), 8, 124.0).unwrap());
        db.execute(
            "UPDATE acquisition_job SET state='importing' WHERE id=2",
            [],
        )
        .unwrap();
        assert_eq!(reidentify(&db, &admin(1), 2, 7).unwrap_err().status(), 409);
    }
}
