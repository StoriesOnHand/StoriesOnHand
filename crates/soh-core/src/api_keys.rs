//! API keys for headless integrations (Radarr/Sonarr-style `X-Api-Key`).
//!
//! A key belongs to an administrator account and carries a scope:
//! `admin` keys may call read and write routes, `read` keys may only call
//! safe (GET/HEAD) routes. Only a SHA-256 hash of the token is stored; the
//! plaintext is returned once at creation or rotation time.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const MAX_NAME: usize = 60;
pub const PREFIX_LEN: usize = 12;

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS api_key(
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  prefix TEXT NOT NULL,
  key_hash TEXT NOT NULL UNIQUE,
  user_id INTEGER NOT NULL,
  scope TEXT NOT NULL DEFAULT 'admin',
  created REAL NOT NULL,
  last_used REAL,
  revoked REAL
);";

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn sha256_hex(data: &str) -> String {
    let digest = Sha256::digest(data.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn clean_name(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() {
        return Err("Choose a name for this API key.".to_string());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("API key names can be at most {MAX_NAME} characters."));
    }
    Ok(name)
}

fn clean_scope(input: Option<&Value>) -> Result<String, String> {
    match input.and_then(Value::as_str).map(str::trim) {
        None | Some("") | Some("admin") => Ok("admin".to_string()),
        Some("read") => Ok("read".to_string()),
        Some(_) => Err("Choose admin or read for the API key scope.".to_string()),
    }
}

/// Create the table on first use so upgrades need no migration.
pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn mint_token() -> String {
    format!("soh_{}", crate::auth::url_token(24))
}

fn row_value_with_usage(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    let revoked: Option<f64> = row.get(6)?;
    Ok(json!({
        "id": row.get::<_, i64>(0)?,
        "name": row.get::<_, String>(1)?,
        "prefix": row.get::<_, String>(2)?,
        "userId": row.get::<_, i64>(3)?,
        "scope": row.get::<_, String>(4)?,
        "created": row.get::<_, f64>(5)?,
        "lastUsed": row.get::<_, Option<f64>>(7)?,
        "revoked": revoked.is_some(),
        "revokedAt": revoked,
    }))
}

const SELECT: &str = "SELECT id,name,prefix,user_id,scope,created,revoked,last_used FROM api_key";

/// Every key, newest first. Never includes the token or its hash.
pub fn list(conn: &Connection) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut stmt = conn
        .prepare(&format!("{SELECT} ORDER BY id DESC"))
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], row_value_with_usage)
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(|e| e.to_string())?;
    Ok(rows)
}

pub fn get(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    conn.query_row(&format!("{SELECT} WHERE id=?"), [id], row_value_with_usage)
        .map_err(|_| "API key not found.".to_string())
}

/// Create a key for `user_id`. Returns `{"key": {...}, "token": "soh_..."}`;
/// the token is the only time the plaintext is ever available.
pub fn create(conn: &Connection, user_id: i64, input: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let name = clean_name(input.get("name").and_then(Value::as_str).unwrap_or(""))?;
    let scope = clean_scope(input.get("scope"))?;
    let token = mint_token();
    let hash = sha256_hex(&token);
    let prefix: String = token.chars().take(PREFIX_LEN).collect();
    conn.execute(
        "INSERT INTO api_key(name,prefix,key_hash,user_id,scope,created) VALUES(?,?,?,?,?,?)",
        params![name, prefix, hash, user_id, scope, now_epoch()],
    )
    .map_err(|e| e.to_string())?;
    let key = get(conn, conn.last_insert_rowid())?;
    Ok(json!({"key": key, "token": token}))
}

/// Rotate: same key record, brand-new token, clears any revocation.
pub fn rotate(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    let exists: Option<i64> = conn
        .query_row("SELECT id FROM api_key WHERE id=?", [id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if exists.is_none() {
        return Err("API key not found.".to_string());
    }
    let token = mint_token();
    let hash = sha256_hex(&token);
    let prefix: String = token.chars().take(PREFIX_LEN).collect();
    conn.execute(
        "UPDATE api_key SET prefix=?,key_hash=?,revoked=NULL,last_used=NULL WHERE id=?",
        params![prefix, hash, id],
    )
    .map_err(|e| e.to_string())?;
    let key = get(conn, id)?;
    Ok(json!({"key": key, "token": token}))
}

/// Revoke a key immediately. The token stops authenticating on the next call.
pub fn revoke(conn: &Connection, id: i64) -> Result<Value, String> {
    ensure(conn)?;
    let already: Option<Option<f64>> = conn
        .query_row("SELECT revoked FROM api_key WHERE id=?", [id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(already) = already else {
        return Err("API key not found.".to_string());
    };
    if already.is_none() {
        conn.execute("UPDATE api_key SET revoked=? WHERE id=?", params![now_epoch(), id])
            .map_err(|e| e.to_string())?;
    }
    get(conn, id)
}

/// A validated key: who it acts as, and what it may do.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedKey {
    pub id: i64,
    pub user_id: i64,
    pub scope: String,
}

/// Look up a presented token. Updates `last_used`; revoked or unknown tokens
/// return `None`.
pub fn verify(conn: &Connection, token: &str) -> Result<Option<VerifiedKey>, String> {
    let token = token.trim();
    if !token.starts_with("soh_") || token.len() < 20 {
        return Ok(None);
    }
    ensure(conn)?;
    let hash = sha256_hex(token);
    let found: Option<(i64, i64, String, Option<f64>)> = conn
        .query_row(
            "SELECT id,user_id,scope,revoked FROM api_key WHERE key_hash=?",
            [&hash],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((id, user_id, scope, revoked)) = found else {
        return Ok(None);
    };
    if revoked.is_some() {
        return Ok(None);
    }
    conn.execute("UPDATE api_key SET last_used=? WHERE id=?", params![now_epoch(), id])
        .map_err(|e| e.to_string())?;
    Ok(Some(VerifiedKey { id, user_id, scope }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER DEFAULT 1,can_request INTEGER DEFAULT 1,disabled INTEGER DEFAULT 0,merged_into INTEGER);INSERT INTO gather_user(id,username,display_name) VALUES(1,'owner','Owner');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn api_key_create_verify_rotate_and_revoke() {
        let conn = db();
        let created = create(&conn, 1, &json!({"name":"  Home automation  "})).unwrap();
        let token = created["token"].as_str().unwrap().to_string();
        assert!(token.starts_with("soh_"));
        let id = created["key"]["id"].as_i64().unwrap();
        assert_eq!(created["key"]["name"], "Home automation");
        assert_eq!(created["key"]["scope"], "admin");
        assert!(!created["key"]["revoked"].as_bool().unwrap());
        // Listing never leaks the secret or its hash.
        let listed = list(&conn).unwrap();
        assert_eq!(listed.len(), 1);
        assert!(listed[0].get("token").is_none());
        assert!(listed[0].get("key_hash").is_none());

        let verified = verify(&conn, &token).unwrap().unwrap();
        assert_eq!(verified.id, id);
        assert_eq!(verified.user_id, 1);
        assert_eq!(verified.scope, "admin");
        assert!(get(&conn, id).unwrap()["lastUsed"].as_f64().is_some());

        // Wrong / unknown tokens are rejected.
        assert!(verify(&conn, "soh_not-a-real-token-000000000000").unwrap().is_none());
        assert!(verify(&conn, "").unwrap().is_none());

        // Rotation invalidates the old token and issues a new one.
        let rotated = rotate(&conn, id).unwrap();
        let new_token = rotated["token"].as_str().unwrap().to_string();
        assert_ne!(new_token, token);
        assert!(verify(&conn, &token).unwrap().is_none());
        assert!(verify(&conn, &new_token).unwrap().is_some());

        // Revocation is immediate and idempotent.
        let revoked = revoke(&conn, id).unwrap();
        assert!(revoked["revoked"].as_bool().unwrap());
        assert!(verify(&conn, &new_token).unwrap().is_none());
        revoke(&conn, id).unwrap();
        assert!(revoke(&conn, 999).is_err());
    }

    #[test]
    fn api_key_scope_and_name_validation() {
        let conn = db();
        let read = create(&conn, 1, &json!({"name":"Dashboards","scope":"read"})).unwrap();
        assert_eq!(read["key"]["scope"], "read");
        assert_eq!(verify(&conn, read["token"].as_str().unwrap()).unwrap().unwrap().scope, "read");
        assert!(create(&conn, 1, &json!({"name":"  "})).is_err());
        assert!(create(&conn, 1, &json!({"name":"x","scope":"root"})).is_err());
        assert!(create(&conn, 1, &json!({"name":"a".repeat(61)})).is_err());
        assert!(rotate(&conn, 999).is_err());
    }
}
