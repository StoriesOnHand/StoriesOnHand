//! Named release profiles: must-contain / must-not-contain rules, optional
//! indexer scope and scored preferred words, bindable to items by tags.
//!
//! Profiles are stored in `release_profile`; an item's tags select the bound
//! profiles at assessment time. Rules are applied before scoring so a rejected
//! release never becomes selectable and preferred words raise the score.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS release_profile(\
 id INTEGER PRIMARY KEY,\
 name TEXT NOT NULL COLLATE NOCASE UNIQUE,\
 must_contain TEXT NOT NULL DEFAULT '[]',\
 must_not_contain TEXT NOT NULL DEFAULT '[]',\
 preferred TEXT NOT NULL DEFAULT '[]',\
 indexers TEXT NOT NULL DEFAULT '[]',\
 tags TEXT NOT NULL DEFAULT '[]',\
 created REAL NOT NULL,\
 updated REAL NOT NULL);";

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 80 {
        return Err("Choose a release profile name of 1–80 characters.".to_string());
    }
    Ok(name)
}

fn clean_tag(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 40 || name.contains(',') {
        return Err("Choose a tag name of 1–40 characters without commas.".to_string());
    }
    Ok(name)
}

fn string_list(value: Option<&Value>, field: &str, limit: usize) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            let mut out: Vec<String> = Vec::new();
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| format!("{field} must be a list of text terms."))?;
                let term: String = text.trim().chars().take(200).collect();
                if term.is_empty() {
                    continue;
                }
                if !out.iter().any(|t| t.eq_ignore_ascii_case(&term)) {
                    out.push(term);
                }
            }
            if out.len() > limit {
                return Err(format!("{field} can hold at most {limit} terms."));
            }
            Ok(out)
        }
        Some(_) => Err(format!("{field} must be a list of text terms.")),
    }
}

fn preferred_list(value: Option<&Value>) -> Result<Vec<Value>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => {
            if items.len() > 50 {
                return Err("preferred can hold at most 50 words.".to_string());
            }
            let mut out = Vec::new();
            for item in items {
                let object = item
                    .as_object()
                    .ok_or_else(|| "Each preferred word needs a word and a score.".to_string())?;
                let word = object
                    .get("word")
                    .or_else(|| object.get("term"))
                    .and_then(Value::as_str)
                    .map(|v| v.trim().chars().take(200).collect::<String>())
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| "Each preferred word needs a word and a score.".to_string())?;
                let score = object
                    .get("score")
                    .and_then(Value::as_i64)
                    .filter(|v| (-10_000..=10_000).contains(v))
                    .ok_or_else(|| "Choose a preferred word score from -10,000 to 10,000.".to_string())?;
                out.push(json!({"word": word, "score": score}));
            }
            Ok(out)
        }
        Some(_) => Err("preferred must be a list of word/score objects.".to_string()),
    }
}

/// Validate and normalise one release profile body.
pub fn validate(input: &Value) -> Result<Value, String> {
    let object = input
        .as_object()
        .ok_or_else(|| "Choose a valid release profile.".to_string())?;
    if object.keys().any(|k| {
        !matches!(
            k.as_str(),
            "name" | "mustContain" | "mustNotContain" | "preferred" | "indexers" | "tags"
        )
    }) {
        return Err("Choose a valid release profile.".to_string());
    }
    let name = clean_name(
        object
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(""),
    )?;
    let must_contain = string_list(object.get("mustContain"), "mustContain", 50)?;
    let must_not_contain = string_list(object.get("mustNotContain"), "mustNotContain", 50)?;
    let preferred = preferred_list(object.get("preferred"))?;
    let indexers = string_list(object.get("indexers"), "indexers", 20)?;
    let raw_tags = string_list(object.get("tags"), "tags", 20)?;
    let mut tags = Vec::new();
    for tag in raw_tags {
        let clean = clean_tag(&tag)?;
        if !tags.iter().any(|t: &String| t.eq_ignore_ascii_case(&clean)) {
            tags.push(clean);
        }
    }
    Ok(json!({
        "name": name,
        "mustContain": must_contain,
        "mustNotContain": must_not_contain,
        "preferred": preferred,
        "indexers": indexers,
        "tags": tags,
    }))
}

fn parse_list(raw: &str) -> Vec<String> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|rows| {
            rows.into_iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn parse_preferred(raw: &str) -> Vec<Value> {
    serde_json::from_str::<Value>(raw)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

fn row_value(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let must_contain: String = row.get(2)?;
    let must_not_contain: String = row.get(3)?;
    let preferred: String = row.get(4)?;
    let indexers: String = row.get(5)?;
    let tags: String = row.get(6)?;
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "mustContain": parse_list(&must_contain),
        "mustNotContain": parse_list(&must_not_contain),
        "preferred": parse_preferred(&preferred),
        "indexers": parse_list(&indexers),
        "tags": parse_list(&tags),
        "created": row.get::<_, f64>(7)?,
        "updated": row.get::<_, f64>(8)?,
    }))
}

const SELECT: &str =
    "SELECT id,name,must_contain,must_not_contain,preferred,indexers,tags,created,updated FROM release_profile";

pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare(&format!("{SELECT} ORDER BY name COLLATE NOCASE,id"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], row_value)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    conn.query_row(&format!("{SELECT} WHERE id=?"), [id], row_value)
        .map_err(|_| "Release profile not found.".to_string())
}

pub fn create(conn: &Connection, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let value = validate(input)?;
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM release_profile WHERE name=?",
            [value["name"].as_str().unwrap_or("")],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A release profile with this name already exists.".to_string());
    }
    let stamp = now_epoch();
    conn.execute(
        "INSERT INTO release_profile(name,must_contain,must_not_contain,preferred,indexers,tags,created,updated) \
         VALUES(?,?,?,?,?,?,?,?)",
        params![
            value["name"].as_str().unwrap_or(""),
            value["mustContain"].to_string(),
            value["mustNotContain"].to_string(),
            value["preferred"].to_string(),
            value["indexers"].to_string(),
            value["tags"].to_string(),
            stamp,
            stamp
        ],
    )
    .map_err(|e| e.to_string())?;
    get(conn, conn.last_insert_rowid())
}

pub fn update(conn: &Connection, id: i64, input: &Value) -> Result<Value, String> {
    let existing = get(conn, id)?;
    let mut merged = json!({});
    if let Some(object) = merged.as_object_mut() {
        for key in ["name", "mustContain", "mustNotContain", "preferred", "indexers", "tags"] {
            if let Some(value) = existing.get(key) {
                object.insert(key.to_string(), value.clone());
            }
        }
        if let Some(input) = input.as_object() {
            for (key, value) in input {
                if ["name", "mustContain", "mustNotContain", "preferred", "indexers", "tags"]
                    .contains(&key.as_str())
                {
                    object.insert(key.clone(), value.clone());
                }
            }
        }
    }
    let value = validate(&merged)?;
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM release_profile WHERE name=? AND id<>?",
            params![value["name"].as_str().unwrap_or(""), id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A release profile with this name already exists.".to_string());
    }
    conn.execute(
        "UPDATE release_profile SET name=?,must_contain=?,must_not_contain=?,preferred=?,indexers=?,tags=?,updated=? WHERE id=?",
        params![
            value["name"].as_str().unwrap_or(""),
            value["mustContain"].to_string(),
            value["mustNotContain"].to_string(),
            value["preferred"].to_string(),
            value["indexers"].to_string(),
            value["tags"].to_string(),
            now_epoch(),
            id
        ],
    )
    .map_err(|e| e.to_string())?;
    get(conn, id)
}

pub fn delete(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let changed = conn
        .execute("DELETE FROM release_profile WHERE id=?", [id])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Release profile not found.".to_string());
    }
    Ok(())
}

/// Profiles bound to an item's current tags. A profile with no tags applies to
/// every item; a profile with tags applies only when one of its tags is present.
pub fn profiles_for_tags(conn: &Connection, tags: &[String]) -> Vec<Value> {
    let Ok(rows) = list(conn) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter(|profile| {
            let bound = profile
                .get("tags")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
                .unwrap_or_default();
            bound.is_empty()
                || bound
                    .iter()
                    .any(|tag| tags.iter().any(|t| t.eq_ignore_ascii_case(tag)))
        })
        .collect()
}

/// Evaluate release profiles against one release name and optional indexer.
/// Returns `{rejected, reason, score, matches, applied}`.
pub fn evaluate(profiles: &[Value], release_name: &str, indexer: Option<&str>) -> Value {
    let name = release_name.to_ascii_lowercase();
    let mut score = 0i64;
    let mut matches: Vec<String> = Vec::new();
    let mut applied = 0usize;
    let mut reason: Option<String> = None;
    for profile in profiles {
        let indexers = profile
            .get("indexers")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default();
        if !indexers.is_empty() {
            let Some(current) = indexer else { continue };
            if !indexers.iter().any(|i| i.eq_ignore_ascii_case(current)) {
                continue;
            }
        }
        applied += 1;
        for term in profile
            .get("mustNotContain")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let term = term.trim();
            if !term.is_empty() && name.contains(&term.to_ascii_lowercase()) {
                reason = Some(format!("release-profile: must not contain \"{term}\""));
                break;
            }
        }
        if reason.is_some() {
            break;
        }
        let mut missing: Vec<&str> = Vec::new();
        for term in profile
            .get("mustContain")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            let term = term.trim();
            if !term.is_empty() && !name.contains(&term.to_ascii_lowercase()) {
                missing.push(term);
            }
        }
        if !missing.is_empty() {
            reason = Some(format!("release-profile: missing \"{}\"", missing.join("\", \"")));
            break;
        }
        for pref in profile
            .get("preferred")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let word = pref.get("word").and_then(Value::as_str).unwrap_or("");
            let points = pref.get("score").and_then(Value::as_i64).unwrap_or(0);
            if !word.is_empty() && name.contains(&word.to_ascii_lowercase()) {
                score += points;
                if !matches.iter().any(|m| m.eq_ignore_ascii_case(word)) {
                    matches.push(word.to_string());
                }
            }
        }
    }
    json!({
        "rejected": reason.is_some(),
        "reason": reason,
        "score": score,
        "matches": matches,
        "applied": applied,
    })
}

/// True when `candidate_name` scores higher preferred-word points than
/// `current_name` under the same profiles (used for book upgrades).
pub fn outscore(profiles: &[Value], candidate_name: &str, current_name: &str, indexer: Option<&str>) -> bool {
    let candidate = evaluate(profiles, candidate_name, indexer);
    let current = evaluate(profiles, current_name, indexer);
    candidate["score"].as_i64().unwrap_or(0) > current["score"].as_i64().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn crud_validation_and_tag_binding() {
        let conn = conn();
        let created = create(
            &conn,
            &json!({
                "name": "Book quality",
                "mustNotContain": ["sample"],
                "mustContain": ["epub"],
                "preferred": [{"word": "retail", "score": 25}],
                "indexers": ["IndexerA"],
                "tags": ["vip"]
            }),
        )
        .unwrap();
        let id = created["id"].as_i64().unwrap();
        assert_eq!(created["preferred"][0]["word"], "retail");
        assert!(create(&conn, &json!({"name":"Book quality"})).is_err());
        assert!(create(&conn, &json!({"name":"Bad","mustContain":[1]})).is_err());
        assert!(create(&conn, &json!({"name":"Bad","preferred":[{"word":"x","score":1.5}]})).is_err());
        assert_eq!(list(&conn).unwrap().len(), 1);

        let updated = update(&conn, id, &json!({"mustNotContain":["sample","draft"]})).unwrap();
        assert_eq!(updated["mustNotContain"], json!(["sample", "draft"]));
        assert_eq!(updated["name"], "Book quality");

        let bound = profiles_for_tags(&conn, &["VIP".to_string()]);
        assert_eq!(bound.len(), 1);
        assert!(profiles_for_tags(&conn, &["other".to_string()]).is_empty());

        delete(&conn, id).unwrap();
        assert!(list(&conn).unwrap().is_empty());
        assert!(delete(&conn, id).is_err());
    }

    #[test]
    fn evaluate_rejects_must_not_contain_and_scores_preferred_words() {
        let profiles = vec![json!({
            "name": "Books",
            "mustContain": ["epub"],
            "mustNotContain": ["sample"],
            "preferred": [{"word": "retail", "score": 30}, {"word": "unabridged", "score": 5}],
            "indexers": [],
            "tags": ["vip"]
        })];
        let rejected = evaluate(&profiles, "Dune.retail.epub.sample", None);
        assert_eq!(rejected["rejected"], true);
        assert!(rejected["reason"].as_str().unwrap().contains("release-profile"));
        assert!(rejected["reason"].as_str().unwrap().contains("sample"));

        let missing = evaluate(&profiles, "Dune.retail.pdf", None);
        assert_eq!(missing["rejected"], true);
        assert!(missing["reason"].as_str().unwrap().contains("epub"));

        let ok = evaluate(&profiles, "Dune.retail.unabridged.epub", None);
        assert_eq!(ok["rejected"], false);
        assert_eq!(ok["score"], 35);
        assert_eq!(ok["matches"], json!(["retail", "unabridged"]));

        assert!(outscore(&profiles, "Dune.retail.epub", "Dune.epub", None));
        assert!(!outscore(&profiles, "Dune.epub", "Dune.retail.epub", None));

        // Indexer scope skips profiles that do not list the release indexer.
        let scoped = evaluate(&profiles, "Dune.retail.epub", Some("OtherIndexer"));
        assert_eq!(scoped["applied"], 1);
        let with_scope = vec![json!({
            "mustContain": [], "mustNotContain": ["bad"], "preferred": [],
            "indexers": ["IndexerA"], "tags": []
        })];
        assert_eq!(evaluate(&with_scope, "bad.epub", Some("IndexerB"))["rejected"], false);
        assert_eq!(evaluate(&with_scope, "bad.epub", Some("IndexerA"))["rejected"], true);
    }
}
