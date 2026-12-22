//! Exact release blocks and bounded acquisition history.
//! Mirrors Python `release_management.py`.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const HISTORY_LIMIT: i64 = 5000;
pub const HISTORY_DAYS: i64 = 90;
pub const BLOCK_LIMIT: i64 = 2000;
pub const EVENTS: &[&str] = &["grabbed", "imported", "failed"];

pub fn fingerprint(release: &Value) -> String {
    let provider = release.get("provider").and_then(Value::as_str).unwrap_or("");
    let guid = release.get("guid").and_then(Value::as_str).unwrap_or("");
    let mut hasher = Sha256::new();
    hasher.update(provider.as_bytes());
    hasher.update([0u8]);
    hasher.update(guid.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn installed(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name='release_block'",
        [],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub fn is_blocked(conn: &Connection, key: &str) -> bool {
    installed(conn)
        && conn
            .query_row(
                "SELECT 1 FROM release_block WHERE fingerprint=?",
                params![key],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
}

/// Automatically blocklist a release owned by a job after a client-reported
/// failure. Returns true when a new block row was inserted.
pub fn auto_block(conn: &Connection, job_id: i64, release_id: i64) -> Result<bool, String> {
    if !installed(conn) {
        return Ok(false);
    }
    let row: Option<(String, i64, String)> = conn
        .query_row(
            "SELECT r.fingerprint,j.catalog_id,r.payload FROM acquisition_release r \
             JOIN acquisition_job j ON j.id=r.job_id WHERE r.job_id=? AND r.id=?",
            params![job_id, release_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((fingerprint, catalog_id, payload)) = row else {
        return Ok(false);
    };
    let release: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
    if release.get("baselineOnly").map(truthy).unwrap_or(false) {
        return Ok(false);
    }
    let existing: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM release_block WHERE fingerprint=?",
            params![fingerprint],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if existing.is_some() {
        return Ok(false);
    }
    let count: i64 = conn
        .query_row("SELECT count(*) FROM release_block", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if count >= BLOCK_LIMIT {
        return Ok(false);
    }
    let title_raw = display(release.get("title"), 240);
    let title = if title_raw.is_empty() {
        "Unnamed release".to_string()
    } else {
        title_raw
    };
    let provider = display(release.get("provider"), 100);
    let protocol = display(release.get("protocol"), 20);
    conn.execute(
        "INSERT OR IGNORE INTO release_block VALUES(?,?,?,?,?,?)",
        params![fingerprint, catalog_id, title, provider, protocol, now_secs()],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.changes() > 0)
}

/// For dispatch and manual replacement checks, not title-level blocking.
pub fn blocked_release(conn: &Connection, job_id: i64, release_id: i64) -> bool {
    if !installed(conn) {
        return false;
    }
    conn.query_row(
        "SELECT 1 FROM acquisition_release r JOIN release_block b USING(fingerprint) \
         WHERE r.job_id=? AND r.id=?",
        params![job_id, release_id],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub fn blocked_fingerprints(conn: &Connection) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    if !installed(conn) {
        return out;
    }
    if let Ok(mut stmt) = conn.prepare("SELECT fingerprint FROM release_block") {
        if let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0)) {
            for r in rows.flatten() {
                out.insert(r);
            }
        }
    }
    out
}

fn is_control_or_format(c: char) -> bool {
    if c.is_control() {
        return true;
    }
    // Unicode general categories Cf/Cc (invisible format controls).
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}'
        | '\u{110BD}' | '\u{110CD}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0001}' | '\u{E0020}'..='\u{E007F}')
}

/// Python `release_management._display(value, limit)`.
pub fn display(value: Option<&Value>, limit: usize) -> String {
    let value = match value.and_then(Value::as_str) {
        Some(v) => v,
        None => return String::new(),
    };
    if value.contains("://") {
        return String::new();
    }
    let cut: String = value.chars().take(limit * 2).collect();
    let filtered: String = cut.chars().filter(|c| !is_control_or_format(*c)).collect();
    filtered
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(limit)
        .collect()
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn prune(conn: &Connection, stamp: i64) {
    if installed(conn) {
        let _ = conn.execute(
            "DELETE FROM release_history WHERE created_at<?",
            params![stamp - HISTORY_DAYS * 86400],
        );
    }
}

pub fn record(conn: &Connection, job_id: i64, release_id: Option<i64>, event: &str) {
    let release_id = match release_id {
        Some(id) => id,
        None => return,
    };
    if !installed(conn) {
        return;
    }
    let row: Option<(i64, String, String)> = conn
        .query_row(
            "SELECT j.catalog_id,r.fingerprint,r.payload FROM acquisition_release r \
             JOIN acquisition_job j ON j.id=r.job_id WHERE j.id=? AND r.id=?",
            params![job_id, release_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    let (catalog_id, fingerprint_value, payload) = match row {
        Some(r) => r,
        None => return,
    };
    let release: Value = match serde_json::from_str(&payload) {
        Ok(v) => v,
        Err(_) => return,
    };
    if release.get("baselineOnly").map(truthy).unwrap_or(false) {
        return;
    }
    let now = now_secs();
    let title_raw = display(release.get("title"), 240);
    let title = if title_raw.is_empty() {
        "Unnamed release".to_string()
    } else {
        title_raw
    };
    let provider = display(release.get("provider"), 100);
    let protocol = display(release.get("protocol"), 20);
    let history_id: i64 = match conn.query_row(
        "INSERT INTO release_history(catalog_id,job_id,fingerprint,title,provider,protocol,event,created_at) \
         VALUES(?,?,?,?,?,?,?,?) RETURNING id",
        params![catalog_id, job_id, fingerprint_value, title, provider, protocol, event, now],
        |r| r.get(0),
    ) {
        Ok(id) => id,
        Err(_) => return,
    };
    let _ = conn.execute(
        "DELETE FROM release_history WHERE id<=?",
        params![history_id - HISTORY_LIMIT],
    );
    prune(conn, now);
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(true),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// Python `release_management.review_block(db, source, expected, actor_allowed)`.
/// `source` is `["history", id]` or `["candidate", job_id, release_id]`.
pub fn review_block(
    conn: &Connection,
    source: &Value,
    expected: Option<&str>,
    actor_allowed: &dyn Fn(i64) -> bool,
) -> Result<Value, String> {
    let parts = source
        .as_array()
        .ok_or_else(|| "Choose a recent visible release.".to_string())?;
    let kind = parts.first().and_then(Value::as_str).unwrap_or("");
    let row: Option<(String, i64, String, String, String)> = if kind == "history" {
        let id = parts.get(1).and_then(Value::as_i64).unwrap_or(-1);
        conn.query_row(
            "SELECT fingerprint,catalog_id,title,provider,protocol FROM release_history \
             WHERE id=? AND created_at>=?",
            params![id, now_secs() - HISTORY_DAYS * 86400],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .ok()
        .flatten()
    } else {
        let job_id = parts.get(1).and_then(Value::as_i64).unwrap_or(-1);
        let release_id = parts.get(2).and_then(Value::as_i64).unwrap_or(-1);
        let candidate: Option<(String, i64, String)> = conn
            .query_row(
                "SELECT r.fingerprint,j.catalog_id,r.payload FROM acquisition_release r \
                 JOIN acquisition_job j ON j.id=r.job_id WHERE r.job_id=? AND r.id=? AND j.detached=0",
                params![job_id, release_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .ok()
            .flatten();
        match candidate {
            Some((fp, catalog_id, payload)) => {
                let release: Value = serde_json::from_str(&payload).unwrap_or(Value::Null);
                let fetched_ok = release
                    .get("fetched")
                    .and_then(Value::as_f64)
                    .map(|f| f >= (now_secs() as f64) - 3600.0)
                    .unwrap_or(false);
                if fetched_ok && !release.get("baselineOnly").map(truthy).unwrap_or(false) {
                    let title_raw = display(release.get("title"), 240);
                    let title = if title_raw.is_empty() {
                        "Unnamed release".to_string()
                    } else {
                        title_raw
                    };
                    Some((
                        fp,
                        catalog_id,
                        title,
                        display(release.get("provider"), 100),
                        display(release.get("protocol"), 20),
                    ))
                } else {
                    None
                }
            }
            None => None,
        }
    };
    let (fp, catalog_id, title, provider, _protocol) =
        match row {
            Some(r) => r,
            None => return Err("Choose a recent visible release.".to_string()),
        };
    if !actor_allowed(catalog_id) {
        return Err("Choose a recent visible release.".to_string());
    }
    if let Some(expected) = expected {
        if expected != fp {
            return Err("This release changed. Review it again.".to_string());
        }
        if !is_blocked(conn, &fp) {
            let count: i64 = conn
                .query_row("SELECT count(*) FROM release_block", [], |r| r.get(0))
                .unwrap_or(0);
            if count >= BLOCK_LIMIT {
                return Err(
                    "The release blocklist is full. Remove unused blocks first.".to_string(),
                );
            }
        }
        conn.execute(
            "INSERT OR IGNORE INTO release_block VALUES(?,?,?,?,?,?)",
            params![fp, catalog_id, title, provider, _protocol, now_secs()],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(json!({"fingerprint": fp, "title": title, "provider": provider}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_cleans_control_and_urls() {
        assert_eq!(display(Some(&json!("  Hello\u{0007}  World  ")), 240), "Hello World");
        assert_eq!(display(Some(&json!("https://x/y")), 240), "");
        assert_eq!(display(Some(&json!(42)), 240), "");
        let long = "a".repeat(500);
        assert_eq!(display(Some(&json!(long)), 10).chars().count(), 10);
        assert_eq!(display(Some(&json!("a\u{200B}b")), 10), "ab");
    }

    #[test]
    fn fingerprint_matches_python() {
        let fp = fingerprint(&json!({"provider": "indexer", "guid": "abc"}));
        assert_eq!(fp, "28be74b88d134371aba9c25e2b0b6c6f4e6e00212d418ecf9c1d72f680e84959");
        assert_ne!(fp, fingerprint(&json!({"provider": "indexer", "guid": "abd"})));
    }

    #[test]
    fn auto_block_inserts_once_and_skips_baseline() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER);
             CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,job_id INTEGER,fingerprint TEXT,payload TEXT);
             CREATE TABLE release_block(fingerprint TEXT PRIMARY KEY,catalog_id INTEGER,title TEXT,provider TEXT,protocol TEXT,created_at INTEGER);
             INSERT INTO acquisition_job VALUES(1,42);
             INSERT INTO acquisition_release VALUES(5,1,'fp1','{\"title\":\"Bad.Release\",\"provider\":\"idx\",\"protocol\":\"torrent\"}');
             INSERT INTO acquisition_release VALUES(6,1,'fp2','{\"title\":\"Noise\",\"provider\":\"idx\",\"baselineOnly\":true}');",
        )
        .unwrap();
        assert!(auto_block(&conn, 1, 5).unwrap());
        assert!(!auto_block(&conn, 1, 5).unwrap());
        assert!(is_blocked(&conn, "fp1"));
        assert!(!auto_block(&conn, 1, 6).unwrap());
        assert!(!is_blocked(&conn, "fp2"));
        let title: String = conn
            .query_row("SELECT title FROM release_block WHERE fingerprint='fp1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(title, "Bad.Release");
        assert!(!auto_block(&conn, 1, 999).unwrap());
    }
}
