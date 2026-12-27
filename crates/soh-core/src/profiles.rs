//! Quality profiles and library-folder inheritance, independent of live media paths.
//! Mirrors Python `profiles.py`.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::auth::User;
use crate::catalog_tags;
use crate::custom_formats;

pub const MEDIA: [&str; 3] = ["movie", "tv", "anime"];
pub const KINDS: [&str; 9] = crate::content_policy::KINDS;
pub const SPECIAL_FOLDERS: [&str; 3] = ["Asian Movies", "Asian TV", "Kids Movies"];
pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS quality_profile(
  id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,name TEXT NOT NULL,
  description TEXT NOT NULL,media_types TEXT NOT NULL,definition TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS profile_default(
  kind TEXT PRIMARY KEY,profile_id INTEGER NOT NULL REFERENCES quality_profile(id));
CREATE TABLE IF NOT EXISTS library_folder(
  id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL,profile_id INTEGER REFERENCES quality_profile(id),routing_tags TEXT NOT NULL DEFAULT '[]');
CREATE TABLE IF NOT EXISTS library_scan_only(folder_id INTEGER PRIMARY KEY);";

fn defaults() -> Vec<(&'static str, &'static str, &'static str, Value, Value)> {
    vec![
        (
            "gather:movie-balanced",
            "4K Balanced",
            "Prefers 4K movies around 18–20 GB within your chosen download-protocol preference; supports 1080p fallback around 6–14 GB.",
            json!(["movie"]),
            json!({"preferredResolution": 2160, "allowedResolutions": [2160, 1080], "targetSizeGB": [18, 20], "fallbackTargetSizeGB": [6, 14]}),
        ),
        (
            "gather:tv-balanced",
            "720p Balanced",
            "Prefers 720p shows, with 1080p or good 480p as a fallback.",
            json!(["tv", "anime"]),
            json!({"preferredResolution": 720, "allowedResolutions": [480, 720, 1080]}),
        ),
        (
            "gather:anime-720p",
            "720p Anime",
            "A separate 720p preference for anime, kept independent from your regular TV profile.",
            json!(["anime", "tv"]),
            json!({"preferredResolution": 720, "allowedResolutions": [480, 720, 1080]}),
        ),
    ]
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProfileError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl ProfileError {
    pub fn message(&self) -> &str {
        match self {
            ProfileError::Forbidden(m) | ProfileError::Invalid(m) | ProfileError::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            ProfileError::Forbidden(_) => 403,
            ProfileError::Invalid(_) => 400,
            ProfileError::Internal(_) => 500,
        }
    }
}

fn internal<E: std::fmt::Display>(e: E) -> ProfileError {
    ProfileError::Internal(e.to_string())
}

fn has_table(conn: &Connection, name: &str) -> Result<bool, ProfileError> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name=?",
            params![name],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(found.is_some())
}

pub fn scan_only_folder(conn: &Connection, identity: i64) -> Result<bool, ProfileError> {
    if !has_table(conn, "library_scan_only")? {
        return Ok(false);
    }
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM library_scan_only WHERE folder_id=?",
            params![identity],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(found.is_some())
}

fn metadata_id(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.dev(), meta.ino()))
}

pub fn scan_only_path(conn: &Connection, path: &str) -> Result<bool, ProfileError> {
    if !has_table(conn, "library_scan_only")? {
        return Ok(false);
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
    let mut stmt = conn
        .prepare("SELECT f.path FROM library_folder f JOIN library_scan_only s ON s.folder_id=f.id")
        .map_err(internal)?;
    let folders: Vec<String> = stmt
        .query_map([], |r| r.get(0))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    for value in folders {
        let folder = std::fs::canonicalize(&value).unwrap_or_else(|_| PathBuf::from(&value));
        if target.starts_with(&folder) {
            return Ok(true);
        }
        // The same mounted files may also have a second container path.
        let Some(folder_id) = metadata_id(Path::new(&value)) else { continue };
        let mut probe: Option<&Path> = Some(target.as_path());
        while let Some(parent) = probe {
            if let Some(id) = metadata_id(parent) {
                if id == folder_id {
                    return Ok(true);
                }
            }
            probe = parent.parent();
        }
    }
    Ok(false)
}

pub fn has_routing_rules(conn: &Connection, kind: &str) -> Result<bool, ProfileError> {
    let table: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='library_folder'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let access = if has_table(conn, "library_scan_only")? {
        " AND id NOT IN (SELECT folder_id FROM library_scan_only)"
    } else {
        ""
    };
    if !table.is_some_and(|t| t.contains("routing_tags")) {
        return Ok(false);
    }
    let sql = format!(
        "SELECT 1 FROM library_folder WHERE kind=? AND routing_tags<>'[]'{access} LIMIT 1"
    );
    let found: Option<i64> = conn
        .query_row(&sql, params![kind], |r| r.get(0))
        .optional()
        .map_err(internal)?;
    Ok(found.is_some())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Folder {
    pub id: i64,
    pub path: String,
    pub name: String,
    pub kind: String,
    pub profile_id: Option<i64>,
}

impl Folder {
    fn to_json(&self) -> Value {
        json!({"id": self.id, "path": self.path, "name": self.name, "kind": self.kind, "profile_id": self.profile_id})
    }
}

fn json_strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    }
}

/// Resolve routing once for delivery, quality and post-provider checks.
pub fn library_folder(conn: &Connection, item: &Value) -> Result<Option<Folder>, ProfileError> {
    let table: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='library_folder'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let Some(table) = table else { return Ok(None) };
    let options = item.get("_requestOptions").cloned().unwrap_or(json!({}));
    let access = if has_table(conn, "library_scan_only")? {
        " AND id NOT IN (SELECT folder_id FROM library_scan_only)"
    } else {
        ""
    };
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if !crate::content_policy::VIDEO.contains(&kind) {
        return Ok(None);
    }
    let folder_id = options.get("folderId").filter(|v| !v.is_null());
    if folder_id.is_none() && MEDIA.contains(&kind) && table.contains("routing_tags") {
        let sql = format!("SELECT id,path,name,kind,profile_id,routing_tags FROM library_folder WHERE kind=?{access}");
        let mut stmt = conn.prepare(&sql).map_err(internal)?;
        let records: Vec<(Folder, Vec<String>)> = stmt
            .query_map(params![kind], |r| {
                let folder = Folder {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    name: r.get(2)?,
                    kind: r.get(3)?,
                    profile_id: r.get(4)?,
                };
                let raw: String = r.get(5)?;
                let rule = serde_json::from_str::<Value>(&raw).unwrap_or(json!([]));
                Ok((folder, json_strings(Some(&rule))))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        if records.iter().any(|(_, rule)| !rule.is_empty()) {
            let evidence: BTreeSet<String> = catalog_tags::tags(item);
            let mut matches: Vec<(usize, Folder)> = records
                .iter()
                .filter(|(_, rule)| {
                    !rule.is_empty() && rule.iter().all(|tag| evidence.contains(tag))
                })
                .map(|(folder, rule)| (rule.len(), folder.clone()))
                .collect();
            if !matches.is_empty() {
                matches.sort_by_key(|(n, _)| std::cmp::Reverse(*n));
                let strength = matches[0].0;
                let best: Vec<Folder> = matches.into_iter().filter(|(n, _)| *n == strength).map(|(_, f)| f).collect();
                return if best.len() == 1 {
                    Ok(Some(best.into_iter().next().unwrap()))
                } else {
                    Ok(None)
                };
            }
            let destination = item.get("destination").and_then(Value::as_str);
            let fallbacks: Vec<Folder> = records
                .iter()
                .filter(|(_, rule)| rule.is_empty())
                .map(|(f, _)| f.clone())
                .collect();
            let named: Vec<Folder> = fallbacks
                .iter()
                .filter(|f| Some(f.name.as_str()) == destination)
                .cloned()
                .collect();
            let candidates: Vec<Folder> = if !named.is_empty() {
                named
            } else {
                fallbacks
                    .iter()
                    .filter(|f| !SPECIAL_FOLDERS.contains(&f.name.as_str()))
                    .cloned()
                    .collect()
            };
            return if candidates.len() == 1 {
                Ok(candidates.into_iter().next())
            } else {
                Ok(None)
            };
        }
    }
    let sql = format!(
        "SELECT id,path,name,kind,profile_id FROM library_folder WHERE kind=?{access} AND {}",
        if folder_id.is_some() { "id=?" } else { "name=?" }
    );
    let target: rusqlite::types::Value = match folder_id {
        Some(v) => match v.as_i64() {
            Some(n) => rusqlite::types::Value::Integer(n),
            None => rusqlite::types::Value::Null,
        },
        None => rusqlite::types::Value::Text(
            item.get("destination").and_then(Value::as_str).unwrap_or("").to_string(),
        ),
    };
    let mut stmt = conn.prepare(&sql).map_err(internal)?;
    let mut rows: Vec<Folder> = stmt
        .query_map(params![kind, target], |r| {
            Ok(Folder {
                id: r.get(0)?,
                path: r.get(1)?,
                name: r.get(2)?,
                kind: r.get(3)?,
                profile_id: r.get(4)?,
            })
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    if rows.is_empty() && folder_id.is_none() {
        let sql = format!("SELECT id,path,name,kind,profile_id FROM library_folder WHERE kind=?{access}");
        let mut stmt = conn.prepare(&sql).map_err(internal)?;
        rows = stmt
            .query_map(params![kind], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    name: r.get(2)?,
                    kind: r.get(3)?,
                    profile_id: r.get(4)?,
                })
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        if rows.len() == 1
            && item.get("provider").and_then(Value::as_str) == Some("tmdb")
            && SPECIAL_FOLDERS.contains(&rows[0].name.as_str())
        {
            return Ok(None);
        }
    }
    if rows.len() == 1 {
        let folder = rows.remove(0);
        let _ = folder.to_json();
        Ok(Some(folder))
    } else {
        Ok(None)
    }
}

pub struct Profiles<'a> {
    pub db: &'a Connection,
}

fn normalize_posix(path: &str) -> String {
    let p = Path::new(path);
    let mut parts: Vec<String> = Vec::new();
    let mut absolute = false;
    for component in p.components() {
        match component {
            Component::RootDir => absolute = true,
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::ParentDir => {
                if !parts.is_empty() {
                    parts.pop();
                }
            }
            Component::Prefix(_) => {}
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else {
        joined
    }
}

fn strip_html(text: &str) -> String {
    let tags = Regex::new("<[^>]+>").unwrap();
    let no_tags = tags.replace_all(text, " ");
    let mut out = String::new();
    let mut in_entity = false;
    let mut entity = String::new();
    for ch in no_tags.chars() {
        if in_entity {
            if ch == ';' {
                in_entity = false;
                let decoded = match entity.as_str() {
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" | "#39" => Some('\''),
                    "nbsp" => Some(' '),
                    _ => None,
                };
                if let Some(c) = decoded {
                    out.push(c);
                }
                entity.clear();
            } else if entity.len() < 12 {
                entity.push(ch);
            } else {
                in_entity = false;
                entity.clear();
                out.push('&');
                out.push(ch);
            }
        } else if ch == '&' {
            in_entity = true;
            entity.clear();
        } else {
            out.push(ch);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(500).collect()
}

impl<'a> Profiles<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, ProfileError> {
        conn.execute_batch(SCHEMA).map_err(internal)?;
        let has_routing: bool = conn
            .prepare("PRAGMA table_info(library_folder)")
            .and_then(|mut s| {
                let names = s
                    .query_map([], |r| r.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(names.iter().any(|n| n == "routing_tags"))
            })
            .map_err(internal)?;
        if !has_routing {
            conn.execute(
                "ALTER TABLE library_folder ADD COLUMN routing_tags TEXT NOT NULL DEFAULT '[]'",
                [],
            )
            .map_err(internal)?;
        }
        for (key, name, description, kinds, definition) in defaults() {
            let mut def = definition;
            def["acquisitionReady"] = json!(false);
            conn.execute(
                "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING",
                params![key, name, description, kinds.to_string(), def.to_string()],
            )
            .map_err(internal)?;
        }
        // Upgrade the exact unedited first movie default; keep any edits.
        let stored: Option<String> = conn
            .query_row(
                "SELECT definition FROM quality_profile WHERE source_key='gather:movie-balanced'",
                [],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        if let Some(text) = stored {
            if serde_json::from_str::<Value>(&text).ok()
                == Some(json!({"preferredResolution": 2160, "targetSizeGB": [18, 20], "acquisitionReady": false}))
            {
                if let Some((_, _, description, _, definition)) =
                    defaults().into_iter().find(|(k, ..)| *k == "gather:movie-balanced")
                {
                    let mut def = definition;
                    def["acquisitionReady"] = json!(false);
                    conn.execute(
                        "UPDATE quality_profile SET description=?,definition=? WHERE source_key='gather:movie-balanced'",
                        params![description, def.to_string()],
                    )
                    .map_err(internal)?;
                }
            }
        }
        for (kind, key) in MEDIA
            .iter()
            .zip(["gather:movie-balanced", "gather:tv-balanced", "gather:anime-720p"])
        {
            let profile: i64 = conn
                .query_row(
                    "SELECT id FROM quality_profile WHERE source_key=?",
                    params![key],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            conn.execute(
                "INSERT INTO profile_default VALUES(?,?) ON CONFLICT DO NOTHING",
                params![kind, profile],
            )
            .map_err(internal)?;
        }
        Ok(Self { db: conn })
    }

    pub fn admin(principal: &User) -> Result<(), ProfileError> {
        if !principal.is_admin {
            return Err(ProfileError::Forbidden(
                "Only administrators can manage quality profiles or library folders".to_string(),
            ));
        }
        Ok(())
    }

    pub fn all(&self) -> Result<Vec<Value>, ProfileError> {
        let mut stmt = self
            .db
            .prepare("SELECT id,name,description,media_types,definition FROM quality_profile ORDER BY id")
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |r| {
                let kinds: String = r.get(3)?;
                let definition: String = r.get(4)?;
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, kinds, definition))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(|(id, name, description, kinds, definition)| {
                json!({
                    "id": id, "name": name, "description": description,
                    "mediaTypes": serde_json::from_str::<Value>(&kinds).unwrap_or(json!([])),
                    "definition": serde_json::from_str::<Value>(&definition).unwrap_or(json!({}))
                })
            })
            .collect())
    }

    fn profile_row(&self, profile_id: i64) -> Result<Option<(String, String, String)>, ProfileError> {
        self.db
            .query_row(
                "SELECT source_key,media_types,definition FROM quality_profile WHERE id=?",
                params![profile_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(internal)
    }

    /// Save the full quality profile editor: ordered quality tiers, cutoff,
    /// upgrade monitoring, score thresholds and custom-format scores.
    /// Existing copies and unrelated profile settings are preserved.
    pub fn save_full(
        &self,
        principal: &User,
        profile_id: i64,
        body: &Value,
    ) -> Result<Value, ProfileError> {
        Self::admin(principal)?;
        let Some(object) = body.as_object() else {
            return Err(ProfileError::Invalid("Check the quality profile fields.".into()));
        };
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "name" | "description" | "qualities" | "cutoff" | "upgradeAllowed" | "minFormatScore" | "cutoffFormatScore" | "formats"))
        {
            return Err(ProfileError::Invalid("Check the quality profile fields.".into()));
        }
        let row = self
            .db
            .query_row(
                "SELECT name,description,media_types,definition FROM quality_profile WHERE id=?",
                params![profile_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((name, description, media_types, stored)) = row else {
            return Err(ProfileError::Invalid("Choose a quality profile.".into()));
        };
        let mut definition: Value = serde_json::from_str(&stored).unwrap_or(json!({}));
        let media: Vec<String> = serde_json::from_str(&media_types).unwrap_or_default();
        let application = definition
            .get("application")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| if media.iter().any(|k| k == "movie") { "radarr".into() } else { "sonarr".into() });

        let new_name = match object.get("name") {
            Some(Value::String(value)) => {
                let value = value.trim().to_string();
                if value.is_empty() || value.chars().count() > 80 {
                    return Err(ProfileError::Invalid("Use a profile name of 1–80 characters.".into()));
                }
                value
            }
            Some(_) => return Err(ProfileError::Invalid("Use a profile name of 1–80 characters.".into())),
            None => name.clone(),
        };
        let new_description = match object.get("description") {
            Some(Value::String(value)) => {
                let value = value.trim().to_string();
                if value.chars().count() > 500 {
                    return Err(ProfileError::Invalid("Use a description up to 500 characters.".into()));
                }
                value
            }
            Some(_) => return Err(ProfileError::Invalid("Use a description up to 500 characters.".into())),
            None => description.clone(),
        };

        let existing_items: Vec<Value> = definition
            .get("profile")
            .and_then(|p| p.get("items"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let items: Vec<Value> = if let Some(qualities) = object.get("qualities") {
            let Some(rows) = qualities.as_array() else {
                return Err(ProfileError::Invalid("Choose the quality order and allowed qualities.".into()));
            };
            if rows.is_empty() || rows.len() > 12 {
                return Err(ProfileError::Invalid("Choose between 1 and 12 quality tiers.".into()));
            }
            let mut out: Vec<Value> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for row in rows {
                let Some(row) = row.as_object() else {
                    return Err(ProfileError::Invalid("Choose the quality order and allowed qualities.".into()));
                };
                if row.keys().any(|key| !matches!(key.as_str(), "name" | "allowed")) {
                    return Err(ProfileError::Invalid("Choose the quality order and allowed qualities.".into()));
                }
                let Some(tier) = row.get("name").and_then(Value::as_str).map(str::trim) else {
                    return Err(ProfileError::Invalid("Choose the quality order and allowed qualities.".into()));
                };
                if tier.is_empty() || tier.chars().count() > 80 || seen.iter().any(|value| value == tier) {
                    return Err(ProfileError::Invalid("Use each quality tier once.".into()));
                }
                let allowed = row.get("allowed").and_then(Value::as_bool).unwrap_or(false);
                if !known_tier(tier) {
                    return Err(ProfileError::Invalid("Choose a supported quality tier.".into()));
                }
                seen.push(tier.to_string());
                out.push(json!({
                    "name": tier,
                    "allowed": allowed,
                    "items": tier_items(tier, application.as_str())
                }));
            }
            out
        } else if existing_items.is_empty() {
            let default_allowed: Vec<&str> = if application == "radarr" && media.iter().any(|k| k == "movie") {
                vec!["UHD-2160p", "HD-1080p", "HD-720p", "SD-480p"]
            } else {
                vec!["HD-1080p", "HD-720p", "SD-480p"]
            };
            default_allowed
                .iter()
                .map(|tier| json!({"name": tier, "allowed": true, "items": tier_items(tier, application.as_str())}))
                .collect()
        } else {
            existing_items
        };
        let allowed_tiers: Vec<String> = items
            .iter()
            .filter(|tier| tier.get("allowed").and_then(Value::as_bool) == Some(true))
            .filter_map(|tier| tier.get("name").and_then(Value::as_str).map(str::to_string))
            .collect();
        if allowed_tiers.is_empty() {
            return Err(ProfileError::Invalid("Allow at least one quality tier.".into()));
        }
        let existing_cutoff = definition
            .get("profile")
            .and_then(|p| p.get("cutoff"))
            .and_then(Value::as_str)
            .map(str::to_string);
        let cutoff = match object.get("cutoff") {
            Some(Value::String(value)) => value.clone(),
            Some(Value::Null) | None => existing_cutoff.unwrap_or_else(|| allowed_tiers[0].clone()),
            Some(_) => return Err(ProfileError::Invalid("Choose a cutoff quality that is allowed.".into())),
        };
        if !allowed_tiers.iter().any(|tier| tier == &cutoff) {
            return Err(ProfileError::Invalid("Choose a cutoff quality that is allowed.".into()));
        }
        let upgrade_allowed = match object.get("upgradeAllowed") {
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(ProfileError::Invalid("Choose whether to monitor better copies.".into())),
            None => definition
                .get("profile")
                .and_then(|p| p.get("upgradeAllowed"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        };
        let score = |key: &str, fallback: i64| -> Result<i64, ProfileError> {
            match object.get(key) {
                None | Some(Value::Null) => Ok(fallback),
                Some(value) => value
                    .as_i64()
                    .filter(|n| (-10_000..=10_000).contains(n))
                    .ok_or_else(|| ProfileError::Invalid("Use custom format scores between -10000 and 10000.".into())),
            }
        };
        let min_score = score(
            "minFormatScore",
            definition.get("profile").and_then(|p| p.get("minFormatScore")).and_then(Value::as_i64).unwrap_or(0),
        )?;
        let cutoff_score = score(
            "cutoffFormatScore",
            definition.get("profile").and_then(|p| p.get("cutoffFormatScore")).and_then(Value::as_i64).unwrap_or(0),
        )?;
        let min_upgrade = definition
            .get("profile")
            .and_then(|p| p.get("minUpgradeFormatScore"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let mut formats: Vec<Value> = definition
            .get("formats")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(updates) = object.get("formats") {
            let Some(updates) = updates.as_array() else {
                return Err(ProfileError::Invalid("Use custom format scores between -10000 and 10000.".into()));
            };
            for update in updates {
                let Some(update) = update.as_object() else {
                    return Err(ProfileError::Invalid("Use custom format scores between -10000 and 10000.".into()));
                };
                if update.keys().any(|key| !matches!(key.as_str(), "name" | "score")) {
                    return Err(ProfileError::Invalid("Check the custom format scores.".into()));
                }
                let Some(format_name) = update.get("name").and_then(Value::as_str) else {
                    return Err(ProfileError::Invalid("Check the custom format scores.".into()));
                };
                let new_score = update
                    .get("score")
                    .and_then(Value::as_i64)
                    .filter(|n| (-10_000..=10_000).contains(n))
                    .ok_or_else(|| ProfileError::Invalid("Use custom format scores between -10000 and 10000.".into()))?;
                let Some(found) = formats
                    .iter_mut()
                    .find(|value| value.get("name").and_then(Value::as_str) == Some(format_name))
                else {
                    return Err(ProfileError::Invalid("Choose a custom format that exists.".into()));
                };
                if let Some(found) = found.as_object_mut() {
                    found.insert("score".into(), json!(new_score));
                }
            }
        }
        let has_source = definition
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty());
        let max_size = definition
            .get("maxSizeGB")
            .cloned()
            .unwrap_or(json!(100));
        if let Some(obj) = definition.as_object_mut() {
            obj.insert("application".into(), json!(application));
            if !has_source {
                obj.insert("source".into(), json!("stories-on-hand:profile-editor"));
            }
            obj.insert("implementationStatus".into(), json!("custom-formats-v1"));
            obj.insert("acquisitionReady".into(), json!(true));
            obj.insert("maxSizeGB".into(), max_size);
            obj.insert("profile".into(), json!({
                "cutoff": cutoff,
                "upgradeAllowed": upgrade_allowed,
                "minFormatScore": min_score,
                "cutoffFormatScore": cutoff_score,
                "minUpgradeFormatScore": min_upgrade,
                "items": items
            }));
            obj.insert("formats".into(), Value::Array(formats));
            let video = obj
                .entry("videoPolicy".to_string())
                .or_insert_with(|| json!({"sizes": [], "upgrades": upgrade_allowed, "seasonPacks": false, "corrections": "ignore"}));
            if let Some(video) = video.as_object_mut() {
                video.insert("upgrades".into(), json!(upgrade_allowed));
            }
        }
        self.db
            .execute(
                "UPDATE quality_profile SET name=?,description=?,definition=? WHERE id=?",
                params![new_name, new_description, definition.to_string(), profile_id],
            )
            .map_err(internal)?;
        // A guide/profile-database profile edited here becomes a local tweak:
        // upstream pulls propose instead of overwriting it.
        crate::profilarr::mark_profile_user_owned(self.db, profile_id)
            .map_err(|e| ProfileError::Invalid(e))?;
        Ok(json!({
            "id": profile_id,
            "name": new_name,
            "description": new_description,
            "mediaTypes": media,
            "definition": definition
        }))
    }

    pub fn validate(&self, kind: &str, profile_id: Option<i64>) -> Result<(), ProfileError> {
        let Some(profile_id) = profile_id else {
            return Err(ProfileError::Invalid(
                "Choose a media type and a quality profile".to_string(),
            ));
        };
        if !MEDIA.contains(&kind) {
            return Err(ProfileError::Invalid(
                "Choose a media type and a quality profile".to_string(),
            ));
        }
        let Some((source_key, media_types, definition)) = self.profile_row(profile_id)? else {
            return Err(ProfileError::Invalid(
                "This profile does not support the selected media type".to_string(),
            ));
        };
        let kinds: Vec<String> = serde_json::from_str::<Vec<String>>(&media_types).unwrap_or_default();
        if !kinds.iter().any(|k| k == kind) {
            return Err(ProfileError::Invalid(
                "This profile does not support the selected media type".to_string(),
            ));
        }
        let def: Value = serde_json::from_str(&definition).unwrap_or(json!({}));
        if source_key.starts_with("arr-profile:")
            && def.get("acquisitionReady").and_then(Value::as_bool) != Some(true)
        {
            return Err(ProfileError::Invalid(
                "This imported profile is a review-only draft. Choose a profile with supported rules.".to_string(),
            ));
        }
        Ok(())
    }

    pub fn defaults(&self) -> Result<BTreeMap<String, i64>, ProfileError> {
        let mut stmt = self.db.prepare("SELECT kind,profile_id FROM profile_default").map_err(internal)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        Ok(rows.into_iter().collect())
    }

    pub fn set_default(&self, principal: &User, kind: &str, profile_id: i64) -> Result<(), ProfileError> {
        Self::admin(principal)?;
        self.validate(kind, Some(profile_id))?;
        self.db
            .execute(
                "UPDATE profile_default SET profile_id=? WHERE kind=?",
                params![profile_id, kind],
            )
            .map_err(internal)?;
        Ok(())
    }

    pub fn folder_values(
        &self,
        principal: &User,
        name: Option<&str>,
        path: Option<&str>,
        kind: Option<&str>,
        profile_id: Option<i64>,
    ) -> Result<(String, String, String, Option<i64>), ProfileError> {
        Self::admin(principal)?;
        let kind = kind.unwrap_or("");
        let name_text = name.unwrap_or("").trim().to_string();
        if !crate::content_policy::VIDEO.contains(&kind) || !(1..=100).contains(&name_text.chars().count()) {
            return Err(ProfileError::Invalid(
                "A folder name and media type are required".to_string(),
            ));
        }
        let Some(path) = path else {
            return Err(ProfileError::Invalid(
                "Enter an absolute library folder path".to_string(),
            ));
        };
        let path_len = path.chars().count();
        if !(2..=500).contains(&path_len)
            || !path.starts_with('/')
            || path.contains(['\0', '\n', '\r'])
            || Path::new(path)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(ProfileError::Invalid(
                "Enter an absolute library folder path".to_string(),
            ));
        }
        if let Some(pid) = profile_id {
            self.validate(kind, Some(pid))?;
        }
        Ok((name_text, normalize_posix(path), kind.to_string(), profile_id))
    }

    pub fn save_folder(
        &self,
        principal: &User,
        name: Option<&str>,
        path: Option<&str>,
        kind: Option<&str>,
        profile_id: Option<i64>,
        identity: Option<i64>,
    ) -> Result<i64, ProfileError> {
        let (name, normalized, kind, profile_id) =
            self.folder_values(principal, name, path, kind, profile_id)?;
        match identity {
            None => {
                self.db
                    .execute(
                        "INSERT INTO library_folder(name,path,kind,profile_id) VALUES(?,?,?,?)",
                        params![name.trim(), normalized, kind, profile_id],
                    )
                    .map_err(internal)?;
                Ok(self.db.last_insert_rowid())
            }
            Some(id) => {
                let changed = self
                    .db
                    .execute(
                        "UPDATE library_folder SET name=?,path=?,kind=?,profile_id=? WHERE id=? AND kind IN ('movie','movies','tv','anime')",
                        params![name.trim(), normalized, kind, profile_id, id],
                    )
                    .map_err(internal)?;
                if changed == 0 {
                    return Err(ProfileError::Invalid("Unknown library folder".to_string()));
                }
                Ok(id)
            }
        }
    }

    pub fn folders(&self) -> Result<Vec<Value>, ProfileError> {
        let mut stmt = self
            .db
            .prepare(
                "SELECT f.*,coalesce(f.profile_id,d.profile_id) AS effectiveProfileId,coalesce(p.name,'Original format') AS effectiveProfile \
                 FROM library_folder f LEFT JOIN profile_default d ON d.kind=f.kind \
                 LEFT JOIN quality_profile p ON p.id=coalesce(f.profile_id,d.profile_id) WHERE f.kind IN ('movie','movies','tv','anime') ORDER BY f.id",
            )
            .map_err(internal)?;
        let column_names: Vec<String> = stmt.column_names().iter().map(|s| s.to_string()).collect();
        let rows = stmt
            .query_map([], |r| {
                let mut map = Map::new();
                for (i, name) in column_names.iter().enumerate() {
                    let value = match r.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(n) => json!(n),
                        rusqlite::types::ValueRef::Real(f) => json!(f),
                        rusqlite::types::ValueRef::Text(t) => json!(String::from_utf8_lossy(t)),
                        rusqlite::types::ValueRef::Blob(b) => json!(String::from_utf8_lossy(b)),
                    };
                    map.insert(name.clone(), value);
                }
                Ok(Value::Object(map))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        let mut out = Vec::new();
        for mut row in rows {
            let routing = row
                .as_object_mut()
                .and_then(|m| m.remove("routing_tags"))
                .unwrap_or(json!([]));
            let routing_tags: Value = match routing {
                Value::String(s) => serde_json::from_str(&s).unwrap_or(json!([])),
                other => other,
            };
            let id = row.get("id").and_then(Value::as_i64).unwrap_or(0);
            let profile_id = row.get("profile_id").cloned().unwrap_or(Value::Null);
            let obj = row.as_object_mut().unwrap();
            obj.insert("routingTags".into(), routing_tags);
            obj.insert("scanOnly".into(), json!(scan_only_folder(self.db, id)?));
            obj.insert(
                "profileMode".into(),
                json!(if profile_id.is_null() { "default" } else { "custom" }),
            );
            out.push(row);
        }
        Ok(out)
    }

    pub fn save_guide_draft(
        &self,
        principal: &User,
        application: &str,
        path: &str,
        revision: &str,
        profile: &Value,
    ) -> Result<i64, ProfileError> {
        Self::admin(principal)?;
        let kinds = if application == "radarr" { json!(["movie"]) } else { json!(["tv", "anime"]) };
        let key = format!("trash:{path}@{revision}");
        let definition = json!({
            "source": "TRaSH-Guides/Guides", "revision": revision, "profile": profile,
            "acquisitionReady": false, "implementationStatus": "configuration-preview"
        });
        let description = strip_html(profile.get("trash_description").and_then(Value::as_str).unwrap_or(""));
        let name = profile.get("name").and_then(Value::as_str).unwrap_or("Imported profile");
        let description = if description.is_empty() {
            "Imported official quality profile.".to_string()
        } else {
            description
        };
        self.db
            .execute(
                "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) ON CONFLICT DO NOTHING",
                params![key, name, description, kinds.to_string(), definition.to_string()],
            )
            .map_err(internal)?;
        self.db
            .query_row(
                "SELECT id FROM quality_profile WHERE source_key=?",
                params![key],
                |r| r.get(0),
            )
            .map_err(internal)
    }

    pub fn save_reviewed_guide(
        &self,
        principal: &User,
        path: &str,
        definition: &Value,
    ) -> Result<i64, ProfileError> {
        Self::admin(principal)?;
        custom_formats::validate_formats(
            definition.get("formats").unwrap_or(&json!([])),
            definition.get("application").and_then(Value::as_str).unwrap_or(""),
        )
        .map_err(ProfileError::Invalid)?;
        if definition.get("acquisitionReady") != Some(&Value::Bool(true))
            || definition.get("implementationStatus").and_then(Value::as_str) != Some("custom-formats-v1")
        {
            return Err(ProfileError::Invalid(
                "Review a supported guide profile before activating it.".to_string(),
            ));
        }
        let application = definition.get("application").and_then(Value::as_str).unwrap_or("");
        let kinds = if application == "radarr" { json!(["movie"]) } else { json!(["tv", "anime"]) };
        let revision = definition.get("revision").and_then(Value::as_str).unwrap_or("");
        let key = format!("trash:{path}@{revision}");
        let profile = definition.get("profile").cloned().unwrap_or(json!({}));
        let description = strip_html(profile.get("trash_description").and_then(Value::as_str).unwrap_or(""));
        let description = if description.is_empty() {
            "Official guide rules evaluated natively.".to_string()
        } else {
            description
        };
        let name = profile.get("name").and_then(Value::as_str).unwrap_or("Imported profile");
        self.db
            .execute(
                "INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) \
                 ON CONFLICT(source_key) DO UPDATE SET name=excluded.name,description=excluded.description,\
                 media_types=excluded.media_types,definition=excluded.definition",
                params![key, name, description, kinds.to_string(), definition.to_string()],
            )
            .map_err(internal)?;
        self.db
            .query_row(
                "SELECT id FROM quality_profile WHERE source_key=?",
                params![key],
                |r| r.get(0),
            )
            .map_err(internal)
    }
}


fn known_tier(tier: &str) -> bool {
    matches!(tier, "UHD-2160p" | "HD-1080p" | "HD-720p" | "SD-480p")
}

fn tier_items(tier: &str, application: &str) -> Vec<&'static str> {
    match tier {
        "UHD-2160p" => if application == "radarr" {
            vec!["Remux-2160p", "Bluray-2160p", "WEBDL-2160p", "WEBRip-2160p", "HDTV-2160p"]
        } else {
            vec!["Bluray-2160p Remux", "Remux-2160p", "Bluray-2160p", "WEBDL-2160p", "WEBRip-2160p", "HDTV-2160p"]
        },
        "HD-1080p" => if application == "radarr" {
            vec!["Remux-1080p", "Bluray-1080p", "WEBDL-1080p", "WEBRip-1080p", "HDTV-1080p", "Raw-HD"]
        } else {
            vec!["Bluray-1080p Remux", "Remux-1080p", "Bluray-1080p", "WEBDL-1080p", "WEBRip-1080p", "HDTV-1080p", "Raw-HD"]
        },
        "HD-720p" => vec!["Bluray-720p", "WEBDL-720p", "WEBRip-720p", "HDTV-720p"],
        "SD-480p" => vec!["DVD", "WEBDL-480p", "WEBRip-480p", "HDTV-480p", "SDTV"],
        _ => vec![],
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY);\
             CREATE TABLE gather_user(id INTEGER PRIMARY KEY);",
        )
        .unwrap();
        Profiles::new(&c).unwrap();
        c
    }

    fn colorful(id: i64) -> User {
        User { id, username: "a".into(), display_name: "A".into(), is_admin: true, can_request: false }
    }

    #[test]
    fn defaults_validate_and_folder_paths() {
        let c = conn();
        let p = Profiles::new(&c).unwrap();
        let all = p.all().unwrap();
        assert_eq!(all.len(), 3);
        let admin = colorful(1);
        let member = User { is_admin: false, ..colorful(2) };
        assert!(matches!(Profiles::admin(&member).unwrap_err(), ProfileError::Forbidden(_)));
        let defaults = p.defaults().unwrap();
        assert_eq!(defaults.len(), 3);
        let movie_id = defaults["movie"];
        assert!(p.validate("movie", Some(movie_id)).is_ok());
        assert!(p.validate("tv", Some(movie_id)).is_err());
        assert!(p.validate("music", Some(movie_id)).is_err());
        // Folder validation rejects relative paths, traversal and bad names.
        assert!(p.folder_values(&admin, Some("Archive"), Some("/lib/archive"), Some("book"), None).is_err());
        assert!(p.folder_values(&admin, Some("Movies"), Some("relative"), Some("movie"), None).is_err());
        assert!(p.folder_values(&admin, Some("Movies"), Some("/lib/../etc"), Some("movie"), None).is_err());
        assert!(p.folder_values(&admin, Some(" "), Some("/lib"), Some("movie"), None).is_err());
        let (name, path, kind, pid) = p.folder_values(&admin, Some(" Movies "), Some("/lib//movies/"), Some("movie"), Some(movie_id)).unwrap();
        assert_eq!(name, "Movies");
        assert_eq!(path, "/lib/movies");
        assert_eq!(kind, "movie");
        assert_eq!(pid, Some(movie_id));
        let id = p.save_folder(&admin, Some("Movies"), Some("/lib/movies"), Some("movie"), Some(movie_id), None).unwrap();
        let folders = p.folders().unwrap();
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0]["name"], "Movies");
        assert_eq!(folders[0]["profileMode"], "custom");
        assert_eq!(folders[0]["scanOnly"], false);
        assert_eq!(folders[0]["routingTags"], json!([]));
        assert!(p.save_folder(&admin, Some("Other"), Some("/lib/other"), Some("movie"), None, Some(999)).is_err());
        assert_eq!(p.save_folder(&admin, Some("Renamed"), Some("/lib/movies"), Some("movie"), None, Some(id)).unwrap(), id);
        assert_eq!(p.folders().unwrap()[0]["name"], "Renamed");
    }

    #[test]
    fn routing_tags_select_folders_by_evidence() {
        let c = conn();
        let p = Profiles::new(&c).unwrap();
        let admin = colorful(1);
        p.save_folder(&admin, Some("Movies"), Some("/lib/movies"), Some("movie"), None, None).unwrap();
        let asian = p.save_folder(&admin, Some("Asian Movies"), Some("/lib/asian"), Some("movie"), None, None).unwrap();
        c.execute(
            "UPDATE library_folder SET routing_tags=? WHERE id=?",
            params![r#"["origin:JP"]"#, asian],
        )
        .unwrap();
        assert!(has_routing_rules(&c, "movie").unwrap());
        let item = json!({"kind":"movie","destination":"Movies","provider":"tmdb","originCountries":["JP"],"spokenLanguages":["ja"],"language":"ja"});
        let f = library_folder(&c, &item).unwrap().unwrap();
        assert_eq!(f.name, "Asian Movies");
        // Non-matching title falls back to the untagged Movies folder.
        let other = json!({"kind":"movie","destination":"Movies","provider":"tmdb","originCountries":["US"],"language":"en"});
        assert_eq!(library_folder(&c, &other).unwrap().unwrap().name, "Movies");
        // Explicit folderId bypasses routing.
        let explicit = json!({"kind":"movie","provider":"tmdb","_requestOptions":{"folderId":asian}});
        assert_eq!(library_folder(&c, &explicit).unwrap().unwrap().name, "Asian Movies");
    }
}
