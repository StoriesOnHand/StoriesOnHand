//! Persist normalized catalog items and attach their `catalogId`.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

/// Upsert one normalized provider item into `catalog` and return its row id.
///
/// New metadata is merged over existing metadata so a compact discovery result
/// never erases previously enriched fields.
pub fn store_item(conn: &Connection, item: &mut Value) -> Result<i64, rusqlite::Error> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let provider = item.get("provider").and_then(Value::as_str).unwrap_or("");
    let provider_id = item
        .get("providerId")
        .and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let existing: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
            params![kind, provider, provider_id],
            |row| row.get(0),
        )
        .optional()?;
    let mut metadata = existing
        .as_deref()
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let (Some(old), Some(new)) = (metadata.as_object_mut(), item.as_object()) {
        for (key, value) in new {
            old.insert(key.clone(), value.clone());
        }
    }
    conn.execute(
        "INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,?,?,?,?) \
         ON CONFLICT(kind,provider,provider_id) DO UPDATE SET \
         title=excluded.title, metadata=excluded.metadata",
        params![kind, provider, provider_id, title, metadata.to_string()],
    )?;
    let id: i64 = conn.query_row(
        "SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
        params![kind, provider, provider_id],
        |row| row.get(0),
    )?;
    if let Some(object) = item.as_object_mut() {
        object.insert("catalogId".into(), serde_json::json!(id));
    }
    Ok(id)
}

/// Upsert many items in one transaction.
pub fn store_items(db: &crate::db::Db, mut items: Vec<Value>) -> Result<Vec<Value>, crate::Error> {
    db.write(|conn| {
        for item in &mut items {
            if item.get("catalogId").and_then(Value::as_i64).is_some() {
                continue;
            }
            store_item(conn, item)?;
        }
        Ok(items)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn upserts_and_preserves_existing_metadata() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY, kind TEXT NOT NULL, provider TEXT NOT NULL, provider_id TEXT NOT NULL, title TEXT NOT NULL, metadata TEXT NOT NULL DEFAULT '{}', UNIQUE(kind,provider,provider_id));",
        )
        .unwrap();
        let mut first = json!({"kind":"movie","provider":"tmdb","providerId":"42","title":"A","description":"long","ref":"tmdb:movie:42"});
        let id = store_item(&conn, &mut first).unwrap();
        assert_eq!(first["catalogId"], id);
        let mut second = json!({"kind":"movie","provider":"tmdb","providerId":"42","title":"A2","year":"2024"});
        assert_eq!(store_item(&conn, &mut second).unwrap(), id);
        let raw: String = conn
            .query_row("SELECT metadata FROM catalog WHERE id=?", [id], |r| r.get(0))
            .unwrap();
        let meta: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(meta["description"], "long");
        assert_eq!(meta["year"], "2024");
        assert_eq!(meta["title"], "A2");
    }
}
