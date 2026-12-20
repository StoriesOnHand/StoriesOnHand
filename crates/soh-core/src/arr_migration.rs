//! One-time read-only Arr comparison and transactional settings transfer.
//! HTTP is outside the core: `ArrSnapshotSource` makes fixture-backed collection explicit.

use rand::{Rng, distributions::Alphanumeric};
use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const PREVIEW_TTL: i64 = 1800;
pub const EXCLUSION_LIMIT: usize = 1000;
const EXCLUSIONS: &str = "_listExclusions";
const PROFILES: &str = "_qualityProfiles";
pub const SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS arr_naming_migration(id TEXT PRIMARY KEY,actor INTEGER NOT NULL,source TEXT NOT NULL,created INTEGER NOT NULL,status TEXT NOT NULL,changes TEXT NOT NULL);CREATE TABLE IF NOT EXISTS import_list_exclusion(identity_type TEXT NOT NULL,external_id INTEGER NOT NULL,plan TEXT NOT NULL,PRIMARY KEY(identity_type,external_id));"#;

#[derive(Debug, Clone)]
pub struct ArrSnapshot {
    pub naming: Value,
    pub profiles: Option<Vec<Value>>,
    pub exclusions: Option<Vec<Value>>,
    pub formats: Option<Vec<Value>>,
}
pub trait ArrSnapshotSource {
    fn snapshot(&self, kind: &str) -> Result<ArrSnapshot, ArrMigrationError>;
}
#[derive(Debug, Clone, PartialEq)]
pub enum ArrMigrationError {
    Invalid(String),
    Internal(String),
}
impl ArrMigrationError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Internal(v) => v,
        }
    }
}
fn invalid(v: impl Into<String>) -> ArrMigrationError {
    ArrMigrationError::Invalid(v.into())
}
fn internal(v: impl std::fmt::Display) -> ArrMigrationError {
    ArrMigrationError::Internal(v.to_string())
}
pub fn initialize(db: &Connection) -> Result<(), ArrMigrationError> {
    db.execute_batch(SCHEMA).map_err(internal)?;
    crate::naming::Naming::new(db).map_err(internal)?;
    Ok(())
}
fn token() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(24)
        .map(char::from)
        .collect()
}
fn fields(kind: &str) -> &'static [(&'static str, &'static str)] {
    if kind == "radarr" {
        &[
            ("renameMovies", "renameMovies"),
            ("standardMovieFormat", "movieFile"),
            ("movieFolderFormat", "movieFolder"),
        ]
    } else {
        &[
            ("renameEpisodes", "renameEpisodes"),
            ("standardEpisodeFormat", "episodeFile"),
            ("dailyEpisodeFormat", "dailyFile"),
            ("animeEpisodeFormat", "animeFile"),
            ("seriesFolderFormat", "seriesFolder"),
            ("seasonFolderFormat", "seasonFolder"),
            ("specialsFolderFormat", "specialsFolder"),
        ]
    }
}
fn label(k: &str) -> String {
    match k {
        "renameMovies" => "Rename movies".into(),
        "renameEpisodes" => "Rename episodes".into(),
        "multiEpisodeStyle" => "Multi-episode style".into(),
        _ => crate::naming::FORMATS
            .iter()
            .find(|(id, _)| *id == k)
            .map(|(_, v)| (*v).into())
            .unwrap_or_else(|| k.into()),
    }
}
fn naming_preview(
    kind: &str,
    current: &Value,
    source: &Value,
) -> (Map<String, Value>, Vec<String>) {
    let mut changes = Map::new();
    let mut skipped = Vec::new();
    let dotted = Regex::new(r"\{[^{}]*\w\.\w[^{}]*\}").unwrap();
    for (origin, dest) in fields(kind) {
        let Some(value) = source.get(*origin) else {
            continue;
        };
        let mut candidate = current.clone();
        candidate[*dest] = value.clone();
        if value.as_str().is_some_and(|v| dotted.is_match(v))
            || crate::naming::validate(&candidate).is_err()
        {
            skipped.push(format!(
                "{} uses a format Stories on Hand cannot carry over as written.",
                label(dest)
            ));
            continue;
        }
        if current.get(*dest) != Some(value) {
            changes.insert(
                (*dest).into(),
                json!({"before":current[*dest],"after":value}),
            );
        }
    }
    if kind == "sonarr" {
        if let Some(raw) = source.get("multiEpisodeStyle") {
            let style = match raw {
                Value::Number(n) if n.as_i64() == Some(4) => Some("range"),
                Value::Number(n) if n.as_i64() == Some(5) => Some("prefixed-range"),
                Value::String(s) if s == "range" => Some("range"),
                Value::String(s) if s == "prefixedRange" => Some("prefixed-range"),
                _ => None,
            };
            if let Some(style) = style {
                if current["multiEpisodeStyle"] != style {
                    changes.insert(
                        "multiEpisodeStyle".into(),
                        json!({"before":current["multiEpisodeStyle"],"after":style}),
                    );
                }
            } else {
                skipped.push("Multi-episode style was left unchanged because the old style could not be translated.".into())
            }
        }
    }
    if source.get("replaceIllegalCharacters").is_some()
        || source.get("colonReplacementFormat").is_some()
    {
        skipped.push("Shared punctuation settings stay unchanged so importing one app does not change other media types.".into())
    }
    (changes, skipped)
}
fn new_exclusions(
    db: &Connection,
    kind: &str,
    rows: &[Value],
) -> Result<(Vec<i64>, Vec<String>), ArrMigrationError> {
    let (identity, field) = if kind == "radarr" {
        ("tmdb-movie", "tmdbId")
    } else {
        ("tvdb-series", "tvdbId")
    };
    let known: BTreeSet<i64> = db
        .prepare("SELECT external_id FROM import_list_exclusion WHERE identity_type=?")
        .map_err(internal)?
        .query_map([identity], |r| r.get(0))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let valid: BTreeSet<i64> = rows
        .iter()
        .filter_map(|r| r.as_object())
        .filter_map(|r| r.get(field))
        .filter_map(Value::as_i64)
        .filter(|v| (1..=i32::MAX as i64).contains(v))
        .collect();
    if valid.len() > EXCLUSION_LIMIT {
        return Ok((vec![],vec!["The source has too many list exclusions for one import. No partial exclusion set was staged.".into()]));
    }
    let warnings = if valid.len() < rows.len() {
        vec!["Duplicate exclusions and rows without a valid catalog ID were skipped.".into()]
    } else {
        vec![]
    };
    Ok((valid.difference(&known).copied().collect(), warnings))
}
fn profile_rows(kind: &str, profiles: Option<&Vec<Value>>) -> Vec<Value> {
    profiles
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let id = p.get("id")?.as_i64()?;
            let name = p.get("name")?.as_str()?;
            Some(json!({"sourceId":id,"name":name,"kind":kind,"definition":p}))
        })
        .collect()
}

pub fn preview_with_source<S: ArrSnapshotSource>(
    db: &Connection,
    actor: i64,
    body: &Value,
    source: &S,
    now: i64,
) -> Result<Value, ArrMigrationError> {
    let o = body
        .as_object()
        .ok_or_else(|| invalid("Choose Sonarr or Radarr and enter its address and API key."))?;
    if o.len() != 3 || !o.contains_key("url") || !o.contains_key("apiKey") {
        return Err(invalid(
            "Choose Sonarr or Radarr and enter its address and API key.",
        ));
    }
    let kind = o
        .get("source")
        .and_then(Value::as_str)
        .filter(|v| matches!(*v, "sonarr" | "radarr"))
        .ok_or_else(|| invalid("Choose Sonarr or Radarr and enter its address and API key."))?;
    let snapshot = source.snapshot(kind)?;
    preview_snapshot(db, actor, kind, &snapshot, now)
}
pub fn preview_snapshot(
    db: &Connection,
    actor: i64,
    kind: &str,
    snapshot: &ArrSnapshot,
    now: i64,
) -> Result<Value, ArrMigrationError> {
    if !matches!(kind, "sonarr" | "radarr") {
        return Err(invalid(
            "Choose Sonarr or Radarr and enter its address and API key.",
        ));
    }
    initialize(db)?;
    let naming = crate::naming::Naming::new(db)
        .map_err(internal)?
        .get()
        .map_err(internal)?;
    let (changes, mut skipped) = naming_preview(kind, &naming, &snapshot.naming);
    let (ids, notes) = new_exclusions(db, kind, snapshot.exclusions.as_deref().unwrap_or(&[]))?;
    skipped.extend(notes);
    let profiles = profile_rows(kind, snapshot.profiles.as_ref());
    let plan = token();
    db.execute(
        "DELETE FROM arr_naming_migration WHERE status='preview' AND (created<? OR actor=?)",
        params![now - PREVIEW_TTL, actor],
    )
    .map_err(internal)?;
    let mut staged = changes.clone();
    if !ids.is_empty() {
        staged.insert(EXCLUSIONS.into(), json!(ids));
    }
    if !profiles.is_empty() {
        staged.insert(PROFILES.into(), json!(profiles));
    }
    let plan_id = if staged.is_empty() {
        Value::Null
    } else {
        db.execute(
            "INSERT INTO arr_naming_migration VALUES(?,?,?,?,'preview',?)",
            params![plan, actor, kind, now, Value::Object(staged).to_string()],
        )
        .map_err(internal)?;
        json!(plan)
    };
    let after = {
        let mut n = naming.clone();
        for (k, v) in &changes {
            n[k] = v["after"].clone()
        }
        crate::naming::preview(Some(&n)).map_err(internal)?
    };
    let before = crate::naming::preview(Some(&naming)).map_err(internal)?;
    Ok(
        json!({"planId":plan_id,"source":kind,"changes":changes.iter().map(|(k,v)|json!({"id":k,"label":label(k),"before":v["before"],"after":v["after"]})).collect::<Vec<_>>(),"skipped":skipped,"examples":{"before":before["paths"],"after":after["paths"],"missingMetadata":after["missingMetadata"]},"profileCount":snapshot.profiles.as_ref().map(Vec::len),"qualityProfiles":profiles,"exclusionCount":snapshot.exclusions.as_ref().map(Vec::len),"newExclusions":ids.len()}),
    )
}

fn table_exists(db: &Connection, name: &str) -> Result<bool, ArrMigrationError> {
    db.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
        [name],
        |_| Ok(()),
    )
    .optional()
    .map(|v| v.is_some())
    .map_err(internal)
}
fn assert_paused(db: &Connection, now: i64) -> Result<(), ArrMigrationError> {
    if table_exists(db, "engine_setting")? {
        let running=db.query_row("SELECT 1 FROM engine_setting WHERE (key='enabled' AND value='true') OR (key='worker-lease' AND CAST(value AS REAL)>?) LIMIT 1",[now],|_|Ok(())).optional().map_err(internal)?.is_some();
        if running {
            return Err(invalid(
                "Pause new downloads and wait for active jobs to finish or resolve them before changing naming.",
            ));
        }
    }
    if table_exists(db, "acquisition_job")? {
        let active=db.query_row("SELECT 1 FROM acquisition_job WHERE detached=0 AND state IN ('submitting','uncertain','downloading','importing','searching','expanding') LIMIT 1",[],|_|Ok(())).optional().map_err(internal)?.is_some();
        if active {
            return Err(invalid(
                "Pause new downloads and wait for active jobs to finish or resolve them before changing naming.",
            ));
        }
    }
    Ok(())
}
fn write_naming(db: &Connection, v: &Value) -> Result<(), ArrMigrationError> {
    let valid = crate::naming::validate(v).map_err(invalid)?;
    db.execute("INSERT INTO media_naming VALUES(1,?) ON CONFLICT(id) DO UPDATE SET settings=excluded.settings",[valid.to_string()]).map_err(internal)?;
    Ok(())
}
fn save_profiles(
    db: &Connection,
    kind: &str,
    rows: &[Value],
) -> Result<Vec<Value>, ArrMigrationError> {
    if rows.is_empty() {
        return Ok(vec![]);
    }
    if !table_exists(db, "quality_profile")? {
        db.execute_batch("CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT UNIQUE,name TEXT,description TEXT,media_types TEXT,definition TEXT)").map_err(internal)?
    }
    let mut out = Vec::new();
    for row in rows {
        let id = row["sourceId"].as_i64().unwrap();
        let key = format!("arr:{kind}:{id}");
        let changed=db.execute("INSERT OR IGNORE INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,'Imported from Arr',?,?)",params![key,row["name"].as_str().unwrap_or("Arr profile"),json!([if kind=="radarr"{"movie"}else{"tv"}]).to_string(),row["definition"].to_string()]).map_err(internal)?;
        if changed > 0 {
            out.push(json!({"sourceId":id,"sourceKey":key,"definition":row["definition"]}))
        }
    }
    Ok(out)
}

pub fn transition(
    db: &Connection,
    actor: i64,
    plan: &str,
    body: &Value,
    action: &str,
    now: i64,
) -> Result<Value, ArrMigrationError> {
    let o = body
        .as_object()
        .ok_or_else(|| invalid("Confirm the changes before continuing."))?;
    if action == "apply" {
        if !o.contains_key("fields")
            || o.keys()
                .any(|k| !["fields", "exclusions", "profiles"].contains(&k.as_str()))
        {
            return Err(invalid("Confirm the changes before continuing."));
        }
    } else if action != "undo" || o.len() != 1 || !o.contains_key("confirmed") {
        return Err(invalid("Confirm the changes before continuing."));
    }
    let row: Option<(String, i64, String, String)> = db
        .query_row(
            "SELECT status,created,changes,source FROM arr_naming_migration WHERE id=? AND actor=?",
            params![plan, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((status, created, raw, kind)) = row else {
        return Err(invalid(
            "That import is no longer available. Refresh the migration history or create a fresh preview.",
        ));
    };
    let expected = if action == "apply" {
        "preview"
    } else {
        "applied"
    };
    if status != expected || (action == "apply" && created + PREVIEW_TTL < now) {
        return Err(invalid(
            "That import is no longer available. Refresh the migration history or create a fresh preview.",
        ));
    }
    let mut changes: Map<String, Value> = serde_json::from_str::<Value>(&raw)
        .map_err(internal)?
        .as_object()
        .cloned()
        .ok_or_else(|| internal("invalid staged changes"))?;
    let exclusions = changes
        .remove(EXCLUSIONS)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let profile_rows = changes
        .remove(PROFILES)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default();
    let current = crate::naming::Naming::new(db)
        .map_err(internal)?
        .get()
        .map_err(internal)?;
    if action == "apply" {
        let fields = o["fields"]
            .as_array()
            .ok_or_else(|| invalid("Choose the changes to apply from the preview."))?;
        let include = o
            .get("exclusions")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let pids = o
            .get("profiles")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let available: BTreeMap<i64, Value> = profile_rows
            .iter()
            .filter_map(|v| Some((v["sourceId"].as_i64()?, v.clone())))
            .collect();
        let mut unique = BTreeSet::new();
        if fields.len() > changes.len()
            || fields.iter().any(|v| {
                v.as_str().is_none_or(|k| !changes.contains_key(k))
                    || !unique.insert(v.as_str().unwrap().to_string())
            })
            || (!include && fields.is_empty() && pids.is_empty())
            || include && exclusions.is_empty()
        {
            return Err(invalid("Choose the changes to apply from the preview."));
        }
        let mut selected = Map::new();
        for v in fields {
            let k = v.as_str().unwrap();
            selected.insert(k.into(), changes[k].clone());
        }
        if !selected.is_empty() {
            assert_paused(db, now)?;
            if selected
                .iter()
                .any(|(k, v)| current.get(k) != v.get("before"))
            {
                return Err(invalid(
                    "Naming changed since the preview. Preview again to see the current values.",
                ));
            }
            let mut next = current.clone();
            for (k, v) in &selected {
                next[k] = v["after"].clone()
            }
            write_naming(db, &next)?
        }
        let identity = if kind == "radarr" {
            "tmdb-movie"
        } else {
            "tvdb-series"
        };
        let mut count = 0;
        if include {
            for id in exclusions {
                count += db
                    .execute(
                        "INSERT OR IGNORE INTO import_list_exclusion VALUES(?,?,?)",
                        params![identity, id.as_i64(), plan],
                    )
                    .map_err(internal)?
            }
            let total: i64 = db
                .query_row("SELECT count(*) FROM import_list_exclusion", [], |r| {
                    r.get(0)
                })
                .map_err(internal)?;
            if total > 5000 {
                return Err(invalid(
                    "The import-list exclusion limit was reached. Undo an older exclusion import first.",
                ));
            }
            selected.insert(EXCLUSIONS.into(), json!(count));
        }
        let mut chosen = Vec::new();
        let mut pset = BTreeSet::new();
        for id in pids {
            let id = id
                .as_i64()
                .ok_or_else(|| invalid("Choose the changes to apply from the preview."))?;
            if !pset.insert(id) {
                return Err(invalid("Choose the changes to apply from the preview."));
            }
            chosen.push(
                available
                    .get(&id)
                    .cloned()
                    .ok_or_else(|| invalid("Choose the changes to apply from the preview."))?,
            )
        }
        let imported = save_profiles(db, &kind, &chosen)?;
        if !imported.is_empty() {
            selected.insert(PROFILES.into(), json!(imported));
        }
        db.execute(
            "UPDATE arr_naming_migration SET status='applied',changes=? WHERE id=?",
            params![Value::Object(selected).to_string(), plan],
        )
        .map_err(internal)?;
        return Ok(
            json!({"message":format!("Applied {} naming settings, added {} list exclusions and imported {} quality profiles. Defaults and files were not changed.",fields.len(),count,imported.len())}),
        );
    }
    if o.get("confirmed") != Some(&Value::Bool(true)) {
        return Err(invalid(
            "Confirm that you want to restore the old naming settings.",
        ));
    }
    if !changes.is_empty() {
        assert_paused(db, now)?
    }
    let restorable: Map<String, Value> = changes
        .iter()
        .filter(|(k, v)| current.get(*k) == v.get("after"))
        .map(|(k, v)| (k.clone(), v["before"].clone()))
        .collect();
    if !restorable.is_empty() {
        let mut next = current;
        for (k, v) in &restorable {
            next[k] = v.clone()
        }
        write_naming(db, &next)?
    }
    let removed = db
        .execute("DELETE FROM import_list_exclusion WHERE plan=?", [plan])
        .map_err(internal)?;
    for row in &profile_rows {
        if let Some(key) = row.get("sourceKey").and_then(Value::as_str) {
            db.execute("DELETE FROM quality_profile WHERE source_key=?", [key])
                .map_err(internal)?;
        }
    }
    db.execute(
        "UPDATE arr_naming_migration SET status='undone' WHERE id=?",
        [plan],
    )
    .map_err(internal)?;
    Ok(
        json!({"message":format!("Restored {} naming settings. Kept {} later edits and removed {} list exclusions. Defaults and files were not changed.",restorable.len(),changes.len()-restorable.len(),removed)}),
    )
}

pub fn history(db: &Connection, actor: i64) -> Result<Vec<Value>, ArrMigrationError> {
    let mut stmt=db.prepare("SELECT id,source,created,status,changes FROM arr_naming_migration WHERE actor=? AND status<>'preview' ORDER BY created DESC,rowid DESC LIMIT 25").map_err(internal)?;
    stmt.query_map([actor],|r|{let raw:String=r.get(4)?;let parsed:Value=serde_json::from_str(&raw).unwrap_or(json!({}));let fields=parsed.as_object().into_iter().flatten().map(|(k,v)|if k==PROFILES{format!("{} quality profiles",v.as_array().map(Vec::len).unwrap_or(0))}else if k==EXCLUSIONS{format!("{} list exclusions",v.as_i64().unwrap_or(0))}else{label(k)}).collect::<Vec<_>>();Ok(json!({"id":r.get::<_,String>(0)?,"source":r.get::<_,String>(1)?,"created":r.get::<_,i64>(2)?,"status":r.get::<_,String>(3)?,"fields":fields}))}).map_err(internal)?.collect::<Result<_,_>>().map_err(internal)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        db
    }
    #[test]
    fn preview_stages_valid_naming_and_exclusions() {
        let db = db();
        let s = ArrSnapshot {
            naming: json!({"renameMovies":false,"standardMovieFormat":"{Movie Title} ({Release Year}) - {Quality Full}"}),
            profiles: None,
            exclusions: Some(vec![
                json!({"tmdbId":12}),
                json!({"tmdbId":12}),
                json!({"tmdbId":"bad"}),
            ]),
            formats: None,
        };
        let out = preview_snapshot(&db, 4, "radarr", &s, 1000).unwrap();
        assert_eq!(out["newExclusions"], 1);
        assert_eq!(out["changes"].as_array().unwrap().len(), 2);
        assert!(
            out["skipped"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v.as_str().unwrap().contains("Duplicate"))
        );
    }
    #[test]
    fn apply_and_undo_are_transactional_and_validate_selection() {
        let db = db();
        let s = ArrSnapshot {
            naming: json!({"renameMovies":false}),
            profiles: None,
            exclusions: Some(vec![json!({"tmdbId":12})]),
            formats: None,
        };
        let p = preview_snapshot(&db, 4, "radarr", &s, 1000).unwrap();
        let id = p["planId"].as_str().unwrap();
        assert!(transition(&db, 4, id, &json!({"fields":["bogus"]}), "apply", 1001).is_err());
        let a = transition(
            &db,
            4,
            id,
            &json!({"fields":["renameMovies"],"exclusions":true,"profiles":[]}),
            "apply",
            1001,
        )
        .unwrap();
        assert!(
            a["message"]
                .as_str()
                .unwrap()
                .contains("added 1 list exclusions")
        );
        let u = transition(&db, 4, id, &json!({"confirmed":true}), "undo", 1002).unwrap();
        assert!(
            u["message"]
                .as_str()
                .unwrap()
                .contains("removed 1 list exclusions")
        );
        assert_eq!(history(&db, 4).unwrap().len(), 1);
    }
}
