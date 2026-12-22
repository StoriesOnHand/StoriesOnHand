//! User-facing tags (Radarr/Sonarr-style labels).
//!
//! Tags are free-form names managed by administrators and attached to requests
//! (any account that can manage a request can set its tags). They are used for
//! filtering the request list and grouping work; they never affect acquisition
//! decisions on their own.
use rusqlite::{Connection, OptionalExtension};
use serde_json::{json, Value};

pub const MAX_NAME: usize = 40;
pub const MAX_TAGS_PER_REQUEST: usize = 10;

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS user_tag(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL COLLATE NOCASE UNIQUE,
  color TEXT NOT NULL DEFAULT '',
  created REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS request_tag(
  tag_id INTEGER NOT NULL,
  request_id INTEGER NOT NULL,
  PRIMARY KEY(tag_id, request_id)
);
CREATE INDEX IF NOT EXISTS request_tag_request ON request_tag(request_id);
CREATE TABLE IF NOT EXISTS catalog_tag(
  tag_id INTEGER NOT NULL,
  catalog_id INTEGER NOT NULL,
  PRIMARY KEY(tag_id, catalog_id)
);
CREATE INDEX IF NOT EXISTS catalog_tag_catalog ON catalog_tag(catalog_id);";

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() {
        return Err("Choose a tag name.".to_string());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("Tag names can be at most {MAX_NAME} characters."));
    }
    if name.contains(',') {
        return Err("Tag names cannot contain commas.".to_string());
    }
    Ok(name)
}

fn clean_color(input: Option<&Value>) -> String {
    let raw = input.and_then(Value::as_str).unwrap_or("").trim();
    if raw.len() == 7 && raw.starts_with('#') && raw[1..].chars().all(|c| c.is_ascii_hexdigit()) {
        raw.to_ascii_lowercase()
    } else {
        String::new()
    }
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn row_value(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "color": row.get::<_, String>(2)?,
        "created": row.get::<_, f64>(3)?,
        "count": row.get::<_, i64>(4)?
    }))
}

/// List every tag with the number of requests carrying it.
pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare(
            "SELECT t.id,t.name,t.color,t.created,(SELECT count(*) FROM request_tag rt WHERE rt.tag_id=t.id) \
             FROM user_tag t ORDER BY t.name COLLATE NOCASE,t.id",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], row_value)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    conn.query_row(
        "SELECT t.id,t.name,t.color,t.created,(SELECT count(*) FROM request_tag rt WHERE rt.tag_id=t.id) \
         FROM user_tag t WHERE t.id=?",
        [id],
        row_value,
    )
    .map_err(|_| "Tag not found.".to_string())
}

pub fn create(conn: &Connection, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = clean_name(input.get("name").and_then(Value::as_str).unwrap_or(""))?;
    let color = clean_color(input.get("color"));
    let duplicate: Option<i64> = conn
        .query_row("SELECT id FROM user_tag WHERE name=?", [&name], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A tag with this name already exists.".to_string());
    }
    conn.execute(
        "INSERT INTO user_tag(name,color,created) VALUES(?,?,?)",
        rusqlite::params![name, color, now_epoch()],
    )
    .map_err(|e| e.to_string())?;
    get(conn, conn.last_insert_rowid())
}

pub fn update(conn: &Connection, id: i64, input: &Value) -> Result<Value, String> {
    let existing = get(conn, id)?;
    let name = match input.get("name").and_then(Value::as_str) {
        Some(value) => clean_name(value)?,
        None => existing["name"].as_str().unwrap_or("").to_string(),
    };
    let color = match input.get("color") {
        Some(value) => clean_color(Some(value)),
        None => existing["color"].as_str().unwrap_or("").to_string(),
    };
    let duplicate: Option<i64> = conn
        .query_row(
            "SELECT id FROM user_tag WHERE name=? AND id<>?",
            rusqlite::params![name, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if duplicate.is_some() {
        return Err("A tag with this name already exists.".to_string());
    }
    conn.execute(
        "UPDATE user_tag SET name=?,color=? WHERE id=?",
        rusqlite::params![name, color, id],
    )
    .map_err(|e| e.to_string())?;
    get(conn, id)
}

pub fn delete(conn: &Connection, id: i64) -> Result<(), String> {
    ensure(conn)?;
    let changed = conn
        .execute("DELETE FROM user_tag WHERE id=?", [id])
        .map_err(|e| e.to_string())?;
    if changed == 0 {
        return Err("Tag not found.".to_string());
    }
    conn.execute("DELETE FROM request_tag WHERE tag_id=?", [id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Tags attached to one request, sorted by name.
pub fn request_tags(conn: &Connection, request_id: i64) -> Vec<String> {
    let sql = "SELECT t.name FROM request_tag rt JOIN user_tag t ON t.id=rt.tag_id \
               WHERE rt.request_id=? ORDER BY t.name COLLATE NOCASE,t.id";
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    stmt.query_map([request_id], |row| row.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Tags bound directly to a catalog title (item), sorted by name.
pub fn catalog_tags(conn: &Connection, catalog_id: i64) -> Vec<String> {
    ensure(conn).ok();
    let sql = "SELECT t.name FROM catalog_tag ct JOIN user_tag t ON t.id=ct.tag_id \
               WHERE ct.catalog_id=? ORDER BY t.name COLLATE NOCASE,t.id";
    let Ok(mut stmt) = conn.prepare(sql) else { return Vec::new() };
    stmt.query_map([catalog_id], |row| row.get::<_, String>(0))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

/// Replace the tags attached directly to a catalog item.
pub fn set_catalog_tags(
    conn: &Connection,
    catalog_id: i64,
    names: &[String],
) -> Result<Vec<String>, String> {
    ensure(conn)?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("Title not found.".to_string());
    }
    let mut wanted: Vec<String> = Vec::new();
    for raw in names {
        let name = clean_name(raw)?;
        if !wanted.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            wanted.push(name);
        }
    }
    if wanted.len() > MAX_TAGS_PER_REQUEST {
        return Err(format!(
            "Choose up to {MAX_TAGS_PER_REQUEST} tags for one title."
        ));
    }
    let mut ids: Vec<i64> = Vec::new();
    for name in &wanted {
        let existing: Option<i64> = conn
            .query_row("SELECT id FROM user_tag WHERE name=?", [name], |row| row.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        let id = match existing {
            Some(id) => id,
            None => {
                conn.execute(
                    "INSERT INTO user_tag(name,color,created) VALUES(?,'',?)",
                    rusqlite::params![name, now_epoch()],
                )
                .map_err(|e| e.to_string())?;
                conn.last_insert_rowid()
            }
        };
        ids.push(id);
    }
    conn.execute("DELETE FROM catalog_tag WHERE catalog_id=?", [catalog_id])
        .map_err(|e| e.to_string())?;
    for id in ids {
        conn.execute(
            "INSERT OR IGNORE INTO catalog_tag(tag_id,catalog_id) VALUES(?,?)",
            rusqlite::params![id, catalog_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(catalog_tags(conn, catalog_id))
}

/// Every tag that applies to a request: request tags plus item (catalog) tags.
pub fn effective_request_tags(conn: &Connection, request_id: i64) -> Vec<String> {
    let mut tags = request_tags(conn, request_id);
    if let Ok(catalog_id) = conn.query_row(
        "SELECT catalog_id FROM request WHERE id=?",
        [request_id],
        |row| row.get::<_, i64>(0),
    ) {
        for tag in catalog_tags(conn, catalog_id) {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
    }
    tags
}

/// Tags for an acquisition job (request + catalog tags).
pub fn effective_job_tags(conn: &Connection, job_id: i64) -> Vec<String> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT COALESCE(request_id,0),catalog_id FROM acquisition_job WHERE id=?",
            [job_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((request_id, catalog_id)) = row else {
        return Vec::new();
    };
    let mut tags = if request_id > 0 {
        effective_request_tags(conn, request_id)
    } else {
        Vec::new()
    };
    for tag in catalog_tags(conn, catalog_id) {
        if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            tags.push(tag);
        }
    }
    tags
}

/// Tags relevant to a catalog-level event (item tags plus tags on any request
/// for that item, so request tags can scope notification channels).
pub fn tags_for_catalog_event(conn: &Connection, catalog_id: i64) -> Vec<String> {
    let mut tags = catalog_tags(conn, catalog_id);
    let request_ids: Vec<i64> = conn
        .prepare("SELECT id FROM request WHERE catalog_id=?")
        .ok()
        .map(|mut stmt| {
            stmt.query_map([catalog_id], |row| row.get(0))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        })
        .unwrap_or_default();
    for request_id in request_ids {
        for tag in request_tags(conn, request_id) {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                tags.push(tag);
            }
        }
    }
    tags
}

/// Tag names for several requests at once.
pub fn tags_for(
    conn: &Connection,
    request_ids: &[i64],
) -> std::collections::HashMap<i64, Vec<String>> {
    let mut out: std::collections::HashMap<i64, Vec<String>> = std::collections::HashMap::new();
    if request_ids.is_empty() || !table_exists(conn) {
        return out;
    }
    for id in request_ids {
        let tags = request_tags(conn, *id);
        if !tags.is_empty() {
            out.insert(*id, tags);
        }
    }
    out
}

pub fn table_exists(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='request_tag'",
        [],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

/// Replace the tags attached to a request.
///
/// `names` are tag names: existing tags are matched case-insensitively, unknown
/// names are created so an administrator can tag from any surface. An empty
/// list clears the request's tags.
pub fn set_request_tags(
    conn: &Connection,
    request_id: i64,
    names: &[String],
) -> Result<Vec<String>, String> {
    ensure(conn)?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM request WHERE id=?", [request_id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("Request not found.".to_string());
    }
    let mut wanted: Vec<String> = Vec::new();
    for raw in names {
        let name = clean_name(raw)?;
        if !wanted.iter().any(|n| n.eq_ignore_ascii_case(&name)) {
            wanted.push(name);
        }
    }
    if wanted.len() > MAX_TAGS_PER_REQUEST {
        return Err(format!(
            "Choose up to {MAX_TAGS_PER_REQUEST} tags for one request."
        ));
    }
    let mut ids: Vec<i64> = Vec::new();
    for name in &wanted {
        let existing: Option<i64> = conn
            .query_row("SELECT id FROM user_tag WHERE name=?", [name], |row| row.get(0))
            .optional()
            .map_err(|e| e.to_string())?;
        let id = match existing {
            Some(id) => id,
            None => {
                conn.execute(
                    "INSERT INTO user_tag(name,color,created) VALUES(?,'',?)",
                    rusqlite::params![name, now_epoch()],
                )
                .map_err(|e| e.to_string())?;
                conn.last_insert_rowid()
            }
        };
        ids.push(id);
    }
    conn.execute("DELETE FROM request_tag WHERE request_id=?", [request_id])
        .map_err(|e| e.to_string())?;
    for id in ids {
        conn.execute(
            "INSERT OR IGNORE INTO request_tag(tag_id,request_id) VALUES(?,?)",
            rusqlite::params![id, request_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(request_tags(conn, request_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE request(id INTEGER PRIMARY KEY, owner_id INTEGER, catalog_id INTEGER);
             INSERT INTO request VALUES(1,1,10),(2,1,11);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn tag_crud_and_request_assignment() {
        let conn = db();
        let tag = create(&conn, &json!({"name":"  Keepers  ","color":"#AABBCC"})).unwrap();
        assert_eq!(tag["name"], "Keepers");
        assert_eq!(tag["color"], "#aabbcc");
        assert!(create(&conn, &json!({"name":"keepers"})).is_err());
        assert!(create(&conn, &json!({"name":"   "})).is_err());
        assert!(create(&conn, &json!({"name":"a,b"})).is_err());
        let long = "x".repeat(MAX_NAME + 1);
        assert!(create(&conn, &json!({"name": long})).is_err());

        // Assigning an unknown tag name creates it.
        let tags = set_request_tags(&conn, 1, &["Keepers".into(), "4K".into(), "4k".into()]).unwrap();
        assert_eq!(tags, vec!["4K".to_string(), "Keepers".to_string()]);
        assert_eq!(list(&conn).unwrap().len(), 2);
        assert_eq!(list(&conn).unwrap()[1]["count"], 1);
        assert!(set_request_tags(&conn, 2, &["Keepers".into()]).is_ok());
        assert_eq!(list(&conn).unwrap()[1]["count"], 2);

        // Replacing clears.
        assert!(set_request_tags(&conn, 1, &["4K".into()]).unwrap() == vec!["4K".to_string()]);
        assert!(set_request_tags(&conn, 99, &["4K".into()]).is_err());

        // Update, delete strips links.
        let updated = update(&conn, tag["id"].as_i64().unwrap(), &json!({"name":"Favourites"})).unwrap();
        assert_eq!(updated["name"], "Favourites");
        assert_eq!(updated["color"], "#aabbcc");
        delete(&conn, tag["id"].as_i64().unwrap()).unwrap();
        assert!(request_tags(&conn, 2).is_empty());
        assert!(delete(&conn, tag["id"].as_i64().unwrap()).is_err());

        // Too many tags for one request.
        let many: Vec<String> = (0..MAX_TAGS_PER_REQUEST + 1).map(|i| format!("t{i}")).collect();
        assert!(set_request_tags(&conn, 2, &many).is_err());
    }
}
