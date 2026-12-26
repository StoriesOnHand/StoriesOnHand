//! Native Profilarr-compatible database layer.
//!
//! Mirrors the PCD (Profilarr Compliant Database) entity hierarchy —
//! regular expressions → custom formats with typed conditions → quality
//! profiles with explicit scores, plus quality definitions — and imports the
//! TRaSH Guides docs/json snapshot in dependency order with provenance,
//! append-only guarded deltas and a local-tweaks (user-owned) layer.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

pub const DATABASE: &str = "trash-guides";
pub const SOURCE: &str = "TRaSH-Guides/Guides";
pub const SCHEMA_VERSION: &str = "pcd-1";
pub const SOURCE_URL: &str = "https://github.com/TRaSH-Guides/Guides";

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS imported_database(
  slug TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  source_url TEXT NOT NULL DEFAULT '',
  branch TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  revision TEXT NOT NULL DEFAULT '',
  license TEXT NOT NULL DEFAULT '',
  snapshot_date TEXT NOT NULL DEFAULT '',
  last_sync_at REAL NOT NULL DEFAULT 0,
  counts TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS regular_expression(
  id INTEGER PRIMARY KEY,
  database TEXT NOT NULL DEFAULT 'local',
  name TEXT NOT NULL COLLATE NOCASE,
  pattern TEXT NOT NULL,
  description TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL DEFAULT 'local',
  revision TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  user_owned INTEGER NOT NULL DEFAULT 1,
  created REAL NOT NULL,
  updated REAL NOT NULL,
  UNIQUE(database,name)
);
CREATE TABLE IF NOT EXISTS custom_format_condition(
  id INTEGER PRIMARY KEY,
  format_id INTEGER NOT NULL,
  position INTEGER NOT NULL,
  name TEXT NOT NULL,
  type TEXT NOT NULL,
  negate INTEGER NOT NULL DEFAULT 0,
  required INTEGER NOT NULL DEFAULT 0,
  args TEXT NOT NULL DEFAULT '{}',
  regex_id INTEGER,
  UNIQUE(format_id,position)
);
CREATE TABLE IF NOT EXISTS guide_quality_definition(
  database TEXT NOT NULL,
  application TEXT NOT NULL,
  set_key TEXT NOT NULL,
  external_id TEXT NOT NULL DEFAULT '',
  quality TEXT NOT NULL COLLATE NOCASE,
  minimum REAL NOT NULL,
  preferred REAL NOT NULL,
  maximum REAL NOT NULL,
  revision TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  updated REAL NOT NULL,
  PRIMARY KEY(database,application,set_key,quality)
);
CREATE TABLE IF NOT EXISTS guide_profile(
  id INTEGER PRIMARY KEY,
  database TEXT NOT NULL,
  external_id TEXT NOT NULL DEFAULT '',
  application TEXT NOT NULL,
  name TEXT NOT NULL COLLATE NOCASE,
  description TEXT NOT NULL DEFAULT '',
  definition TEXT NOT NULL,
  trash_score_set TEXT NOT NULL DEFAULT '',
  cutoff TEXT NOT NULL DEFAULT '',
  cutoff_format_score INTEGER NOT NULL DEFAULT 0,
  min_format_score INTEGER NOT NULL DEFAULT 0,
  min_upgrade_format_score INTEGER NOT NULL DEFAULT 0,
  upgrade_allowed INTEGER NOT NULL DEFAULT 1,
  language TEXT NOT NULL DEFAULT '',
  profile_group INTEGER,
  revision TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  user_owned INTEGER NOT NULL DEFAULT 0,
  stale INTEGER NOT NULL DEFAULT 0,
  quality_profile_id INTEGER,
  created REAL NOT NULL,
  updated REAL NOT NULL,
  UNIQUE(database,application,name)
);
CREATE TABLE IF NOT EXISTS imported_entity_link(
  id INTEGER PRIMARY KEY,
  database TEXT NOT NULL,
  entity_type TEXT NOT NULL,
  local_table TEXT NOT NULL,
  local_id INTEGER NOT NULL,
  external_id TEXT NOT NULL DEFAULT '',
  external_name TEXT NOT NULL DEFAULT '',
  revision TEXT NOT NULL DEFAULT '',
  updated REAL NOT NULL,
  UNIQUE(database,entity_type,external_id)
);
CREATE TABLE IF NOT EXISTS guide_import_run(
  id INTEGER PRIMARY KEY,
  database TEXT NOT NULL,
  started REAL NOT NULL,
  finished REAL,
  status TEXT NOT NULL DEFAULT 'running',
  mode TEXT NOT NULL DEFAULT 'apply',
  revision TEXT NOT NULL DEFAULT '',
  previous_revision TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  counts TEXT NOT NULL DEFAULT '{}',
  detail TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS guide_pending_change(
  id INTEGER PRIMARY KEY,
  database TEXT NOT NULL,
  run_id INTEGER,
  entity_type TEXT NOT NULL,
  local_id INTEGER NOT NULL DEFAULT 0,
  entity_name TEXT NOT NULL DEFAULT '',
  field TEXT NOT NULL DEFAULT '',
  old_value TEXT NOT NULL DEFAULT '',
  new_value TEXT NOT NULL DEFAULT '',
  revision TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'pending',
  created REAL NOT NULL,
  decided REAL
);
CREATE INDEX IF NOT EXISTS guide_profile_database ON guide_profile(database,application);
CREATE INDEX IF NOT EXISTS custom_format_condition_format ON custom_format_condition(format_id);
CREATE INDEX IF NOT EXISTS guide_pending_status ON guide_pending_change(status,id);
"#;

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn internal<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(internal)?;
    stmt.query_map([], |row| row.get::<_, String>(1))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)
}

fn add_column(conn: &Connection, table: &str, column: &str, definition: &str) -> Result<(), String> {
    let existing = table_columns(conn, table)?;
    if !existing.iter().any(|c| c == column) {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
            [],
        )
        .map_err(internal)?;
    }
    Ok(())
}

/// Create Profilarr tables and upgrade older tables in place.
pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(internal)?;
    crate::custom_formats::ensure_store(conn)?;
    crate::profilarr_lifecycle::ensure(conn)?;
    if conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='quality_definition'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some()
    {
        add_column(conn, "quality_definition", "database", "TEXT NOT NULL DEFAULT 'local'")?;
        add_column(conn, "quality_definition", "source", "TEXT NOT NULL DEFAULT ''")?;
        add_column(conn, "quality_definition", "revision", "TEXT NOT NULL DEFAULT ''")?;
        add_column(conn, "quality_definition", "schema_version", "TEXT NOT NULL DEFAULT ''")?;
        add_column(conn, "quality_definition", "user_owned", "INTEGER NOT NULL DEFAULT 1")?;
        // Rows created before provenance existed are user-owned local edits.
        conn.execute(
            "UPDATE quality_definition SET user_owned=1, database='local', source='local' WHERE source=''",
            [],
        )
        .map_err(internal)?;
    }
    Ok(())
}

/// TRaSH Guides docs/json snapshot (the same shape the guide import already reads).
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub revision: String,
    pub license: String,
    pub retrieved: String,
    pub source: String,
    pub files: Map<String, Value>,
}

impl Snapshot {
    pub fn from_value(value: &Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .ok_or_else(|| "The installed guide snapshot is invalid.".to_string())?;
        let revision = object
            .get("revision")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if object.get("license").and_then(Value::as_str) != Some("MIT")
            || revision.len() != 40
            || !revision.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("The installed guide snapshot is invalid.".to_string());
        }
        let files = object
            .get("files")
            .and_then(Value::as_object)
            .cloned()
            .ok_or_else(|| "The installed guide snapshot is invalid.".to_string())?;
        Ok(Self {
            revision,
            license: "MIT".into(),
            retrieved: object
                .get("retrieved")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            source: object
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or(SOURCE_URL)
                .to_string(),
            files,
        })
    }

    pub fn from_path(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| format!("Guide snapshot unreadable: {e}"))?;
        let value: Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
        Self::from_value(&value)
    }
}

fn strip_html(text: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in text.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect()
}

fn slugify(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').chars().take(80).collect()
}

#[derive(Default)]
struct Counts {
    inserted: i64,
    updated: i64,
    unchanged: i64,
    proposed: i64,
    skipped: i64,
    kept: i64,
}

impl Counts {
    fn to_json(&self) -> Value {
        json!({
            "inserted": self.inserted,
            "updated": self.updated,
            "unchanged": self.unchanged,
            "proposed": self.proposed,
            "skipped": self.skipped,
            "kept": self.kept
        })
    }
}

fn upsert_link(
    conn: &Connection,
    entity_type: &str,
    local_table: &str,
    local_id: i64,
    external_id: &str,
    external_name: &str,
    revision: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO imported_entity_link(database,entity_type,local_table,local_id,external_id,external_name,revision,updated) \
         VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(database,entity_type,external_id) DO UPDATE SET \
         local_table=excluded.local_table,local_id=excluded.local_id,external_name=excluded.external_name,revision=excluded.revision,updated=excluded.updated",
        params![DATABASE, entity_type, local_table, local_id, external_id, external_name, revision, now_epoch()],
    )
    .map_err(internal)?;
    Ok(())
}

fn record_pending(
    conn: &Connection,
    apply: bool,
    run_id: Option<i64>,
    entity_type: &str,
    local_id: i64,
    entity_name: &str,
    field: &str,
    old_value: &str,
    new_value: &str,
    revision: &str,
) -> Result<(), String> {
    if !apply {
        return Ok(());
    }
    let exists: Option<i64> = conn
        .query_row(
            "SELECT id FROM guide_pending_change WHERE database=? AND entity_type=? AND local_id=? AND field=? AND status='pending'",
            params![DATABASE, entity_type, local_id, field],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    if let Some(id) = exists {
        conn.execute(
            "UPDATE guide_pending_change SET run_id=?,entity_name=?,old_value=?,new_value=?,revision=?,created=? WHERE id=?",
            params![run_id, entity_name, old_value, new_value, revision, now_epoch(), id],
        )
        .map_err(internal)?;
    } else {
        conn.execute(
            "INSERT INTO guide_pending_change(database,run_id,entity_type,local_id,entity_name,field,old_value,new_value,revision,status,created) VALUES(?,?,?,?,?,?,?,?,?,'pending',?)",
            params![DATABASE, run_id, entity_type, local_id, entity_name, field, old_value, new_value, revision, now_epoch()],
        )
        .map_err(internal)?;
    }
    Ok(())
}

fn format_specs_with_names(specifications: &Value) -> Value {
    let specs = specifications.as_array().cloned().unwrap_or_default();
    Value::Array(
        specs
            .into_iter()
            .enumerate()
            .map(|(index, spec)| {
                let mut object = spec.as_object().cloned().unwrap_or_default();
                object
                    .entry("name".to_string())
                    .or_insert_with(|| json!(format!("Condition {}", index + 1)));
                Value::Object(object)
            })
            .collect(),
    )
}

fn canonical_specs(specifications: &Value) -> Value {
    Value::Array(
        specifications
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|mut spec| {
                if let Some(object) = spec.as_object_mut() {
                    object.remove("name");
                }
                spec
            })
            .collect(),
    )
}

/// Populate `custom_format_condition` typed rows from the evaluator specs.
pub fn sync_conditions(
    conn: &Connection,
    format_id: i64,
    specifications: &Value,
) -> Result<(), String> {
    conn.execute(
        "DELETE FROM custom_format_condition WHERE format_id=?",
        [format_id],
    )
    .map_err(internal)?;
    let specs = specifications.as_array().cloned().unwrap_or_default();
    let mut regexes: HashMap<String, i64> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT name,id FROM regular_expression WHERE database=?")
            .map_err(internal)?;
        let rows = stmt
            .query_map([DATABASE], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        for (name, id) in rows {
            regexes.insert(name, id);
        }
    }
    let (format_name, format_application): (String, String) = conn
        .query_row(
            "SELECT name,application FROM custom_format WHERE id=?",
            [format_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(internal)?
        .unwrap_or_default();
    for (position, spec) in specs.iter().enumerate() {
        let implementation = spec
            .get("implementation")
            .and_then(Value::as_str)
            .unwrap_or("");
        let kind = crate::custom_formats::condition_type(implementation);
        let fields = spec.get("fields").cloned().unwrap_or(json!({}));
        let name = spec
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Condition {}", position + 1));
        let negate = spec.get("negate") == Some(&Value::Bool(true));
        let required = spec.get("required") == Some(&Value::Bool(true));
        let args = match kind {
            "release_title" | "release_group" | "edition" => {
                json!({"pattern": fields.get("value").cloned().unwrap_or(Value::Null)})
            }
            "size" => json!({
                "min": fields.get("min").cloned().unwrap_or(json!(0)),
                "max": fields.get("max").cloned().unwrap_or(json!(0))
            }),
            "year" => json!({
                "min": fields.get("min").cloned().unwrap_or(json!(0)),
                "max": fields.get("max").cloned().unwrap_or(json!(0))
            }),
            "language" => json!({
                "language": fields.get("value").cloned().unwrap_or(Value::Null),
                "except": fields.get("exceptLanguage").cloned().unwrap_or(json!(false))
            }),
            _ => json!({"value": fields.get("value").cloned().unwrap_or(Value::Null)}),
        };
        let regex_id = regexes.get(&name).copied().or_else(|| {
            regexes
                .get(&format!("{format_application} · {format_name} · {name}"))
                .copied()
        });
        conn.execute(
            "INSERT INTO custom_format_condition(format_id,position,name,type,negate,required,args,regex_id) VALUES(?,?,?,?,?,?,?,?)",
            params![
                format_id,
                position as i64,
                name,
                kind,
                if negate { 1 } else { 0 },
                if required { 1 } else { 0 },
                args.to_string(),
                regex_id
            ],
        )
        .map_err(internal)?;
    }
    Ok(())
}

fn profiles_for(snapshot: &Snapshot) -> Vec<(String, String, Value)> {
    let mut out = Vec::new();
    for (path, value) in &snapshot.files {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 5
            && parts[0] == "docs"
            && parts[1] == "json"
            && matches!(parts[2], "radarr" | "sonarr")
            && parts[3] == "quality-profiles"
            && path.ends_with(".json")
            && value.get("visible").and_then(Value::as_bool) != Some(false)
        {
            out.push((path.clone(), parts[2].to_string(), value.clone()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn quality_sizes_for(snapshot: &Snapshot) -> Vec<(String, String, String, Value)> {
    let mut out = Vec::new();
    for (path, value) in &snapshot.files {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 5
            && parts[0] == "docs"
            && parts[1] == "json"
            && matches!(parts[2], "radarr" | "sonarr")
            && parts[3] == "quality-size"
            && path.ends_with(".json")
        {
            let set_key = parts[4].trim_end_matches(".json").to_string();
            out.push((path.clone(), parts[2].to_string(), set_key, value.clone()));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

fn apply_default_groups(snapshot: &Snapshot, application: &str, profile: &Value) -> (Value, Vec<String>) {
    let mut profile = profile.clone();
    let mut applied = Vec::new();
    let profile_id = profile.get("trash_id").cloned().unwrap_or(Value::Null);
    let prefix = format!("docs/json/{application}/cf-groups/");
    let mut keys: Vec<&String> = snapshot
        .files
        .keys()
        .filter(|key| key.starts_with(&prefix) && key.ends_with(".json"))
        .collect();
    keys.sort();
    for key in keys {
        let group = &snapshot.files[key];
        let default_group = group.get("default") == Some(&Value::Bool(true))
            || group.get("default").and_then(Value::as_str) == Some("true");
        if !default_group {
            continue;
        }
        let included = group
            .pointer("/quality_profiles/include")
            .and_then(Value::as_object)
            .is_some_and(|values| values.values().any(|value| value == &profile_id));
        if !included {
            continue;
        }
        if let Some(name) = group.get("name").and_then(Value::as_str) {
            applied.push(name.to_string());
        }
        for member in group
            .get("custom_formats")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if member.get("required").and_then(Value::as_bool) == Some(true)
                || member.get("default").and_then(Value::as_bool) == Some(true)
            {
                if let (Some(name), Some(id)) = (
                    member.get("name").and_then(Value::as_str),
                    member.get("trash_id"),
                ) {
                    profile
                        .as_object_mut()
                        .unwrap()
                        .entry("formatItems")
                        .or_insert_with(|| json!({}))[name] = id.clone();
                }
            }
        }
    }
    profile["storiesAppliedGroups"] = json!(applied);
    (profile, applied)
}

fn build_definition(
    snapshot: &Snapshot,
    application: &str,
    profile: &Value,
    cf_by_id: &HashMap<String, Value>,
) -> Result<Value, String> {
    let score_set = profile
        .get("trash_score_set")
        .and_then(Value::as_str)
        .unwrap_or("default")
        .to_string();
    let references = profile
        .get("formatItems")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let mut formats: Vec<Value> = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for (name, id_value) in &references {
        let Some(id) = id_value.as_str() else { continue };
        let Some(cf) = cf_by_id.get(id) else {
            missing.push(name.clone());
            continue;
        };
        let specs = cf
            .get("specifications")
            .cloned()
            .unwrap_or_else(|| json!([]));
        if specs.as_array().is_none_or(|s| s.is_empty()) {
            missing.push(name.clone());
            continue;
        }
        let scores = cf.get("trash_scores").and_then(Value::as_object);
        let mut used = score_set.clone();
        let mut score = scores.and_then(|s| s.get(&score_set)).and_then(Value::as_i64);
        if score.is_none() {
            score = scores.and_then(|s| s.get("default")).and_then(Value::as_i64);
            used = "default".into();
        }
        let guide_score = score.clone();
        let final_score = score.unwrap_or(0);
        if guide_score.is_none() {
            used = "unscored-default-0".into();
        }
        formats.push(json!({
            "id": id,
            "name": name,
            "score": final_score,
            "scoreSet": used,
            "guideScore": guide_score,
            "specifications": specs
        }));
    }
    if !missing.is_empty() {
        return Err(format!("Missing custom formats: {}", missing.join(", ")));
    }
    let formats_value = Value::Array(formats);
    crate::custom_formats::validate_formats(&formats_value, application).map_err(|e| {
        format!("Unsupported custom format rules: {e}")
    })?;
    let max_size = if application == "radarr" { 20 } else { 3 };
    let upgrades_allowed = profile
        .get("upgradeAllowed")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    Ok(json!({
        "source": SOURCE,
        "revision": snapshot.revision,
        "application": application,
        "scoreSet": score_set,
        "allowDefaultScores": true,
        "scoreOverrides": {},
        "maxSizeGB": max_size,
        "profile": profile,
        "formats": formats_value,
        "videoPolicy": {
            "sizes": [],
            "upgrades": upgrades_allowed,
            "seasonPacks": false,
            "corrections": "ignore"
        },
        "acquisitionReady": true,
        "implementationStatus": "custom-formats-v1",
        "profilarr": {
            "database": DATABASE,
            "schemaVersion": SCHEMA_VERSION,
            "scoreSet": score_set
        }
    }))
}

fn definition_core(definition: &Value) -> Value {
    json!({
        "application": definition.get("application").cloned().unwrap_or(Value::Null),
        "profile": definition.get("profile").cloned().unwrap_or(Value::Null),
        "formats": definition.get("formats").cloned().unwrap_or(Value::Null),
        "maxSizeGB": definition.get("maxSizeGB").cloned().unwrap_or(Value::Null)
    })
}

/// Import the TRaSH Guides snapshot in dependency order:
/// regular expressions → custom formats → quality definitions → quality profiles.
/// `apply=false` computes the same diff without writing.
pub fn import(conn: &Connection, snapshot: &Snapshot, apply: bool) -> Result<Value, String> {
    ensure(conn)?;
    let started = now_epoch();
    let previous_revision: String = conn
        .query_row(
            "SELECT revision FROM imported_database WHERE slug=?",
            [DATABASE],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?
        .unwrap_or_default();
    let run_id: Option<i64> = if apply {
        conn.execute(
            "INSERT INTO guide_import_run(database,started,status,mode,revision,previous_revision,schema_version,counts,detail) VALUES(?,?,'running',?,?,?,?, '{}','{}')",
            params![DATABASE, started, if apply { "apply" } else { "preview" }, snapshot.revision, previous_revision, SCHEMA_VERSION],
        )
        .map_err(internal)?;
        Some(conn.last_insert_rowid())
    } else {
        None
    };
    if let Some(rid) = run_id {
        // Capture the full pre-import state so this run can be rolled back.
        crate::profilarr_lifecycle::backup_run(conn, rid)?;
    }
    let strategy = crate::profilarr_lifecycle::conflict_strategy(conn)?;

    let mut regex_counts = Counts::default();
    let mut format_counts = Counts::default();
    let mut definition_counts = Counts::default();
    let mut profile_counts = Counts::default();
    let mut changes: Vec<Value> = Vec::new();
    let mut skipped_profiles: Vec<Value> = Vec::new();
    let errors: Vec<String> = Vec::new();

    // ---- 1. Regular expressions extracted from pattern conditions ----
    // Build CF inventory first so regex names line up with format conditions.
    let mut cfs_by_app: BTreeMap<String, Vec<(String, Value)>> = BTreeMap::new();
    for (path, value) in &snapshot.files {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 5
            && parts[0] == "docs"
            && parts[1] == "json"
            && matches!(parts[2], "radarr" | "sonarr")
            && parts[3] == "cf"
            && path.ends_with(".json")
        {
            cfs_by_app
                .entry(parts[2].to_string())
                .or_default()
                .push((path.clone(), value.clone()));
        }
    }
    for list in cfs_by_app.values_mut() {
        list.sort_by(|a, b| a.0.cmp(&b.0));
    }

    let regex_prefix = |application: &str, format_name: &str, condition_name: &str| {
        format!("{application} · {format_name} · {condition_name}")
    };

    for (application, list) in &cfs_by_app {
        for (_path, cf) in list {
            let format_name = cf.get("name").and_then(Value::as_str).unwrap_or("Unnamed format");
            let specs = cf
                .get("specifications")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for (index, spec) in specs.iter().enumerate() {
                let implementation = spec
                    .get("implementation")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let kind = crate::custom_formats::condition_type(implementation);
                if !matches!(kind, "release_title" | "release_group" | "edition") {
                    continue;
                }
                let Some(pattern) = spec
                    .pointer("/fields/value")
                    .and_then(Value::as_str)
                    .filter(|p| !p.trim().is_empty())
                else {
                    continue;
                };
                let condition_name = spec
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("Condition {}", index + 1));
                let mut name = regex_prefix(application, format_name, &condition_name);
                let existing: Option<(i64, String, i64)> = conn
                    .query_row(
                        "SELECT id,pattern,user_owned FROM regular_expression WHERE database=? AND name=?",
                        params![DATABASE, name],
                        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                    )
                    .optional()
                    .map_err(internal)?;
                if existing.is_none() {
                    // Duplicate condition names within one format get a suffix.
                    let mut counter = 2;
                    loop {
                        let probe = conn
                            .query_row(
                                "SELECT 1 FROM regular_expression WHERE database=? AND name=?",
                                params![DATABASE, name],
                                |_| Ok(()),
                            )
                            .optional()
                            .map_err(internal)?;
                        if probe.is_none() {
                            break;
                        }
                        name = format!("{application} · {format_name} · {condition_name} #{counter}");
                        counter += 1;
                    }
                }
                let description = format!(
                    "Extracted from TRaSH custom format \"{format_name}\" ({})",
                    cf.get("trash_id").and_then(Value::as_str).unwrap_or("")
                );
                match existing {
                    None => {
                        if apply {
                            conn.execute(
                                "INSERT INTO regular_expression(database,name,pattern,description,source,revision,schema_version,user_owned,created,updated) VALUES(?,?,?,?,?,?,?,0,?,?)",
                                params![DATABASE, name, pattern, description, SOURCE, snapshot.revision, SCHEMA_VERSION, now_epoch(), now_epoch()],
                            )
                            .map_err(internal)?;
                            let _ = crate::profilarr_lifecycle::record_history(
                                conn, "regular_expression", conn.last_insert_rowid(), &name, "created", "pattern",
                                "", &pattern, run_id, json!({"revision": snapshot.revision}),
                            );
                        }
                        regex_counts.inserted += 1;
                    }
                    Some((id, old_pattern, user_owned)) => {
                        if old_pattern == pattern {
                            regex_counts.unchanged += 1;
                        } else if user_owned != 0 && strategy == "align" {
                            if apply {
                                conn.execute(
                                    "UPDATE regular_expression SET pattern=?,description=?,revision=?,schema_version=?,user_owned=0,updated=? WHERE id=?",
                                    params![pattern, description, snapshot.revision, SCHEMA_VERSION, now_epoch(), id],
                                )
                                .map_err(internal)?;
                            }
                            regex_counts.updated += 1;
                            changes.push(json!({"type":"regular_expression","name":name,"action":"aligned"}));
                        } else if user_owned != 0 && strategy == "override" {
                            regex_counts.kept += 1;
                            changes.push(json!({"type":"regular_expression","name":name,"action":"kept-local"}));
                        } else if user_owned != 0 {
                            record_pending(
                                conn, apply, run_id, "regular_expression", id, &name, "pattern",
                                &old_pattern, pattern, &snapshot.revision,
                            )?;
                            regex_counts.proposed += 1;
                            changes.push(json!({"type":"regular_expression","name":name,"action":"proposed"}));
                        } else {
                            if apply {
                                conn.execute(
                                    "UPDATE regular_expression SET pattern=?,description=?,revision=?,schema_version=?,updated=? WHERE id=?",
                                    params![pattern, description, snapshot.revision, SCHEMA_VERSION, now_epoch(), id],
                                )
                                .map_err(internal)?;
                            }
                            regex_counts.updated += 1;
                            changes.push(json!({"type":"regular_expression","name":name,"action":"updated"}));
                        }
                        if apply && old_pattern != pattern {
                            let _ = crate::profilarr_lifecycle::record_history(
                                conn, "regular_expression", id, &name,
                                if user_owned != 0 && strategy == "override" { "import-kept-local" } else if user_owned != 0 && strategy == "ask" { "import-proposed" } else { "import-updated" },
                                "pattern", &old_pattern, &pattern, run_id,
                                json!({"revision": snapshot.revision}),
                            );
                        }
                    }
                }
            }
        }
    }

    // ---- 2. Custom formats with typed conditions ----
    for (application, list) in &cfs_by_app {
        for (_path, cf) in list {
            let Some(name) = cf.get("name").and_then(Value::as_str) else { continue };
            let specs = format_specs_with_names(
                &cf.get("specifications").cloned().unwrap_or_else(|| json!([])),
            );
            let canonical = canonical_specs(&specs);
            let external_id = cf.get("trash_id").and_then(Value::as_str).unwrap_or("");
            let description = strip_html(
                cf.get("trash_description").and_then(Value::as_str).unwrap_or(""),
            );
            let include_rename = cf
                .get("includeCustomFormatWhenRenaming")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let score_set = cf
                .get("trash_scores")
                .and_then(Value::as_object)
                .map(|scores| scores.keys().cloned().collect::<Vec<_>>().join(","))
                .unwrap_or_default();
            let existing: Option<(i64, String, i64, String)> = conn
                .query_row(
                    "SELECT id,specifications,user_owned,source FROM custom_format WHERE name=? COLLATE NOCASE AND application=?",
                    params![name, application],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .optional()
                .map_err(internal)?;
            match existing {
                None => {
                    if apply {
                        conn.execute(
                            "INSERT INTO custom_format(name,application,specifications,created,updated,source,database,description,include_in_rename,external_id,trash_score_set,schema_version,revision,user_owned) \
                             VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,0)",
                            params![
                                name, application, specs.to_string(), now_epoch(), now_epoch(),
                                SOURCE, DATABASE, description,
                                if include_rename { 1 } else { 0 },
                                external_id, score_set, SCHEMA_VERSION, snapshot.revision
                            ],
                        )
                        .map_err(internal)?;
                        let id = conn.last_insert_rowid();
                        sync_conditions(conn, id, &specs)?;
                        upsert_link(conn, "custom_format", "custom_format", id, external_id, name, &snapshot.revision)?;
                        let _ = crate::profilarr_lifecycle::record_history(
                            conn, "custom_format", id, &name, "created", "specifications",
                            "", &specs.to_string(), run_id, json!({"revision": snapshot.revision}),
                        );
                    }
                    format_counts.inserted += 1;
                }
                Some((id, stored, user_owned, source)) => {
                    let stored_value: Value = serde_json::from_str(&stored).unwrap_or(json!([]));
                    let same = canonical_specs(&stored_value) == canonical;
                    if same {
                        if apply && id > 0 {
                            // Relink typed conditions (regex ids) without changing the format.
                            sync_conditions(conn, id, &stored_value)?;
                            upsert_link(conn, "custom_format", "custom_format", id, external_id, name, &snapshot.revision)?;
                        }
                        format_counts.unchanged += 1;
                    } else if source != SOURCE && source != "local" {
                        format_counts.skipped += 1;
                        changes.push(json!({"type":"custom_format","name":name,"action":"skipped-unknown-source"}));
                    } else if source == "local" || user_owned != 0 {
                        if strategy == "align" {
                            if apply {
                                conn.execute(
                                    "UPDATE custom_format SET specifications=?,description=?,include_in_rename=?,external_id=?,trash_score_set=?,schema_version=?,revision=?,user_owned=0,updated=? WHERE id=?",
                                    params![
                                        specs.to_string(), description,
                                        if include_rename { 1 } else { 0 },
                                        external_id, score_set, SCHEMA_VERSION, snapshot.revision, now_epoch(), id
                                    ],
                                )
                                .map_err(internal)?;
                                sync_conditions(conn, id, &specs)?;
                                upsert_link(conn, "custom_format", "custom_format", id, external_id, name, &snapshot.revision)?;
                            }
                            format_counts.updated += 1;
                            changes.push(json!({"type":"custom_format","name":name,"action":"aligned"}));
                        } else if strategy == "override" {
                            format_counts.kept += 1;
                            changes.push(json!({"type":"custom_format","name":name,"action":"kept-local"}));
                        } else {
                            record_pending(
                                conn, apply, run_id, "custom_format", id, name, "specifications",
                                &canonical_specs(&stored_value).to_string(), &canonical.to_string(), &snapshot.revision,
                            )?;
                            format_counts.proposed += 1;
                            changes.push(json!({"type":"custom_format","name":name,"action":"proposed"}));
                        }
                        if apply {
                            let _ = crate::profilarr_lifecycle::record_history(
                                conn, "custom_format", id, name,
                                if strategy == "align" { "import-aligned" } else if strategy == "override" { "import-kept-local" } else { "import-proposed" },
                                "specifications", &canonical_specs(&stored_value).to_string(), &canonical.to_string(), run_id,
                                json!({"revision": snapshot.revision}),
                            );
                        }
                    } else {
                        if apply {
                            conn.execute(
                                "UPDATE custom_format SET specifications=?,description=?,include_in_rename=?,external_id=?,trash_score_set=?,schema_version=?,revision=?,updated=? WHERE id=?",
                                params![
                                    specs.to_string(), description,
                                    if include_rename { 1 } else { 0 },
                                    external_id, score_set, SCHEMA_VERSION, snapshot.revision, now_epoch(), id
                                ],
                            )
                            .map_err(internal)?;
                            sync_conditions(conn, id, &specs)?;
                            upsert_link(conn, "custom_format", "custom_format", id, external_id, name, &snapshot.revision)?;
                            let _ = crate::profilarr_lifecycle::record_history(
                                conn, "custom_format", id, name, "import-updated", "specifications",
                                &canonical_specs(&stored_value).to_string(), &canonical.to_string(), run_id,
                                json!({"revision": snapshot.revision}),
                            );
                        }
                        format_counts.updated += 1;
                        changes.push(json!({"type":"custom_format","name":name,"action":"updated"}));
                    }
                }
            }
        }
    }

    // ---- 3. Quality definitions (TRaSH quality-size sets) ----
    let sizes = quality_sizes_for(snapshot);
    for (path, application, set_key, value) in &sizes {
        let external_id = value.get("trash_id").and_then(Value::as_str).unwrap_or("");
        let rows = value
            .get("qualities")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let primary = (*application == "radarr" && set_key == "movie")
            || (*application == "sonarr" && set_key == "series");
        for row in rows {
            let Some(quality) = row.get("quality").and_then(Value::as_str) else { continue };
            let minimum = row.get("min").and_then(Value::as_f64).unwrap_or(0.0);
            let preferred = row.get("preferred").and_then(Value::as_f64).unwrap_or(0.0);
            let maximum = row.get("max").and_then(Value::as_f64).unwrap_or(0.0);
            let existing_guide: Option<(f64, f64, f64)> = conn
                .query_row(
                    "SELECT minimum,preferred,maximum FROM guide_quality_definition WHERE database=? AND application=? AND set_key=? AND quality=?",
                    params![DATABASE, application, set_key, quality],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(internal)?;
            match existing_guide {
                None => {
                    if apply {
                        conn.execute(
                            "INSERT INTO guide_quality_definition(database,application,set_key,external_id,quality,minimum,preferred,maximum,revision,schema_version,updated) VALUES(?,?,?,?,?,?,?,?,?,?,?)",
                            params![DATABASE, application, set_key, external_id, quality, minimum, preferred, maximum, snapshot.revision, SCHEMA_VERSION, now_epoch()],
                        )
                        .map_err(internal)?;
                    }
                    definition_counts.inserted += 1;
                }
                Some((omin, opref, omax)) => {
                    let same = (omin - minimum).abs() < 1e-9
                        && (opref - preferred).abs() < 1e-9
                        && (omax - maximum).abs() < 1e-9;
                    if same {
                        definition_counts.unchanged += 1;
                    } else {
                        if apply {
                            conn.execute(
                                "UPDATE guide_quality_definition SET minimum=?,preferred=?,maximum=?,revision=?,schema_version=?,updated=? WHERE database=? AND application=? AND set_key=? AND quality=?",
                                params![minimum, preferred, maximum, snapshot.revision, SCHEMA_VERSION, now_epoch(), DATABASE, application, set_key, quality],
                            )
                            .map_err(internal)?;
                        }
                        definition_counts.updated += 1;
                    }
                }
            }
            if primary {
                // Also populate the editable quality_definition table used by
                // the native size policy. Do not fight a user-owned row.
                let existing: Option<(i64, f64, f64, f64, i64)> = conn
                    .query_row(
                        "SELECT rowid,minimum,preferred,maximum,user_owned FROM quality_definition WHERE quality=?",
                        [quality],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                    )
                    .optional()
                    .map_err(internal)?;
                match existing {
                    None => {
                        if apply {
                            conn.execute(
                                "INSERT INTO quality_definition(quality,minimum,preferred,maximum,updated,database,source,revision,schema_version,user_owned) VALUES(?,?,?,?,?,?,?,?,?,0)",
                                params![quality, minimum, preferred, maximum, now_epoch(), DATABASE, SOURCE, snapshot.revision, SCHEMA_VERSION],
                            )
                            .map_err(internal)?;
                        }
                    }
                    Some((rowid, omin, opref, omax, user_owned)) => {
                        let same = (omin - minimum).abs() < 1e-9
                            && (opref - preferred).abs() < 1e-9
                            && (omax - maximum).abs() < 1e-9;
                        if same {
                        } else if user_owned != 0 && strategy == "align" {
                            if apply {
                                conn.execute(
                                    "UPDATE quality_definition SET minimum=?,preferred=?,maximum=?,updated=?,database=?,source=?,revision=?,schema_version=?,user_owned=0 WHERE rowid=?",
                                    params![minimum, preferred, maximum, now_epoch(), DATABASE, SOURCE, snapshot.revision, SCHEMA_VERSION, rowid],
                                )
                                .map_err(internal)?;
                            }
                            definition_counts.updated += 1;
                        } else if user_owned != 0 && strategy == "override" {
                            definition_counts.kept += 1;
                        } else if user_owned != 0 {
                            record_pending(
                                conn, apply, run_id, "quality_definition", rowid, quality, "limits",
                                &json!({"minimum":omin,"preferred":opref,"maximum":omax}).to_string(),
                                &json!({"minimum":minimum,"preferred":preferred,"maximum":maximum}).to_string(),
                                &snapshot.revision,
                            )?;
                            definition_counts.proposed += 1;
                        } else if apply {
                            conn.execute(
                                "UPDATE quality_definition SET minimum=?,preferred=?,maximum=?,updated=?,database=?,source=?,revision=?,schema_version=? WHERE rowid=?",
                                params![minimum, preferred, maximum, now_epoch(), DATABASE, SOURCE, snapshot.revision, SCHEMA_VERSION, rowid],
                            )
                            .map_err(internal)?;
                            definition_counts.updated += 1;
                        } else {
                            definition_counts.updated += 1;
                        }
                    }
                }
            }
        }
        let _ = path;
    }

    // ---- 4. Quality profiles (formats already materialised above) ----
    let mut cf_by_app: HashMap<String, HashMap<String, Value>> = HashMap::new();
    for (application, list) in &cfs_by_app {
        let mut map = HashMap::new();
        for (_p, cf) in list {
            if let Some(id) = cf.get("trash_id").and_then(Value::as_str) {
                map.insert(id.to_string(), cf.clone());
            }
        }
        cf_by_app.insert(application.clone(), map);
    }
    let profiles = profiles_for(snapshot);
    let mut seen_definitions: HashSet<(String, String)> = HashSet::new();
    for (_path, application, raw_profile) in &profiles {
        let (profile, _groups) = apply_default_groups(snapshot, application, raw_profile);
        let Some(name) = profile.get("name").and_then(Value::as_str) else { continue };
        let empty = HashMap::new();
        let cf_by_id = cf_by_app.get(application).unwrap_or(&empty);
        let definition = match build_definition(snapshot, application, &profile, cf_by_id) {
            Ok(value) => value,
            Err(reason) => {
                skipped_profiles.push(json!({"name":name,"application":application,"reason":reason}));
                profile_counts.skipped += 1;
                continue;
            }
        };
        seen_definitions.insert((application.clone(), name.to_string()));
        let external_id = profile.get("trash_id").and_then(Value::as_str).unwrap_or("");
        let description = {
            let text = strip_html(
                profile.get("trash_description").and_then(Value::as_str).unwrap_or(""),
            );
            if text.is_empty() {
                "Official TRaSH Guides quality profile.".to_string()
            } else {
                text
            }
        };
        let cutoff = profile.get("cutoff").and_then(Value::as_str).unwrap_or("");
        let cutoff_format_score = profile.get("cutoffFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let min_format_score = profile.get("minFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let min_upgrade_format_score = profile.get("minUpgradeFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let upgrade_allowed = profile.get("upgradeAllowed").and_then(Value::as_bool).unwrap_or(true);
        let language = profile.get("language").and_then(Value::as_str).unwrap_or("");
        let profile_group = profile.get("group").and_then(Value::as_i64);
        let score_set = profile.get("trash_score_set").and_then(Value::as_str).unwrap_or("default");
        let media_types = if *application == "radarr" { json!(["movie"]) } else { json!(["tv","anime"]) };
        let source_key = format!("profilarr:{application}:{}", slugify(name));
        let mut existing: Option<(i64, String, i64, Option<i64>, String)> = conn
            .query_row(
                "SELECT id,definition,user_owned,quality_profile_id,revision FROM guide_profile WHERE database=? AND application=? AND name=? COLLATE NOCASE",
                params![DATABASE, application, name],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )
            .optional()
            .map_err(internal)?;
        if existing.is_none() && !external_id.is_empty() {
            // A locally renamed profile keeps its upstream identity by trash_id.
            existing = conn
                .query_row(
                    "SELECT id,definition,user_owned,quality_profile_id,revision FROM guide_profile WHERE database=? AND application=? AND external_id=?",
                    params![DATABASE, application, external_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
                )
                .optional()
                .map_err(internal)?;
        }
        match existing {
            None => {
                // Reject only a name collision within the same media type
                // (movies and TV may legitimately share a profile name).
                let mut collision = false;
                {
                    let mut stmt = conn
                        .prepare("SELECT source_key,media_types FROM quality_profile WHERE name=? COLLATE NOCASE")
                        .map_err(internal)?;
                    let rows = stmt
                        .query_map(params![name], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })
                        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                        .map_err(internal)?;
                    for (existing_key, existing_types) in rows {
                        if existing_key == source_key {
                            continue;
                        }
                        let kinds: Vec<String> = serde_json::from_str(&existing_types).unwrap_or_default();
                        let overlaps = if application == "radarr" {
                            kinds.iter().any(|k| k == "movie")
                        } else {
                            kinds.iter().any(|k| k == "tv" || k == "anime")
                        };
                        if overlaps {
                            collision = true;
                            break;
                        }
                    }
                }
                if collision {
                    skipped_profiles.push(json!({"name":name,"application":application,"reason":"A local profile already uses this name."}));
                    profile_counts.skipped += 1;
                    continue;
                }
                if apply {
                    conn.execute(
                        "INSERT INTO guide_profile(database,external_id,application,name,description,definition,trash_score_set,cutoff,cutoff_format_score,min_format_score,min_upgrade_format_score,upgrade_allowed,language,profile_group,revision,schema_version,user_owned,stale,quality_profile_id,created,updated) \
                         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,0,0,?,?,?)",
                        params![
                            DATABASE, external_id, application, name, description, definition.to_string(),
                            score_set, cutoff, cutoff_format_score, min_format_score, min_upgrade_format_score,
                            if upgrade_allowed { 1 } else { 0 }, language, profile_group,
                            snapshot.revision, SCHEMA_VERSION, 0i64, now_epoch(), now_epoch()
                        ],
                    )
                    .map_err(internal)?;
                    let guide_id = conn.last_insert_rowid();
                    conn.execute(
                        "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) \
                         ON CONFLICT(source_key) DO UPDATE SET name=excluded.name,description=excluded.description,media_types=excluded.media_types,definition=excluded.definition",
                        params![source_key, name, description, media_types.to_string(), definition.to_string()],
                    )
                    .map_err(internal)?;
                    let quality_id: i64 = conn
                        .query_row(
                            "SELECT id FROM quality_profile WHERE source_key=?",
                            params![source_key],
                            |row| row.get(0),
                        )
                        .map_err(internal)?;
                    conn.execute(
                        "UPDATE guide_profile SET quality_profile_id=? WHERE id=?",
                        params![quality_id, guide_id],
                    )
                    .map_err(internal)?;
                    upsert_link(conn, "profile", "guide_profile", guide_id, external_id, name, &snapshot.revision)?;
                    upsert_link(conn, "quality_profile", "quality_profile", quality_id, external_id, name, &snapshot.revision)?;
                    let _ = crate::profilarr_lifecycle::record_history(
                        conn, "profile", guide_id, &name, "created", "definition",
                        "", &definition.to_string(), run_id, json!({"revision": snapshot.revision}),
                    );
                }
                profile_counts.inserted += 1;
                changes.push(json!({"type":"profile","name":name,"application":application,"action":"inserted"}));
            }
            Some((id, stored, user_owned, quality_id, _rev)) => {
                let stored_value: Value = serde_json::from_str(&stored).unwrap_or(json!({}));
                let same = definition_core(&stored_value) == definition_core(&definition);
                if same {
                    if apply {
                        // Heal definitions imported before the upgrade policy was stored.
                        let missing_policy = stored_value.get("videoPolicy").is_none()
                            && definition.get("videoPolicy").is_some();
                        if missing_policy {
                            let mut healed = stored_value.clone();
                            if let Some(object) = healed.as_object_mut() {
                                object.insert("videoPolicy".into(), definition["videoPolicy"].clone());
                            }
                            conn.execute(
                                "UPDATE guide_profile SET definition=?,updated=? WHERE id=?",
                                params![healed.to_string(), now_epoch(), id],
                            )
                            .map_err(internal)?;
                            if let Some(qid) = quality_id {
                                conn.execute(
                                    "UPDATE quality_profile SET definition=? WHERE id=?",
                                    params![healed.to_string(), qid],
                                )
                                .map_err(internal)?;
                            }
                        }
                        if let Some(qid) = quality_id {
                            upsert_link(conn, "profile", "guide_profile", id, external_id, name, &snapshot.revision)?;
                            upsert_link(conn, "quality_profile", "quality_profile", qid, external_id, name, &snapshot.revision)?;
                        }
                    }
                    profile_counts.unchanged += 1;
                } else if user_owned != 0 && strategy == "ask" {
                    record_pending(
                        conn, apply, run_id, "profile", id, name, "definition",
                        &stored_value.to_string(), &definition.to_string(), &snapshot.revision,
                    )?;
                    profile_counts.proposed += 1;
                    changes.push(json!({"type":"profile","name":name,"application":application,"action":"proposed"}));
                    if apply {
                        let _ = crate::profilarr_lifecycle::record_history(
                            conn, "profile", id, name, "import-proposed", "definition",
                            &stored_value.to_string(), &definition.to_string(), run_id,
                            json!({"revision": snapshot.revision}),
                        );
                    }
                } else if user_owned != 0 && strategy == "override" {
                    profile_counts.kept += 1;
                    changes.push(json!({"type":"profile","name":name,"application":application,"action":"kept-local"}));
                    if apply {
                        let _ = crate::profilarr_lifecycle::record_history(
                            conn, "profile", id, name, "import-kept-local", "definition",
                            &stored_value.to_string(), &definition.to_string(), run_id,
                            json!({"revision": snapshot.revision}),
                        );
                    }
                } else if apply {
                    conn.execute(
                        "UPDATE guide_profile SET external_id=?,name=?,description=?,definition=?,trash_score_set=?,cutoff=?,cutoff_format_score=?,min_format_score=?,min_upgrade_format_score=?,upgrade_allowed=?,language=?,profile_group=?,revision=?,schema_version=?,user_owned=0,stale=0,updated=? WHERE id=?",
                        params![
                            external_id, name, description, definition.to_string(), score_set, cutoff,
                            cutoff_format_score, min_format_score, min_upgrade_format_score,
                            if upgrade_allowed { 1 } else { 0 }, language, profile_group,
                            snapshot.revision, SCHEMA_VERSION, now_epoch(), id
                        ],
                    )
                    .map_err(internal)?;
                    let qid = match quality_id {
                        Some(qid) => qid,
                        None => {
                            conn.execute(
                                "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) \
                                 ON CONFLICT(source_key) DO UPDATE SET name=excluded.name,description=excluded.description,media_types=excluded.media_types,definition=excluded.definition",
                                params![source_key, name, description, media_types.to_string(), definition.to_string()],
                            )
                            .map_err(internal)?;
                            let new_id: i64 = conn
                                .query_row(
                                    "SELECT id FROM quality_profile WHERE source_key=?",
                                    params![source_key],
                                    |row| row.get(0),
                                )
                                .map_err(internal)?;
                            conn.execute(
                                "UPDATE guide_profile SET quality_profile_id=? WHERE id=?",
                                params![new_id, id],
                            )
                            .map_err(internal)?;
                            new_id
                        }
                    };
                    if quality_id.is_some() {
                        // Preserve the user's local video policy while taking the guide changes.
                        let mut merged = definition.clone();
                        if let Some(policy) = stored_value.get("videoPolicy") {
                            merged["videoPolicy"] = policy.clone();
                        }
                        conn.execute(
                            "UPDATE quality_profile SET name=?,description=?,media_types=?,definition=? WHERE id=?",
                            params![name, description, media_types.to_string(), merged.to_string(), qid],
                        )
                        .map_err(internal)?;
                    }
                    upsert_link(conn, "profile", "guide_profile", id, external_id, name, &snapshot.revision)?;
                    upsert_link(conn, "quality_profile", "quality_profile", qid, external_id, name, &snapshot.revision)?;
                    let _ = crate::profilarr_lifecycle::record_history(
                        conn, "profile", id, name,
                        if user_owned != 0 { "import-aligned" } else { "import-updated" },
                        "definition", &stored_value.to_string(), &definition.to_string(), run_id,
                        json!({"revision": snapshot.revision}),
                    );
                    profile_counts.updated += 1;
                    changes.push(json!({"type":"profile","name":name,"application":application,"action":"updated"}));
                } else {
                    profile_counts.updated += 1;
                }
            }
        }
    }

    // Mark entities missing from this snapshot stale (append-only: never delete).
    if apply {
        let mut stmt = conn
            .prepare("SELECT id,application,name FROM guide_profile WHERE database=?")
            .map_err(internal)?;
        let rows = stmt
            .query_map([DATABASE], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        for (id, application, name) in rows {
            if !seen_definitions.contains(&(application, name)) {
                conn.execute(
                    "UPDATE guide_profile SET stale=1,updated=? WHERE id=?",
                    params![now_epoch(), id],
                )
                .map_err(internal)?;
            }
        }
    }

    let counts = json!({
        "regex": regex_counts.to_json(),
        "formats": format_counts.to_json(),
        "qualityDefinitions": definition_counts.to_json(),
        "profiles": profile_counts.to_json()
    });
    let detail = json!({
        "changes": changes,
        "skippedProfiles": skipped_profiles,
        "errors": errors
    });
    if apply {
        conn.execute(
            "INSERT INTO imported_database(slug,name,source_url,branch,schema_version,revision,license,snapshot_date,last_sync_at,counts) \
             VALUES(?,?,?,?,?,?,?,?,?,?) ON CONFLICT(slug) DO UPDATE SET name=excluded.name,source_url=excluded.source_url,schema_version=excluded.schema_version,revision=excluded.revision,license=excluded.license,snapshot_date=excluded.snapshot_date,last_sync_at=excluded.last_sync_at,counts=excluded.counts",
            params![
                DATABASE, "TRaSH Guides", snapshot.source, "master", SCHEMA_VERSION,
                snapshot.revision, snapshot.license, snapshot.retrieved, now_epoch(), counts.to_string()
            ],
        )
        .map_err(internal)?;
        if let Some(rid) = run_id {
            conn.execute(
                "UPDATE guide_import_run SET finished=?,status='done',counts=?,detail=? WHERE id=?",
                params![now_epoch(), counts.to_string(), detail.to_string(), rid],
            )
            .map_err(internal)?;
        }
    }
    Ok(json!({
        "database": DATABASE,
        "source": snapshot.source,
        "revision": snapshot.revision,
        "previousRevision": previous_revision,
        "schemaVersion": SCHEMA_VERSION,
        "snapshotDate": snapshot.retrieved,
        "mode": if apply { "apply" } else { "preview" },
        "runId": run_id,
        "counts": counts,
        "changes": changes,
        "skippedProfiles": skipped_profiles,
        "errors": errors
    }))
}

/// Database status, totals and last import run.
pub fn status(conn: &Connection) -> Result<Value, String> {
    ensure(conn)?;
    let database: Option<Value> = conn
        .query_row(
            "SELECT slug,name,source_url,branch,schema_version,revision,license,snapshot_date,last_sync_at,counts FROM imported_database WHERE slug=?",
            [DATABASE],
            |row| {
                Ok(json!({
                    "slug": row.get::<_, String>(0)?,
                    "name": row.get::<_, String>(1)?,
                    "sourceUrl": row.get::<_, String>(2)?,
                    "branch": row.get::<_, String>(3)?,
                    "schemaVersion": row.get::<_, String>(4)?,
                    "revision": row.get::<_, String>(5)?,
                    "license": row.get::<_, String>(6)?,
                    "snapshotDate": row.get::<_, String>(7)?,
                    "lastSyncAt": row.get::<_, f64>(8)?,
                    "counts": serde_json::from_str::<Value>(&row.get::<_, String>(9)?).unwrap_or(json!({}))
                }))
            },
        )
        .optional()
        .map_err(internal)?;
    let count = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, [], |row| row.get(0)).map_err(internal)
    };
    let formats = count("SELECT COUNT(*) FROM custom_format")?;
    let guide_formats = count(&format!("SELECT COUNT(*) FROM custom_format WHERE database='{DATABASE}'"))?;
    let profiles = count("SELECT COUNT(*) FROM guide_profile")?;
    let imported_profiles = count(&format!("SELECT COUNT(*) FROM guide_profile WHERE database='{DATABASE}'"))?;
    let regexes = count("SELECT COUNT(*) FROM regular_expression")?;
    let conditions = count("SELECT COUNT(*) FROM custom_format_condition")?;
    let quality_definitions = count("SELECT COUNT(*) FROM quality_definition")?;
    let guide_quality_definitions = count("SELECT COUNT(*) FROM guide_quality_definition")?;
    let pending = count("SELECT COUNT(*) FROM guide_pending_change WHERE status='pending'")?;
    let last_run: Option<Value> = conn
        .query_row(
            "SELECT id,started,finished,status,mode,revision,previous_revision,counts,detail FROM guide_import_run ORDER BY id DESC LIMIT 1",
            [],
            |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "started": row.get::<_, f64>(1)?,
                    "finished": row.get::<_, Option<f64>>(2)?,
                    "status": row.get::<_, String>(3)?,
                    "mode": row.get::<_, String>(4)?,
                    "revision": row.get::<_, String>(5)?,
                    "previousRevision": row.get::<_, String>(6)?,
                    "counts": serde_json::from_str::<Value>(&row.get::<_, String>(7)?).unwrap_or(json!({})),
                    "detail": serde_json::from_str::<Value>(&row.get::<_, String>(8)?).unwrap_or(json!({}))
                }))
            },
        )
        .optional()
        .map_err(internal)?;
    let mut out = json!({
        "database": database,
        "counts": {
            "regexPatterns": regexes,
            "customFormats": formats,
            "guideCustomFormats": guide_formats,
            "profiles": profiles,
            "importedProfiles": imported_profiles,
            "conditions": conditions,
            "qualityDefinitions": quality_definitions,
            "guideQualityDefinitions": guide_quality_definitions,
            "pendingChanges": pending
        },
        "lastRun": last_run
    });
    if let Ok(summary) = crate::profilarr_lifecycle::summary(conn) {
        if let (Some(object), Some(extra)) = (out.as_object_mut(), summary.as_object()) {
            for (key, value) in extra {
                object.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Regular expressions CRUD
// ---------------------------------------------------------------------------

fn regex_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "database": row.get::<_, String>(1)?,
        "name": row.get::<_, String>(2)?,
        "pattern": row.get::<_, String>(3)?,
        "description": row.get::<_, String>(4)?,
        "source": row.get::<_, String>(5)?,
        "revision": row.get::<_, String>(6)?,
        "schemaVersion": row.get::<_, String>(7)?,
        "userOwned": row.get::<_, i64>(8)? != 0,
        "created": row.get::<_, f64>(9)?,
        "updated": row.get::<_, f64>(10)?,
        "usage": row.get::<_, i64>(11)?
    }))
}

const REGEX_SELECT: &str = "SELECT r.id,r.database,r.name,r.pattern,r.description,r.source,r.revision,r.schema_version,r.user_owned,r.created,r.updated,(SELECT COUNT(*) FROM custom_format_condition c WHERE c.regex_id=r.id) FROM regular_expression r";

pub fn list_regexes(conn: &Connection, query: Option<&str>, limit: i64) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let limit = limit.clamp(1, 500);
    let q = query.unwrap_or("").trim();
    let out = if q.is_empty() {
        let mut stmt = conn
            .prepare(&format!("{REGEX_SELECT} ORDER BY r.database, r.name COLLATE NOCASE LIMIT ?"))
            .map_err(internal)?;
        let rows = stmt
            .query_map(params![limit], regex_row)
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        rows
    } else {
        let like = format!("%{q}%");
        let mut stmt = conn
            .prepare(&format!("{REGEX_SELECT} WHERE r.name LIKE ? OR r.pattern LIKE ? ORDER BY r.name COLLATE NOCASE LIMIT ?"))
            .map_err(internal)?;
        let rows = stmt
            .query_map(params![like, like, limit], regex_row)
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        rows
    };
    Ok(out)
}

fn clean_regex_input(body: &Value, existing: Option<&Value>) -> Result<(String, String, String), String> {
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|v| v.get("name")).and_then(Value::as_str))
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.chars().count() <= 160 && !n.contains(['\r', '\n', '\0']))
        .ok_or_else(|| "Enter a regular-expression name of up to 160 characters.".to_string())?
        .to_string();
    let pattern = body
        .get("pattern")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|v| v.get("pattern")).and_then(Value::as_str))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "Enter a regular expression.".to_string())?
        .to_string();
    crate::custom_formats::validate_pattern(&pattern)
        .map_err(|e| format!("Invalid regular expression: {e}"))?;
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|v| v.get("description")).and_then(Value::as_str))
        .map(|text| text.trim().chars().take(500).collect::<String>())
        .unwrap_or_default();
    Ok((name, pattern, description))
}

pub fn create_regex(conn: &Connection, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let (name, pattern, description) = clean_regex_input(body, None)?;
    conn.execute(
        "INSERT INTO regular_expression(database,name,pattern,description,source,revision,schema_version,user_owned,created,updated) VALUES('local',?,?,?,'local','',?,1,?,?)",
        params![name, pattern, description, SCHEMA_VERSION, now_epoch(), now_epoch()],
    )
    .map_err(|e| {
        if e.to_string().contains("UNIQUE") {
            "A regular expression with this name already exists.".to_string()
        } else {
            e.to_string()
        }
    })?;
    let id = conn.last_insert_rowid();
    let _ = crate::profilarr_lifecycle::record_history(
        conn, "regular_expression", id, &name, "created", "pattern", "", &pattern, None, json!({}),
    );
    conn.query_row(&format!("{REGEX_SELECT} WHERE r.id=?"), [id], regex_row)
        .map_err(internal)
}

pub fn update_regex(conn: &Connection, id: i64, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let existing = conn
        .query_row(&format!("{REGEX_SELECT} WHERE r.id=?"), [id], regex_row)
        .optional()
        .map_err(internal)?
        .ok_or_else(|| "Regular expression not found.".to_string())?;
    let old_name = existing["name"].as_str().unwrap_or("").to_string();
    let old_pattern = existing["pattern"].as_str().unwrap_or("").to_string();
    let (name, pattern, description) = clean_regex_input(body, Some(&existing))?;
    conn.execute(
        "UPDATE regular_expression SET name=?,pattern=?,description=?,user_owned=1,updated=? WHERE id=?",
        params![name, pattern, description, now_epoch(), id],
    )
    .map_err(internal)?;
    if pattern != old_pattern {
        crate::profilarr_lifecycle::propagate_regex_update(conn, id, &old_pattern, &pattern)?;
    }
    let _ = crate::profilarr_lifecycle::record_history(
        conn, "regular_expression", id, &name, "updated", "pattern", &old_pattern, &pattern, None, json!({}),
    );
    if name != old_name {
        let _ = crate::profilarr_lifecycle::record_history(
            conn, "regular_expression", id, &name, "renamed", "name", &old_name, &name, None, json!({}),
        );
    }
    conn.query_row(&format!("{REGEX_SELECT} WHERE r.id=?"), [id], regex_row)
        .map_err(internal)
}

pub fn delete_regex(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let existing = conn
        .query_row(&format!("{REGEX_SELECT} WHERE r.id=?"), [id], regex_row)
        .optional()
        .map_err(internal)?;
    let changed = conn
        .execute("DELETE FROM regular_expression WHERE id=?", [id])
        .map_err(internal)?;
    if changed == 0 {
        return Err("Regular expression not found.".to_string());
    }
    if let Some(existing) = existing {
        let _ = crate::profilarr_lifecycle::record_history(
            conn,
            "regular_expression",
            id,
            existing["name"].as_str().unwrap_or(""),
            "deleted",
            "pattern",
            existing["pattern"].as_str().unwrap_or(""),
            "",
            None,
            json!({}),
        );
    }
    Ok(())
}

pub fn validate_regex(pattern: &str) -> Value {
    match crate::custom_formats::validate_pattern(pattern) {
        Ok(()) => json!({"pattern": pattern, "valid": true, "error": Value::Null}),
        Err(error) => json!({"pattern": pattern, "valid": false, "error": error}),
    }
}

// ---------------------------------------------------------------------------
// Custom formats: typed condition model, listing and tester
// ---------------------------------------------------------------------------

fn conditions_json(conn: &Connection, specifications: &Value) -> Result<Vec<Value>, String> {
    let specs = specifications.as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for (index, spec) in specs.iter().enumerate() {
        let implementation = spec.get("implementation").and_then(Value::as_str).unwrap_or("");
        let kind = crate::custom_formats::condition_type(implementation);
        let fields = spec.get("fields").cloned().unwrap_or(json!({}));
        let name = spec
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Condition {}", index + 1));
        let mut args = Map::new();
        match kind {
            "release_title" | "release_group" | "edition" => {
                args.insert("pattern".into(), fields.get("value").cloned().unwrap_or(Value::Null));
            }
            "size" | "year" => {
                args.insert("min".into(), fields.get("min").cloned().unwrap_or(json!(0)));
                args.insert("max".into(), fields.get("max").cloned().unwrap_or(json!(0)));
            }
            "language" => {
                args.insert("language".into(), fields.get("value").cloned().unwrap_or(Value::Null));
                args.insert("except".into(), fields.get("exceptLanguage").cloned().unwrap_or(json!(false)));
            }
            _ => {
                args.insert("value".into(), fields.get("value").cloned().unwrap_or(Value::Null));
            }
        }
        let regex_id: Option<i64> = conn
            .query_row(
                "SELECT regex_id FROM custom_format_condition WHERE format_id=? AND position=?",
                params![spec.get("_format_id").and_then(Value::as_i64).unwrap_or(0), index as i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(internal)?
            .flatten();
        out.push(json!({
            "name": name,
            "type": kind,
            "implementation": implementation,
            "negate": spec.get("negate") == Some(&Value::Bool(true)),
            "required": spec.get("required") == Some(&Value::Bool(true)),
            "args": Value::Object(args),
            "regexId": regex_id
        }));
    }
    Ok(out)
}

pub fn format_detail(conn: &Connection, format: &Value) -> Value {
    let specs = format.get("specifications").cloned().unwrap_or_else(|| json!([]));
    let conditions = conditions_json(conn, &specs).unwrap_or_default();
    let mut value = format.clone();
    if let Some(object) = value.as_object_mut() {
        object.insert("conditions".into(), Value::Array(conditions));
    }
    value
}

pub fn list_formats(conn: &Connection, query: Option<&str>, source: Option<&str>, limit: i64) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let limit = limit.clamp(1, 1000);
    let q = query.unwrap_or("").trim();
    let mut rows: Vec<Value> = Vec::new();
    let like = format!("%{q}%");
    // An exact name match always ranks first: callers asking for one format
    // by its full name must not lose it to a longer name that merely contains
    // the query (for example "FR HD Bluray Tier 01" before "HD Bluray Tier 01").
    let mut stmt = conn
        .prepare(
            "SELECT id FROM custom_format WHERE (?='' OR name LIKE ? OR external_id LIKE ?) AND (?='' OR source=?) ORDER BY CASE WHEN name = ? COLLATE NOCASE THEN 0 ELSE 1 END, name COLLATE NOCASE, application LIMIT ?",
        )
        .map_err(internal)?;
    let source_filter = source.unwrap_or("");
    let ids: Vec<i64> = stmt
        .query_map(params![q, like, like, source_filter, source_filter, q, limit], |row| row.get(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    for id in ids {
        let format = crate::custom_formats::store_get(conn, id)?;
        rows.push(format_detail(conn, &format));
    }
    Ok(rows)
}

pub fn get_format(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    let format = crate::custom_formats::store_get(conn, id)?;
    Ok(format_detail(conn, &format))
}

fn typed_conditions_to_specs(conn: &Connection, conditions: &Value) -> Result<Vec<Value>, String> {
    let list = conditions
        .as_array()
        .filter(|items| !items.is_empty() && items.len() <= 256)
        .ok_or_else(|| "A custom format needs between 1 and 256 conditions.".to_string())?;
    let mut out = Vec::new();
    for condition in list {
        let kind = condition
            .get("type")
            .or_else(|| condition.get("implementation"))
            .and_then(Value::as_str)
            .ok_or_else(|| "Choose a condition type.".to_string())?;
        let negate = condition.get("negate").and_then(Value::as_bool).unwrap_or(false);
        let required = condition.get("required").and_then(Value::as_bool).unwrap_or(false);
        let implementation = match kind {
            "release_title" | "ReleaseTitleSpecification" => "ReleaseTitleSpecification",
            "release_group" | "ReleaseGroupSpecification" => "ReleaseGroupSpecification",
            "edition" | "EditionSpecification" => "EditionSpecification",
            "source" | "SourceSpecification" => "SourceSpecification",
            "resolution" | "ResolutionSpecification" => "ResolutionSpecification",
            "indexer_flag" | "IndexerFlagSpecification" => "IndexerFlagSpecification",
            "quality_modifier" | "QualityModifierSpecification" => "QualityModifierSpecification",
            "release_type" | "ReleaseTypeSpecification" => "ReleaseTypeSpecification",
            "size" | "SizeSpecification" => "SizeSpecification",
            "language" | "LanguageSpecification" => "LanguageSpecification",
            "year" | "YearSpecification" => "YearSpecification",
            other => return Err(format!("Unsupported condition type: {other}")),
        };
        let args = condition.get("args").cloned().unwrap_or_else(|| json!({}));
        let mut fields = Map::new();
        match implementation {
            "ReleaseTitleSpecification" | "ReleaseGroupSpecification" | "EditionSpecification" => {
                let pattern = args
                    .get("pattern")
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .or_else(|| condition.get("pattern").and_then(Value::as_str).map(str::to_string));
                let regex_id = condition.get("regexId").and_then(Value::as_i64);
                let pattern = match (pattern, regex_id) {
                    (Some(p), _) if !p.trim().is_empty() => p,
                    (_, Some(rid)) => conn
                        .query_row("SELECT pattern FROM regular_expression WHERE id=?", [rid], |row| row.get(0))
                        .optional()
                        .map_err(internal)?
                        .ok_or_else(|| "Choose an existing regular expression.".to_string())?,
                    _ => return Err("A pattern condition needs a regular expression.".to_string()),
                };
                fields.insert("value".into(), json!(pattern));
            }
            "SizeSpecification" | "YearSpecification" => {
                fields.insert("min".into(), args.get("min").cloned().unwrap_or(json!(0)));
                fields.insert("max".into(), args.get("max").cloned().unwrap_or(json!(0)));
            }
            "LanguageSpecification" => {
                fields.insert("value".into(), args.get("language").cloned().unwrap_or(json!(0)));
                if args.get("except") == Some(&Value::Bool(true)) {
                    fields.insert("exceptLanguage".into(), json!(true));
                }
            }
            _ => {
                fields.insert("value".into(), args.get("value").cloned().unwrap_or(json!(0)));
            }
        }
        out.push(json!({
            "name": condition.get("name").and_then(Value::as_str).unwrap_or(implementation),
            "implementation": implementation,
            "negate": negate,
            "required": required,
            "fields": Value::Object(fields)
        }));
    }
    Ok(out)
}

pub fn save_format(conn: &Connection, id: Option<i64>, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let mut payload = body.clone();
    if let Some(conditions) = body.get("conditions") {
        let specs = typed_conditions_to_specs(conn, conditions)?;
        payload["specifications"] = Value::Array(specs);
    }
    let previous = match id {
        Some(id) => crate::custom_formats::store_get(conn, id).ok(),
        None => None,
    };
    let saved = match id {
        Some(id) => crate::custom_formats::store_update(conn, id, &payload)?,
        None => crate::custom_formats::store_create(conn, &payload)?,
    };
    let format_id = saved["id"].as_i64().unwrap_or(0);
    sync_conditions(conn, format_id, &saved["specifications"])?;
    let _ = crate::profilarr_lifecycle::record_history(
        conn,
        "custom_format",
        format_id,
        saved["name"].as_str().unwrap_or(""),
        if id.is_some() { "updated" } else { "created" },
        "specifications",
        &previous
            .as_ref()
            .and_then(|value| value.get("specifications"))
            .map(Value::to_string)
            .unwrap_or_default(),
        &saved["specifications"].to_string(),
        None,
        json!({}),
    );
    let _ = id;
    Ok(format_detail(conn, &saved))
}

pub fn delete_format(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let previous = crate::custom_formats::store_get(conn, id).ok();
    crate::custom_formats::store_delete(conn, id)?;
    if let Some(previous) = previous {
        let _ = crate::profilarr_lifecycle::record_history(
            conn,
            "custom_format",
            id,
            previous["name"].as_str().unwrap_or(""),
            "deleted",
            "specifications",
            &previous
                .get("specifications")
                .map(Value::to_string)
                .unwrap_or_default(),
            "",
            None,
            json!({}),
        );
    }
    Ok(())
}

pub fn test_format_by_id(
    conn: &Connection,
    format_id: Option<i64>,
    application: Option<&str>,
    release_title: &str,
) -> Result<Value, String> {
    ensure(conn)?;
    let format = match format_id {
        Some(id) => crate::custom_formats::store_get(conn, id)?,
        None => return Err("Choose a custom format to test.".to_string()),
    };
    let release_title = release_title.trim();
    if release_title.is_empty() || release_title.chars().count() > 400 {
        return Err("Enter a release name of 1–400 characters.".to_string());
    }
    let app = application
        .filter(|a| matches!(*a, "radarr" | "sonarr"))
        .or_else(|| format.get("application").and_then(Value::as_str))
        .unwrap_or("radarr");
    let release = json!({"title": release_title, "indexerFlags": 0, "size": 0});
    let item = json!({"title": release_title, "kind": if app == "radarr" { "movie" } else { "tv" }, "language": "en"});
    let mut result = crate::custom_formats::test_format(&format, &release, &item, app, 0.5)?;
    if let Some(object) = result.as_object_mut() {
        object.insert("formatId".into(), format["id"].clone());
        object.insert("description".into(), format.get("description").cloned().unwrap_or(json!("")));
    }
    Ok(result)
}

// ---------------------------------------------------------------------------
// Profiles: list, detail, create, edit, delete, scoring simulation
// ---------------------------------------------------------------------------

const PROFILE_SELECT: &str = "SELECT g.id,g.database,g.external_id,g.application,g.name,g.description,g.definition,g.trash_score_set,g.cutoff,g.cutoff_format_score,g.min_format_score,g.min_upgrade_format_score,g.upgrade_allowed,g.language,g.profile_group,g.revision,g.schema_version,g.user_owned,g.stale,g.quality_profile_id,g.created,g.updated,q.name,q.description FROM guide_profile g LEFT JOIN quality_profile q ON q.id=g.quality_profile_id";

fn profile_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let definition: String = row.get(6)?;
    let def: Value = serde_json::from_str(&definition).unwrap_or(json!({}));
    let formats = def.get("formats").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "database": row.get::<_, String>(1)?,
        "externalId": row.get::<_, String>(2)?,
        "application": row.get::<_, String>(3)?,
        "name": row.get::<_, String>(4)?,
        "description": row.get::<_, String>(5)?,
        "scoreSet": row.get::<_, String>(7)?,
        "cutoff": row.get::<_, String>(8)?,
        "cutoffFormatScore": row.get::<_, i64>(9)?,
        "minFormatScore": row.get::<_, i64>(10)?,
        "minUpgradeFormatScore": row.get::<_, i64>(11)?,
        "upgradeAllowed": row.get::<_, i64>(12)? != 0,
        "language": row.get::<_, String>(13)?,
        "profileGroup": row.get::<_, Option<i64>>(14)?,
        "revision": row.get::<_, String>(15)?,
        "schemaVersion": row.get::<_, String>(16)?,
        "userOwned": row.get::<_, i64>(17)? != 0,
        "stale": row.get::<_, i64>(18)? != 0,
        "qualityProfileId": row.get::<_, Option<i64>>(19)?,
        "created": row.get::<_, f64>(20)?,
        "updated": row.get::<_, f64>(21)?,
        "qualityName": row.get::<_, Option<String>>(22)?,
        "qualityDescription": row.get::<_, Option<String>>(23)?,
        "formatCount": formats.len(),
        "formatNames": formats.iter().filter_map(|f| f.get("name").and_then(Value::as_str)).take(6).collect::<Vec<_>>(),
        "source": if row.get::<_, String>(1)? == "local" { "local" } else { SOURCE }
    }))
}

pub fn list_profiles(conn: &Connection, application: Option<&str>) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let app = application.unwrap_or("");
    let mut stmt = conn
        .prepare(&format!("{PROFILE_SELECT} WHERE (?='' OR g.application=?) ORDER BY g.application, g.name COLLATE NOCASE"))
        .map_err(internal)?;
    let rows = stmt
        .query_map(params![app, app], profile_row)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    let mut out = Vec::new();
    for mut row in rows {
        let qid = row.get("qualityProfileId").and_then(Value::as_i64);
        let is_default: bool = match qid {
            Some(qid) => conn
                .query_row("SELECT 1 FROM profile_default WHERE profile_id=?", [qid], |_| Ok(()))
                .optional()
                .map_err(internal)?
                .is_some(),
            None => false,
        };
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM guide_pending_change WHERE entity_type='profile' AND local_id=? AND status='pending'",
                [row["id"].as_i64().unwrap_or(0)],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if let Some(object) = row.as_object_mut() {
            object.insert("isDefault".into(), json!(is_default));
            object.insert("pendingChanges".into(), json!(pending));
        }
        out.push(row);
    }
    Ok(out)
}

pub fn get_profile(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    let mut profile = conn
        .query_row(&format!("{PROFILE_SELECT} WHERE g.id=?"), [id], profile_row)
        .optional()
        .map_err(internal)?
        .ok_or_else(|| "Quality profile not found.".to_string())?;
    let definition: Value = conn
        .query_row("SELECT definition FROM guide_profile WHERE id=?", [id], |row| {
            let text: String = row.get(0)?;
            Ok(serde_json::from_str::<Value>(&text).unwrap_or(json!({})))
        })
        .map_err(internal)?;
    let items = definition
        .pointer("/profile/items")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let formats = definition
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|format| {
            let specs = format.get("specifications").cloned().unwrap_or(json!([]));
            let conditions = conditions_json(conn, &specs).unwrap_or_default();
            json!({
                "name": format.get("name").cloned().unwrap_or(Value::Null),
                "score": format.get("score").cloned().unwrap_or(json!(0)),
                "scoreSet": format.get("scoreSet").cloned().unwrap_or(Value::Null),
                "guideScore": format.get("guideScore").cloned().unwrap_or(Value::Null),
                "conditions": conditions,
                "conditionCount": conditions.len()
            })
        })
        .collect::<Vec<_>>();
    if let Some(object) = profile.as_object_mut() {
        object.insert("items".into(), items);
        object.insert("formats".into(), Value::Array(formats));
        object.insert("definition".into(), definition);
        let pending: Vec<Value> = {
            let mut stmt = conn
                .prepare("SELECT id,entity_type,entity_name,field,old_value,new_value,revision,created FROM guide_pending_change WHERE status='pending' AND ((entity_type='profile' AND local_id=?) OR entity_type IN ('custom_format','regular_expression','quality_definition')) ORDER BY id DESC LIMIT 50")
                .map_err(internal)?;
            stmt.query_map([id], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "entityType": row.get::<_, String>(1)?,
                    "entityName": row.get::<_, String>(2)?,
                    "field": row.get::<_, String>(3)?,
                    "revision": row.get::<_, String>(6)?,
                    "created": row.get::<_, f64>(7)?
                }))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
        };
        object.insert("pendingChanges".into(), Value::Array(pending));
    }
    Ok(profile)
}

fn clean_profile_payload(body: &Value) -> Result<Value, String> {
    let Some(object) = body.as_object() else {
        return Err("Check the profile fields.".to_string());
    };
    if object.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name" | "description" | "cutoff" | "minFormatScore" | "cutoffFormatScore"
                | "minUpgradeFormatScore" | "upgradeAllowed" | "items" | "formats" | "language"
        )
    }) {
        return Err("Check the profile fields.".to_string());
    }
    Ok(body.clone())
}

/// Update a Profilarr profile (guide or local). Marks it user-owned so an
/// upstream pull proposes changes instead of overwriting local tweaks.
pub fn update_profile(conn: &Connection, id: i64, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let body = clean_profile_payload(body)?;
    let current = conn
        .query_row(
            "SELECT name,description,definition,application,quality_profile_id,user_owned FROM guide_profile WHERE id=?",
            [id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()
        .map_err(internal)?
        .ok_or_else(|| "Quality profile not found.".to_string())?;
    let (old_name, old_description, old_definition, application, quality_id, _) = current;
    let mut definition: Value = serde_json::from_str(&old_definition).unwrap_or(json!({}));
    let new_name = match body.get("name") {
        Some(Value::String(value)) => {
            let value = value.trim().to_string();
            if value.is_empty() || value.chars().count() > 80 {
                return Err("Use a profile name of 1–80 characters.".to_string());
            }
            value
        }
        Some(_) => return Err("Use a profile name of 1–80 characters.".to_string()),
        None => old_name.clone(),
    };
    let new_description = match body.get("description") {
        Some(Value::String(value)) => value.trim().chars().take(500).collect::<String>(),
        Some(_) => return Err("Use a description up to 500 characters.".to_string()),
        None => old_description.clone(),
    };
    let score = |key: &str, fallback: i64| -> Result<i64, String> {
        match body.get(key) {
            None | Some(Value::Null) => Ok(fallback),
            Some(value) => value
                .as_i64()
                .filter(|n| (-1_000_000..=1_000_000).contains(n))
                .ok_or_else(|| "Use custom format scores between -1,000,000 and 1,000,000.".to_string()),
        }
    };
    let min_score = score("minFormatScore", definition.pointer("/profile/minFormatScore").and_then(Value::as_i64).unwrap_or(0))?;
    let cutoff_score = score("cutoffFormatScore", definition.pointer("/profile/cutoffFormatScore").and_then(Value::as_i64).unwrap_or(0))?;
    let min_upgrade = score("minUpgradeFormatScore", definition.pointer("/profile/minUpgradeFormatScore").and_then(Value::as_i64).unwrap_or(0))?;
    let upgrade_allowed = body
        .get("upgradeAllowed")
        .and_then(Value::as_bool)
        .or_else(|| definition.pointer("/profile/upgradeAllowed").and_then(Value::as_bool))
        .unwrap_or(true);
    let language = body
        .get("language")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| definition.pointer("/profile/language").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default();
    let mut items = definition
        .pointer("/profile/items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(rows) = body.get("items") {
        let rows = rows
            .as_array()
            .filter(|rows| !rows.is_empty() && rows.len() <= 80)
            .ok_or_else(|| "Choose between 1 and 80 quality tiers.".to_string())?;
        let existing_tiers = items.clone();
        let mut seen: HashSet<String> = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let name = row
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|n| !n.is_empty() && n.chars().count() <= 100)
                .ok_or_else(|| "Each quality tier needs a name.".to_string())?
                .to_string();
            if !seen.insert(name.to_lowercase()) {
                return Err("Use each quality tier once.".to_string());
            }
            let mut tier = Map::new();
            tier.insert("name".into(), json!(name));
            tier.insert(
                "allowed".into(),
                json!(row.get("allowed").and_then(Value::as_bool).unwrap_or(false)),
            );
            // Preserve a tier's member qualities (e.g. "WEB 1080p" contains
            // WEBRip-1080p + WEBDL-1080p) when the editor only changes flags.
            let members: Vec<String> = match row.get("items").and_then(Value::as_array) {
                Some(group) => group.iter().filter_map(Value::as_str).map(str::to_string).collect(),
                None => existing_tiers
                    .iter()
                    .find(|t| t.get("name").and_then(Value::as_str) == Some(name.as_str()))
                    .and_then(|t| t.get("items").and_then(Value::as_array))
                    .map(|group| group.iter().filter_map(Value::as_str).map(str::to_string).collect())
                    .unwrap_or_default(),
            };
            if !members.is_empty() {
                tier.insert("items".into(), json!(members));
            }
            out.push(Value::Object(tier));
        }
        items = out;
    }
    if items.is_empty() {
        return Err("A profile needs at least one quality tier.".to_string());
    }
    let allowed_names: Vec<String> = items
        .iter()
        .filter(|tier| tier.get("allowed").and_then(Value::as_bool) == Some(true))
        .filter_map(|tier| tier.get("name").and_then(Value::as_str).map(str::to_string))
        .collect();
    if allowed_names.is_empty() {
        return Err("Allow at least one quality tier.".to_string());
    }
    let cutoff = match body.get("cutoff") {
        Some(Value::String(value)) => value.clone(),
        None | Some(Value::Null) => definition
            .pointer("/profile/cutoff")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| allowed_names[0].clone()),
        Some(_) => return Err("Choose a cutoff quality that is allowed.".to_string()),
    };
    if !allowed_names.iter().any(|name| name == &cutoff) {
        return Err("Choose a cutoff quality that is allowed.".to_string());
    }
    let mut formats = definition
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if let Some(updates) = body.get("formats") {
        let updates = updates
            .as_array()
            .ok_or_else(|| "Check the custom format scores.".to_string())?;
        for update in updates {
            let Some(name) = update.get("name").and_then(Value::as_str) else {
                return Err("Check the custom format scores.".to_string());
            };
            let value = update
                .get("score")
                .and_then(Value::as_i64)
                .filter(|n| (-1_000_000..=1_000_000).contains(n))
                .ok_or_else(|| "Use custom format scores between -1,000,000 and 1,000,000.".to_string())?;
            let Some(found) = formats
                .iter_mut()
                .find(|format| format.get("name").and_then(Value::as_str) == Some(name))
            else {
                return Err(format!("Unknown custom format: {name}"));
            };
            if let Some(object) = found.as_object_mut() {
                object.insert("score".into(), json!(value));
            }
        }
    }
    {
        let profile_obj = definition
            .as_object_mut()
            .ok_or_else(|| "Check the profile definition.".to_string())?
            .entry("profile".to_string())
            .or_insert_with(|| json!({}));
        if let Some(obj) = profile_obj.as_object_mut() {
            obj.insert("items".into(), Value::Array(items));
            obj.insert("cutoff".into(), json!(cutoff));
            obj.insert("upgradeAllowed".into(), json!(upgrade_allowed));
            obj.insert("minFormatScore".into(), json!(min_score));
            obj.insert("cutoffFormatScore".into(), json!(cutoff_score));
            obj.insert("minUpgradeFormatScore".into(), json!(min_upgrade));
            if !language.is_empty() {
                obj.insert("language".into(), json!(language));
            }
        }
        let object = definition.as_object_mut().unwrap();
        object.insert("formats".into(), Value::Array(formats));
        object.insert("acquisitionReady".into(), json!(true));
        object.insert("implementationStatus".into(), json!("custom-formats-v1"));
        if object.get("source").is_none() {
            object.insert("source".into(), json!("stories-on-hand:profile-editor"));
        }
    }
    crate::custom_formats::validate_formats(
        definition.get("formats").unwrap_or(&json!([])),
        application.as_str(),
    )?;
    let now = now_epoch();
    let changed = conn
        .execute(
            "UPDATE guide_profile SET name=?,description=?,definition=?,cutoff=?,cutoff_format_score=?,min_format_score=?,min_upgrade_format_score=?,upgrade_allowed=?,language=?,user_owned=1,updated=? WHERE id=?",
            params![
                new_name, new_description, definition.to_string(), cutoff,
                cutoff_score, min_score, min_upgrade, if upgrade_allowed { 1 } else { 0 },
                language, now, id
            ],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                "Another profile already uses this name.".to_string()
            } else {
                e.to_string()
            }
        })?;
    if changed == 0 {
        return Err("Quality profile not found.".to_string());
    }
    if let Some(qid) = quality_id {
        conn.execute(
            "UPDATE quality_profile SET name=?,description=?,definition=? WHERE id=?",
            params![new_name, new_description, definition.to_string(), qid],
        )
        .map_err(internal)?;
    }
    let saved = get_profile(conn, id)?;
    let _ = crate::profilarr_lifecycle::record_history(
        conn, "profile", id, &new_name, "updated", "definition",
        &old_definition, &definition.to_string(), None, json!({}),
    );
    Ok(saved)
}

pub fn create_profile(conn: &Connection, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = body
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty() && n.chars().count() <= 80)
        .ok_or_else(|| "Use a profile name of 1–80 characters.".to_string())?
        .to_string();
    let application = body
        .get("application")
        .and_then(Value::as_str)
        .filter(|a| matches!(*a, "radarr" | "sonarr"))
        .ok_or_else(|| "Choose movies or TV & anime for this profile.".to_string())?
        .to_string();
    let description = body
        .get("description")
        .and_then(Value::as_str)
        .map(|text| text.trim().chars().take(500).collect::<String>())
        .unwrap_or_else(|| "Local Profilarr profile.".to_string());
    let mut definition = match body.get("fromProfileId").and_then(Value::as_i64) {
        Some(source_id) => {
            let source_definition: String = conn
                .query_row(
                    "SELECT definition FROM guide_profile WHERE id=?",
                    [source_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(internal)?
                .ok_or_else(|| "Choose a profile to duplicate.".to_string())?;
            serde_json::from_str::<Value>(&source_definition).unwrap_or(json!({}))
        }
        None => {
            let tiers: Vec<&str> = if application == "radarr" {
                vec![
                    "Remux-2160p", "Bluray-2160p", "WEBDL-2160p", "Remux-1080p",
                    "Bluray-1080p", "WEBDL-1080p", "HDTV-1080p", "Bluray-720p",
                    "WEBDL-720p", "HDTV-720p", "SDTV", "DVD",
                ]
            } else {
                vec![
                    "Bluray-2160p Remux", "Bluray-2160p", "WEBDL-2160p", "HDTV-2160p",
                    "Bluray-1080p Remux", "Bluray-1080p", "WEBDL-1080p", "HDTV-1080p",
                    "Bluray-720p", "WEBDL-720p", "HDTV-720p", "SDTV", "DVD",
                ]
            };
            let items: Vec<Value> = tiers
                .iter()
                .enumerate()
                .map(|(index, tier)| json!({"name": tier, "allowed": index < 8}))
                .collect();
            json!({
                "source": "stories-on-hand:profile-editor",
                "application": application,
                "profile": {
                    "items": items,
                    "cutoff": tiers[0],
                    "upgradeAllowed": false,
                    "minFormatScore": 0,
                    "cutoffFormatScore": 0,
                    "minUpgradeFormatScore": 0
                },
                "formats": [],
                "maxSizeGB": if application == "radarr" { 20 } else { 3 },
                "acquisitionReady": true,
                "implementationStatus": "custom-formats-v1"
            })
        }
    };
    definition["source"] = json!("stories-on-hand:profile-editor");
    definition["application"] = json!(application);
    definition["acquisitionReady"] = json!(true);
    definition["implementationStatus"] = json!("custom-formats-v1");
    if definition.get("maxSizeGB").is_none() {
        definition["maxSizeGB"] = json!(if application == "radarr" { 20 } else { 3 });
    }
    let media_types = if application == "radarr" { json!(["movie"]) } else { json!(["tv", "anime"]) };
    let now = now_epoch();
    let source_key = format!("local:{}:{}", slugify(&name), conn.last_insert_rowid());
    let slug_collision: Option<i64> = conn
        .query_row(
            "SELECT id FROM guide_profile WHERE database='local' AND application=? AND name=? COLLATE NOCASE",
            params![application, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    if slug_collision.is_some() {
        return Err("A local profile with this name already exists.".to_string());
    }
    conn.execute(
        "INSERT INTO guide_profile(database,external_id,application,name,description,definition,revision,schema_version,user_owned,stale,created,updated) VALUES('local','',?,?,?,?,'',?,1,0,?,?)",
        params![application, name, description, definition.to_string(), SCHEMA_VERSION, now, now],
    )
    .map_err(internal)?;
    let guide_id = conn.last_insert_rowid();
    let key = format!("local:{}:{}", slugify(&name), guide_id);
    conn.execute(
        "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?)",
        params![key, name, description, media_types.to_string(), definition.to_string()],
    )
    .map_err(internal)?;
    let quality_id = conn.last_insert_rowid();
    conn.execute(
        "UPDATE guide_profile SET quality_profile_id=? WHERE id=?",
        params![quality_id, guide_id],
    )
    .map_err(internal)?;
    let _ = source_key;
    let saved = get_profile(conn, guide_id)?;
    let _ = crate::profilarr_lifecycle::record_history(
        conn, "profile", guide_id, &name, "created", "definition",
        "", &definition.to_string(), None, json!({}),
    );
    Ok(saved)
}

pub fn delete_profile(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let row: Option<(Option<i64>, String)> = conn
        .query_row(
            "SELECT quality_profile_id,name FROM guide_profile WHERE id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((quality_id, name)) = row else {
        return Err("Quality profile not found.".to_string());
    };
    if let Some(qid) = quality_id {
        let in_use: bool = conn
            .query_row("SELECT 1 FROM profile_default WHERE profile_id=?", [qid], |_| Ok(()))
            .optional()
            .map_err(internal)?
            .is_some();
        if in_use {
            return Err(format!(
                "\"{name}\" is assigned as a default profile. Choose another default first."
            ));
        }
        let folder_use: bool = conn
            .query_row("SELECT 1 FROM library_folder WHERE profile_id=?", [qid], |_| Ok(()))
            .optional()
            .map_err(internal)?
            .is_some();
        if folder_use {
            return Err(format!(
                "\"{name}\" is assigned to a library folder. Change the folder first."
            ));
        }
    }
    conn.execute("DELETE FROM guide_pending_change WHERE entity_type='profile' AND local_id=?", [id])
        .map_err(internal)?;
    conn.execute(
        "DELETE FROM imported_entity_link WHERE database=? AND local_table='guide_profile' AND local_id=?",
        params![DATABASE, id],
    )
    .map_err(internal)?;
    conn.execute("DELETE FROM guide_profile WHERE id=?", [id]).map_err(internal)?;
    if let Some(qid) = quality_id {
        conn.execute(
            "DELETE FROM quality_profile WHERE id=? AND source_key LIKE 'profilarr:%' OR id=? AND source_key LIKE 'local:%'",
            params![qid, qid],
        )
        .map_err(internal)?;
    }
    let _ = crate::profilarr_lifecycle::record_history(
        conn, "profile", id, &name, "deleted", "", "", "", None, json!({}),
    );
    Ok(())
}

/// Wall-clock budget for one native profile simulation. Large imported
/// TRaSH profiles (notably the German and anime score sets) need more than
/// the 0.5s acquisition default; 5s keeps the route bounded while covering
/// every packaged profile with release-build headroom.
pub const SIMULATE_BUDGET_SECONDS: f64 = 5.0;

/// Score a release against a profile with per-format detail.
pub fn simulate(conn: &Connection, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let profile_id = body
        .get("profileId")
        .and_then(Value::as_i64)
        .or_else(|| body.get("qualityProfileId").and_then(Value::as_i64))
        .ok_or_else(|| "Choose a quality profile to simulate.".to_string())?;
    let (profile_name, definition_text, media_types): (String, String, String) = {
        let by_guide: Option<(String, String, String)> = conn
            .query_row(
                "SELECT g.name,q.definition,q.media_types FROM guide_profile g JOIN quality_profile q ON q.id=g.quality_profile_id WHERE g.id=?",
                [profile_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        match by_guide {
            Some(row) => row,
            None => conn
                .query_row(
                    "SELECT name,definition,media_types FROM quality_profile WHERE id=?",
                    [profile_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(internal)?
                .ok_or_else(|| "Quality profile not found.".to_string())?,
        }
    };
    let definition: Value = serde_json::from_str(&definition_text).unwrap_or(json!({}));
    let application = definition
        .get("application")
        .and_then(Value::as_str)
        .unwrap_or_else(|| if media_types.contains("movie") { "radarr" } else { "sonarr" })
        .to_string();

    // Release input: either a pasted title or a stored library release id.
    let (release_title, size_bytes, indexer_flags, catalog_title, kind) = if let Some(release_id) =
        body.get("releaseId").and_then(Value::as_i64)
    {
        let row: Option<(String, Option<String>, Option<String>)> = conn
            .query_row(
                "SELECT ar.payload,c.title,c.kind FROM acquisition_release ar LEFT JOIN acquisition_job aj ON aj.id=ar.job_id LEFT JOIN catalog c ON c.id=aj.catalog_id WHERE ar.id=?",
                [release_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((payload_text, catalog_title, kind)) = row else {
            return Err("Release not found in the library.".to_string());
        };
        let payload: Value = serde_json::from_str(&payload_text).unwrap_or(json!({}));
        let title = payload
            .get("title")
            .or_else(|| payload.get("releaseTitle"))
            .or_else(|| payload.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if title.is_empty() {
            return Err("The stored release has no title.".to_string());
        }
        let size = payload
            .get("size")
            .and_then(Value::as_f64)
            .or_else(|| payload.get("size").and_then(Value::as_str).and_then(|v| v.parse().ok()))
            .unwrap_or(0.0);
        let flags = payload.get("indexerFlags").cloned().unwrap_or(json!(0));
        (
            title,
            size,
            flags,
            catalog_title,
            kind.unwrap_or_else(|| if application == "radarr" { "movie".into() } else { "tv".into() }),
        )
    } else {
        let title = body
            .get("release")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|t| !t.is_empty() && t.chars().count() <= 400)
            .ok_or_else(|| "Enter a release name or choose a release from the library.".to_string())?
            .to_string();
        let size_gb = body
            .get("sizeGB")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .unwrap_or(0.0);
        (
            title,
            size_gb * 1024.0 * 1024.0 * 1024.0,
            json!(0),
            None,
            if application == "radarr" { "movie".into() } else { "tv".into() },
        )
    };
    let requested_language = body
        .get("language")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("en")
        .to_string();
    let mut release = json!({
        "title": release_title,
        "size": size_bytes,
        "indexerFlags": indexer_flags,
        "indexer": body.get("indexer").cloned().unwrap_or(Value::Null),
        "protocol": body.get("protocol").cloned().unwrap_or(Value::Null)
    });
    // A pasted release is not backed by a catalog title, so leave the item
    // title empty; otherwise language and edition parsing strips the release's
    // own words as if they were the title. Year parsing already falls back to
    // the release title when the item title is blank.
    let item = json!({
        "title": catalog_title.clone().unwrap_or_default(),
        "kind": kind,
        "language": requested_language
    });
    if body.get("releaseId").and_then(Value::as_i64).is_none() {
        // The simulator receives the release's language from the request. When
        // the pasted title carries no language tag, use that explicit language
        // so LanguageSpecification conditions can score the release instead of
        // aborting the whole profile evaluation as unconfirmed.
        let item_titles = vec![item
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()];
        let (audio, _) = crate::languages::release_languages(&release, &item_titles);
        if audio.is_empty() {
            release["language"] = json!(requested_language);
        }
    }
    let evaluation = crate::custom_formats::evaluate(&definition, &release, &item, SIMULATE_BUDGET_SECONDS)?;
    let formats = definition
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut breakdown: Vec<Value> = Vec::new();
    for format in &formats {
        let score = format.get("score").and_then(Value::as_i64).unwrap_or(0);
        if score == 0 && body.get("includeZero") != Some(&Value::Bool(true)) {
            continue;
        }
        match crate::custom_formats::test_format(format, &release, &item, &application, SIMULATE_BUDGET_SECONDS) {
            Ok(result) => breakdown.push(json!({
                "name": format.get("name").cloned().unwrap_or(Value::Null),
                "score": score,
                "matched": result.get("matched").cloned().unwrap_or(json!(false)),
                "unverified": result.get("unverified").cloned().unwrap_or(json!(false)),
                "conditions": result.get("conditions").cloned().unwrap_or(json!([]))
            })),
            Err(error) => breakdown.push(json!({
                "name": format.get("name").cloned().unwrap_or(Value::Null),
                "score": score,
                "matched": false,
                "error": error
            })),
        }
    }
    let min_score = definition.pointer("/profile/minFormatScore").and_then(Value::as_i64).unwrap_or(0);
    let cutoff_score = definition.pointer("/profile/cutoffFormatScore").and_then(Value::as_i64).unwrap_or(0);
    let min_upgrade = definition.pointer("/profile/minUpgradeFormatScore").and_then(Value::as_i64).unwrap_or(0);
    let upgrade_allowed = definition.pointer("/profile/upgradeAllowed").and_then(Value::as_bool).unwrap_or(false);
    let score = evaluation.get("customFormatScore").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let rank = evaluation.get("qualityRank").and_then(Value::as_i64).unwrap_or(0);
    let meets_minimum = evaluation.get("meetsMinimum").and_then(Value::as_bool).unwrap_or(false);
    let quality_allowed = rank > 0;
    let cutoff_reached = cutoff_score != 0 && score >= cutoff_score;
    let mut decision_reasons: Vec<String> = Vec::new();
    if !quality_allowed {
        decision_reasons.push(format!(
            "Quality {} is not enabled in this profile.",
            evaluation.get("quality").and_then(Value::as_str).unwrap_or("Unknown")
        ));
    }
    if !meets_minimum {
        decision_reasons.push(format!(
            "Custom format score {score} is below the minimum {min_score}."
        ));
    }
    if cutoff_reached {
        decision_reasons.push(format!("Cutoff format score {cutoff_score} reached."));
    }
    let eligible = quality_allowed && meets_minimum;
    Ok(json!({
        "profile": {"id": profile_id, "name": profile_name, "application": application},
        "release": {
            "title": release_title,
            "catalogTitle": catalog_title,
            "size": size_bytes,
            "sizeGB": size_bytes / (1024.0 * 1024.0 * 1024.0)
        },
        "quality": evaluation.get("quality").cloned().unwrap_or(Value::Null),
        "qualityRank": rank,
        "qualityGroup": evaluation.get("qualityGroup").cloned().unwrap_or(Value::Null),
        "qualityAllowed": quality_allowed,
        "customFormatScore": score,
        "minFormatScore": min_score,
        "cutoffFormatScore": cutoff_score,
        "minUpgradeFormatScore": min_upgrade,
        "upgradeAllowed": upgrade_allowed,
        "meetsMinimum": meets_minimum,
        "cutoffReached": cutoff_reached,
        "eligible": eligible,
        "decision": if eligible {
            if cutoff_reached { "Matches profile · cutoff score reached" } else { "Matches profile" }
        } else {
            "Rejected by profile"
        },
        "reasons": decision_reasons,
        "matchedFormats": evaluation.get("customFormats").cloned().unwrap_or(json!([])),
        "formats": breakdown,
        "evaluation": evaluation
    }))
}

/// Recent stored releases from the library for the scoring simulator.
pub fn recent_releases(conn: &Connection, limit: i64) -> Result<Vec<Value>, String> {
    let limit = limit.clamp(1, 100);
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_release'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if !exists {
        return Ok(Vec::new());
    }
    let mut stmt = conn
        .prepare(
            "SELECT ar.id, ar.payload, aj.id, aj.catalog_id, c.title, c.kind \
             FROM acquisition_release ar \
             LEFT JOIN acquisition_job aj ON aj.id=ar.job_id \
             LEFT JOIN catalog c ON c.id=aj.catalog_id \
             WHERE ar.payload LIKE '%\"title\"%' \
             ORDER BY ar.id DESC LIMIT ?",
        )
        .map_err(internal)?;
    let rows = stmt
        .query_map([limit], |row| {
            let payload: String = row.get(1)?;
            Ok((
                row.get::<_, i64>(0)?,
                payload,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, Option<String>>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    let mut out = Vec::new();
    for (id, payload, job_id, catalog_id, catalog_title, kind) in rows {
        let payload: Value = serde_json::from_str(&payload).unwrap_or(json!({}));
        let title = payload
            .get("title")
            .or_else(|| payload.get("releaseTitle"))
            .or_else(|| payload.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if title.is_empty() {
            continue;
        }
        let size = payload.get("size").and_then(Value::as_f64).unwrap_or(0.0);
        out.push(json!({
            "id": id,
            "title": title,
            "jobId": job_id,
            "catalogId": catalog_id,
            "catalogTitle": catalog_title,
            "kind": kind,
            "size": size,
            "sizeGB": size / (1024.0 * 1024.0 * 1024.0)
        }));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Pending upstream changes (guarded deltas / local-tweaks conflict handling)
// ---------------------------------------------------------------------------

pub fn list_changes(conn: &Connection, status_filter: Option<&str>) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let status = status_filter.unwrap_or("pending");
    let mut stmt = conn
        .prepare(
            "SELECT id,run_id,entity_type,local_id,entity_name,field,old_value,new_value,revision,status,created,decided \
             FROM guide_pending_change WHERE (?='' OR status=?) ORDER BY id DESC LIMIT 200",
        )
        .map_err(internal)?;
    let rows = stmt
        .query_map(params![status, status], |row| {
            let entity_type: String = row.get(2)?;
            let field: String = row.get(5)?;
            let old_value: String = row.get(6)?;
            let new_value: String = row.get(7)?;
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "runId": row.get::<_, Option<i64>>(1)?,
                "entityType": entity_type,
                "localId": row.get::<_, i64>(3)?,
                "entityName": row.get::<_, String>(4)?,
                "field": field,
                "oldValue": old_value,
                "newValue": new_value,
                "diff": crate::profilarr_lifecycle::describe_change(&entity_type, &field, &old_value, &new_value),
                "revision": row.get::<_, String>(8)?,
                "status": row.get::<_, String>(9)?,
                "created": row.get::<_, f64>(10)?,
                "decided": row.get::<_, Option<f64>>(11)?
            }))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    Ok(rows)
}

/// Apply or dismiss every pending upstream change (optionally a subset).
pub fn resolve_changes(
    conn: &Connection,
    action: &str,
    ids: Option<&[i64]>,
) -> Result<Value, String> {
    ensure(conn)?;
    if !matches!(action, "apply" | "dismiss") {
        return Err("Choose apply or dismiss.".to_string());
    }
    let pending: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT id FROM guide_pending_change WHERE status='pending' ORDER BY id")
            .map_err(internal)?;
        stmt.query_map([], |row| row.get(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    let targets: Vec<i64> = match ids {
        Some(ids) if !ids.is_empty() => pending
            .into_iter()
            .filter(|id| ids.contains(id))
            .collect(),
        _ => pending,
    };
    let mut resolved = 0i64;
    let mut failed = 0i64;
    for id in &targets {
        match decide_change(conn, *id, action) {
            Ok(_) => resolved += 1,
            Err(_) => failed += 1,
        }
    }
    Ok(json!({
        "ok": true,
        "resolved": resolved,
        "failed": failed,
        "message": format!("{resolved} upstream change(s) {}.", if action == "apply" { "applied" } else { "dismissed" })
    }))
}

pub fn decide_change(conn: &Connection, id: i64, action: &str) -> Result<Value, String> {
    ensure(conn)?;
    let row: Option<(String, i64, String, String, String, String, String)> = conn
        .query_row(
            "SELECT entity_type,local_id,entity_name,field,old_value,new_value,status FROM guide_pending_change WHERE id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((entity_type, local_id, entity_name, field, old_value, new_value, status)) = row else {
        return Err("Pending change not found.".to_string());
    };
    if status != "pending" {
        return Err("This change was already resolved.".to_string());
    }
    if action == "dismiss" {
        conn.execute(
            "UPDATE guide_pending_change SET status='dismissed',decided=? WHERE id=?",
            params![now_epoch(), id],
        )
        .map_err(internal)?;
        let _ = crate::profilarr_lifecycle::record_history(
            conn, &entity_type, local_id, &entity_name, "conflict-dismissed", &field,
            &old_value, &new_value, None, json!({"changeId": id}),
        );
        return Ok(json!({"ok": true, "message": "Upstream change dismissed. Local edit kept."}));
    }
    if action != "apply" {
        return Err("Choose apply or dismiss.".to_string());
    }
    match entity_type.as_str() {
        "regular_expression" => {
            conn.execute(
                "UPDATE regular_expression SET pattern=?,user_owned=0,updated=? WHERE id=?",
                params![new_value, now_epoch(), local_id],
            )
            .map_err(internal)?;
        }
        "custom_format" => {
            let specs: Value = serde_json::from_str(&new_value).unwrap_or(json!([]));
            conn.execute(
                "UPDATE custom_format SET specifications=?,user_owned=0,updated=? WHERE id=?",
                params![specs.to_string(), now_epoch(), local_id],
            )
            .map_err(internal)?;
            sync_conditions(conn, local_id, &specs)?;
            let name: String = conn
                .query_row("SELECT name FROM custom_format WHERE id=?", [local_id], |r| r.get(0))
                .unwrap_or_default();
            let application: String = conn
                .query_row("SELECT application FROM custom_format WHERE id=?", [local_id], |r| r.get(0))
                .unwrap_or_default();
            propagate_format_update(conn, local_id, &name, &application, &specs)?;
        }
        "quality_definition" => {
            let limits: Value = serde_json::from_str(&new_value).unwrap_or(json!({}));
            conn.execute(
                "UPDATE quality_definition SET minimum=?,preferred=?,maximum=?,user_owned=0,updated=? WHERE rowid=?",
                params![
                    limits.get("minimum").and_then(Value::as_f64).unwrap_or(0.0),
                    limits.get("preferred").and_then(Value::as_f64).unwrap_or(0.0),
                    limits.get("maximum").and_then(Value::as_f64).unwrap_or(0.0),
                    now_epoch(),
                    local_id
                ],
            )
            .map_err(internal)?;
        }
        "profile" => {
            let incoming: Value = serde_json::from_str(&new_value).unwrap_or(json!({}));
            let (old_definition, quality_id): (String, Option<i64>) = conn
                .query_row(
                    "SELECT definition,quality_profile_id FROM guide_profile WHERE id=?",
                    [local_id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(internal)?
                .ok_or_else(|| "The profile no longer exists.".to_string())?;
            let old_value: Value = serde_json::from_str(&old_definition).unwrap_or(json!({}));
            let mut merged = incoming.clone();
            if let Some(policy) = old_value.get("videoPolicy") {
                merged["videoPolicy"] = policy.clone();
            }
            let cutoff = merged.pointer("/profile/cutoff").and_then(Value::as_str).unwrap_or("");
            let cutoff_score = merged.pointer("/profile/cutoffFormatScore").and_then(Value::as_i64).unwrap_or(0);
            let min_score = merged.pointer("/profile/minFormatScore").and_then(Value::as_i64).unwrap_or(0);
            let min_upgrade = merged.pointer("/profile/minUpgradeFormatScore").and_then(Value::as_i64).unwrap_or(0);
            let upgrade_allowed = merged.pointer("/profile/upgradeAllowed").and_then(Value::as_bool).unwrap_or(true);
            let revision = merged.get("revision").and_then(Value::as_str).unwrap_or("").to_string();
            conn.execute(
                "UPDATE guide_profile SET definition=?,cutoff=?,cutoff_format_score=?,min_format_score=?,min_upgrade_format_score=?,upgrade_allowed=?,revision=?,user_owned=0,updated=? WHERE id=?",
                params![
                    merged.to_string(), cutoff, cutoff_score, min_score, min_upgrade,
                    if upgrade_allowed { 1 } else { 0 }, revision, now_epoch(), local_id
                ],
            )
            .map_err(internal)?;
            if let Some(qid) = quality_id {
                conn.execute(
                    "UPDATE quality_profile SET definition=? WHERE id=?",
                    params![merged.to_string(), qid],
                )
                .map_err(internal)?;
            }
        }
        other => return Err(format!("Unsupported pending change type: {other}")),
    }
    conn.execute(
        "UPDATE guide_pending_change SET status='applied',decided=? WHERE id=?",
        params![now_epoch(), id],
    )
    .map_err(internal)?;
    let _ = crate::profilarr_lifecycle::record_history(
        conn, &entity_type, local_id, &entity_name, "conflict-applied", &field,
        &old_value, &new_value, None, json!({"changeId": id}),
    );
    Ok(json!({"ok": true, "message": format!("Applied upstream change to {entity_name} ({field}).")}))
}

/// When an imported custom format is edited locally, update the embedded copy
/// in every profile that scores it and mark those profiles user-owned.
pub fn propagate_format_update(
    conn: &Connection,
    _format_id: i64,
    name: &str,
    application: &str,
    specifications: &Value,
) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='guide_profile'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if !exists {
        return Ok(());
    }
    let mut stmt = conn
        .prepare("SELECT id,quality_profile_id,definition FROM guide_profile WHERE application=?")
        .map_err(internal)?;
    let rows = stmt
        .query_map([application], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    for (guide_id, quality_id, text) in rows {
        let mut definition: Value = serde_json::from_str(&text).unwrap_or(json!({}));
        let mut changed = false;
        if let Some(formats) = definition.get_mut("formats").and_then(Value::as_array_mut) {
            for format in formats.iter_mut() {
                if format.get("name").and_then(Value::as_str) == Some(name) {
                    if let Some(object) = format.as_object_mut() {
                        object.insert("specifications".into(), specifications.clone());
                        changed = true;
                    }
                }
            }
        }
        if changed {
            conn.execute(
                "UPDATE guide_profile SET definition=?,user_owned=1,updated=? WHERE id=?",
                params![definition.to_string(), now_epoch(), guide_id],
            )
            .map_err(internal)?;
            if let Some(qid) = quality_id {
                let mut merged = definition.clone();
                let stored: Option<String> = conn
                    .query_row("SELECT definition FROM quality_profile WHERE id=?", [qid], |r| r.get(0))
                    .optional()
                    .map_err(internal)?;
                if let Some(stored) = stored {
                    if let Ok(stored_value) = serde_json::from_str::<Value>(&stored) {
                        if let Some(policy) = stored_value.get("videoPolicy") {
                            merged["videoPolicy"] = policy.clone();
                        }
                    }
                }
                conn.execute(
                    "UPDATE quality_profile SET definition=? WHERE id=?",
                    params![merged.to_string(), qid],
                )
                .map_err(internal)?;
            }
        }
    }
    Ok(())
}

/// Mark the guide profile linked to a quality profile as user-owned, syncing
/// its stored definition after a local edit through the shared editor.
pub fn mark_profile_user_owned(conn: &Connection, quality_profile_id: i64) -> Result<(), String> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='guide_profile'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if !exists {
        return Ok(());
    }
    let text: Option<String> = conn
        .query_row(
            "SELECT definition FROM quality_profile WHERE id=?",
            [quality_profile_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    if let Some(text) = text {
        let definition: Value = serde_json::from_str(&text).unwrap_or(json!({}));
        let cutoff = definition.pointer("/profile/cutoff").and_then(Value::as_str).unwrap_or("");
        let cutoff_score = definition.pointer("/profile/cutoffFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let min_score = definition.pointer("/profile/minFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let min_upgrade = definition.pointer("/profile/minUpgradeFormatScore").and_then(Value::as_i64).unwrap_or(0);
        let upgrade_allowed = definition.pointer("/profile/upgradeAllowed").and_then(Value::as_bool).unwrap_or(true);
        conn.execute(
            "UPDATE guide_profile SET definition=?,cutoff=?,cutoff_format_score=?,min_format_score=?,min_upgrade_format_score=?,upgrade_allowed=?,user_owned=1,updated=? WHERE quality_profile_id=?",
            params![
                text, cutoff, cutoff_score, min_score, min_upgrade,
                if upgrade_allowed { 1 } else { 0 }, now_epoch(), quality_profile_id
            ],
        )
        .map_err(internal)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::custom_formats::ensure_store(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE quality_definition(quality TEXT PRIMARY KEY COLLATE NOCASE, minimum REAL NOT NULL, preferred REAL NOT NULL, maximum REAL NOT NULL, updated REAL NOT NULL);
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,name TEXT NOT NULL,description TEXT NOT NULL,media_types TEXT NOT NULL,definition TEXT NOT NULL);
             CREATE TABLE profile_default(kind TEXT PRIMARY KEY,profile_id INTEGER NOT NULL);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,kind TEXT NOT NULL,profile_id INTEGER,routing_tags TEXT NOT NULL DEFAULT '[]');",
        )
        .unwrap();
        ensure(&conn).unwrap();
        conn
    }

    fn snapshot() -> Snapshot {
        Snapshot::from_value(&json!({
            "license": "MIT",
            "revision": "a".repeat(40),
            "retrieved": "2026-12-23",
            "source": SOURCE_URL,
            "files": {
                "docs/json/radarr/cf/hdr.json": {
                    "trash_id": "11111111111111111111111111111111",
                    "name": "HDR",
                    "includeCustomFormatWhenRenaming": false,
                    "trash_scores": {"default": 100, "sqp": 150},
                    "specifications": [{
                        "name": "HDR",
                        "implementation": "ReleaseTitleSpecification",
                        "negate": false,
                        "required": true,
                        "fields": {"value": "HDR"}
                    }]
                },
                "docs/json/radarr/quality-profiles/hd.json": {
                    "trash_id": "22222222222222222222222222222222",
                    "name": "HD Test",
                    "trash_description": "<p>Test profile</p>",
                    "upgradeAllowed": true,
                    "minFormatScore": 50,
                    "cutoffFormatScore": 100,
                    "minUpgradeFormatScore": 1,
                    "cutoff": "Bluray-1080p",
                    "trash_score_set": "default",
                    "items": [
                        {"name": "Bluray-1080p", "allowed": true},
                        {"name": "WEBDL-1080p", "allowed": true}
                    ],
                    "formatItems": {"HDR": "11111111111111111111111111111111"}
                },
                "docs/json/radarr/quality-size/movie.json": {
                    "trash_id": "33333333333333333333333333333333",
                    "type": "movie",
                    "qualities": [{"quality": "Bluray-1080p", "min": 50.8, "preferred": 1999, "max": 2000}]
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn import_is_idempotent_and_provenanced() {
        let conn = memory();
        let snapshot = snapshot();
        let preview = import(&conn, &snapshot, false).unwrap();
        assert_eq!(preview["counts"]["regex"]["inserted"], 1);
        assert_eq!(preview["counts"]["formats"]["inserted"], 1);
        assert_eq!(preview["counts"]["profiles"]["inserted"], 1);
        // Preview writes nothing.
        let before: i64 = conn.query_row("SELECT COUNT(*) FROM custom_format", [], |r| r.get(0)).unwrap();
        assert_eq!(before, 0);
        let first = import(&conn, &snapshot, true).unwrap();
        assert_eq!(first["counts"]["profiles"]["inserted"], 1);
        let second = import(&conn, &snapshot, true).unwrap();
        assert_eq!(second["counts"]["regex"]["unchanged"], 1);
        assert_eq!(second["counts"]["formats"]["unchanged"], 1);
        assert_eq!(second["counts"]["profiles"]["unchanged"], 1);
        let regexes = list_regexes(&conn, None, 10).unwrap();
        assert_eq!(regexes.len(), 1);
        assert_eq!(regexes[0]["source"], SOURCE);
        let formats = list_formats(&conn, None, None, 10).unwrap();
        assert_eq!(formats[0]["conditions"][0]["type"], "release_title");
        assert_eq!(formats[0]["source"], SOURCE);
        let profiles = list_profiles(&conn, None).unwrap();
        assert_eq!(profiles.len(), 1);
        assert!(profiles[0]["qualityProfileId"].as_i64().is_some());
        let (score, max): (f64, f64) = conn
            .query_row("SELECT minimum, maximum FROM quality_definition WHERE quality='Bluray-1080p'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(score, 50.8);
        assert_eq!(max, 2000.0);
        let status = status(&conn).unwrap();
        assert_eq!(status["counts"]["regexPatterns"], 1);
        assert_eq!(status["database"]["revision"], "a".repeat(40));
    }

    #[test]
    fn user_edited_profile_is_proposed_not_overwritten() {
        let conn = memory();
        let snapshot = snapshot();
        import(&conn, &snapshot, true).unwrap();
        let profile = list_profiles(&conn, None).unwrap().remove(0);
        let guide_id = profile["id"].as_i64().unwrap();
        let updated = update_profile(&conn, guide_id, &json!({"name": "My HD Test", "minFormatScore": 75})).unwrap();
        assert_eq!(updated["userOwned"], true);
        assert_eq!(updated["minFormatScore"], 75);
        // Upstream changes the score set; the user-owned profile gets a proposal.
        let mut changed = snapshot.clone();
        changed.revision = "b".repeat(40);
        changed.files.get_mut("docs/json/radarr/cf/hdr.json").unwrap()["trash_scores"]["default"] = json!(125);
        let result = import(&conn, &changed, true).unwrap();
        assert_eq!(result["counts"]["profiles"]["proposed"], 1);
        let still = get_profile(&conn, guide_id).unwrap();
        assert_eq!(still["minFormatScore"], 75);
        let changes = list_changes(&conn, Some("pending")).unwrap();
        assert!(changes.iter().any(|c| c["entityType"] == "profile"));
        let change_id = changes.iter().find(|c| c["entityType"] == "profile").unwrap()["id"].as_i64().unwrap();
        decide_change(&conn, change_id, "apply").unwrap();
        let after = get_profile(&conn, guide_id).unwrap();
        assert_eq!(after["userOwned"], false);
    }

    #[test]
    fn exact_format_name_ranks_first_for_typed_lookups() {
        let conn = memory();
        let rule = json!({"implementation": "ReleaseTitleSpecification", "negate": false, "required": false, "fields": {"value": "x"}});
        for name in ["FR HD Bluray Tier 01", "HD Bluray Tier 01", "HD Bluray Tier 01 Extra"] {
            crate::custom_formats::store_create(
                &conn,
                &json!({"name": name, "application": "radarr", "specifications": [rule]}),
            )
            .unwrap();
        }
        // A one-row lookup for the exact name must not return the French
        // format that sorts before it.
        let rows = list_formats(&conn, Some("HD Bluray Tier 01"), None, 1).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "HD Bluray Tier 01");
        let wide = list_formats(&conn, Some("HD Bluray Tier 01"), None, 50).unwrap();
        assert_eq!(wide[0]["name"], "HD Bluray Tier 01");
        assert!(wide.iter().any(|row| row["name"] == "FR HD Bluray Tier 01"));
    }

    #[test]
    fn format_tester_and_profile_simulation() {
        let conn = memory();
        let snapshot = snapshot();
        import(&conn, &snapshot, true).unwrap();
        let formats = list_formats(&conn, Some("HDR"), None, 10).unwrap();
        let format_id = formats[0]["id"].as_i64().unwrap();
        let tested = test_format_by_id(&conn, Some(format_id), Some("radarr"), "Movie.2020.1080p.BluRay.HDR.x264-GRP").unwrap();
        assert_eq!(tested["matched"], true);
        assert_eq!(tested["conditions"][0]["passed"], true);
        let rejected = test_format_by_id(&conn, Some(format_id), Some("radarr"), "Movie.2020.1080p.BluRay.x264-GRP").unwrap();
        assert_eq!(rejected["matched"], false);
        let profile = list_profiles(&conn, None).unwrap().remove(0);
        let guide_id = profile["id"].as_i64().unwrap();
        let simulated = simulate(&conn, &json!({"profileId": guide_id, "release": "Movie.2020.1080p.BluRay.HDR.x264-GRP"})).unwrap();
        assert_eq!(simulated["eligible"], true);
        assert_eq!(simulated["customFormatScore"], 100);
        assert_eq!(simulated["quality"], "Bluray-1080p");
        assert_eq!(simulated["cutoffReached"], true);
        let low = simulate(&conn, &json!({"profileId": guide_id, "release": "Movie.2020.1080p.BluRay.x264-GRP"})).unwrap();
        assert_eq!(low["meetsMinimum"], false);
        assert_eq!(low["eligible"], false);
    }

    #[test]
    fn imported_profiles_fit_the_acquisition_budget() {
        let conn = memory();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/data/trash-guides.json");
        let snapshot = Snapshot::from_path(&path).unwrap();
        import(&conn, &snapshot, true).unwrap();
        // The largest imported profile: 78 custom formats.
        let def_text: String = conn
            .query_row(
                "SELECT definition FROM quality_profile WHERE definition LIKE '%\"name\":\"UHD Bluray + WEB\"%' LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let def: Value = serde_json::from_str(&def_text).unwrap();
        let evaluated = crate::custom_formats::evaluate(
            &def,
            &json!({"title":"Movie.2024.2160p.UHD.BluRay.REMUX.HDR.HEVC.TrueHD.7.1.Atmos-GROUP","size":50.0*1024.0*1024.0*1024.0,"indexerFlags":0}),
            &json!({"title":"Movie (2024)","kind":"movie","language":"en"}),
            0.5,
        );
        assert!(evaluated.is_ok(), "imported profile must fit the acquisition budget: {evaluated:?}");
    }

    #[test]
    fn imports_full_packaged_snapshot_and_scores_a_release() {
        let conn = memory();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/data/trash-guides.json");
        let snapshot = Snapshot::from_path(&path).unwrap();
        let result = import(&conn, &snapshot, true).unwrap();
        assert_eq!(result["counts"]["formats"]["inserted"], 477);
        assert_eq!(result["counts"]["profiles"]["inserted"], 62);
        assert!(result["counts"]["regex"]["inserted"].as_i64().unwrap() > 2000);
        assert!(result["counts"]["qualityDefinitions"]["inserted"].as_i64().unwrap() > 0);
        assert!(result["skippedProfiles"].as_array().unwrap().is_empty());
        // Idempotent second run changes nothing.
        let again = import(&conn, &snapshot, true).unwrap();
        assert_eq!(again["counts"]["formats"]["inserted"], 0);
        assert_eq!(again["counts"]["profiles"]["inserted"], 0);
        assert_eq!(again["counts"]["profiles"]["unchanged"], 62);
        let profiles = list_profiles(&conn, Some("radarr")).unwrap();
        let hd = profiles
            .iter()
            .find(|p| p["name"] == "HD Bluray + WEB")
            .expect("HD Bluray + WEB imported");
        let guide_id = hd["id"].as_i64().unwrap();
        let simulated = simulate(
            &conn,
            &json!({"profileId": guide_id, "release": "Movie.2024.1080p.BluRay.x264-GRP", "sizeGB": 8.0}),
        )
        .unwrap();
        assert_eq!(simulated["quality"], "Bluray-1080p");
        assert_eq!(simulated["qualityAllowed"], true);
        assert_eq!(simulated["eligible"], true);
        // 2160p is ordered but not allowed on HD Bluray + WEB.
        let uhd = simulate(
            &conn,
            &json!({"profileId": guide_id, "release": "Movie.2024.2160p.BluRay.x265-GRP", "sizeGB": 30.0}),
        )
        .unwrap();
        assert_eq!(uhd["quality"], "Bluray-2160p");
        assert_eq!(uhd["qualityAllowed"], false);
        assert_eq!(uhd["eligible"], false);
    }

    #[test]
    fn regex_crud_and_validation() {
        let conn = memory();
        let created = create_regex(&conn, &json!({"name": "Custom HDR", "pattern": "\\bHDR\\b"})).unwrap();
        assert_eq!(created["userOwned"], true);
        assert_eq!(validate_regex("\\bHDR\\b")["valid"], true);
        assert_eq!(validate_regex("(unclosed")["valid"], false);
        let invalid = create_regex(&conn, &json!({"name": "Bad", "pattern": "(unclosed"}));
        assert!(invalid.is_err());
        let updated = update_regex(&conn, created["id"].as_i64().unwrap(), &json!({"pattern": "HDR10"})).unwrap();
        assert_eq!(updated["pattern"], "HDR10");
        delete_regex(&conn, created["id"].as_i64().unwrap()).unwrap();
        assert!(list_regexes(&conn, None, 10).unwrap().is_empty());
    }

    fn release_for_tier(application: &str, tier: &str) -> Option<String> {
        let prefix = if application == "radarr" { "Movie.2024" } else { "Show.S01E01" };
        if tier == "DVD" || tier == "SDTV" {
            return Some(format!("{prefix}.{tier}.x264-GRP"));
        }
        let (source, resolution) = if let Some(rest) = tier.strip_suffix(" Remux") {
            ("Remux", rest)
        } else {
            tier.rsplit_once('-')?
        };
        let token = match source {
            "Remux" => "BluRay.REMUX",
            "Bluray" => "BluRay",
            "WEBDL" => "WEB-DL",
            "WEBRip" => "WEBRip",
            "HDTV" => "HDTV",
            _ => return None,
        };
        Some(format!("{prefix}.{resolution}.{token}.x264-GRP"))
    }

    #[test]
    fn simulate_scores_every_imported_profile() {
        let conn = memory();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/data/trash-guides.json");
        let snapshot_started = std::time::Instant::now();
        let snapshot = Snapshot::from_path(&path).unwrap();
        let snapshot_elapsed = snapshot_started.elapsed();
        let import_started = std::time::Instant::now();
        let imported = import(&conn, &snapshot, true).unwrap();
        let import_elapsed = import_started.elapsed();
        assert_eq!(imported["counts"]["profiles"]["inserted"], 62);
        let profiles = list_profiles(&conn, None).unwrap();
        assert_eq!(profiles.len(), 62);
        let mut simulated = 0;
        let mut simulate_total = std::time::Duration::ZERO;
        let mut slowest = (String::new(), std::time::Duration::ZERO);
        for summary in &profiles {
            let id = summary["id"].as_i64().unwrap();
            let name = summary["name"].as_str().unwrap();
            let application = summary["application"].as_str().unwrap();
            let profile = get_profile(&conn, id).unwrap();
            let tiers = profile["items"].as_array().cloned().unwrap_or_default();
            let expected = tiers
                .iter()
                .filter(|tier| tier.get("allowed").and_then(Value::as_bool) == Some(true))
                .flat_map(|tier| {
                    tier.get("items")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_else(|| vec![tier.get("name").cloned().unwrap_or(Value::Null)])
                })
                .filter_map(|quality| {
                    let quality = quality.as_str()?;
                    let release = release_for_tier(application, quality)?;
                    Some((quality.to_string(), release))
                })
                .next()
                .unwrap_or_else(|| panic!("no constructible allowed quality for {name}"));
            let (quality, release) = expected;
            let simulate_started = std::time::Instant::now();
            let result = simulate(
                &conn,
                &json!({"profileId": id, "release": release, "sizeGB": 8.0}),
            )
            .unwrap_or_else(|error| panic!("{name} ({application}) failed to simulate {release}: {error}"));
            let elapsed = simulate_started.elapsed();
            simulate_total += elapsed;
            if elapsed > slowest.1 {
                slowest = (format!("{name} ({application})"), elapsed);
            }
            assert_eq!(result["quality"], json!(quality), "profile {name} quality");
            assert_eq!(result["qualityAllowed"], json!(true), "profile {name} allows {quality}");
            assert!(result["customFormatScore"].is_i64(), "profile {name} score");
            // An unrecognized quality never scores as allowed.
            let prefix = if application == "radarr" { "Movie.2024" } else { "Show.S01E01" };
            let wrong_started = std::time::Instant::now();
            let wrong = simulate(
                &conn,
                &json!({"profileId": id, "release": format!("{prefix}.Unknown-GRP"), "sizeGB": 8.0}),
            )
            .unwrap_or_else(|error| panic!("{name} ({application}) failed on incorrect title: {error}"));
            simulate_total += wrong_started.elapsed();
            assert_eq!(wrong["quality"], json!("Unknown"), "profile {name} wrong quality");
            assert_eq!(wrong["qualityAllowed"], json!(false), "profile {name} rejects unknown quality");
            assert_eq!(wrong["eligible"], json!(false), "profile {name} rejects unknown release");
            simulated += 1;
        }
        assert_eq!(simulated, 62);
        eprintln!(
            "profilarr budget measurement: snapshot={snapshot_elapsed:?} import={import_elapsed:?} \
             simulate_calls={} simulate_total={simulate_total:?} slowest={} in {:?} (budget {SIMULATE_BUDGET_SECONDS}s)",
            simulated * 2,
            slowest.0,
            slowest.1
        );
    }

    #[test]
    fn simulate_reports_real_condition_and_budget_errors() {
        let conn = memory();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/data/trash-guides.json");
        let snapshot = Snapshot::from_path(&path).unwrap();
        import(&conn, &snapshot, true).unwrap();
        let anime = list_profiles(&conn, None)
            .unwrap()
            .into_iter()
            .find(|p| p["name"] == "[Anime] Remux-1080p")
            .unwrap();
        let id = anime["id"].as_i64().unwrap();
        // The reported 400: an anime profile must return a scoring result for a
        // plain release title rather than a masked validation failure.
        let scored = simulate(
            &conn,
            &json!({"profileId": id, "release": "Movie.2024.1080p.BluRay.x264-GRP", "sizeGB": 8.0}),
        )
        .unwrap();
        assert_eq!(scored["quality"], json!("Bluray-1080p"));
        // A genuinely unconfirmable language still fails with the real cause.
        let error = simulate(
            &conn,
            &json!({"profileId": id, "release": "Movie.2024.1080p.BluRay.x264-GRP", "language": "not-a-language"}),
        )
        .unwrap_err();
        assert_eq!(error, "Language tags required by this guide profile are not confirmed.");
        // The deadline path keeps its own actionable message.
        let profile = get_profile(&conn, id).unwrap();
        let definition = profile["definition"].clone();
        let deadline = crate::custom_formats::evaluate(
            &definition,
            &json!({"title": "Movie.2024.1080p.BluRay.x264-GRP"}),
            &json!({"title": "", "language": "en"}),
            0.0,
        )
        .unwrap_err();
        assert_eq!(deadline, "Custom format evaluation exceeded its time limit.");
    }

}
