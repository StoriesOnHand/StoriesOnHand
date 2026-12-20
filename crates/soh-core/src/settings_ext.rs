//! Settings/profile services ported from the Python web layer.
//!
//! Network and worker orchestration stay outside core. Update HTTP responses are
//! parsed from caller-provided bytes, and upgrade helpers only schedule or mutate
//! SQLite state.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const MAX_ARR_PROFILES: usize = 40;
pub const MAX_UPDATE_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingsError {
    Invalid(String),
    Forbidden(String),
    Conflict(String),
    Upstream(String),
    Internal(String),
}

impl SettingsError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::Conflict(v)
            | Self::Upstream(v)
            | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) => 409,
            Self::Upstream(_) => 502,
            Self::Internal(_) => 500,
        }
    }
}

impl std::fmt::Display for SettingsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message())
    }
}
impl std::error::Error for SettingsError {}
fn internal(error: impl std::fmt::Display) -> SettingsError {
    SettingsError::Internal(error.to_string())
}
fn invalid(message: impl Into<String>) -> SettingsError {
    SettingsError::Invalid(message.into())
}

// -- Arr quality profiles ----------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ArrPreview {
    pub incoming: Vec<Value>,
    pub view: Vec<Value>,
    pub warnings: Vec<String>,
}

fn safe_name(value: Option<&Value>) -> Result<String, SettingsError> {
    let value = value
        .and_then(Value::as_str)
        .ok_or_else(|| invalid("A source name could not be represented safely."))?;
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 120 || value.chars().any(|c| c.is_control())
    {
        return Err(invalid("A source name could not be represented safely."));
    }
    Ok(trimmed.to_string())
}
fn positive_id(value: Option<&Value>) -> Result<i64, SettingsError> {
    value
        .and_then(Value::as_i64)
        .filter(|v| *v > 0 && *v <= i32::MAX as i64)
        .ok_or_else(|| invalid("A source identity is missing or invalid."))
}
fn int32(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_i64)
        .filter(|v| (i32::MIN as i64..=i32::MAX as i64).contains(v))
}
fn quality_name(row: &Value) -> Result<String, SettingsError> {
    safe_name(
        row.get("quality")
            .and_then(Value::as_object)
            .and_then(|q| q.get("name")),
    )
    .map_err(|_| invalid("A quality entry is incomplete."))
}
fn recognizable(kind: &str, name: &str) -> bool {
    if ["DVD", "BR-DISK", "Raw-HD", "SDTV"].contains(&name) {
        return true;
    }
    let pattern = if kind == "radarr" {
        r"^(?:(?:HDTV|WEBDL|WEBRip|Bluray)-(?:480|576|720|1080|2160)p|Remux-(?:1080|2160)p)$"
    } else {
        r"^(?:(?:HDTV|WEBDL|WEBRip|Bluray)-(?:480|576|720|1080|2160)p|Bluray-(?:1080|2160)p Remux)$"
    };
    Regex::new(pattern).unwrap().is_match(name)
}
fn python_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c <= '\u{1f}' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if c.is_ascii() => out.push(c),
            c => {
                let code = c as u32;
                if code <= 0xffff {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    let adjusted = code - 0x10000;
                    out.push_str(&format!(
                        "\\u{:04x}\\u{:04x}",
                        0xd800 + (adjusted >> 10),
                        0xdc00 + (adjusted & 0x3ff)
                    ));
                }
            }
        }
    }
    out.push('"');
    out
}

/// Python `json.dumps(value, sort_keys=True, separators=(',', ':'))`, including
/// its default ASCII escaping, because the digest is a cross-runtime identity.
fn python_json(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Bool(true) => "true".into(),
        Value::Bool(false) => "false".into(),
        Value::Number(number) => number.to_string(),
        Value::String(text) => python_string(text),
        Value::Array(rows) => format!(
            "[{}]",
            rows.iter().map(python_json).collect::<Vec<_>>().join(",")
        ),
        Value::Object(map) => {
            let sorted: BTreeMap<_, _> = map.iter().collect();
            format!(
                "{{{}}}",
                sorted
                    .into_iter()
                    .map(|(key, value)| format!("{}:{}", python_string(key), python_json(value)))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
    }
}
fn digest(value: &Value) -> String {
    format!("{:x}", Sha256::digest(python_json(value).as_bytes()))
}
fn arr_rule(row: &Value) -> Result<Value, SettingsError> {
    let object = row
        .as_object()
        .ok_or_else(|| invalid("Invalid condition."))?;
    let pairs = object
        .get("fields")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("Invalid condition fields."))?;
    if pairs.len() > 4 {
        return Err(invalid("Invalid condition fields."));
    }
    let mut fields = Map::new();
    for pair in pairs {
        let p = pair
            .as_object()
            .ok_or_else(|| invalid("Invalid condition fields."))?;
        let name = p
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid condition fields."))?;
        if fields
            .insert(
                name.to_string(),
                p.get("value").cloned().unwrap_or(Value::Null),
            )
            .is_some()
        {
            return Err(invalid("Duplicate condition field."));
        }
    }
    Ok(
        json!({"implementation":object.get("implementation").cloned().unwrap_or(Value::Null),
        "negate":object.get("negate").cloned().unwrap_or(Value::Null),
        "required":object.get("required").cloned().unwrap_or(Value::Null),"fields":fields}),
    )
}

fn convert_arr_profile(
    kind: &str,
    row: &Value,
    formats: &HashMap<i64, Value>,
) -> Result<Value, SettingsError> {
    if !["radarr", "sonarr"].contains(&kind) {
        return Err(invalid("Choose Radarr or Sonarr."));
    }
    let object = row
        .as_object()
        .ok_or_else(|| invalid("Not a profile record."))?;
    let source_id = positive_id(object.get("id"))?;
    let name = safe_name(object.get("name"))?;
    let raw_items = object
        .get("items")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty() && v.len() <= 80)
        .ok_or_else(|| {
            invalid("The quality or format list is missing or exceeds the import limit.")
        })?;
    let scores = object
        .get("formatItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if scores.len() > 256 {
        return Err(invalid(
            "The quality or format list is missing or exceeds the import limit.",
        ));
    }
    let mut issues = Vec::<String>::new();
    let mut tiers = Vec::new();
    let mut cutoff: Option<String> = None;
    let mut seen = HashSet::new();
    for entry in raw_items.iter().rev() {
        let e = entry
            .as_object()
            .ok_or_else(|| invalid("A quality entry is missing its enabled state."))?;
        let allowed = e
            .get("allowed")
            .and_then(Value::as_bool)
            .ok_or_else(|| invalid("A quality entry is missing its enabled state."))?;
        let children = e
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if children.len() > 60 {
            return Err(invalid("A quality group could not be read."));
        }
        let (label, leaves, identity, tier) = if children.is_empty() {
            let label = quality_name(entry)?;
            let id = int32(
                e.get("quality")
                    .and_then(Value::as_object)
                    .and_then(|q| q.get("id")),
            );
            (
                label.clone(),
                vec![label.clone()],
                id,
                json!({"name":label,"allowed":allowed}),
            )
        } else {
            let label = safe_name(e.get("name"))?;
            let leaves = children
                .iter()
                .rev()
                .map(quality_name)
                .collect::<Result<Vec<_>, _>>()?;
            let id = int32(e.get("id"));
            (
                label.clone(),
                leaves.clone(),
                id,
                json!({"name":label,"allowed":allowed,"items":leaves}),
            )
        };
        let unique: HashSet<_> = leaves.iter().collect();
        if identity.is_none_or(|id| id < 0)
            || unique.len() != leaves.len()
            || leaves.iter().any(|q| seen.contains(q))
        {
            return Err(invalid(
                "Quality identifiers or group members are ambiguous.",
            ));
        }
        seen.extend(leaves.iter().cloned());
        if int32(object.get("cutoff")) == identity {
            cutoff = allowed.then(|| label.clone());
        }
        if allowed && leaves.iter().any(|q| !recognizable(kind, q)) {
            issues.push(format!("Unsupported enabled quality in {label}."));
        }
        tiers.push(tier);
    }
    if !tiers.iter().any(|v| v["allowed"] == true) {
        issues.push("The source does not allow any quality.".into());
    }
    let tier_names: HashSet<_> = tiers.iter().filter_map(|v| v["name"].as_str()).collect();
    if tier_names.len() != tiers.len() {
        issues.push("Multiple quality groups use the same name.".into());
    }
    let upgrade = object
        .get("upgradeAllowed")
        .cloned()
        .unwrap_or(json!(false))
        .as_bool()
        .ok_or_else(|| invalid("The source upgrade setting is invalid."))?;
    if upgrade && cutoff.is_none() {
        issues.push("The upgrade cutoff does not identify an enabled tier.".into());
    }
    let mut thresholds = Map::new();
    for key in [
        "minFormatScore",
        "cutoffFormatScore",
        "minUpgradeFormatScore",
    ] {
        let value = object.get(key).cloned().unwrap_or(json!(0));
        if int32(Some(&value)).is_none() {
            return Err(invalid("Invalid format score threshold."));
        }
        thresholds.insert(key.into(), value);
    }
    if object
        .get("language")
        .is_some_and(|v| !v.is_null() && v.get("id").and_then(Value::as_i64) != Some(-1))
    {
        issues.push("Source language restriction needs separate review.".into());
    }
    let mut original_scores = Vec::new();
    let mut evaluator = Vec::new();
    let mut used = HashSet::new();
    for score in scores {
        let score_value = int32(score.get("score"))
            .ok_or_else(|| invalid("A custom format score could not be read exactly."))?;
        let format_id = positive_id(score.get("format"))?;
        if !used.insert(format_id) {
            return Err(invalid("A custom format has more than one source score."));
        }
        let format = formats.get(&format_id);
        let fallback = json!(format!("Format #{format_id}"));
        let label = safe_name(
            score
                .get("name")
                .or_else(|| format.and_then(|f| f.get("name")))
                .or(Some(&fallback)),
        )?;
        original_scores.push(json!({"id":format_id,"name":label,"score":score_value}));
        if score_value == 0 {
            continue;
        }
        let converted = (|| -> Result<Value, SettingsError> {
            let specs = format
                .and_then(|f| f.get("specifications"))
                .and_then(Value::as_array)
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .ok_or_else(|| invalid("Rules unavailable."))?;
            let rules = specs.iter().map(arr_rule).collect::<Result<Vec<_>, _>>()?;
            let value = json!({"id":format_id.to_string(),"name":label,"score":score_value,"specifications":rules});
            crate::custom_formats::validate_formats(&json!([value.clone()]), kind)
                .map_err(invalid)?;
            Ok(value)
        })();
        match converted {
            Ok(v) => evaluator.push(v),
            Err(_) => issues.push(format!("Unsupported or missing rules for {label}.")),
        }
    }
    if crate::custom_formats::validate_formats(&json!(evaluator.clone()), kind).is_err() {
        issues.push("The combined custom-format rules exceed native limits.".into());
    }
    let ready = issues.is_empty();
    let mut profile = Map::from_iter([
        ("name".into(), json!(name)),
        ("items".into(), json!(tiers)),
        ("cutoff".into(), cutoff.map_or(Value::Null, Value::String)),
        ("upgradeAllowed".into(), json!(upgrade)),
    ]);
    profile.extend(thresholds);
    let definition = json!({"source":if kind=="sonarr"{"Sonarr"}else{"Radarr"},"arrMigration":true,"application":kind,
        "acquisitionReady":ready,"implementationStatus":if ready{"custom-formats-v1"}else{"arr-review"},"maxSizeGB":500,
        "profile":profile,"arrFormatScores":original_scores,"formats":if ready{json!(evaluator)}else{json!([])},"arrIssues":issues});
    let key = format!("arr-profile:{kind}:{}", digest(&definition));
    Ok(json!({"sourceId":source_id,"key":key,"name":name,"definition":definition}))
}

pub fn preview_arr_profiles(
    db: &Connection,
    kind: &str,
    profiles: &[Value],
    formats: &[Value],
) -> Result<ArrPreview, SettingsError> {
    if profiles.is_empty() {
        return Ok(ArrPreview {
            incoming: vec![],
            view: vec![],
            warnings: vec![],
        });
    }
    if profiles.len() > MAX_ARR_PROFILES {
        return Ok(ArrPreview {
            incoming: vec![],
            view: vec![],
            warnings: vec!["Too many quality profiles were returned. None were staged.".into()],
        });
    }
    let mut by_id = HashMap::new();
    let mut ambiguous = HashSet::new();
    for format in formats {
        if let Some(id) = positive_id(format.get("id")).ok() {
            if by_id.insert(id, format.clone()).is_some() {
                ambiguous.insert(id);
            }
        }
    }
    for id in ambiguous {
        by_id.remove(&id);
    }
    let mut known = BTreeSet::new();
    let mut stmt = db
        .prepare("SELECT source_key FROM quality_profile WHERE source_key LIKE 'arr-profile:%'")
        .map_err(internal)?;
    for key in stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(internal)?
    {
        known.insert(key.map_err(internal)?);
    }
    let mut counts = HashMap::new();
    for row in profiles {
        if let Some(id) = int32(row.get("id")) {
            *counts.entry(id).or_insert(0usize) += 1;
        }
    }
    let mut result = ArrPreview {
        incoming: vec![],
        view: vec![],
        warnings: vec![],
    };
    for (index, row) in profiles.iter().enumerate() {
        let item = match convert_arr_profile(kind, row, &by_id).and_then(|v| {
            if counts
                .get(&v["sourceId"].as_i64().unwrap_or(0))
                .copied()
                .unwrap_or(0)
                > 1
            {
                Err(invalid("Duplicate profile ID."))
            } else {
                Ok(v)
            }
        }) {
            Ok(v) => v,
            Err(e) => {
                result.warnings.push(format!(
                    "Quality profile #{} was skipped. {}",
                    index + 1,
                    e.message()
                ));
                continue;
            }
        };
        let definition = &item["definition"];
        let key = item["key"].as_str().unwrap();
        let duplicate = known.contains(key);
        result.view.push(json!({"id":item["sourceId"],"name":item["name"],"duplicate":duplicate,
            "ready":definition["acquisitionReady"],"issues":definition["arrIssues"],"tiers":definition["profile"]["items"],
            "scores":definition["arrFormatScores"],"cutoff":definition["profile"]["cutoff"],"minimumScore":definition["profile"]["minFormatScore"]}));
        if !duplicate {
            known.insert(key.into());
            result.incoming.push(item);
        }
    }
    Ok(result)
}

pub fn save_arr_profiles(
    db: &Connection,
    kind: &str,
    selected: &[Value],
) -> Result<Vec<Value>, SettingsError> {
    if !["radarr", "sonarr"].contains(&kind) {
        return Err(invalid("Choose Radarr or Sonarr."));
    }
    let description = format!(
        "Imported from {}. Not assigned automatically.",
        if kind == "sonarr" { "Sonarr" } else { "Radarr" }
    );
    let media = if kind == "radarr" {
        json!(["movie"])
    } else {
        json!(["tv", "anime"])
    }
    .to_string();
    let mut applied = Vec::new();
    for item in selected {
        let key = item
            .get("key")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid staged profile."))?;
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid staged profile."))?;
        let serialized = serde_json::to_string(
            item.get("definition")
                .ok_or_else(|| invalid("Invalid staged profile."))?,
        )
        .map_err(internal)?;
        let changed = db.execute("INSERT INTO quality_profile(source_key,name,description,media_types,definition) VALUES(?,?,?,?,?) ON CONFLICT(source_key) DO NOTHING",
            params![key,name,description,media,serialized]).map_err(internal)?;
        if changed != 0 {
            let id = db.last_insert_rowid();
            let snapshot = digest(&json!([name, description, media, serialized]));
            applied.push(json!({"id":id,"key":key,"name":name,"snapshot":snapshot}));
        }
    }
    Ok(applied)
}

pub fn undo_arr_profiles(
    db: &Connection,
    imported: &[Value],
) -> Result<(usize, Vec<Value>), SettingsError> {
    let has_options: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='request_options')",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let mut removed = 0;
    let mut kept = Vec::new();
    for item in imported {
        let id = item["id"]
            .as_i64()
            .ok_or_else(|| invalid("Invalid imported profile receipt."))?;
        let key = item["key"]
            .as_str()
            .ok_or_else(|| invalid("Invalid imported profile receipt."))?;
        let current: Option<(String,String,String,String)> = db.query_row("SELECT name,description,media_types,definition FROM quality_profile WHERE id=? AND source_key=?", params![id,key], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(internal)?;
        let Some((name, description, media, definition)) = current else {
            continue;
        };
        let referenced: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM profile_default WHERE profile_id=? UNION ALL SELECT 1 FROM library_folder WHERE profile_id=? LIMIT 1)", params![id,id], |r| r.get(0)).map_err(internal)?;
        let mut used = false;
        if has_options {
            used = db.query_row("SELECT EXISTS(SELECT 1 FROM request_options WHERE json_extract(CASE WHEN json_valid(settings) THEN settings ELSE '{}' END,'$.profileId')=? LIMIT 1)", [id], |r| r.get(0)).map_err(internal)?;
        }
        let has_jobs: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='acquisition_job')",
                [],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if !used && has_jobs {
            used = db.query_row("SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE detached=0 AND json_extract(CASE WHEN json_valid(unit) THEN unit ELSE '{}' END,'$._requestOptions.profileId')=? LIMIT 1)", [id], |r| r.get(0)).map_err(internal)?;
        }
        let changed = digest(&json!([name, description, media, definition]))
            != item["snapshot"].as_str().unwrap_or("");
        if referenced || used || changed {
            kept.push(item.clone());
            continue;
        }
        removed += db
            .execute(
                "DELETE FROM quality_profile WHERE id=? AND source_key=?",
                params![id, key],
            )
            .map_err(internal)?;
    }
    Ok((removed, kept))
}

// -- Inventory configuration ------------------------------------------------

fn clean_path(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    let mut out = PathBuf::from("/");
    for c in path.components() {
        if let Component::Normal(v) = c {
            out.push(v);
        }
    }
    Some(out)
}
fn inventory_target(
    value: &Value,
    roots: &[PathBuf],
    require_existing: bool,
) -> Result<String, SettingsError> {
    let raw = value
        .as_str()
        .filter(|v| !v.is_empty() && v.chars().count() <= 1000 && !v.chars().any(char::is_control))
        .ok_or_else(|| invalid("Choose an absolute folder inside a mounted library."))?;
    let path = clean_path(Path::new(raw))
        .ok_or_else(|| invalid("Choose an absolute folder inside a mounted library."))?;
    let approved = roots
        .iter()
        .filter_map(|r| clean_path(r))
        .any(|r| path.starts_with(r));
    if !approved || (require_existing && !path.is_dir()) {
        return Err(invalid(
            "The folder must exist inside a mounted library. No folders were created.",
        ));
    }
    Ok(path.to_string_lossy().to_string())
}
fn server_path(value: &str) -> bool {
    if value.is_empty()
        || value.chars().count() > 1000
        || value.chars().any(char::is_control)
        || value.contains("://")
        || value.contains(['?', '#'])
    {
        return false;
    }
    if value.starts_with('/') {
        return !Path::new(value)
            .components()
            .any(|c| c == Component::ParentDir);
    }
    let bytes = value.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
        && !value.replace('\\', "/").split('/').any(|p| p == "..")
}

pub fn validate_inventory_settings(
    body: &Value,
    roots: &[PathBuf],
    require_existing: bool,
) -> Result<Value, SettingsError> {
    let object = body
        .as_object()
        .ok_or_else(|| invalid("Choose valid library matching settings."))?;
    let allowed = [
        "enabled",
        "intervalSeconds",
        "pathMappings",
        "readingRoots",
        "primaryServer",
    ];
    if object.keys().any(|k| !allowed.contains(&k.as_str()))
        || object.get("enabled").and_then(Value::as_bool).is_none()
    {
        return Err(invalid("Choose valid library matching settings."));
    }
    let interval = object
        .get("intervalSeconds")
        .cloned()
        .unwrap_or(json!(600))
        .as_i64()
        .filter(|v| (300..=86400).contains(v))
        .ok_or_else(|| invalid("Choose a refresh interval between 5 minutes and 24 hours."))?;
    let primary = object
        .get("primaryServer")
        .and_then(Value::as_str)
        .unwrap_or("auto");
    if !["auto", "all", "plex", "emby", "jellyfin"].contains(&primary) {
        return Err(invalid(
            "Choose an automatic, individual or combined library source.",
        ));
    }
    let mappings = object
        .get("pathMappings")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let providers = ["plex", "emby", "jellyfin", "audiobookshelf"];
    if mappings.keys().any(|k| !providers.contains(&k.as_str())) {
        return Err(invalid("Choose a supported media server for each mapping."));
    }
    let mut validated = Map::new();
    for (provider, value) in mappings {
        let pairs = value
            .as_array()
            .filter(|v| v.len() <= 30)
            .ok_or_else(|| invalid("Use no more than 30 folder mappings for each server."))?;
        let mut result = Map::new();
        for pair in pairs {
            let p = pair
                .as_object()
                .filter(|m| {
                    m.len() == 2 && m.contains_key("serverPath") && m.contains_key("localPath")
                })
                .ok_or_else(|| {
                    invalid("Each mapping needs a server folder and a mounted local folder.")
                })?;
            let source = p["serverPath"]
                .as_str()
                .filter(|v| server_path(v))
                .ok_or_else(|| {
                    invalid("Use an absolute server folder without a URL or credentials.")
                })?;
            let normalized = source.replace('\\', "/").trim_end_matches('/').to_string();
            if result.contains_key(&normalized) {
                return Err(invalid(
                    "Use distinct absolute server folders without parent traversal.",
                ));
            }
            result.insert(
                normalized,
                json!(inventory_target(&p["localPath"], roots, require_existing)?),
            );
        }
        if !result.is_empty() {
            validated.insert(provider, Value::Object(result));
        }
    }
    let reading = object
        .get("readingRoots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if reading.len() > 30 {
        return Err(invalid("Use no more than 30 reading folders."));
    }
    let kinds = ["book", "audiobook", "manga", "manhwa", "comic", "webtoon"];
    let mut reading_roots = Vec::new();
    for entry in reading {
        let e = entry
            .as_object()
            .filter(|m| m.len() == 2 && m.contains_key("kind") && m.contains_key("path"))
            .ok_or_else(|| invalid("Choose a reading category and mounted folder."))?;
        let kind = e["kind"]
            .as_str()
            .filter(|v| kinds.contains(v))
            .ok_or_else(|| invalid("Choose a reading category and mounted folder."))?;
        let value =
            json!({"kind":kind,"path":inventory_target(&e["path"], roots, require_existing)?});
        if !reading_roots.contains(&value) {
            reading_roots.push(value);
        }
    }
    Ok(
        json!({"enabled":object["enabled"],"interval_seconds":interval,"primary_source":primary,"path_mappings":validated,"reading_roots":reading_roots}),
    )
}

fn settings_to_api(value: &Value) -> Value {
    let mut mappings = Map::new();
    if let Some(source) = value.get("path_mappings").and_then(Value::as_object) {
        for (provider, pairs) in source {
            if let Some(pairs) = pairs.as_object() {
                mappings.insert(
                    provider.clone(),
                    Value::Array(
                        pairs
                            .iter()
                            .map(|(server, local)| json!({"serverPath":server,"localPath":local}))
                            .collect(),
                    ),
                );
            }
        }
    }
    json!({"enabled":value.get("enabled").and_then(Value::as_bool).unwrap_or(false),
        "intervalSeconds":value.get("interval_seconds").and_then(Value::as_i64).unwrap_or(600),
        "primaryServer":value.get("primary_source").and_then(Value::as_str).unwrap_or("auto"),
        "pathMappings":mappings,"readingRoots":value.get("reading_roots").cloned().unwrap_or(json!([]))})
}
pub fn load_inventory_settings(
    db: &Connection,
    roots: &[PathBuf],
) -> Result<Option<Value>, SettingsError> {
    db.execute("CREATE TABLE IF NOT EXISTS inventory_configuration(id INTEGER PRIMARY KEY CHECK(id=1),payload TEXT NOT NULL)", []).map_err(internal)?;
    let raw: Option<String> = db
        .query_row(
            "SELECT payload FROM inventory_configuration WHERE id=1",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    raw.map(|text| {
        serde_json::from_str::<Value>(&text)
            .map_err(|_| invalid("Saved library matching settings need review."))
            .and_then(|value| validate_inventory_settings(&value, roots, false))
    })
    .transpose()
}
pub fn describe_inventory_settings(
    value: Option<&Value>,
    roots: &[PathBuf],
    needs_review: bool,
) -> Value {
    let mut api = settings_to_api(value.unwrap_or(&json!({})));
    api["approvedRoots"] = json!(
        roots
            .iter()
            .map(|r| r.to_string_lossy())
            .collect::<Vec<_>>()
    );
    api["configurationNeedsReview"] = json!(needs_review);
    api
}
pub fn save_inventory_settings(
    db: &Connection,
    body: &Value,
    roots: &[PathBuf],
    require_existing: bool,
    actor_id: Option<i64>,
) -> Result<Value, SettingsError> {
    let value = validate_inventory_settings(body, roots, require_existing)?;
    db.execute_batch(crate::inventory::SCHEMA)
        .map_err(internal)?;
    db.execute("CREATE TABLE IF NOT EXISTS inventory_configuration(id INTEGER PRIMARY KEY CHECK(id=1),payload TEXT NOT NULL)", []).map_err(internal)?;
    let previous = load_inventory_settings(db, roots)?.unwrap_or(json!({}));
    db.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let result = (|| {
        if let Some(actor) = actor_id {
            let valid: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL)", [actor], |r| r.get(0)).map_err(internal)?;
            if !valid {
                return Err(SettingsError::Forbidden(
                    "Administrator access changed before the mappings were saved.".into(),
                ));
            }
        }
        let has_ops: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='video_operation')", [], |r| r.get(0)).map_err(internal)?;
        if has_ops {
            let busy: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM video_operation WHERE state IN ('queued','running'))", [], |r| r.get(0)).map_err(internal)?;
            if busy {
                return Err(SettingsError::Conflict(
                    "Wait for the current library file operation before changing folder mappings."
                        .into(),
                ));
            }
        }
        db.execute("INSERT INTO inventory_configuration VALUES(1,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload", [body.to_string()]).map_err(internal)?;
        for provider in ["plex", "emby", "jellyfin", "audiobookshelf"] {
            if previous.pointer(&format!("/path_mappings/{provider}"))
                != value.pointer(&format!("/path_mappings/{provider}"))
            {
                db.execute("DELETE FROM inventory_item WHERE source=?", [provider])
                    .map_err(internal)?;
                db.execute("DELETE FROM inventory_status WHERE source=?", [provider])
                    .map_err(internal)?;
            }
        }
        if previous.get("reading_roots") != value.get("reading_roots") {
            db.execute("DELETE FROM inventory_item WHERE source='reading'", [])
                .map_err(internal)?;
            db.execute("DELETE FROM inventory_status WHERE source='reading'", [])
                .map_err(internal)?;
        }
        db.execute_batch("COMMIT").map_err(internal)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = db.execute_batch("ROLLBACK");
    }
    result?;
    Ok(describe_inventory_settings(Some(&value), roots, false))
}

// -- Release update parsing/state ------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionKey(i64, i64, i64, i8, i8, i64);
impl Ord for VersionKey {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.0, self.1, self.2, self.3, self.4, self.5)
            .cmp(&(other.0, other.1, other.2, other.3, other.4, other.5))
    }
}
impl PartialOrd for VersionKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
pub fn version_key(value: &str) -> Option<VersionKey> {
    let captures = Regex::new(r"^(\d{1,6})\.(\d{1,6})\.(\d{1,6})(?:-(alpha|beta|rc)\.(\d{1,6}))?$")
        .unwrap()
        .captures(value)?;
    let stage = captures.get(4).map(|m| m.as_str());
    Some(VersionKey(
        captures[1].parse().ok()?,
        captures[2].parse().ok()?,
        captures[3].parse().ok()?,
        if stage.is_some() { 0 } else { 1 },
        match stage {
            Some("beta") => 1,
            Some("rc") => 2,
            _ => 0,
        },
        captures.get(5).map_or(Ok(0), |m| m.as_str().parse()).ok()?,
    ))
}
fn valid_date(value: &str) -> bool {
    let Some(c) = Regex::new(r"^(\d{4})-(\d{2})-(\d{2})$")
        .unwrap()
        .captures(value)
    else {
        return false;
    };
    let (y, m, d): (i32, u32, u32) = (
        c[1].parse().unwrap_or(0),
        c[2].parse().unwrap_or(0),
        c[3].parse().unwrap_or(0),
    );
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d >= 1 && d <= days
}
pub fn validate_update_manifest(value: &Value) -> Result<Value, SettingsError> {
    let object = value
        .as_object()
        .filter(|m| m.get("channel").and_then(Value::as_str) == Some("latest"))
        .ok_or_else(|| invalid("Invalid update channel"))?;
    let rows = object
        .get("releases")
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty() && r.len() <= 60)
        .ok_or_else(|| invalid("Invalid release history"))?;
    let mut cleaned = Vec::new();
    let mut seen = HashSet::new();
    for row in rows {
        let o = row.as_object().ok_or_else(|| invalid("Invalid release"))?;
        let version = o
            .get("version")
            .and_then(Value::as_str)
            .filter(|v| version_key(v).is_some() && seen.insert((*v).to_string()))
            .ok_or_else(|| invalid("Invalid release"))?;
        let severity = o
            .get("severity")
            .and_then(Value::as_str)
            .filter(|v| ["normal", "important", "security"].contains(v))
            .ok_or_else(|| invalid("Invalid release"))?;
        let date = o
            .get("date")
            .and_then(Value::as_str)
            .filter(|v| valid_date(v))
            .ok_or_else(|| invalid("Invalid release"))?;
        let changes = o
            .get("changes")
            .and_then(Value::as_array)
            .filter(|c| {
                !c.is_empty()
                    && c.len() <= 20
                    && c.iter().all(|v| {
                        v.as_str()
                            .is_some_and(|s| !s.is_empty() && s.chars().count() <= 500)
                    })
            })
            .ok_or_else(|| invalid("Invalid release notes"))?;
        cleaned.push(json!({"version":version,"date":date,"severity":severity,"changes":changes}));
    }
    cleaned
        .sort_by_key(|r| std::cmp::Reverse(version_key(r["version"].as_str().unwrap()).unwrap()));
    Ok(json!({"channel":"latest","releases":cleaned}))
}
pub fn parse_update_response(
    status: u16,
    encoding: Option<&str>,
    body: &[u8],
) -> Result<Value, SettingsError> {
    if status != 200 {
        return Err(SettingsError::Upstream(
            "Update information unavailable".into(),
        ));
    }
    if !matches!(
        encoding
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        None | Some("") | Some("identity")
    ) {
        return Err(SettingsError::Upstream("Unexpected update encoding".into()));
    }
    if body.len() > MAX_UPDATE_BYTES {
        return Err(invalid("Update information too large"));
    }
    let value: Value = serde_json::from_slice(body)
        .map_err(|_| SettingsError::Upstream("Invalid update information".into()))?;
    validate_update_manifest(&value)
}
#[derive(Debug, Clone)]
pub struct UpdateState {
    pub installed: String,
    pub local: Value,
    pub manifest: Option<Value>,
    pub busy: bool,
    pub failed: bool,
    pub checked_at: Option<String>,
}
impl UpdateState {
    pub fn new(installed: impl Into<String>, local: Value) -> Self {
        Self {
            installed: installed.into(),
            local,
            manifest: None,
            busy: false,
            failed: false,
            checked_at: None,
        }
    }
    pub fn start(&mut self) {
        self.busy = true
    }
    pub fn record_success(&mut self, manifest: Value, checked_at: impl Into<String>) {
        self.manifest = Some(manifest);
        self.failed = false;
        self.busy = false;
        self.checked_at = Some(checked_at.into())
    }
    pub fn record_failure(&mut self) {
        self.failed = true;
        self.busy = false
    }
    pub fn snapshot(&self) -> Value {
        let installed = version_key(&self.installed);
        let rows = self.manifest.as_ref().unwrap_or(&self.local)["releases"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let history = self.local["releases"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| {
                installed.is_some_and(|i| {
                    version_key(r["version"].as_str().unwrap_or("")).is_some_and(|v| v <= i)
                })
            })
            .collect::<Vec<_>>();
        let mut result = json!({"installed":if installed.is_some(){self.installed.as_str()}else{"development"},"channel":"latest","status":if self.busy{"checking"}else{"unknown"},"severity":Value::Null,"latest":Value::Null,"checkedAt":self.checked_at,"checking":self.busy,"checkFailed":self.failed,"changes":[],"history":history});
        if let (Some(manifest), Some(installed)) = (&self.manifest, installed) {
            if let Some(latest) = manifest["releases"].as_array().and_then(|v| v.first()) {
                let latest_key = version_key(latest["version"].as_str().unwrap()).unwrap();
                let changes = rows
                    .into_iter()
                    .filter(|r| {
                        version_key(r["version"].as_str().unwrap()).is_some_and(|v| v > installed)
                    })
                    .collect::<Vec<_>>();
                result["latest"] = latest["version"].clone();
                result["status"] = json!(if latest_key > installed {
                    "update"
                } else if latest_key == installed {
                    "current"
                } else {
                    "ahead"
                });
                if !changes.is_empty() {
                    let rank = |s: &str| match s {
                        "security" => 3,
                        "important" => 2,
                        _ => 1,
                    };
                    result["severity"] = json!(
                        changes
                            .iter()
                            .filter_map(|r| r["severity"].as_str())
                            .max_by_key(|s| rank(s))
                            .unwrap()
                    );
                } else if self.failed {
                    result["status"] = json!("unknown");
                }
                result["changes"] = json!(changes);
            }
        }
        result
    }
}

// -- Upgrade scheduling/state ----------------------------------------------

pub const UPGRADE_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS acquisition_upgrade_check(job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,requested_by INTEGER NOT NULL,requested REAL NOT NULL); CREATE TABLE IF NOT EXISTS acquisition_upgrade(job_id INTEGER PRIMARY KEY REFERENCES acquisition_job(id) ON DELETE CASCADE,next_check REAL NOT NULL,previous TEXT,message TEXT);";
#[derive(Debug, Clone, PartialEq)]
pub struct DueUpgrade {
    pub job_id: i64,
    pub requested_by: Option<i64>,
}
pub fn request_upgrade_checks(
    db: &Connection,
    principal: i64,
    identities: &[i64],
    now: f64,
) -> Result<usize, SettingsError> {
    db.execute_batch(UPGRADE_SCHEMA).map_err(internal)?;
    db.execute("DELETE FROM acquisition_upgrade_check WHERE NOT EXISTS(SELECT 1 FROM acquisition_job j WHERE j.id=job_id AND j.detached=0 AND j.state='available')",[]).map_err(internal)?;
    let outstanding: i64 = db
        .query_row("SELECT count(*) FROM acquisition_upgrade_check", [], |r| {
            r.get(0)
        })
        .map_err(internal)?;
    let chosen: BTreeSet<_> = identities.iter().copied().collect();
    let new_count = chosen
        .iter()
        .filter(|id| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM acquisition_upgrade_check WHERE job_id=?)",
                [id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
                == false
        })
        .count() as i64;
    if outstanding + new_count > 500 {
        return Err(invalid(
            "Up to 500 upgrade checks can wait at once. Let the current checks finish first.",
        ));
    }
    let mut changed = 0;
    for id in chosen {
        changed+=db.execute("INSERT INTO acquisition_upgrade_check VALUES(?,?,?) ON CONFLICT(job_id) DO UPDATE SET requested_by=excluded.requested_by",params![id,principal,now]).map_err(internal)?;
    }
    Ok(changed)
}
pub fn next_upgrade_check(
    db: &Connection,
    held_catalogs: &[i64],
    now: f64,
    rss: bool,
) -> Result<Option<DueUpgrade>, SettingsError> {
    db.execute_batch(UPGRADE_SCHEMA).map_err(internal)?;
    let held: HashSet<_> = held_catalogs.iter().copied().collect();
    let mut stmt=db.prepare("SELECT q.job_id,q.requested_by,j.catalog_id FROM acquisition_upgrade_check q JOIN acquisition_job j ON j.id=q.job_id WHERE j.detached=0 AND j.state='available' ORDER BY q.requested,j.id LIMIT 20").map_err(internal)?;
    for row in stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })
        .map_err(internal)?
    {
        let (id, user, catalog) = row.map_err(internal)?;
        if !held.contains(&catalog) {
            return Ok(Some(DueUpgrade {
                job_id: id,
                requested_by: Some(user),
            }));
        }
    }
    let mut stmt=db.prepare("SELECT j.id,j.catalog_id FROM acquisition_job j LEFT JOIN acquisition_upgrade u ON u.job_id=j.id WHERE j.detached=0 AND j.state='available' AND j.selected_release IS NOT NULL AND coalesce(u.next_check,0)<=? ORDER BY coalesce(u.next_check,0),j.id LIMIT 20").map_err(internal)?;
    for row in stmt
        .query_map([now], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .map_err(internal)?
    {
        let (id, catalog) = row.map_err(internal)?;
        if !held.contains(&catalog) {
            db.execute("INSERT INTO acquisition_upgrade(job_id,next_check) VALUES(?,?) ON CONFLICT(job_id) DO UPDATE SET next_check=excluded.next_check",params![id,now+if rss{86400.0}else{21600.0}]).map_err(internal)?;
            return Ok(Some(DueUpgrade {
                job_id: id,
                requested_by: None,
            }));
        }
    }
    Ok(None)
}
pub fn begin_upgrade(
    db: &Connection,
    job_id: i64,
    next_check: f64,
    previous: Value,
) -> Result<(), SettingsError> {
    db.execute_batch(UPGRADE_SCHEMA).map_err(internal)?;
    db.execute("INSERT INTO acquisition_upgrade(job_id,next_check,previous,message) VALUES(?,?,?,?) ON CONFLICT(job_id) DO UPDATE SET previous=excluded.previous,next_check=excluded.next_check,message=excluded.message",params![job_id,next_check,previous.to_string(),"Checking a better copy; existing files retained."]).map_err(internal)?;
    let unit: String = db
        .query_row(
            "SELECT unit FROM acquisition_job WHERE id=?",
            [job_id],
            |r| r.get(0),
        )
        .map_err(internal)?;
    let mut value: Value = serde_json::from_str(&unit).map_err(internal)?;
    value["_upgrade"] = json!(true);
    db.execute(
        "UPDATE acquisition_job SET unit=? WHERE id=?",
        params![value.to_string(), job_id],
    )
    .map_err(internal)?;
    Ok(())
}
pub fn settle_upgrade(
    db: &Connection,
    job_id: i64,
    now: f64,
    replaced: bool,
) -> Result<bool, SettingsError> {
    db.execute_batch(UPGRADE_SCHEMA).map_err(internal)?;
    let row:Option<(String,String,String)>=db.query_row("SELECT j.state,j.unit,u.previous FROM acquisition_job j JOIN acquisition_upgrade u ON u.job_id=j.id WHERE j.id=? AND u.previous IS NOT NULL",[job_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional().map_err(internal)?;
    let Some((state, unit, raw)) = row else {
        return Ok(false);
    };
    if [
        "downloading",
        "importing",
        "submitting",
        "uncertain",
        "retrying",
    ]
    .contains(&state.as_str())
    {
        return Ok(false);
    }
    let old: Value = serde_json::from_str(&raw).map_err(internal)?;
    let mut unit_value: Value = serde_json::from_str(&unit).map_err(internal)?;
    unit_value.as_object_mut().map(|m| m.remove("_upgrade"));
    let message = if state == "available" {
        if replaced {
            "Better copy ready; verified earlier owned files were retired."
        } else {
            "Better copy ready; the previous files were kept."
        }
    } else {
        db.execute("UPDATE acquisition_job SET state='available',imported=?,selected_release=?,client_id=?,progress=100,message=? WHERE id=?",params![old["imported"].as_str(),old["selected_release"].as_i64(),old.get("client_id").and_then(Value::as_str),"Existing copy kept; upgrade will be checked later.",job_id]).map_err(internal)?;
        "Existing copy kept; no verified upgrade completed."
    };
    db.execute(
        "UPDATE acquisition_job SET unit=? WHERE id=?",
        params![unit_value.to_string(), job_id],
    )
    .map_err(internal)?;
    db.execute(
        "UPDATE acquisition_upgrade SET previous=NULL,next_check=?,message=? WHERE job_id=?",
        params![now + 21600.0, message, job_id],
    )
    .map_err(internal)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::path::PathBuf;

    #[test]
    fn arr_profiles_preview_save_and_undo_round_trip() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(crate::profiles::SCHEMA).unwrap();
        let profiles = json!([{
            "id": 7, "name": "HD", "upgradeAllowed": true, "cutoff": 2,
            "minFormatScore": 0, "cutoffFormatScore": 0, "minUpgradeFormatScore": 0,
            "items": [
                {"quality":{"id":1,"name":"WEBDL-720p"},"allowed":true},
                {"quality":{"id":2,"name":"WEBDL-1080p"},"allowed":true}
            ], "formatItems": []
        }]);
        let preview =
            preview_arr_profiles(&db, "radarr", profiles.as_array().unwrap(), &[]).unwrap();
        assert!(preview.warnings.is_empty());
        assert_eq!(preview.view[0]["tiers"][0]["name"], "WEBDL-1080p");
        assert_eq!(preview.view[0]["ready"], true);
        let imported = save_arr_profiles(&db, "radarr", &preview.incoming).unwrap();
        assert_eq!(imported.len(), 1);
        assert_eq!(undo_arr_profiles(&db, &imported).unwrap(), (1, vec![]));
    }

    #[test]
    fn arr_profiles_retain_review_only_drafts_and_reject_ambiguous_rows() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(crate::profiles::SCHEMA).unwrap();
        let profiles = json!([
            {"id":1,"name":"Odd","items":[{"quality":{"id":1,"name":"Unknown-Quality"},"allowed":true}],"formatItems":[]},
            {"id":1,"name":"Duplicate","items":[{"quality":{"id":2,"name":"WEBDL-720p"},"allowed":true}],"formatItems":[]}
        ]);
        let preview =
            preview_arr_profiles(&db, "sonarr", profiles.as_array().unwrap(), &[]).unwrap();
        assert!(preview.incoming.is_empty());
        assert_eq!(preview.warnings.len(), 2);
    }

    #[test]
    fn arr_digest_matches_python_for_unicode() {
        assert_eq!(
            digest(&json!({"é":"😀","z":[true,null,"\n"]})),
            "458a6272e38169cb974f9adaec05f3368a12f33e6550619fbe50b9a795fc245d"
        );
    }

    #[test]
    fn inventory_settings_validate_persist_and_invalidate_changed_sources() {
        let db = Connection::open_in_memory().unwrap();
        crate::inventory::Inventory::new(&db).unwrap();
        db.execute("INSERT INTO inventory_item VALUES('plex','1','{}')", [])
            .unwrap();
        db.execute("INSERT INTO inventory_status VALUES('plex',1,'now',1)", [])
            .unwrap();
        let roots = [PathBuf::from("/library"), PathBuf::from("/existing")];
        let body = json!({
            "enabled":true,"intervalSeconds":600,"primaryServer":"plex",
            "pathMappings":{"plex":[{"serverPath":"/media","localPath":"/library/movies"}]},
            "readingRoots":[{"kind":"book","path":"/existing/books"}]
        });
        let value = validate_inventory_settings(&body, &roots, false).unwrap();
        assert_eq!(value["interval_seconds"], 600);
        save_inventory_settings(&db, &body, &roots, false, None).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM inventory_item", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let loaded = load_inventory_settings(&db, &roots).unwrap().unwrap();
        assert_eq!(loaded["primary_source"], "plex");
    }

    #[test]
    fn inventory_settings_reject_traversal_and_active_operations() {
        let db = Connection::open_in_memory().unwrap();
        crate::inventory::Inventory::new(&db).unwrap();
        db.execute_batch("CREATE TABLE video_operation(state TEXT); INSERT INTO video_operation VALUES('running');").unwrap();
        let roots = [PathBuf::from("/library")];
        let invalid = json!({"enabled":true,"pathMappings":{},"readingRoots":[{"kind":"book","path":"/library/../secret"}]});
        assert_eq!(
            validate_inventory_settings(&invalid, &roots, false)
                .unwrap_err()
                .status(),
            400
        );
        let valid = json!({"enabled":false,"pathMappings":{},"readingRoots":[]});
        assert_eq!(
            save_inventory_settings(&db, &valid, &roots, false, None)
                .unwrap_err()
                .status(),
            409
        );
    }

    #[test]
    fn update_manifest_is_sorted_and_snapshot_reports_security_update() {
        let manifest = validate_update_manifest(&json!({"channel":"latest","releases":[
            {"version":"1.2.0","date":"2026-01-02","severity":"security","changes":["Fix"]},
            {"version":"1.1.0","date":"2026-01-01","severity":"normal","changes":["Old"]}
        ]}))
        .unwrap();
        assert!(version_key("1.2.0-rc.1").unwrap() < version_key("1.2.0").unwrap());
        let mut updates = UpdateState::new("1.1.0", manifest.clone());
        updates.record_success(manifest, "2026-01-03T00:00:00Z");
        let snapshot = updates.snapshot();
        assert_eq!(snapshot["status"], "update");
        assert_eq!(snapshot["severity"], "security");
        assert_eq!(snapshot["changes"].as_array().unwrap().len(), 1);
        updates.record_failure();
        assert_eq!(updates.snapshot()["checkFailed"], true);
    }

    #[test]
    fn update_response_parser_is_bounded_and_offline() {
        let payload = br#"{"channel":"latest","releases":[{"version":"1.0.0","date":"2026-01-01","severity":"normal","changes":["Initial"]}]}"#;
        assert_eq!(
            parse_update_response(200, Some("identity"), payload).unwrap()["channel"],
            "latest"
        );
        assert_eq!(
            parse_update_response(302, None, payload)
                .unwrap_err()
                .status(),
            502
        );
        assert_eq!(
            parse_update_response(200, Some("gzip"), payload)
                .unwrap_err()
                .status(),
            502
        );
        assert_eq!(
            parse_update_response(200, None, &vec![b'x'; MAX_UPDATE_BYTES + 1])
                .unwrap_err()
                .status(),
            400
        );
    }

    #[test]
    fn upgrade_checks_are_bounded_scheduled_and_settled() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,detached INTEGER,state TEXT,unit TEXT,imported TEXT,selected_release INTEGER,client_id TEXT,message TEXT,progress REAL); INSERT INTO acquisition_job VALUES(1,10,0,'available','{}','{\"files\":[\"old.mkv\"]}',9,'client','Ready',100);").unwrap();
        request_upgrade_checks(&db, 4, &[1], 10.0).unwrap();
        let due = next_upgrade_check(&db, &[], 20.0, false).unwrap().unwrap();
        assert_eq!(due.job_id, 1);
        assert_eq!(due.requested_by, Some(4));
        begin_upgrade(&db, 1, 30.0, json!({"imported":"{\"files\":[\"old.mkv\"]}","selected_release":9,"client_id":"client"})).unwrap();
        db.execute("UPDATE acquisition_job SET state='failed' WHERE id=1", [])
            .unwrap();
        settle_upgrade(&db, 1, 100.0, false).unwrap();
        assert_eq!(
            db.query_row("SELECT state FROM acquisition_job WHERE id=1", [], |r| {
                r.get::<_, String>(0)
            })
            .unwrap(),
            "available"
        );
    }

    #[test]
    fn settings_errors_have_http_status() {
        assert_eq!(SettingsError::Invalid("bad".into()).status(), 400);
        assert_eq!(SettingsError::Forbidden("no".into()).status(), 403);
        assert_eq!(SettingsError::Conflict("busy".into()).status(), 409);
        assert_eq!(SettingsError::Upstream("down".into()).status(), 502);
        assert_eq!(SettingsError::Internal("oops".into()).status(), 500);
    }
}
