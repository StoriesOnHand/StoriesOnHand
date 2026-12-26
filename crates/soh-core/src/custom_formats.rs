//! Bounded native guide-rule evaluation. No scripts or external managers execute.
//! Mirrors Python `custom_formats.py`.

use fancy_regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::arr_identity::edition_info;
use crate::indexer_flags;
use crate::languages::{language, release_languages};

pub const SUPPORTED: &[&str] = &[
    "ReleaseTitleSpecification",
    "ReleaseGroupSpecification",
    "EditionSpecification",
    "ResolutionSpecification",
    "SourceSpecification",
    "QualityModifierSpecification",
    "IndexerFlagSpecification",
    "LanguageSpecification",
    "SizeSpecification",
    "ReleaseTypeSpecification",
    "YearSpecification",
];

/// Table for user-created custom formats. Built on first use so existing
/// databases upgrade without a migration step.
pub const STORE_SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS custom_format(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL COLLATE NOCASE,
  application TEXT NOT NULL,
  specifications TEXT NOT NULL,
  created REAL NOT NULL,
  updated REAL NOT NULL,
  source TEXT NOT NULL DEFAULT 'local',
  database TEXT NOT NULL DEFAULT 'local',
  description TEXT NOT NULL DEFAULT '',
  include_in_rename INTEGER NOT NULL DEFAULT 0,
  external_id TEXT NOT NULL DEFAULT '',
  trash_score_set TEXT NOT NULL DEFAULT '',
  schema_version TEXT NOT NULL DEFAULT '',
  revision TEXT NOT NULL DEFAULT '',
  user_owned INTEGER NOT NULL DEFAULT 0,
  UNIQUE(name, application));";

/// Columns added after the original custom_format table was created.
const STORE_COLUMNS: &[(&str, &str)] = &[
    ("source", "TEXT NOT NULL DEFAULT 'local'"),
    ("database", "TEXT NOT NULL DEFAULT 'local'"),
    ("description", "TEXT NOT NULL DEFAULT ''"),
    ("include_in_rename", "INTEGER NOT NULL DEFAULT 0"),
    ("external_id", "TEXT NOT NULL DEFAULT ''"),
    ("trash_score_set", "TEXT NOT NULL DEFAULT ''"),
    ("schema_version", "TEXT NOT NULL DEFAULT ''"),
    ("revision", "TEXT NOT NULL DEFAULT ''"),
    ("user_owned", "INTEGER NOT NULL DEFAULT 0"),
];

/// Create the custom-format store and upgrade older tables in place.
pub fn ensure_store(conn: &rusqlite::Connection) -> Result<(), String> {
    conn.execute_batch(STORE_SCHEMA).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("PRAGMA table_info(custom_format)")
        .map_err(|e| e.to_string())?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    for (name, definition) in STORE_COLUMNS {
        if !existing.iter().any(|c| c == name) {
            conn.execute(
                &format!("ALTER TABLE custom_format ADD COLUMN {name} {definition}"),
                [],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Validate and normalize a user-supplied custom format definition.
pub fn validate_store_item(input: &Value) -> Result<Value, String> {
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| (1..=100).contains(&n.chars().count()))
        .filter(|n| !n.contains(['\r', '\n', '\0']))
        .ok_or_else(|| "Enter a custom format name of up to 100 characters.".to_string())?;
    let application = input
        .get("application")
        .and_then(Value::as_str)
        .filter(|a| ["radarr", "sonarr"].contains(a))
        .ok_or_else(|| "Choose movies or TV & anime for this custom format.".to_string())?;
    let specifications = input
        .get("specifications")
        .and_then(Value::as_array)
        .filter(|items| (1..=256).contains(&items.len()))
        .ok_or_else(|| "A custom format needs 1–256 conditions.".to_string())?
        .clone();
    let normalized_rules: Vec<Value> = specifications
        .iter()
        .map(|rule| {
            let object = rule
                .as_object()
                .ok_or_else(|| "This custom format condition is not supported.".to_string())?;
            let implementation = object
                .get("implementation")
                .and_then(Value::as_str)
                .ok_or_else(|| "This custom format condition is not supported.".to_string())?;
            if !SUPPORTED.contains(&implementation) {
                return Err("This custom format condition is not supported.".to_string());
            }
            let negate = object
                .get("negate")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let required = object
                .get("required")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let fields = object
                .get("fields")
                .and_then(Value::as_object)
                .ok_or_else(|| "This custom format condition has unsupported fields.".to_string())?
                .clone();
            Ok(json!({
                "implementation": implementation,
                "negate": negate,
                "required": required,
                "fields": Value::Object(fields)
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let description = input
        .get("description")
        .and_then(Value::as_str)
        .map(|text| text.trim().chars().take(500).collect::<String>())
        .unwrap_or_default();
    let include_in_rename = input
        .get("includeInRename")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // Reuse the evaluator's strict rule validation, including regex limits.
    validate_formats(
        &json!([{"name": name, "score": 0, "specifications": normalized_rules}]),
        application,
    )?;
    Ok(json!({
        "name": name,
        "application": application,
        "specifications": normalized_rules,
        "description": description,
        "includeInRename": include_in_rename
    }))
}

const STORE_SELECT: &str = "SELECT id,name,application,specifications,created,updated,source,database,description,include_in_rename,external_id,trash_score_set,schema_version,revision,user_owned FROM custom_format";

fn store_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let specs: String = row.get(3)?;
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "application": row.get::<_, String>(2)?,
        "specifications": serde_json::from_str::<Value>(&specs).unwrap_or_else(|_| json!([])),
        "created": row.get::<_, f64>(4)?,
        "updated": row.get::<_, f64>(5)?,
        "source": row.get::<_, String>(6)?,
        "database": row.get::<_, String>(7)?,
        "description": row.get::<_, String>(8)?,
        "includeInRename": row.get::<_, i64>(9)? != 0,
        "externalId": row.get::<_, String>(10)?,
        "scoreSet": row.get::<_, String>(11)?,
        "schemaVersion": row.get::<_, String>(12)?,
        "revision": row.get::<_, String>(13)?,
        "userOwned": row.get::<_, i64>(14)? != 0
    }))
}

pub fn store_list(conn: &rusqlite::Connection) -> Result<Vec<Value>, String> {
    conn.execute_batch(STORE_SCHEMA).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare(&format!("{STORE_SELECT} ORDER BY name COLLATE NOCASE,id"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], store_row)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn store_get(conn: &rusqlite::Connection, id: i64) -> Result<Value, String> {
    ensure_store(conn)?;
    conn.query_row(&format!("{STORE_SELECT} WHERE id=?"), [id], store_row)
        .map_err(|_| "Custom format not found.".to_string())
}

pub fn store_create(conn: &rusqlite::Connection, input: &Value) -> Result<Value, String> {
    let item = validate_store_item(input)?;
    ensure_store(conn)?;
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM custom_format WHERE name=? COLLATE NOCASE AND application=?",
            rusqlite::params![item["name"].as_str(), item["application"].as_str()],
            |row| row.get(0),
        )
        .ok();
    if duplicate.is_some() {
        return Err("A custom format with this name already exists for that application.".to_string());
    }
    let now = now_epoch();
    conn.execute(
        "INSERT INTO custom_format(name,application,specifications,created,updated,source,database,description,include_in_rename,user_owned) VALUES(?,?,?,?,?,'local','local',?,?,1)",
        rusqlite::params![
            item["name"].as_str(),
            item["application"].as_str(),
            item["specifications"].to_string(),
            now,
            now,
            item["description"].as_str().unwrap_or(""),
            if item["includeInRename"].as_bool().unwrap_or(false) { 1 } else { 0 }
        ],
    )
    .map_err(|e| e.to_string())?;
    store_get(conn, conn.last_insert_rowid())
}

pub fn store_update(conn: &rusqlite::Connection, id: i64, input: &Value) -> Result<Value, String> {
    let existing = store_get(conn, id)?;
    let mut merged = input.clone();
    if merged.get("application").is_none() {
        merged["application"] = existing["application"].clone();
    }
    let item = validate_store_item(&merged)?;
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM custom_format WHERE name=? COLLATE NOCASE AND application=? AND id<>?",
            rusqlite::params![item["name"].as_str(), item["application"].as_str(), id],
            |row| row.get(0),
        )
        .ok();
    if duplicate.is_some() {
        return Err("A custom format with this name already exists for that application.".to_string());
    }
    // Editing an imported format makes it user-owned so a later upstream
    // pull proposes changes instead of overwriting this edit.
    let imported = existing.get("source").and_then(Value::as_str) != Some("local");
    conn.execute(
        "UPDATE custom_format SET name=?,application=?,specifications=?,description=?,include_in_rename=?,updated=?,user_owned=1 WHERE id=?",
        rusqlite::params![
            item["name"].as_str(),
            item["application"].as_str(),
            item["specifications"].to_string(),
            item["description"].as_str().unwrap_or(""),
            if item["includeInRename"].as_bool().unwrap_or(false) { 1 } else { 0 },
            now_epoch(),
            id
        ],
    )
    .map_err(|e| e.to_string())?;
    if imported {
        // Profiles embed format specifications; keep imported copies in sync
        // and protect them from being silently reverted by the next pull.
        crate::profilarr::sync_conditions(conn, id, &item["specifications"])?;
        crate::profilarr::propagate_format_update(
            conn,
            id,
            item["name"].as_str().unwrap_or(""),
            item["application"].as_str().unwrap_or(""),
            &item["specifications"],
        )?;
    }
    store_get(conn, id)
}

pub fn store_delete(conn: &rusqlite::Connection, id: i64) -> Result<(), String> {
    ensure_store(conn)?;
    let changed = conn
        .execute("DELETE FROM custom_format WHERE id=?", [id])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Custom format not found.".to_string());
    }
    // Remove the stored evaluator entry from every profile that referenced it.
    let pattern = format!("%\"custom:{id}\"%");
    let mut stmt = conn
        .prepare("SELECT id,definition FROM quality_profile WHERE definition LIKE ?")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([pattern], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    let prefix = format!("custom:{id}");
    for (profile_id, text) in rows {
        let mut definition: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => continue,
        };
        if let Some(formats) = definition.get_mut("formats").and_then(Value::as_array_mut) {
            formats.retain(|f| f.get("id").and_then(Value::as_str) != Some(prefix.as_str()));
        }
        if let Some(scores) = definition
            .get_mut("customFormatScores")
            .and_then(Value::as_array_mut)
        {
            scores.retain(|s| s.get("id").and_then(Value::as_i64) != Some(id));
        }
        conn.execute(
            "UPDATE quality_profile SET definition=? WHERE id=?",
            rusqlite::params![definition.to_string(), profile_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Application a quality profile's custom formats apply to.
pub fn profile_application(definition: &Value) -> Option<&'static str> {
    if let Some(app) = definition.get("application").and_then(Value::as_str) {
        return match app {
            "radarr" => Some("radarr"),
            "sonarr" => Some("sonarr"),
            _ => None,
        };
    }
    let media = definition
        .get("mediaTypes")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>());
    if let Some(media) = media {
        if !media.is_empty() && media.iter().all(|kind| *kind == "movie") {
            return Some("radarr");
        }
        if media.iter().any(|kind| matches!(*kind, "tv" | "anime")) {
            return Some("sonarr");
        }
        return None;
    }
    // Definitions stored without media types are judged by their quality tiers.
    if definition.get("profile").is_some() {
        return Some("radarr");
    }
    None
}

/// Replace the custom-format scores stored on a profile. `assignments` is a
/// list of `{id, score}` rows referencing user-created custom formats. Formats
/// imported from guides keep their own entries.
pub fn set_profile_formats(
    conn: &rusqlite::Connection,
    profile_id: i64,
    media_types: &Value,
    assignments: &Value,
) -> Result<Value, String> {
    ensure_store(conn)?;
    let raw: String = conn
        .query_row(
            "SELECT definition FROM quality_profile WHERE id=?",
            [profile_id],
            |row| row.get(0),
        )
        .map_err(|_| "Choose a video profile.".to_string())?;
    let mut definition: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let derived = profile_application(&json!({
        "application": definition.get("application").cloned().unwrap_or(Value::Null),
        "mediaTypes": media_types
    }))
    .ok_or_else(|| "Custom format scores apply to video profiles only.".to_string())?;
    let list = assignments
        .as_array()
        .filter(|items| items.len() <= 128)
        .ok_or_else(|| "Choose custom format scores for this profile.".to_string())?;
    let mut kept: Vec<Value> = definition
        .get("formats")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|f| {
                    !f.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.starts_with("custom:"))
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let mut scores = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in list {
        let id = row
            .get("id")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .ok_or_else(|| "Choose a custom format.".to_string())?;
        if !seen.insert(id) {
            return Err("A custom format has more than one score on this profile.".to_string());
        }
        let score = row
            .get("score")
            .and_then(Value::as_i64)
            .filter(|s| (-1_000_000..=1_000_000).contains(s))
            .ok_or_else(|| "A custom format needs a bounded explicit score.".to_string())?;
        let format = store_get(conn, id)?;
        if format["application"].as_str() != Some(derived) {
            return Err("This custom format applies to a different media type.".to_string());
        }
        kept.push(json!({
            "id": format!("custom:{id}"),
            "name": format["name"],
            "score": score,
            "specifications": format["specifications"]
        }));
        scores.push(json!({"id": id, "name": format["name"], "score": score}));
    }
    validate_formats(&Value::Array(kept.clone()), derived)?;
    let object = definition
        .as_object_mut()
        .ok_or_else(|| "The selected video profile is unavailable.".to_string())?;
    object.insert("formats".into(), Value::Array(kept));
    object.insert("customFormatScores".into(), Value::Array(scores));
    if object.get("application").is_none() {
        object.insert("application".into(), json!(derived));
    }
    conn.execute(
        "UPDATE quality_profile SET definition=? WHERE id=?",
        rusqlite::params![definition.to_string(), profile_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(definition)
}

pub const REGEX_TYPES: &[&str] = &[
    "ReleaseTitleSpecification",
    "ReleaseGroupSpecification",
    "EditionSpecification",
];

pub const LANGUAGE_IDS: &[(i64, &str)] = &[
    (1, "en"), (2, "fr"), (3, "es"), (4, "de"), (5, "it"), (6, "da"), (7, "nl"),
    (8, "ja"), (9, "is"), (10, "zh"), (11, "ru"), (12, "pl"), (13, "vi"), (14, "sv"),
    (15, "no"), (16, "fi"), (17, "tr"), (18, "pt"), (19, "nl"), (20, "el"), (21, "ko"),
    (22, "hu"), (23, "he"), (24, "lt"), (25, "cs"),
];

pub const LANGUAGE_TAILS_RADARR: &[(i64, &str)] = &[
    (26, "hi"), (27, "ro"), (28, "th"), (29, "bg"), (30, "pt"), (31, "ar"), (32, "uk"),
    (33, "fa"), (34, "bn"), (35, "sk"), (36, "lv"), (37, "es"),
];

pub const LANGUAGE_TAILS_SONARR: &[(i64, &str)] = &[
    (26, "ar"), (27, "hi"), (28, "bg"), (29, "ml"), (30, "uk"), (31, "sk"), (32, "th"),
    (33, "pt"), (34, "es"), (35, "ro"), (36, "lv"), (37, "fa"),
];

fn cache() -> &'static Mutex<HashMap<String, Result<Regex, String>>> {
    static C: OnceLock<Mutex<HashMap<String, Result<Regex, String>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn build_pattern(value: &str) -> Result<Regex, String> {
    fancy_regex::RegexBuilder::new(&format!("(?i){value}"))
        .backtrack_limit(200_000)
        .build()
        .map_err(|e| e.to_string())
}

// --- PCRE compatibility layer -------------------------------------------
// TRaSH patterns are written for Python's `regex` module / PCRE and use
// variable-length look-behind, which fancy-regex rejects. For boolean
// matching most of these can be rewritten without losing meaning:
//   (?<=A)B  ->  (?:A)B            (positive look-behind consumes A)
//   (?<!A.*)B at start -> ^(?:(?!A).)*B  (B only if A never occurred)
//   (?<!A?)B ->  (?<!a1)(?<!a2)B   (expand optional tokens to fixed width)
// A couple of patterns also use a nested bracket class ([([) that is
// written as [([] ... [] )]. Those are normalised first.

fn normalize_classes(pattern: &str) -> String {
    pattern
        .replace("[([]", "[(\\[]")
        .replace("[])]", "[\\])]")
}

fn find_group_end(chars: &[char], start: usize) -> Option<usize> {
    // `start` points at '('; returns the index of the matching ')'.
    let mut depth = 0usize;
    let mut in_class = false;
    let mut i = start;
    let mut escaped = false;
    while i < chars.len() {
        let c = chars[i];
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if in_class {
            if c == ']' {
                in_class = false;
            }
        } else if c == '[' {
            in_class = true;
        } else if c == '(' {
            depth += 1;
        } else if c == ')' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn expand_optionals(inner: &str) -> Option<Vec<String>> {
    let chars: Vec<char> = inner.chars().collect();
    let mut parts: Vec<Vec<String>> = Vec::new();
    let mut optional_count = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            if i + 1 >= chars.len() {
                return None;
            }
            let token: String = chars[i..i + 2].iter().collect();
            i += 2;
            if i < chars.len() && chars[i] == '?' {
                parts.push(vec![String::new(), token]);
                optional_count += 1;
                i += 1;
            } else if i < chars.len() && matches!(chars[i], '+' | '*' | '{') {
                return None;
            } else {
                parts.push(vec![token]);
            }
        } else if c == '[' {
            // Include escaped characters inside the class.
            let start = i;
            i += 1;
            let mut escaped = false;
            let mut closed = false;
            while i < chars.len() {
                let cc = chars[i];
                if escaped {
                    escaped = false;
                } else if cc == '\\' {
                    escaped = true;
                } else if cc == ']' {
                    closed = true;
                    i += 1;
                    break;
                }
                i += 1;
            }
            if !closed {
                return None;
            }
            let token: String = chars[start..i].iter().collect();
            if i < chars.len() && chars[i] == '?' {
                parts.push(vec![String::new(), token]);
                optional_count += 1;
                i += 1;
            } else if i < chars.len() && matches!(chars[i], '+' | '*' | '{') {
                return None;
            } else {
                parts.push(vec![token]);
            }
        } else if c == '(' {
            // Groups with quantifiers or alternation are not expanded here.
            let end = find_group_end(&chars, i)?;
            if end + 1 < chars.len() && matches!(chars[end + 1], '?' | '*' | '+' | '{') {
                return None;
            }
            let token: String = chars[i..=end].iter().collect();
            if token.contains('|') || token.contains('(') && token[1..].starts_with('?') {
                // Keep fixed-size simple groups only.
                if token[1..].starts_with('?') {
                    return None;
                }
            }
            parts.push(vec![token]);
            i = end + 1;
        } else if matches!(c, '+' | '*' | '{' | '|') {
            return None;
        } else {
            let token = c.to_string();
            i += 1;
            if i < chars.len() && chars[i] == '?' {
                parts.push(vec![String::new(), token]);
                optional_count += 1;
                i += 1;
            } else {
                parts.push(vec![token]);
            }
        }
    }
    if optional_count == 0 || optional_count > 6 {
        return None;
    }
    let mut results = vec![String::new()];
    for part in parts {
        let mut next = Vec::new();
        for prefix in &results {
            for option in &part {
                let mut value = prefix.clone();
                value.push_str(option);
                next.push(value);
            }
        }
        results = next;
    }
    Some(results)
}

fn rewrite_lookbehinds(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    let mut changed = false;
    while i < chars.len() {
        let rest: String = chars[i..].iter().take(4).collect();
        if rest.starts_with("(?<=") || rest.starts_with("(?<!") {
            let positive = rest.starts_with("(?<=");
            let end = find_group_end(&chars, i)?;
            let inner: String = chars[i + 4..end].iter().collect();
            let remainder: String = chars[end + 1..].iter().collect();
            if !positive {
                // (?<!A.*) at the start of the pattern.
                if i == 0 {
                    if let Some(base) = inner.strip_suffix(".*?").or_else(|| inner.strip_suffix(".*")) {
                        let rewritten = rewrite_lookbehinds(&remainder).unwrap_or(remainder);
                        return Some(format!("^(?:(?!{base}).)*{rewritten}"));
                    }
                }
                if let Some(alternatives) = expand_optionals(&inner) {
                    for alt in &alternatives {
                        out.push_str(&format!("(?<!{alt})"));
                    }
                    changed = true;
                    i = end + 1;
                    continue;
                }
            } else {
                let variable = inner.contains('*') || inner.contains('+') || inner.contains('{');
                if variable {
                    let rewritten_inner = rewrite_lookbehinds(&inner).unwrap_or(inner);
                    out.push_str(&format!("(?:{rewritten_inner})"));
                    changed = true;
                    i = end + 1;
                    continue;
                }
                if let Some(alternatives) = expand_optionals(&inner) {
                    out.push('(');
                    for (index, alt) in alternatives.iter().enumerate() {
                        if index > 0 {
                            out.push('|');
                        }
                        out.push_str(&format!("(?<={alt})"));
                    }
                    out.push(')');
                    changed = true;
                    i = end + 1;
                    continue;
                }
            }
            out.push_str(&chars[i..=end].iter().collect::<String>());
            i = end + 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    if changed {
        Some(out)
    } else {
        None
    }
}

fn compat_pattern(value: &str) -> Option<String> {
    let normalized = normalize_classes(value);
    if let Some(rewritten) = rewrite_lookbehinds(&normalized) {
        return Some(rewritten);
    }
    if normalized != value {
        return Some(normalized);
    }
    None
}

fn compile_pattern(value: &str) -> Result<Regex, String> {
    if value.is_empty() || value.chars().count() > 2048 {
        return Err("A custom format pattern must contain 1–2048 characters.".into());
    }
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = guard.get(value) {
        return found.clone();
    }
    if guard.len() >= 8192 {
        guard.clear();
    }
    // Python regex.I | regex.VERSION0: case-insensitive, no free-spacing/verbose.
    let compiled = build_pattern(value).or_else(|_| {
        let Some(compatible) = compat_pattern(value) else {
            return Err("A custom format pattern is not supported by this evaluator.".to_string());
        };
        build_pattern(&compatible)
            .map_err(|_| "A custom format pattern is not supported by this evaluator.".to_string())
    });
    guard.insert(value.to_string(), compiled.clone());
    compiled
}

fn pattern_value(value: Option<&Value>) -> Result<Regex, String> {
    match value {
        Some(Value::String(s)) => compile_pattern(s),
        _ => Err("A custom format pattern must contain 1–2048 characters.".into()),
    }
}

fn err_unavailable(msg: &str) -> String {
    msg.to_string()
}

pub fn validate_rule(rule: &Value, application: &str) -> Result<(), String> {
    let obj = match rule.as_object() {
        Some(o) => o,
        None => return Err("This custom format condition is not supported.".into()),
    };
    let implementation = match obj.get("implementation").and_then(Value::as_str) {
        Some(i) if SUPPORTED.contains(&i) => i,
        _ => return Err("This custom format condition is not supported.".into()),
    };
    if !obj.get("negate").map(Value::is_boolean).unwrap_or(false)
        || !obj.get("required").map(Value::is_boolean).unwrap_or(false)
    {
        return Err("Custom format conditions need explicit negate and required flags.".into());
    }
    let fields = match obj.get("fields").and_then(Value::as_object) {
        Some(f) => f,
        None => return Err("This custom format condition has unsupported fields.".into()),
    };
    let allowed: &[&str] = match implementation {
        "SizeSpecification" | "YearSpecification" => &["min", "max"],
        "LanguageSpecification" => &["value", "exceptLanguage"],
        _ => &["value"],
    };
    if fields.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err("This custom format condition has unsupported fields.".into());
    }
    if REGEX_TYPES.contains(&implementation) {
        pattern_value(fields.get("value"))?;
    } else if implementation == "YearSpecification" {
        let lo = fields.get("min").and_then(Value::as_i64);
        let hi = fields.get("max").and_then(Value::as_i64);
        match (lo, hi) {
            (Some(l), Some(h)) if (1900..=2200).contains(&l) && (1900..=2200).contains(&h) && l <= h => {}
            _ => return Err("Custom format years need a minimum and maximum between 1900 and 2200.".into()),
        }
    } else if implementation == "SizeSpecification" {
        let lo = fields.get("min").and_then(Value::as_f64);
        let hi = fields.get("max").and_then(Value::as_f64);
        let (lo, hi) = match (lo, hi) {
            (Some(l), Some(h)) if l.is_finite() && h.is_finite() => (l, h),
            _ => return Err("Custom format sizes need a finite minimum and maximum in GB.".into()),
        };
        if !(0.0 <= lo && lo < hi && hi <= 10000.0) {
            return Err("Custom format sizes need a finite minimum and maximum in GB.".into());
        }
    } else {
        let value = match fields.get("value") {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(i64::MIN),
            _ => return Err("A custom format condition value must be an integer.".into()),
        };
        match implementation {
            "ResolutionSpecification" if ![0, 480, 576, 720, 1080, 2160].contains(&value) => {
                return Err("This resolution condition is not supported.".into())
            }
            "SourceSpecification"
                if !(0..if application == "radarr" { 10 } else { 8 }).contains(&value) =>
            {
                return Err("This source condition is not supported.".into())
            }
            "QualityModifierSpecification"
                if application != "radarr" || !(0..6).contains(&value) =>
            {
                return Err(
                    "This quality modifier is not supported for this application.".into(),
                )
            }
            "IndexerFlagSpecification"
                if !(value > 0 && value <= (1i64 << 31) && (value & (value - 1)) == 0) =>
            {
                return Err("Choose a single supported indexer flag.".into())
            }
            "ReleaseTypeSpecification"
                if application != "sonarr" || !(0..5).contains(&value) =>
            {
                return Err(
                    "This release type condition is not supported for this application.".into(),
                )
            }
            "LanguageSpecification" => {
                let tails = if application == "radarr" {
                    LANGUAGE_TAILS_RADARR
                } else {
                    LANGUAGE_TAILS_SONARR
                };
                let valid = value == -2
                    || value == 0
                    || LANGUAGE_IDS.iter().any(|(id, _)| *id == value)
                    || tails.iter().any(|(id, _)| *id == value);
                if !valid {
                    return Err("This language condition is not supported.".into());
                }
                if let Some(ex) = fields.get("exceptLanguage") {
                    if !ex.is_boolean() {
                        return Err("The language exception must be a boolean.".into());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

pub fn validate_formats(formats: &Value, application: &str) -> Result<(), String> {
    if !["radarr", "sonarr"].contains(&application) {
        return Err("Choose a supported movie or television guide profile.".into());
    }
    let list = match formats.as_array() {
        Some(l) if l.len() <= 128 => l,
        _ => return Err("Choose a supported movie or television guide profile.".into()),
    };
    let mut count = 0usize;
    for item in list {
        let rules = match item.get("specifications").and_then(Value::as_array) {
            Some(r) if (1..=256).contains(&r.len()) => r,
            _ => return Err("A custom format needs 1–256 conditions.".into()),
        };
        let score = match item.get("score") {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => n.as_i64().unwrap_or(i64::MAX),
            _ => return Err("A custom format needs a bounded explicit score.".into()),
        };
        if !(-1_000_000..=1_000_000).contains(&score) {
            return Err("A custom format needs a bounded explicit score.".into());
        }
        count += rules.len();
        if count > 5000 {
            return Err("This profile contains too many conditions.".into());
        }
        for rule in rules {
            validate_rule(rule, application)?;
        }
    }
    Ok(())
}

fn re_is(pattern: &str, text: &str) -> bool {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Regex>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if !guard.contains_key(pattern) {
        if guard.len() >= 512 {
            guard.clear();
        }
        guard.insert(pattern.to_string(), Regex::new(pattern).ok());
    }
    guard
        .get(pattern)
        .and_then(|entry| entry.as_ref())
        .map(|rx| rx.is_match(text).unwrap_or(false))
        .unwrap_or(false)
}

/// Release group declared on the release row, else parsed from its title
/// (`[GROUP]` prefix or `-GROUP` suffix), matching the custom-format evaluator.
pub fn release_group(release: &Value) -> String {
    if let Some(group) = release
        .get("releaseGroup")
        .and_then(Value::as_str)
        .filter(|g| !g.trim().is_empty())
    {
        return group.trim().to_string();
    }
    let title = release
        .get("title")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    static EXT: OnceLock<Regex> = OnceLock::new();
    static BRACKET: OnceLock<Regex> = OnceLock::new();
    static DASH: OnceLock<Regex> = OnceLock::new();
    let ext = EXT.get_or_init(|| Regex::new(r"(?i)\.(?:mkv|mp4|avi|m4v)$").unwrap());
    let stripped = ext.replace(&title, "");
    let bracket = BRACKET.get_or_init(|| Regex::new(r"^\[([^\]\r\n]{1,80})\]").unwrap());
    let dash = DASH.get_or_init(|| Regex::new(r"-([A-Za-z0-9][A-Za-z0-9_]{0,79})$").unwrap());
    if let Ok(Some(c)) = bracket.captures(&stripped) {
        let m = c.get(1).unwrap();
        return stripped[m.start()..m.end()].to_string();
    }
    if let Ok(Some(c)) = dash.captures(&stripped) {
        let m = c.get(1).unwrap();
        return stripped[m.start()..m.end()].to_string();
    }
    String::new()
}

/// Conservative source parsing; unknown quality never satisfies an enabled tier.
pub fn media_quality(title: &str, application: &str) -> Value {
    let folded = title.to_lowercase();
    let text = {
        let mut out = String::with_capacity(folded.len());
        let mut prev_sep = false;
        for c in folded.chars() {
            if c == '.' || c == '_' {
                if !prev_sep {
                    out.push(' ');
                }
                prev_sep = true;
            } else {
                out.push(c);
                prev_sep = false;
            }
        }
        out
    };
    let mut resolution = 0;
    for n in [2160, 1080, 720, 576, 480] {
        if re_is(&format!(r"(?<!\d){n}[pi]?(?!\d)"), &text) {
            resolution = n;
            break;
        }
    }
    let mut modifier = 0;
    let mut source = "Unknown";
    if re_is(r"\b(?:bdmv|bd50|bd25|br disk|blu ray disk)\b", &text) {
        source = "BR-DISK";
        modifier = 4;
    } else if re_is(r"\bremux\b", &text) {
        source = "Remux";
        modifier = 5;
    } else if re_is(r"\b(?:bluray|blu ray|bdrip)\b", &text) {
        source = "Bluray";
    } else if re_is(r"\b(?:web[ -]?dl|webdl)\b", &text) {
        source = "WEBDL";
    } else if re_is(r"\bweb[ -]?rip\b", &text) {
        source = "WEBRip";
    } else if re_is(r"\bhdtv\b", &text) {
        source = "HDTV";
    } else if re_is(r"\bsdtv\b", &text) {
        source = "SDTV";
    } else if re_is(r"\b(?:dvd|dvdrip)\b", &text) {
        source = "DVD";
    } else if re_is(r"\braw[ -]?hd\b", &text) {
        source = "Raw-HD";
        modifier = 3;
    }
    let name = if ["DVD", "BR-DISK", "Raw-HD", "SDTV", "Unknown"].contains(&source) {
        source.to_string()
    } else if source == "Remux" && application == "sonarr" {
        if resolution != 0 {
            format!("Bluray-{resolution}p Remux")
        } else {
            "Unknown".to_string()
        }
    } else if resolution != 0 {
        format!("{source}-{resolution}p")
    } else {
        "Unknown".to_string()
    };
    let radarr = [
        ("Unknown", 0), ("DVD", 5), ("HDTV", 6), ("SDTV", 6), ("Raw-HD", 6),
        ("WEBDL", 7), ("WEBRip", 8), ("Bluray", 9), ("Remux", 9), ("BR-DISK", 9),
    ];
    let sonarr = [
        ("Unknown", 0), ("HDTV", 1), ("SDTV", 1), ("Raw-HD", 2), ("WEBDL", 3),
        ("WEBRip", 4), ("DVD", 5), ("Bluray", 6), ("Remux", 7), ("BR-DISK", 7),
    ];
    let table = if application == "radarr" { &radarr } else { &sonarr };
    let source_id = table
        .iter()
        .find(|(k, _)| *k == source)
        .map(|(_, v)| *v)
        .unwrap_or(0);
    json!({"name": name, "resolution": resolution, "source": source_id, "modifier": modifier})
}

pub fn release_type(title: &str) -> i64 {
    let name = title.to_lowercase();
    if re_is(r"\bs\d{1,2}\s*[-–]\s*s\d{1,2}\b", &name) {
        return 4;
    }
    if re_is(r"\bs\d{1,2}e\d{1,3}\s*(?:[-–]\s*)?e\d{1,3}\b", &name) {
        return 2;
    }
    if re_is(r"\bs\d{1,2}e\d{1,3}\b|\b\d{1,2}x\d{2,3}\b", &name) {
        return 1;
    }
    if re_is(r"\bs\d{1,2}\b|\bseason[ ._-]+\d{1,2}\b", &name) {
        return 3;
    }
    0
}

fn language_expected(value: i64, item: &Value, application: &str) -> Option<String> {
    if value == -2 {
        return language(item.get("language").unwrap_or(&Value::Null));
    }
    LANGUAGE_IDS
        .iter()
        .chain(
            if application == "radarr" {
                LANGUAGE_TAILS_RADARR
            } else {
                LANGUAGE_TAILS_SONARR
            }
            .iter(),
        )
        .find(|(id, _)| *id == value)
        .map(|(_, code)| code.to_string())
}

fn condition(
    rule: &Value,
    release: &Value,
    item: &Value,
    quality: &Value,
    application: &str,
    deadline: Instant,
) -> Result<bool, String> {
    if Instant::now() >= deadline {
        return Err(err_unavailable(
            "Custom format evaluation exceeded its time limit.",
        ));
    }
    let implementation = rule.get("implementation").and_then(Value::as_str).unwrap_or("");
    let fields = rule.get("fields").cloned().unwrap_or(json!({}));
    let value = fields.get("value");
    let title = release.get("title").map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }).unwrap_or_default();
    let matched = if REGEX_TYPES.contains(&implementation) {
        let text: String = match implementation {
            "ReleaseTitleSpecification" => title.clone(),
            "EditionSpecification" => {
                let declared = release.get("edition").and_then(Value::as_str);
                edition_info(&title, Some(item), declared).1
            }
            _ => release_group(release),
        };
        let rx = pattern_value(value)?;
        match rx.is_match(&text) {
            Ok(b) => b,
            Err(_) => {
                return Err(err_unavailable(
                    "Custom format evaluation exceeded its time limit.",
                ))
            }
        }
    } else {
        match implementation {
            "ResolutionSpecification" => quality.get("resolution") == value,
            "SourceSpecification" => quality.get("source") == value,
            "QualityModifierSpecification" => quality.get("modifier") == value,
            "ReleaseTypeSpecification" => Some(&json!(release_type(&title))) == value,
            "YearSpecification" => {
                let min = fields.get("min").and_then(Value::as_i64).unwrap_or(1900);
                let max = fields.get("max").and_then(Value::as_i64).unwrap_or(2200);
                let explicit = release
                    .get("year")
                    .and_then(Value::as_i64)
                    .or_else(|| item.get("year").and_then(Value::as_i64));
                let year = explicit.or_else(|| {
                    let text = item
                        .get("title")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&title);
                    let bytes = text.as_bytes();
                    let mut found = None;
                    let mut index = 0;
                    while index + 4 <= bytes.len() {
                        if bytes[index..index + 4].iter().all(u8::is_ascii_digit) {
                            let before_ok = index == 0 || !bytes[index - 1].is_ascii_digit();
                            let after_ok = index + 4 == bytes.len() || !bytes[index + 4].is_ascii_digit();
                            if before_ok && after_ok {
                                if let Ok(value) = text[index..index + 4].parse::<i64>() {
                                    if (1900..=2200).contains(&value) {
                                        found = Some(value);
                                    }
                                }
                            }
                            index += 4;
                        } else {
                            index += 1;
                        }
                    }
                    found
                });
                match year {
                    Some(y) => min <= y && y <= max,
                    None => return Err(err_unavailable("Release year could not be determined.")),
                }
            }
            "SizeSpecification" => {
                let min = fields.get("min").and_then(Value::as_f64).unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0;
                let max = fields.get("max").and_then(Value::as_f64).unwrap_or(0.0) * 1024.0 * 1024.0 * 1024.0;
                let size = match release.get("size") {
                    Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0).trunc(),
                    Some(Value::String(s)) => s.parse::<f64>().map(|f| f.trunc()).unwrap_or(0.0),
                    _ => 0.0,
                };
                min < size && size <= max
            }
            "IndexerFlagSpecification" => {
                let flags = release.get("indexerFlags").cloned().unwrap_or(json!(0));
                let flags = match indexer_flags::value(&flags, application) {
                    Some(f) => f,
                    None => return Err(err_unavailable("Indexer flags could not be verified.")),
                };
                let wanted = value.and_then(Value::as_i64).unwrap_or(0);
                (flags as i64) & wanted == wanted
            }
            "LanguageSpecification" => {
                let mut titles = vec![item
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string()];
                if let Some(Value::Array(aliases)) = item.get("aliases") {
                    for a in aliases {
                        if let Some(s) = a.as_str() {
                            titles.push(s.to_string());
                        }
                    }
                }
                let (audio, _) = release_languages(release, &titles);
                if audio.is_empty() {
                    return Err(err_unavailable(
                        "Language tags required by this guide profile are not confirmed.",
                    ));
                }
                let wanted = value.and_then(Value::as_i64).unwrap_or(0);
                let expected = language_expected(wanted, item, application);
                if wanted == -2 && expected.is_none() {
                    return Err(err_unavailable(
                        "The original language required by this profile is not confirmed.",
                    ));
                }
                let expected = expected.unwrap_or_default();
                if fields.get("exceptLanguage").map(|v| *v == Value::Bool(true)).unwrap_or(false) {
                    audio.iter().any(|c| *c != expected)
                } else {
                    audio.contains(&expected)
                }
            }
            _ => {
                return Err(err_unavailable(
                    "This custom format condition is not supported.",
                ))
            }
        }
    };
    let negate = rule.get("negate").map(|v| *v == Value::Bool(true)).unwrap_or(false);
    Ok(if negate { !matched } else { matched })
}

/// Python `custom_formats.evaluate(definition, release, item, seconds=.08)`.
pub fn evaluate(
    definition: &Value,
    release: &Value,
    item: &Value,
    seconds: f64,
) -> Result<Value, String> {
    let application = definition.get("application").and_then(Value::as_str).unwrap_or("");
    let profile = definition.get("profile").cloned().unwrap_or(json!({}));
    let formats = definition
        .get("formats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let title = release.get("title").map(|v| match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }).unwrap_or_default();
    let quality = media_quality(&title, application);
    let tiers = profile
        .get("items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut rank = 0i64;
    let mut group: Option<String> = None;
    for (index, tier) in tiers.iter().enumerate() {
        let names = tier
            .get("items")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| vec![tier.get("name").cloned().unwrap_or(Value::Null)]);
        let allowed = tier.get("allowed").map(|v| *v == Value::Bool(true)).unwrap_or(false);
        if allowed && names.iter().any(|n| n == &quality["name"]) {
            rank = (tiers.len() - index) as i64;
            group = tier.get("name").and_then(Value::as_str).map(str::to_string);
            break;
        }
    }
    let deadline = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    let mut matched_formats: Vec<Value> = Vec::new();
    let mut score = 0i64;
    for item_format in &formats {
        let rules = item_format
            .get("specifications")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut groups: BTreeMap<String, Vec<(bool, bool)>> = BTreeMap::new();
        for rule in &rules {
            let implementation = rule
                .get("implementation")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let value = condition(rule, release, item, &quality, application, deadline)?;
            let required = rule.get("required").map(|v| *v == Value::Bool(true)).unwrap_or(false);
            groups.entry(implementation).or_default().push((required, value));
        }
        let all_groups_ok = groups.values().all(|matches| {
            matches.iter().any(|(_, v)| *v)
                && matches.iter().all(|(required, v)| !*required || *v)
        });
        if all_groups_ok {
            let format_score = item_format.get("score").and_then(Value::as_i64).unwrap_or(0);
            score += format_score;
            matched_formats.push(json!({
                "name": item_format.get("name").cloned().unwrap_or(Value::Null),
                "score": format_score
            }));
        }
    }
    let minimum = profile.get("minFormatScore").and_then(Value::as_i64).unwrap_or(0);
    let mut out = Map::new();
    out.insert("quality".into(), quality["name"].clone());
    out.insert("qualityRank".into(), Value::from(rank));
    out.insert("qualityGroup".into(), group.map(Value::String).unwrap_or(Value::Null));
    out.insert("customFormatScore".into(), Value::from(score));
    out.insert("customFormats".into(), Value::Array(matched_formats));
    out.insert("meetsMinimum".into(), Value::Bool(score >= minimum));
    out.insert(
        "maximumSizeGB".into(),
        definition.get("maxSizeGB").cloned().unwrap_or(Value::Null),
    );
    Ok(Value::Object(out))
}

/// Map an evaluator specification class to the typed condition model.
pub fn condition_type(implementation: &str) -> &'static str {
    match implementation {
        "ReleaseTitleSpecification" => "release_title",
        "ReleaseGroupSpecification" => "release_group",
        "EditionSpecification" => "edition",
        "SourceSpecification" => "source",
        "ResolutionSpecification" => "resolution",
        "IndexerFlagSpecification" => "indexer_flag",
        "QualityModifierSpecification" => "quality_modifier",
        "ReleaseTypeSpecification" => "release_type",
        "SizeSpecification" => "size",
        "LanguageSpecification" => "language",
        "YearSpecification" => "year",
        _ => "unsupported",
    }
}

/// Validate a regular expression using the same compiler and bounds as the
/// release evaluator.
pub fn validate_pattern(pattern: &str) -> Result<(), String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 2000 {
        return Err("A regular expression must be 1–2000 characters.".to_string());
    }
    compile_pattern(trimmed).map(|_| ())
}

/// Evaluate one custom format and return a per-condition pass/fail breakdown.
/// Mirrors `evaluate` but never hides which condition decided the match.
pub fn test_format(
    format: &Value,
    release: &Value,
    item: &Value,
    application: &str,
    seconds: f64,
) -> Result<Value, String> {
    let title = release
        .get("title")
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .unwrap_or_default();
    let quality = media_quality(&title, application);
    let rules = format
        .get("specifications")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let deadline = Instant::now() + Duration::from_secs_f64(seconds.max(0.0));
    let mut conditions: Vec<Value> = Vec::new();
    let mut groups: BTreeMap<String, Vec<(bool, bool)>> = BTreeMap::new();
    let mut unverified = false;
    for (index, rule) in rules.iter().enumerate() {
        let implementation = rule
            .get("implementation")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let required = rule
            .get("required")
            .map(|v| *v == Value::Bool(true))
            .unwrap_or(false);
        let negate = rule
            .get("negate")
            .map(|v| *v == Value::Bool(true))
            .unwrap_or(false);
        let name = rule
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("Condition {}", index + 1));
        let value = rule
            .get("fields")
            .and_then(|f| f.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        match condition(rule, release, item, &quality, application, deadline) {
            Ok(passed) => {
                groups
                    .entry(implementation.clone())
                    .or_default()
                    .push((required, passed));
                conditions.push(json!({
                    "name": name,
                    "type": condition_type(&implementation),
                    "implementation": implementation,
                    "value": value,
                    "negate": negate,
                    "required": required,
                    "passed": passed,
                    "error": Value::Null
                }));
            }
            Err(message) => {
                unverified = true;
                conditions.push(json!({
                    "name": name,
                    "type": condition_type(&implementation),
                    "implementation": implementation,
                    "value": value,
                    "negate": negate,
                    "required": required,
                    "passed": false,
                    "error": message
                }));
            }
        }
    }
    let groups_ok = !unverified
        && groups.values().all(|matches| {
            matches.iter().any(|(_, v)| *v)
                && matches.iter().all(|(required, v)| !*required || *v)
        });
    Ok(json!({
        "format": format.get("name").cloned().unwrap_or(Value::Null),
        "application": application,
        "release": title,
        "quality": quality["name"].clone(),
        "conditions": conditions,
        "conditionCount": conditions.len(),
        "matched": groups_ok,
        "unverified": unverified
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_quality_and_type() {
        let q = media_quality("Movie.2020.1080p.BluRay.x264", "radarr");
        assert_eq!(q["name"], json!("Bluray-1080p"));
        assert_eq!(q["source"], json!(9));
        let q = media_quality("Show.S01E01.2160p.WEB-DL.DDP5.1", "sonarr");
        assert_eq!(q["name"], json!("WEBDL-2160p"));
        let q = media_quality("Show.1080p.BluRay.REMUX", "radarr");
        assert_eq!(q["name"], json!("Remux-1080p"));
        assert_eq!(q["modifier"], json!(5));
        assert_eq!(media_quality("Show.S01", "sonarr")["name"], json!("Unknown"));
        assert_eq!(release_type("Show.S01E01.1080p"), 1);
        assert_eq!(release_type("Show.S01E01-E02.1080p"), 2);
        assert_eq!(release_type("Show.S01.1080p"), 3);
        assert_eq!(release_type("Show.S01-S02"), 4);
        assert_eq!(release_type("Movie.1080p"), 0);
    }

    #[test]
    fn validate_rule_errors_match() {
        let bad = json!({"implementation": "Bogus", "negate": false, "required": false, "fields": {}});
        assert_eq!(validate_rule(&bad, "radarr").unwrap_err(), "This custom format condition is not supported.");
        let noflags = json!({"implementation": "ReleaseTitleSpecification", "fields": {"value": "x"}});
        assert_eq!(validate_rule(&noflags, "radarr").unwrap_err(), "Custom format conditions need explicit negate and required flags.");
        let badregex = json!({"implementation": "ReleaseTitleSpecification", "negate": false, "required": false, "fields": {"value": "("}});
        assert_eq!(validate_rule(&badregex, "radarr").unwrap_err(), "A custom format pattern is not supported by this evaluator.");
        let badsize = json!({"implementation": "SizeSpecification", "negate": false, "required": false, "fields": {"min": 2, "max": 1}});
        assert_eq!(validate_rule(&badsize, "radarr").unwrap_err(), "Custom format sizes need a finite minimum and maximum in GB.");
        let badmod = json!({"implementation": "QualityModifierSpecification", "negate": false, "required": false, "fields": {"value": 1}});
        assert_eq!(validate_rule(&badmod, "sonarr").unwrap_err(), "This quality modifier is not supported for this application.");
        let badlang = json!({"implementation": "LanguageSpecification", "negate": false, "required": false, "fields": {"value": 99}});
        assert_eq!(validate_rule(&badlang, "radarr").unwrap_err(), "This language condition is not supported.");
        assert!(validate_rule(&json!({"implementation": "SourceSpecification", "negate": false, "required": false, "fields": {"value": 9}}), "radarr").is_ok());
        assert!(validate_rule(&json!({"implementation": "ReleaseTypeSpecification", "negate": false, "required": false, "fields": {"value": 1}}), "sonarr").is_ok());
    }

    fn definition() -> Value {
        json!({
            "application": "radarr",
            "maxSizeGB": 100,
            "profile": {"cutoff": "", "items": [
                {"name": "UHD-2160p", "allowed": true, "items": ["Remux-2160p", "WEBDL-2160p", "Bluray-2160p"]},
                {"name": "HD-1080p", "allowed": true, "items": ["Bluray-1080p", "WEBDL-1080p"]}
            ], "minFormatScore": 50},
            "formats": [
                {"name": "Bluray", "score": 60, "specifications": [
                    {"implementation": "SourceSpecification", "negate": false, "required": false, "fields": {"value": 9}}
                ]},
                {"name": "Lang", "score": 40, "specifications": [
                    {"implementation": "LanguageSpecification", "negate": false, "required": false, "fields": {"value": 1}}
                ]}
            ]
        })
    }

    #[test]
    fn evaluate_scores_verified_formats() {
        let release = json!({"title": "Movie.2020.1080p.BluRay.x264-GRP", "languages": [{"iso6391": "eng"}]});
        let item = json!({"title": "Movie", "aliases": [], "language": "en"});
        let result = evaluate(&definition(), &release, &item, 0.08).unwrap();
        assert_eq!(result["quality"], json!("Bluray-1080p"));
        assert_eq!(result["qualityRank"], json!(1));
        assert_eq!(result["qualityGroup"], json!("HD-1080p"));
        assert_eq!(result["customFormatScore"], json!(100));
        assert_eq!(result["meetsMinimum"], json!(true));
        assert_eq!(result["customFormats"][0]["name"], json!("Bluray"));
        // Missing language tags never silently score: evaluation is unavailable.
        let err = evaluate(&definition(), &json!({"title": "Movie.2020.1080p.BluRay.x264-GRP"}), &item, 0.08).unwrap_err();
        assert_eq!(err, "Language tags required by this guide profile are not confirmed.");
    }

    #[test]
    fn custom_format_store_crud_and_profile_scoring() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE quality_profile(id INTEGER PRIMARY KEY, source_key TEXT NOT NULL UNIQUE,
               name TEXT NOT NULL, description TEXT NOT NULL, media_types TEXT NOT NULL,
               definition TEXT NOT NULL);
             INSERT INTO quality_profile VALUES(1,'gather:movie-balanced','4K Balanced','', '[\"movie\"]', '{\"preferredResolution\":2160}');",
        )
        .unwrap();
        let rule = json!({
            "implementation": "ReleaseTitleSpecification", "negate": false, "required": false,
            "fields": {"value": "(?i)\\bx265\\b"}
        });
        let created = store_create(&conn, &json!({"name": "x265", "application": "radarr", "specifications": [rule]})).unwrap();
        let id = created["id"].as_i64().unwrap();
        assert_eq!(created["specifications"][0]["implementation"], "ReleaseTitleSpecification");
        // Duplicate names for the same application are refused.
        assert!(store_create(&conn, &json!({"name": "x265", "application": "radarr", "specifications": [rule]})).is_err());
        // Unsupported rules are refused by the shared validator.
        assert!(store_create(&conn, &json!({"name": "bad", "application": "radarr",
            "specifications": [{"implementation": "NopeSpecification", "negate": false, "required": false, "fields": {"value": 1}}]})).is_err());

        // Assign to the native movie profile; the stored evaluator entry is materialized.
        let definition = set_profile_formats(&conn, 1, &json!(["movie"]), &json!([{"id": id, "score": 25}])).unwrap();
        assert_eq!(definition["formats"][0]["id"], json!(format!("custom:{id}")));
        assert_eq!(definition["formats"][0]["score"], json!(25));
        assert_eq!(definition["application"], json!("radarr"));
        assert_eq!(definition["customFormatScores"][0]["name"], json!("x265"));
        // A TV format cannot be scored on a movie profile.
        let tv = store_create(&conn, &json!({"name": "x265 tv", "application": "sonarr", "specifications": [rule]})).unwrap();
        assert!(set_profile_formats(&conn, 1, &json!(["movie"]), &json!([{"id": tv["id"], "score": 5}])).is_err());

        // Update keeps the id and changes the stored rules.
        let renamed = store_update(&conn, id, &json!({"name": "x265 encode", "specifications": [{
            "implementation": "ReleaseTitleSpecification", "negate": false, "required": false,
            "fields": {"value": "(?i)\\bhevc\\b"}}]})).unwrap();
        assert_eq!(renamed["name"], json!("x265 encode"));
        assert_eq!(store_list(&conn).unwrap().len(), 2);

        // Deleting removes profile references too.
        store_delete(&conn, id).unwrap();
        let raw: String = conn.query_row("SELECT definition FROM quality_profile WHERE id=1", [], |r| r.get(0)).unwrap();
        let after: Value = serde_json::from_str(&raw).unwrap();
        assert!(after["formats"].as_array().unwrap().is_empty());
        assert!(after["customFormatScores"].as_array().unwrap().is_empty());
        assert!(store_delete(&conn, id).is_err());
    }
}
