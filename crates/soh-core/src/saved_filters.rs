//! Saved custom library filters and the per-user library view mode.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS saved_filter(\
 id INTEGER PRIMARY KEY,\
 owner_id INTEGER NOT NULL,\
 name TEXT NOT NULL COLLATE NOCASE,\
 query TEXT NOT NULL,\
 created REAL NOT NULL,\
 updated REAL NOT NULL,\
 UNIQUE(owner_id,name));\
CREATE TABLE IF NOT EXISTS library_view_preference(\
 owner_id INTEGER PRIMARY KEY,\
 view_mode TEXT NOT NULL CHECK(view_mode IN ('table','poster','banner')),\
 updated REAL NOT NULL);";

pub const VIEW_MODES: [&str; 3] = ["table", "poster", "banner"];
pub const MAX_FILTERS_PER_USER: i64 = 100;

const FILTER_KEYS: [&str; 16] = [
    "state",
    "profile",
    "folder",
    "tags",
    "kind",
    "addedFrom",
    "addedTo",
    "minSize",
    "maxSize",
    "monitored",
    "q",
    "availability",
    "genre",
    "decade",
    "runtimeMin",
    "runtimeMax",
];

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
        return Err("Choose a filter name of 1–80 characters.".to_string());
    }
    Ok(name)
}

/// Validate a saved filter query object. Only the documented filter fields
/// are accepted so a saved filter cannot smuggle unsupported SQL options.
pub fn validate_query(value: &Value) -> Result<Value, String> {
    let object = value
        .as_object()
        .ok_or_else(|| "Choose filter fields as an object.".to_string())?;
    if object
        .keys()
        .any(|key| !FILTER_KEYS.contains(&key.as_str()))
    {
        return Err("Choose supported filter fields.".to_string());
    }
    let mut out = Map::new();
    for (key, value) in object {
        match key.as_str() {
            "tags" => match value {
                Value::Null => {}
                Value::Array(items) => {
                    if items.len() > 20 {
                        return Err("Use at most 20 tags in a filter.".to_string());
                    }
                    let mut tags: Vec<String> = Vec::new();
                    for item in items {
                        let text = item
                            .as_str()
                            .ok_or_else(|| "Filter tags must be text.".to_string())?;
                        let text: String = text.trim().chars().take(40).collect();
                        if !text.is_empty() && !tags.iter().any(|t| t.eq_ignore_ascii_case(&text)) {
                            tags.push(text);
                        }
                    }
                    out.insert(key.clone(), json!(tags));
                }
                _ => return Err("Filter tags must be a list of text.".to_string()),
            },
            "profile" | "folder" => match value {
                Value::Null => {}
                Value::Number(number) if number.as_i64().is_some_and(|v| v > 0) => {
                    out.insert(key.clone(), value.clone());
                }
                _ => return Err(format!("Filter {key} must be a positive ID.")),
            },
            "minSize" | "maxSize" => match value {
                Value::Null => {}
                Value::Number(number)
                    if number.as_f64().is_some_and(|v| v.is_finite() && v >= 0.0) =>
                {
                    out.insert(key.clone(), value.clone());
                }
                _ => return Err("Filter sizes must be non-negative numbers.".to_string()),
            },
            "monitored" => match value {
                Value::Null => {}
                Value::Bool(_) => {
                    out.insert(key.clone(), value.clone());
                }
                _ => return Err("Filter monitored must be yes or no.".to_string()),
            },
            "state" => match value {
                Value::Null => {}
                Value::String(text) => {
                    let text: String = text.trim().chars().take(40).collect();
                    if !text.is_empty() {
                        out.insert(key.clone(), json!(text));
                    }
                }
                Value::Array(items) => {
                    let mut states = Vec::new();
                    for item in items {
                        let text = item
                            .as_str()
                            .ok_or_else(|| "Filter states must be text.".to_string())?;
                        let text: String = text.trim().chars().take(40).collect();
                        if !text.is_empty() {
                            states.push(text);
                        }
                    }
                    out.insert(key.clone(), json!(states));
                }
                _ => return Err("Filter state must be text or a list of text.".to_string()),
            },
            "runtimeMin" | "runtimeMax" => match value {
                Value::Null => {}
                Value::Number(number)
                    if number.as_f64().is_some_and(|v| v.is_finite() && v >= 0.0) =>
                {
                    out.insert(key.clone(), value.clone());
                }
                _ => return Err("Filter runtime must be a non-negative number.".to_string()),
            },
            _ => match value {
                Value::Null => {}
                Value::String(text) => {
                    let text: String = text.trim().chars().take(200).collect();
                    if !text.is_empty() {
                        out.insert(key.clone(), json!(text));
                    }
                }
                _ => return Err(format!("Filter {key} must be text.")),
            },
        }
    }
    Ok(Value::Object(out))
}

fn text_matches(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn searchable_text(item: &Value) -> String {
    let mut parts: Vec<String> = Vec::new();
    for key in ["title", "originalTitle", "sortTitle", "description", "isbn"] {
        if let Some(text) = item.get(key).and_then(Value::as_str) {
            parts.push(text.to_string());
        }
    }
    for key in ["authors", "aliases", "tags"] {
        if let Some(values) = item.get(key).and_then(Value::as_array) {
            for value in values {
                if let Some(text) = value.as_str() {
                    parts.push(text.to_string());
                }
            }
        } else if let Some(text) = item.get(key).and_then(Value::as_str) {
            parts.push(text.to_string());
        }
    }
    if let Some(author) = item.get("author").and_then(Value::as_str) {
        parts.push(author.to_string());
    }
    if let Some(series) = item.get("series") {
        if let Some(name) = series.get("name").and_then(Value::as_str) {
            parts.push(name.to_string());
        } else if let Some(name) = series.as_str() {
            parts.push(name.to_string());
        }
    }
    parts.join(" ")
}

/// Evaluate a validated filter query against a library item. The library
/// route decorates items with `tags`, `profileId`, `folderId`, `monitored`,
/// `size`, `addedAt`, `wanted` and `cutoffUnmet` so saved filters, presets and
/// URL filters all share one implementation.
pub fn matches(query: &Value, item: &Value) -> bool {
    let Some(filter) = query.as_object() else {
        return true;
    };
    for (key, value) in filter {
        if value.is_null() {
            continue;
        }
        match key.as_str() {
            "kind" => {
                let wanted = value.as_str().unwrap_or("");
                if !wanted.is_empty()
                    && wanted != "all"
                    && item.get("kind").and_then(Value::as_str) != Some(wanted)
                {
                    return false;
                }
            }
            "availability" => {
                let wanted = value.as_str().unwrap_or("");
                if !wanted.is_empty()
                    && item.get("availability").and_then(Value::as_str) != Some(wanted)
                {
                    return false;
                }
            }
            "state" => {
                let states: Vec<&str> = match value {
                    Value::String(text) => vec![text.as_str()],
                    Value::Array(items) => items.iter().filter_map(Value::as_str).collect(),
                    _ => Vec::new(),
                };
                if !states.is_empty() {
                    let matched = states.iter().any(|state| match state.to_ascii_lowercase().as_str() {
                        "wanted" => item.get("wanted").and_then(Value::as_bool).unwrap_or(false),
                        "cutoff-unmet" | "cutoff" => item.get("cutoffUnmet").and_then(Value::as_bool).unwrap_or(false),
                        other => {
                            item.get("state").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case(other))
                                || item.get("availability").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case(other))
                        }
                    });
                    if !matched {
                        return false;
                    }
                }
            }
            "monitored" => {
                if let Some(wanted) = value.as_bool() {
                    let current = item.get("monitored").and_then(Value::as_bool).unwrap_or(true);
                    if current != wanted {
                        return false;
                    }
                }
            }
            "tags" => {
                let wanted: Vec<&str> = value
                    .as_array()
                    .map(|items| items.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                if !wanted.is_empty() {
                    let current: Vec<String> = item
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(|t| t.to_lowercase())
                                .collect()
                        })
                        .unwrap_or_default();
                    if !wanted
                        .iter()
                        .all(|tag| current.iter().any(|have| have == &tag.to_lowercase()))
                    {
                        return false;
                    }
                }
            }
            "genre" => {
                let wanted = value.as_str().unwrap_or("");
                if !wanted.is_empty() {
                    let hit = ["genres", "subjects"].iter().any(|field| {
                        item.get(*field)
                            .and_then(Value::as_array)
                            .map(|list| {
                                list.iter().filter_map(Value::as_str).any(|have| {
                                    have.eq_ignore_ascii_case(wanted)
                                        || have.to_lowercase().contains(&wanted.to_lowercase())
                                })
                            })
                            .unwrap_or(false)
                    });
                    if !hit {
                        return false;
                    }
                }
            }
            "decade" => {
                let wanted = value.as_str().unwrap_or("");
                if !wanted.is_empty() {
                    let start: i32 = wanted.trim_end_matches('s').parse().unwrap_or(-1);
                    let year = item
                        .get("year")
                        .and_then(Value::as_str)
                        .and_then(|text| text.get(..4))
                        .and_then(|text| text.parse::<i32>().ok())
                        .or_else(|| item.get("year").and_then(Value::as_i64).map(|v| v as i32));
                    match year {
                        Some(year) if start > 0 && (year / 10) * 10 == start => {}
                        _ => return false,
                    }
                }
            }
            "runtimeMin" => {
                if let Some(min) = value.as_f64() {
                    let runtime = item.get("runtime").and_then(Value::as_f64).unwrap_or(0.0);
                    if runtime <= 0.0 || runtime < min {
                        return false;
                    }
                }
            }
            "runtimeMax" => {
                if let Some(max) = value.as_f64() {
                    let runtime = item.get("runtime").and_then(Value::as_f64).unwrap_or(0.0);
                    if runtime <= 0.0 || runtime > max {
                        return false;
                    }
                }
            }
            "profile" | "folder" => {
                let field = if key == "profile" { "profileId" } else { "folderId" };
                if let Some(wanted) = value.as_i64() {
                    if item.get(field).and_then(Value::as_i64) != Some(wanted) {
                        return false;
                    }
                }
            }
            "minSize" => {
                if let Some(min) = value.as_f64() {
                    let size = item.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                    if size < min {
                        return false;
                    }
                }
            }
            "maxSize" => {
                if let Some(max) = value.as_f64() {
                    let size = item.get("size").and_then(Value::as_f64).unwrap_or(0.0);
                    if size > max {
                        return false;
                    }
                }
            }
            "addedFrom" => {
                let wanted: String = value.as_str().unwrap_or("").chars().take(10).collect();
                if !wanted.is_empty() {
                    let added: String = item
                        .get("addedAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(10)
                        .collect();
                    if added.is_empty() || added.as_str() < wanted.as_str() {
                        return false;
                    }
                }
            }
            "addedTo" => {
                let wanted: String = value.as_str().unwrap_or("").chars().take(10).collect();
                if !wanted.is_empty() {
                    let added: String = item
                        .get("addedAt")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .chars()
                        .take(10)
                        .collect();
                    if added.is_empty() || added.as_str() > wanted.as_str() {
                        return false;
                    }
                }
            }
            "q" => {
                let needle = value.as_str().unwrap_or("").trim();
                if !needle.is_empty() && !text_matches(&searchable_text(item), needle) {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

fn row_value(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let raw: String = row.get(3)?;
    let query: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(2)?,
        "query": query,
        "created": row.get::<_, f64>(4)?,
        "updated": row.get::<_, f64>(5)?,
    }))
}

pub fn list(conn: &Connection, owner_id: i64) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare(
            "SELECT id,owner_id,name,query,created,updated FROM saved_filter \
             WHERE owner_id=? ORDER BY name COLLATE NOCASE,id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([owner_id], row_value)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn get(conn: &Connection, owner_id: i64, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    conn.query_row(
        "SELECT id,owner_id,name,query,created,updated FROM saved_filter WHERE id=? AND owner_id=?",
        params![id, owner_id],
        row_value,
    )
    .map_err(|_| "Saved filter not found.".to_string())
}

pub fn create(conn: &Connection, owner_id: i64, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = clean_name(input.get("name").and_then(Value::as_str).unwrap_or(""))?;
    let query = validate_query(input.get("query").unwrap_or(&Value::Null))?;
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM saved_filter WHERE owner_id=?",
            [owner_id],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if count >= MAX_FILTERS_PER_USER {
        return Err("You can save at most 100 custom filters.".to_string());
    }
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM saved_filter WHERE owner_id=? AND name=?",
            params![owner_id, name],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A saved filter with this name already exists.".to_string());
    }
    let stamp = now_epoch();
    conn.execute(
        "INSERT INTO saved_filter(owner_id,name,query,created,updated) VALUES(?,?,?,?,?)",
        params![owner_id, name, query.to_string(), stamp, stamp],
    )
    .map_err(|e| e.to_string())?;
    get(conn, owner_id, conn.last_insert_rowid())
}

pub fn update(conn: &Connection, owner_id: i64, id: i64, input: &Value) -> Result<Value, String> {
    let existing = get(conn, owner_id, id)?;
    let name = match input.get("name").and_then(Value::as_str) {
        Some(value) => clean_name(value)?,
        None => existing["name"].as_str().unwrap_or("").to_string(),
    };
    let query = match input.get("query") {
        Some(value) => validate_query(value)?,
        None => existing["query"].clone(),
    };
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM saved_filter WHERE owner_id=? AND name=? AND id<>?",
            params![owner_id, name, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A saved filter with this name already exists.".to_string());
    }
    conn.execute(
        "UPDATE saved_filter SET name=?,query=?,updated=? WHERE id=? AND owner_id=?",
        params![name, query.to_string(), now_epoch(), id, owner_id],
    )
    .map_err(|e| e.to_string())?;
    get(conn, owner_id, id)
}

pub fn delete(conn: &Connection, owner_id: i64, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let changed = conn
        .execute(
            "DELETE FROM saved_filter WHERE id=? AND owner_id=?",
            params![id, owner_id],
        )
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Saved filter not found.".to_string());
    }
    Ok(())
}

/// Built-in filter presets mirroring the *arr library shortcuts.
pub fn presets() -> Vec<Value> {
    vec![
        json!({"id": "monitored", "name": "Monitored", "query": {"monitored": true}}),
        json!({"id": "unmonitored", "name": "Unmonitored", "query": {"monitored": false}}),
        json!({"id": "missing", "name": "Missing", "query": {"availability": "missing"}}),
        json!({"id": "wanted", "name": "Wanted", "query": {"state": "wanted"}}),
        json!({"id": "cutoff-unmet", "name": "Cutoff-unmet", "query": {"state": "cutoff-unmet"}}),
    ]
}

pub fn view_mode(conn: &Connection, owner_id: i64) -> Result<String, String> {
    ensure(conn)?;
    let mode: Option<String> = conn
        .query_row(
            "SELECT view_mode FROM library_view_preference WHERE owner_id=?",
            [owner_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    Ok(mode.unwrap_or_else(|| "table".to_string()))
}

pub fn set_view_mode(conn: &Connection, owner_id: i64, mode: &str) -> Result<String, String> {
    ensure(conn)?;
    if !VIEW_MODES.contains(&mode) {
        return Err("Choose a library view: table, poster or banner.".to_string());
    }
    conn.execute(
        "INSERT INTO library_view_preference(owner_id,view_mode,updated) VALUES(?,?,?) \
         ON CONFLICT(owner_id) DO UPDATE SET view_mode=excluded.view_mode,updated=excluded.updated",
        params![owner_id, mode, now_epoch()],
    )
    .map_err(|e| e.to_string())?;
    Ok(mode.to_string())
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
    fn saved_filters_crud_round_trip_and_validation() {
        let conn = conn();
        let saved = create(
            &conn,
            1,
            &json!({"name":"Vip books","query":{"kind":"book","tags":["vip"],"monitored":true}}),
        )
        .unwrap();
        assert_eq!(saved["query"]["kind"], "book");
        assert_eq!(saved["query"]["tags"], json!(["vip"]));
        assert!(create(&conn, 1, &json!({"name":"vip books","query":{}})).is_err());
        assert!(create(&conn, 1, &json!({"name":"Bad","query":{"drop table":1}})).is_err());
        assert!(create(&conn, 1, &json!({"name":"Bad","query":{"profile":-1}})).is_err());
        assert_eq!(list(&conn, 1).unwrap().len(), 1);
        let id = saved["id"].as_i64().unwrap();
        let updated = update(&conn, 1, id, &json!({"query":{"kind":"movie"}})).unwrap();
        assert_eq!(updated["name"], "Vip books");
        assert_eq!(updated["query"]["kind"], "movie");
        // Another owner cannot see or edit it.
        assert!(get(&conn, 2, id).is_err());
        assert!(delete(&conn, 2, id).is_err());
        delete(&conn, 1, id).unwrap();
        assert!(list(&conn, 1).unwrap().is_empty());
        assert_eq!(presets().len(), 5);
    }

    #[test]
    fn matches_applies_every_filter_field() {
        let item = json!({
            "kind": "movie", "title": "Arrival", "availability": "partial", "state": "searching",
            "monitored": true, "tags": ["Vip", "spanish"], "profileId": 3, "folderId": 7,
            "size": 2048, "addedAt": "2026-02-03T10:00:00Z", "wanted": false, "cutoffUnmet": true
        });
        assert!(matches(&json!({}), &item));
        assert!(matches(&json!({"kind":"movie","monitored":true,"tags":["vip"],"profile":3,"folder":7}), &item));
        assert!(!matches(&json!({"kind":"book"}), &item));
        assert!(!matches(&json!({"monitored":false}), &item));
        assert!(!matches(&json!({"tags":["missing"]}), &item));
        assert!(matches(&json!({"availability":"partial","state":["searching","wanted"]}), &item));
        assert!(matches(&json!({"state":"cutoff-unmet"}), &item));
        assert!(!matches(&json!({"state":"wanted"}), &item));
        assert!(matches(&json!({"minSize":1000,"maxSize":3000}), &item));
        assert!(!matches(&json!({"maxSize":1000}), &item));
        assert!(matches(&json!({"addedFrom":"2026-02-01","addedTo":"2026-02-28"}), &item));
        assert!(!matches(&json!({"addedFrom":"2026-03-01"}), &item));
        assert!(matches(&json!({"q":"arriv"}), &item));
        assert!(!matches(&json!({"q":"blade runner"}), &item));
    }

    #[test]
    fn matches_genre_decade_and_runtime_facets() {
        let item = json!({
            "kind": "movie", "year": "2016", "genres": ["Science Fiction", "Drama"], "runtime": 116
        });
        assert!(matches(&json!({"genre":"science fiction","decade":"2010s","runtimeMin":100,"runtimeMax":140}), &item));
        assert!(!matches(&json!({"genre":"Comedy"}), &item));
        assert!(!matches(&json!({"decade":"2020s"}), &item));
        assert!(!matches(&json!({"runtimeMax":100}), &item));
        assert!(!matches(&json!({"runtimeMin":120}), &item));
        assert!(validate_query(&json!({"genre":"Drama","decade":"2010s","runtimeMin":90})).is_ok());
        assert!(validate_query(&json!({"runtimeMin":"long"})).is_err());
    }

    #[test]
    fn view_mode_defaults_and_persists() {
        let conn = conn();
        assert_eq!(view_mode(&conn, 1).unwrap(), "table");
        assert_eq!(set_view_mode(&conn, 1, "poster").unwrap(), "poster");
        assert_eq!(view_mode(&conn, 1).unwrap(), "poster");
        assert_eq!(view_mode(&conn, 2).unwrap(), "table");
        assert!(set_view_mode(&conn, 1, "grid").is_err());
    }
}
