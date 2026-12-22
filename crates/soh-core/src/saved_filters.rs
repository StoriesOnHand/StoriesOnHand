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

const FILTER_KEYS: [&str; 12] = [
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
    fn view_mode_defaults_and_persists() {
        let conn = conn();
        assert_eq!(view_mode(&conn, 1).unwrap(), "table");
        assert_eq!(set_view_mode(&conn, 1, "poster").unwrap(), "poster");
        assert_eq!(view_mode(&conn, 1).unwrap(), "poster");
        assert_eq!(view_mode(&conn, 2).unwrap(), "table");
        assert!(set_view_mode(&conn, 1, "grid").is_err());
    }
}
