//! Scheduled metadata change-feed reconciliation.
//!
//! Provider refreshes supply normalized catalog items. This module compares a
//! stable digest of each item's metadata against the last accepted digest,
//! upserts only items whose upstream record actually changed, records the
//! change for the admin view, and triggers the monitor-new rule on changes.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS metadata_refresh(
 catalog_id INTEGER PRIMARY KEY,
 provider TEXT NOT NULL DEFAULT '',
 provider_id TEXT NOT NULL DEFAULT '',
 digest TEXT NOT NULL,
 checked_at TEXT NOT NULL DEFAULT '',
 changed_at TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS metadata_change(
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 catalog_id INTEGER NOT NULL,
 kind TEXT NOT NULL DEFAULT '',
 title TEXT NOT NULL DEFAULT '',
 provider TEXT NOT NULL DEFAULT '',
 previous_digest TEXT NOT NULL DEFAULT '',
 next_digest TEXT NOT NULL,
 changed_fields TEXT NOT NULL DEFAULT '[]',
 detected_at TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS metadata_change_catalog ON metadata_change(catalog_id, id);
"#;

pub fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn stamp() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    format!("{now:.3}")
}

/// Metadata keys that vary per session or describe local state rather than the
/// upstream record. They are excluded from the change digest.
fn volatile_key(key: &str) -> bool {
    matches!(
        key,
        "catalogId"
            | "paths"
            | "detailsHydrated"
            | "fetched"
            | "fetchedAt"
            | "ref"
            | "source"
            | "quality"
            | "_quality"
            | "_releaseDelays"
            | "_releaseProfiles"
            | "_qualityDefinitions"
            | "_language"
            | "_requestOptions"
            | "_upgrade"
            | "catalogTags"
            | "userTags"
            | "imported"
    )
}

fn normalized(item: &Value) -> Value {
    let mut copy = item.clone();
    if let Some(object) = copy.as_object_mut() {
        object.retain(|key, _| !volatile_key(key));
    }
    copy
}

/// Stable digest of the provider record, ignoring local-only fields.
pub fn digest_item(item: &Value) -> String {
    crate::provider_integrations::digest(&normalized(item))
}

fn string_ids(item: &Value) -> (String, String, String) {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
    let provider = item
        .get("provider")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let provider_id = item
        .get("providerId")
        .and_then(|value| match value {
            Value::String(text) => Some(text.clone()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    (kind, provider, provider_id)
}

fn changed_fields(previous: &Value, next: &Value) -> Vec<String> {
    let previous = previous.as_object();
    let next = next.as_object();
    let mut keys: Vec<&String> = previous
        .into_iter()
        .flat_map(|object| object.keys())
        .chain(next.into_iter().flat_map(|object| object.keys()))
        .filter(|key| !volatile_key(key))
        .collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|key| {
            let old = previous.and_then(|object| object.get(*key));
            let new = next.and_then(|object| object.get(*key));
            old != new
        })
        .take(50)
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct RefreshOutcome {
    pub catalog_id: i64,
    pub created: bool,
    pub changed: bool,
    pub changed_fields: Vec<String>,
}

/// Reconcile a batch of fresh provider records with the stored catalog.
///
/// A first sighting establishes the baseline digest without reporting a
/// change. A later differing digest merges the fresh metadata, records a
/// change row, updates the baseline and applies the monitor-new rule.
pub fn reconcile(conn: &Connection, items: &[Value]) -> Result<Vec<RefreshOutcome>, String> {
    initialize(conn)?;
    let mut outcomes = Vec::new();
    for item in items {
        let (kind, provider, provider_id) = string_ids(item);
        if kind.is_empty() || provider.is_empty() || provider_id.is_empty() {
            continue;
        }
        let existing: Option<(i64, String, String)> = conn
            .query_row(
                "SELECT id,title,metadata FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
                params![kind, provider, provider_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let fresh_digest = digest_item(item);
        let checked = stamp();
        let Some((catalog_id, _old_title, raw)) = existing else {
            let mut stored = item.clone();
            crate::catalog_store::store_item(conn, &mut stored).map_err(|e| e.to_string())?;
            let catalog_id: i64 = conn
                .query_row(
                    "SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
                    params![kind, provider, provider_id],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO metadata_refresh(catalog_id,provider,provider_id,digest,checked_at,changed_at) \
                 VALUES(?,?,?,?,?,'') ON CONFLICT(catalog_id) DO UPDATE SET digest=excluded.digest,checked_at=excluded.checked_at",
                params![catalog_id, provider, provider_id, fresh_digest, checked],
            )
            .map_err(|e| e.to_string())?;
            outcomes.push(RefreshOutcome {
                catalog_id,
                created: true,
                changed: false,
                changed_fields: Vec::new(),
            });
            continue;
        };
        let previous: Option<String> = conn
            .query_row(
                "SELECT digest FROM metadata_refresh WHERE catalog_id=?",
                params![catalog_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some(previous) = previous else {
            conn.execute(
                "INSERT INTO metadata_refresh(catalog_id,provider,provider_id,digest,checked_at,changed_at) \
                 VALUES(?,?,?,?,?,'') ON CONFLICT(catalog_id) DO UPDATE SET digest=excluded.digest,checked_at=excluded.checked_at,provider=excluded.provider,provider_id=excluded.provider_id",
                params![catalog_id, provider, provider_id, fresh_digest, checked],
            )
            .map_err(|e| e.to_string())?;
            outcomes.push(RefreshOutcome {
                catalog_id,
                created: false,
                changed: false,
                changed_fields: Vec::new(),
            });
            continue;
        };
        if previous == fresh_digest {
            conn.execute(
                "UPDATE metadata_refresh SET checked_at=? WHERE catalog_id=?",
                params![checked, catalog_id],
            )
            .map_err(|e| e.to_string())?;
            outcomes.push(RefreshOutcome {
                catalog_id,
                created: false,
                changed: false,
                changed_fields: Vec::new(),
            });
            continue;
        }
        let before: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let fields = changed_fields(&before, &normalized(item));
        let mut stored = item.clone();
        crate::catalog_store::store_item(conn, &mut stored).map_err(|e| e.to_string())?;
        let title: String = conn
            .query_row(
                "SELECT title FROM catalog WHERE id=?",
                params![catalog_id],
                |row| row.get(0),
            )
            .unwrap_or_default();
        conn.execute(
            "INSERT INTO metadata_change(catalog_id,kind,title,provider,previous_digest,next_digest,changed_fields,detected_at) \
             VALUES(?,?,?,?,?,?,?,?)",
            params![
                catalog_id,
                kind,
                title,
                provider,
                previous,
                fresh_digest,
                json!(fields).to_string(),
                checked
            ],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE metadata_refresh SET digest=?,checked_at=?,changed_at=? WHERE catalog_id=?",
            params![fresh_digest, checked, checked, catalog_id],
        )
        .map_err(|e| e.to_string())?;
        let _ = crate::monitor::apply_refresh(conn, catalog_id);
        outcomes.push(RefreshOutcome {
            catalog_id,
            created: false,
            changed: true,
            changed_fields: fields,
        });
    }
    Ok(outcomes)
}

/// Recent upstream metadata changes for the administrator view.
pub fn recent_changes(conn: &Connection, limit: usize) -> Result<Vec<Value>, String> {
    initialize(conn)?;
    let limit = limit.clamp(1, 200) as i64;
    let mut statement = conn
        .prepare(
            "SELECT id,catalog_id,kind,title,provider,changed_fields,detected_at \
             FROM metadata_change ORDER BY id DESC LIMIT ?",
        )
        .map_err(|e| e.to_string())?;
    let rows = statement
        .query_map([limit], |row| {
            let fields: String = row.get(5)?;
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "catalogId": row.get::<_, i64>(1)?,
                "kind": row.get::<_, String>(2)?,
                "title": row.get::<_, String>(3)?,
                "provider": row.get::<_, String>(4)?,
                "changedFields": serde_json::from_str::<Value>(&fields).unwrap_or_else(|_| json!([])),
                "detectedAt": row.get::<_, String>(6)?,
            }))
        })
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn fixture() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));",
        )
        .unwrap();
        conn
    }

    #[test]
    fn only_changed_title_is_upserted_and_recorded() {
        let conn = fixture();
        let first = vec![
            json!({"kind":"tv","provider":"tmdb","providerId":"10","title":"Show","status":"Continuing","seasons":[1]}),
            json!({"kind":"movie","provider":"tmdb","providerId":"20","title":"Film","overview":"Old"}),
        ];
        let initial = reconcile(&conn, &first).unwrap();
        assert_eq!(initial.len(), 2);
        assert!(initial.iter().all(|row| row.created && !row.changed));
        assert_eq!(recent_changes(&conn, 10).unwrap().len(), 0);

        // Same records (with volatile local fields) produce no change.
        let unchanged = vec![
            json!({"kind":"tv","provider":"tmdb","providerId":"10","title":"Show","status":"Continuing","seasons":[1],"catalogId":1,"detailsHydrated":true}),
        ];
        let rows = reconcile(&conn, &unchanged).unwrap();
        assert!(!rows[0].changed);
        assert_eq!(recent_changes(&conn, 10).unwrap().len(), 0);

        // Only the movie changed upstream.
        let second = vec![
            json!({"kind":"tv","provider":"tmdb","providerId":"10","title":"Show","status":"Continuing","seasons":[1]}),
            json!({"kind":"movie","provider":"tmdb","providerId":"20","title":"Film","overview":"New overview","releaseDate":"2026-02-01"}),
        ];
        let rows = reconcile(&conn, &second).unwrap();
        assert!(!rows[0].changed);
        assert!(rows[1].changed);
        assert!(rows[1].changed_fields.contains(&"overview".to_string()));
        let changes = recent_changes(&conn, 10).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0]["catalogId"], json!(rows[1].catalog_id));
        assert_eq!(changes[0]["title"], json!("Film"));
        let metadata: String = conn
            .query_row(
                "SELECT metadata FROM catalog WHERE id=?",
                [rows[1].catalog_id],
                |row| row.get(0),
            )
            .unwrap();
        let metadata: Value = serde_json::from_str(&metadata).unwrap();
        assert_eq!(metadata["overview"], json!("New overview"));
        assert_eq!(metadata["releaseDate"], json!("2026-02-01"));

        // Replaying the same feed does not duplicate the change record.
        let replay = reconcile(&conn, &second).unwrap();
        assert!(replay.iter().all(|row| !row.changed));
        assert_eq!(recent_changes(&conn, 10).unwrap().len(), 1);
    }
}
