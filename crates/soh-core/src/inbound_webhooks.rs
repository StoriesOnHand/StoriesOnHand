//! Incoming webhooks: externally authenticated triggers for library actions.
//!
//! Administrators create a named webhook with a one-time secret and a list of
//! actions. External services call `POST /api/webhooks/inbound/{id}` with the
//! secret in `X-SOH-Webhook-Secret`; the request is recorded, audited, and may
//! run the configured actions (rescan a title, queue missing searches).
//! Only a SHA-256 hash of the secret is stored, mirroring API keys.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const MAX_NAME: usize = 60;
pub const PREFIX_LEN: usize = 15;
pub const ACTIONS: [&str; 4] = ["audit", "rescan", "searchMissing", "subtitleSearch"];

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS inbound_webhook(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  prefix TEXT NOT NULL,
  secret_hash TEXT NOT NULL UNIQUE,
  actions TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  catalog_id INTEGER,
  created REAL NOT NULL,
  created_by INTEGER,
  last_received REAL
);
CREATE TABLE IF NOT EXISTS inbound_webhook_event(
  id INTEGER PRIMARY KEY,
  webhook_id INTEGER NOT NULL,
  event TEXT NOT NULL,
  payload TEXT NOT NULL,
  status TEXT NOT NULL,
  message TEXT NOT NULL DEFAULT '',
  received REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS inbound_webhook_event_webhook ON inbound_webhook_event(webhook_id, id);
";

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn sha256_hex(data: &str) -> String {
    Sha256::digest(data.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn constant_time_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

pub fn generate_secret() -> String {
    format!("sohwh_{}", crate::auth::url_token(24))
}

fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() {
        return Err("Choose a name for this inbound webhook.".to_string());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("Webhook names can be at most {MAX_NAME} characters."));
    }
    Ok(name)
}

fn clean_actions(value: Option<&Value>) -> Result<Vec<String>, String> {
    let Some(value) = value else {
        return Ok(vec!["audit".to_string()]);
    };
    let Some(rows) = value.as_array() else {
        return Err("Choose supported inbound webhook actions.".to_string());
    };
    let mut out = Vec::new();
    for row in rows {
        let Some(raw) = row.as_str() else {
            return Err("Choose supported inbound webhook actions.".to_string());
        };
        if !ACTIONS.contains(&raw) {
            return Err("Choose supported inbound webhook actions.".to_string());
        }
        if !out.iter().any(|existing| existing == raw) {
            out.push(raw.to_string());
        }
    }
    if out.is_empty() {
        out.push("audit".to_string());
    }
    if !out.iter().any(|action| action == "audit") {
        out.push("audit".to_string());
    }
    Ok(out)
}

fn clean_catalog_id(value: Option<&Value>) -> Result<Option<i64>, String> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| "Choose a positive catalog id for this webhook.".to_string()),
        Some(_) => Err("Choose a positive catalog id for this webhook.".to_string()),
    }
}

fn enabled_flag(value: Option<&Value>, default: bool) -> Result<bool, String> {
    match value {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(flag)) => Ok(*flag),
        Some(_) => Err("Choose on or off for the inbound webhook.".to_string()),
    }
}

fn row_value(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let actions_text: String = row.get(3)?;
    let actions: Vec<String> = serde_json::from_str(&actions_text).unwrap_or_default();
    let last_received: Option<f64> = row.get(8)?;
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "prefix": row.get::<_, String>(2)?,
        "actions": actions,
        "enabled": row.get::<_, i64>(4)? != 0,
        "catalogId": row.get::<_, Option<i64>>(5)?,
        "created": row.get::<_, f64>(6)?,
        "createdBy": row.get::<_, Option<i64>>(7)?,
        "lastReceived": last_received,
    }))
}

const SELECT: &str = "SELECT id,name,prefix,actions,enabled,catalog_id,created,created_by,last_received FROM inbound_webhook";

pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare(&format!("{SELECT} ORDER BY id DESC"))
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
        .map_err(|_| "Inbound webhook not found.".to_string())
}

/// Create a webhook. Returns `{"webhook": {...}, "secret": "sohwh_..."}`; the
/// secret is shown once and only its hash is stored.
pub fn create(conn: &Connection, actor_id: i64, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = clean_name(input.get("name").and_then(Value::as_str).unwrap_or(""))?;
    let actions = clean_actions(input.get("actions"))?;
    let catalog_id = clean_catalog_id(input.get("catalogId"))?;
    let enabled = enabled_flag(input.get("enabled"), true)?;
    let secret = generate_secret();
    let hash = sha256_hex(&secret);
    let prefix: String = secret.chars().take(PREFIX_LEN).collect();
    conn.execute(
        "INSERT INTO inbound_webhook(name,prefix,secret_hash,actions,enabled,catalog_id,created,created_by) VALUES(?,?,?,?,?,?,?,?)",
        params![
            name,
            prefix,
            hash,
            json!(actions).to_string(),
            if enabled { 1 } else { 0 },
            catalog_id,
            now_epoch(),
            actor_id
        ],
    )
    .map_err(|e| e.to_string())?;
    let webhook = get(conn, conn.last_insert_rowid())?;
    Ok(json!({"webhook": webhook, "secret": secret}))
}

pub fn remove(conn: &Connection, id: i64) -> Result<bool, String> {
    ensure(conn)?;
    let changed = conn
        .execute("DELETE FROM inbound_webhook WHERE id=?", [id])
        .map_err(|e| e.to_string())?;
    if changed > 0 {
        conn.execute("DELETE FROM inbound_webhook_event WHERE webhook_id=?", [id])
            .map_err(|e| e.to_string())?;
    }
    Ok(changed > 0)
}

/// Issue a new secret for the same webhook, clearing any prior secret.
pub fn rotate(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM inbound_webhook WHERE id=?", [id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("Inbound webhook not found.".to_string());
    }
    let secret = generate_secret();
    let hash = sha256_hex(&secret);
    let prefix: String = secret.chars().take(PREFIX_LEN).collect();
    conn.execute(
        "UPDATE inbound_webhook SET prefix=?,secret_hash=? WHERE id=?",
        params![prefix, hash, id],
    )
    .map_err(|e| e.to_string())?;
    let webhook = get(conn, id)?;
    Ok(json!({"webhook": webhook, "secret": secret}))
}

/// Verify a presented secret against the stored hash for `id`. Disabled
/// webhooks never authenticate.
pub fn authenticate(conn: &Connection, id: i64, secret: &str) -> Result<Option<Value>, String> {
    ensure(conn)?;
    let stored: Option<(String, i64)> = conn
        .query_row(
            "SELECT secret_hash,enabled FROM inbound_webhook WHERE id=?",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((hash, enabled)) = stored else {
        return Ok(None);
    };
    if enabled == 0 || !constant_time_eq(&hash, &sha256_hex(secret)) {
        return Ok(None);
    }
    Ok(Some(get(conn, id)?))
}

pub fn events(conn: &Connection, webhook_id: i64, limit: usize) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let limit = limit.clamp(1, 100) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT id,webhook_id,event,payload,status,message,received FROM inbound_webhook_event WHERE webhook_id=? ORDER BY id DESC LIMIT ?",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![webhook_id, limit], |row| {
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "webhookId": row.get::<_, i64>(1)?,
                "event": row.get::<_, String>(2)?,
                "payload": row.get::<_, String>(3)?,
                "status": row.get::<_, String>(4)?,
                "message": row.get::<_, String>(5)?,
                "received": row.get::<_, f64>(6)?,
            }))
        })
        .map_err(|e| e.to_string())?;
    let rows = rows
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

/// Record one received webhook call. Keeps the stored payload bounded so a
/// noisy sender cannot grow the database without limit.
pub fn record_event(
    conn: &Connection,
    webhook_id: i64,
    event: &str,
    payload: &str,
    status: &str,
    message: &str,
) -> Result<i64, String> {
    ensure(conn)?;
    let bounded_payload: String = payload.chars().take(20_000).collect();
    let bounded_event: String = event.trim().chars().take(80).collect();
    let event = if bounded_event.is_empty() {
        "webhook".to_string()
    } else {
        bounded_event
    };
    let bounded_message: String = message.chars().take(2_000).collect();
    let now = now_epoch();
    conn.execute(
        "INSERT INTO inbound_webhook_event(webhook_id,event,payload,status,message,received) VALUES(?,?,?,?,?,?)",
        params![webhook_id, event, bounded_payload, status, bounded_message, now],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE inbound_webhook SET last_received=? WHERE id=?",
        params![now, webhook_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        // url_token lives in auth and needs no table.
        ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn webhook_lifecycle_hashes_secret_and_validates_actions() {
        let conn = conn();
        let created = create(&conn, 1, &json!({"name": "Plex", "actions": ["rescan"]})).unwrap();
        let secret = created["secret"].as_str().unwrap().to_string();
        assert!(secret.starts_with("sohwh_"));
        let id = created["webhook"]["id"].as_i64().unwrap();
        assert_eq!(created["webhook"]["actions"], json!(["rescan", "audit"]));
        // The plaintext secret is never stored or listed.
        assert!(!list(&conn).unwrap()[0].to_string().contains(&secret));
        let stored: String = conn
            .query_row("SELECT secret_hash FROM inbound_webhook WHERE id=?", [id], |row| row.get(0))
            .unwrap();
        assert_eq!(stored, sha256_hex(&secret));

        assert!(authenticate(&conn, id, &secret).unwrap().is_some());
        assert!(authenticate(&conn, id, "wrong-secret").unwrap().is_none());
        assert!(authenticate(&conn, 999, &secret).unwrap().is_none());

        let rotated = rotate(&conn, id).unwrap();
        let next_secret = rotated["secret"].as_str().unwrap();
        assert_ne!(next_secret, secret);
        assert!(authenticate(&conn, id, &secret).unwrap().is_none());
        assert!(authenticate(&conn, id, next_secret).unwrap().is_some());

        // Validation failures.
        assert!(create(&conn, 1, &json!({"name": ""})).is_err());
        assert!(create(&conn, 1, &json!({"name": "Bad", "actions": ["shell"]})).is_err());
        assert!(create(&conn, 1, &json!({"name": "Bad", "catalogId": 0})).is_err());
        assert!(create(&conn, 1, &json!({"name": "Bad", "enabled": "yes"})).is_err());

        // Recording and events are bounded and idempotent in shape.
        let payload = "x".repeat(30_000);
        let event_id = record_event(&conn, id, "catalog.updated", &payload, "ok", "done").unwrap();
        assert!(event_id > 0);
        let rows = events(&conn, id, 10).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["event"], json!("catalog.updated"));
        assert_eq!(rows[0]["payload"].as_str().unwrap().chars().count(), 20_000);

        // Disabled webhooks refuse authentication.
        conn.execute("UPDATE inbound_webhook SET enabled=0 WHERE id=?", [id]).unwrap();
        assert!(authenticate(&conn, id, next_secret).unwrap().is_none());
        assert!(remove(&conn, id).unwrap());
        assert!(!remove(&conn, id).unwrap());
        assert!(events(&conn, id, 10).unwrap().is_empty());
    }
}
