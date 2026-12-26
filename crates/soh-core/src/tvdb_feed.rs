//! Dedicated TVDB change feed (`/v4/updates`).
//!
//! Keeps a persisted cursor and polls TVDB's incremental updates endpoint to
//! find series/movies that changed since the last run. Changed records that
//! exist in the local catalog are refreshed from TVDB's detail endpoints and
//! every change is logged so the run is auditable separately from the generic
//! metadata refresh worker.

use std::time::Duration;

use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub const BASE: &str = "https://api4.thetvdb.com/v4";
const CURSOR_KEY: &str = "tvdb-updates-cursor";
const LAST_RUN_KEY: &str = "tvdb-updates-last-run";
const DEFAULT_LOOKBACK_SECONDS: i64 = 86_400;
const MAX_PAGES: usize = 20;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS tvdb_changes (
    record_type TEXT NOT NULL,
    record_id INTEGER NOT NULL,
    remote_timestamp INTEGER NOT NULL,
    action TEXT NOT NULL,
    applied INTEGER NOT NULL DEFAULT 0,
    detail TEXT NOT NULL DEFAULT '',
    seen_at TEXT NOT NULL,
    PRIMARY KEY (record_type, record_id, remote_timestamp)
);
";

pub fn ensure_schema(conn: &Connection) {
    let _ = conn.execute_batch(SCHEMA);
}

fn setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM engine_setting WHERE key=?", [key], |row| row.get(0)).ok()
}

fn set_setting(conn: &Connection, key: &str, value: &str) {
    let _ = conn.execute(
        "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    );
}

pub fn cursor(conn: &Connection) -> Option<i64> {
    setting(conn, CURSOR_KEY).and_then(|value| value.trim().parse::<i64>().ok())
}

pub fn last_run(conn: &Connection) -> Option<String> {
    setting(conn, LAST_RUN_KEY)
}

fn login(key: &str, base: &str) -> Result<String, String> {
    let agent = crate::outbound::agent(0, Some(Duration::from_secs(20))).map_err(|_| "Could not create the TVDB HTTP client.".to_string())?;
    let response = agent
        .post(&format!("{base}/login"))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .set("User-Agent", "StoriesOnHand/1.0")
        .send_string(&json!({"apikey": key}).to_string())
        .map_err(|error| format!("TVDB login failed. Check the TVDB API key and network. ({error})"))?;
    let text = response.into_string().map_err(|_| "TVDB returned an unreadable login response.".to_string())?;
    let body: Value = serde_json::from_str(&text).map_err(|_| "TVDB returned an unreadable login response.".to_string())?;
    body.pointer("/data/token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| "TVDB login did not return a token. Check the TVDB API key.".to_string())
}

fn get_json(agent: &ureq::Agent, token: &str, url: &str) -> Result<Value, String> {
    let response = agent
        .get(url)
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/json")
        .set("User-Agent", "StoriesOnHand/1.0")
        .call()
        .map_err(|error| match error {
            ureq::Error::Status(status, _) => format!("TVDB answered with HTTP {status}."),
            _ => "TVDB could not be reached.".to_string(),
        })?;
    let text = response.into_string().map_err(|_| "TVDB returned an unreadable response.".to_string())?;
    serde_json::from_str(&text).map_err(|_| "TVDB returned an unreadable response.".to_string())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub record_type: String,
    pub record_id: i64,
    pub timestamp: i64,
}

fn parse_updates(body: &Value) -> Vec<Change> {
    body.get("data")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let record_type = row.get("recordType").and_then(Value::as_str)?.to_ascii_lowercase();
                    let record_id = row.get("recordId").and_then(Value::as_i64)?;
                    let timestamp = row.get("timeStamp").and_then(Value::as_i64).unwrap_or(0);
                    Some(Change { record_type, record_id, timestamp })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn fetch_updates(agent: &ureq::Agent, token: &str, base: &str, since: i64) -> Result<(Vec<Change>, i64), String> {
    let mut changes = Vec::new();
    let mut next = Some(format!("{base}/updates?since={since}"));
    let mut pages = 0;
    let mut newest = since;
    while let Some(url) = next.take() {
        if pages >= MAX_PAGES {
            break;
        }
        let body = get_json(agent, token, &url)?;
        for change in parse_updates(&body) {
            newest = newest.max(change.timestamp);
            changes.push(change);
        }
        pages += 1;
        next = body
            .pointer("/links/next")
            .and_then(Value::as_str)
            .filter(|link| !link.is_empty())
            .map(str::to_string);
    }
    Ok((changes, newest))
}

fn catalog_match(conn: &Connection, record_type: &str, record_id: i64) -> Option<(i64, Value, String)> {
    let kinds: &[&str] = if record_type == "movie" { &["movie"] } else { &["tv", "anime"] };
    let placeholders = kinds.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT id, metadata, title FROM catalog WHERE kind IN ({placeholders}) AND (provider_id=? OR json_extract(metadata,'$.tvdbId')=? OR json_extract(metadata,'$.tvdb_id')=?) LIMIT 1"
    );
    let Ok(mut statement) = conn.prepare(&sql) else {
        return None;
    };
    let id_text = record_id.to_string();
    let mut params: Vec<&dyn rusqlite::ToSql> = kinds.iter().map(|kind| kind as &dyn rusqlite::ToSql).collect();
    params.push(&id_text);
    params.push(&id_text);
    params.push(&id_text);
    statement
        .query_row(params.as_slice(), |row| {
            let id: i64 = row.get(0)?;
            let metadata_text: String = row.get(1).unwrap_or_else(|_| "{}".into());
            let title: String = row.get(2).unwrap_or_default();
            Ok((id, serde_json::from_str::<Value>(&metadata_text).unwrap_or_else(|_| json!({})), title))
        })
        .ok()
}

fn refresh_catalog(conn: &Connection, agent: &ureq::Agent, token: &str, base: &str, record_type: &str, record_id: i64) -> Result<String, String> {
    let Some((catalog_id, mut metadata, old_title)) = catalog_match(conn, record_type, record_id) else {
        return Ok("not in local catalog".into());
    };
    let path = if record_type == "movie" { "movies" } else { "series" };
    let body = get_json(agent, token, &format!("{base}/{path}/{record_id}/extended"))?;
    let data = body.get("data").cloned().unwrap_or(json!({}));
    let mut changed: Vec<&str> = Vec::new();
    let title = data.get("name").and_then(Value::as_str).unwrap_or(&old_title).trim().to_string();
    if let Some(overview) = data.get("overview").and_then(Value::as_str) {
        if metadata.get("overview").and_then(Value::as_str) != Some(overview) {
            metadata["overview"] = json!(overview);
            changed.push("overview");
        }
    }
    let year = data.get("year").and_then(Value::as_str).and_then(|y| y.parse::<i64>().ok())
        .or_else(|| data.get("year").and_then(Value::as_i64));
    if let Some(year) = year {
        if metadata.get("year").and_then(Value::as_i64) != Some(year) {
            metadata["year"] = json!(year);
            changed.push("year");
        }
    }
    if let Some(image) = data.get("image").and_then(Value::as_str) {
        if metadata.get("poster").and_then(Value::as_str) != Some(image) && !image.is_empty() {
            metadata["poster"] = json!(image);
            changed.push("poster");
        }
    }
    if let Some(status) = data.get("status").and_then(Value::as_str) {
        if metadata.get("status").and_then(Value::as_str) != Some(status) {
            metadata["status"] = json!(status);
            changed.push("status");
        }
    }
    if title != old_title {
        changed.push("title");
    }
    if changed.is_empty() {
        return Ok("no metadata changes".into());
    }
    metadata["tvdbId"] = json!(record_id);
    let metadata_text = serde_json::to_string(&metadata).unwrap_or_else(|_| "{}".into());
    let _ = conn.execute(
        "UPDATE catalog SET title=?, metadata=? WHERE id=?",
        params![title, metadata_text, catalog_id],
    );
    Ok(format!("updated {}", changed.join(", ")))
}

/// Run one incremental TVDB change-feed pass. Read-only toward TVDB; local DB
/// writes are the cursor, the change log and matched catalog metadata.
pub fn sync_with_base(conn: &Connection, key: &str, base: &str, now_epoch: i64) -> Result<Value, String> {
    ensure_schema(conn);
    if key.trim().is_empty() {
        return Err("Configure a TVDB API key to use the TVDB change feed.".into());
    }
    let base = base.trim_end_matches('/');
    let since = cursor(conn).unwrap_or_else(|| now_epoch - DEFAULT_LOOKBACK_SECONDS);
    let token = login(key.trim(), base)?;
    let agent = crate::outbound::agent(0, Some(Duration::from_secs(25))).map_err(|_| "Could not create the TVDB HTTP client.".to_string())?;
    let (changes, newest) = fetch_updates(&agent, &token, base, since)?;
    let seen_at = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let mut applied = 0i64;
    let mut matched = 0i64;
    let mut refreshed = 0i64;
    let mut errors: Vec<String> = Vec::new();
    let mut record_types = serde_json::Map::new();
    for change in &changes {
        let count = record_types.get(&change.record_type).and_then(Value::as_i64).unwrap_or(0);
        record_types.insert(change.record_type.clone(), json!(count + 1));
        if !matches!(change.record_type.as_str(), "series" | "movie") {
            let _ = conn.execute(
                "INSERT OR IGNORE INTO tvdb_changes(record_type,record_id,remote_timestamp,action,applied,detail,seen_at) VALUES(?,?,?,?,0,?,?)",
                params![change.record_type, change.record_id, change.timestamp, "logged", "", seen_at],
            );
            continue;
        }
        let (action, applied_flag): (String, i64) = match refresh_catalog(conn, &agent, &token, base, &change.record_type, change.record_id) {
            Ok(report) if report == "not in local catalog" => ("no-local-match".to_string(), 0),
            Ok(report) => {
                matched += 1;
                let applied_here = report.starts_with("updated");
                if applied_here {
                    refreshed += 1;
                    crate::analytics::record(conn, "tvdb_change");
                }
                (report, if applied_here { 1 } else { 0 })
            }
            Err(error) => {
                errors.push(format!("{} {}: {error}", change.record_type, change.record_id));
                ("refresh-failed".to_string(), 0)
            }
        };
        if applied_flag == 1 {
            applied += 1;
        }
        let _ = conn.execute(
            "INSERT OR REPLACE INTO tvdb_changes(record_type,record_id,remote_timestamp,action,applied,detail,seen_at) VALUES(?,?,?,?,?,?,?)",
            params![change.record_type, change.record_id, change.timestamp, action, applied_flag, "", seen_at],
        );
    }
    let next_cursor = newest.max(since);
    set_setting(conn, CURSOR_KEY, &next_cursor.to_string());
    set_setting(conn, LAST_RUN_KEY, &seen_at);
    Ok(json!({
        "ok": errors.is_empty(),
        "since": since,
        "cursor": next_cursor,
        "fetched": changes.len(),
        "matched": matched,
        "refreshed": refreshed,
        "applied": applied,
        "byType": record_types,
        "errors": errors,
        "at": seen_at
    }))
}

pub fn sync(conn: &Connection, key: &str, now_epoch: i64) -> Result<Value, String> {
    sync_with_base(conn, key, BASE, now_epoch)
}

pub fn recent_changes(conn: &Connection, limit: i64) -> Value {
    ensure_schema(conn);
    let Ok(mut statement) = conn.prepare("SELECT record_type, record_id, remote_timestamp, action, applied, seen_at FROM tvdb_changes ORDER BY remote_timestamp DESC, record_id LIMIT ?") else {
        return json!({"changes": [], "cursor": cursor(conn), "lastRun": last_run(conn)});
    };
    let rows: Vec<Value> = statement
        .query_map([limit.clamp(1, 200)], |row| {
            Ok(json!({
                "recordType": row.get::<_, String>(0)?,
                "recordId": row.get::<_, i64>(1)?,
                "remoteTimestamp": row.get::<_, i64>(2)?,
                "action": row.get::<_, String>(3)?,
                "applied": row.get::<_, i64>(4)? == 1,
                "seenAt": row.get::<_, String>(5)?,
            }))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    json!({"changes": rows, "cursor": cursor(conn), "lastRun": last_run(conn)})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    fn spawn_mock(responses: Vec<(String, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let state = responses;
        let log = seen.clone();
        std::thread::spawn(move || {
            let mut queue = state;
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut buffer = [0_u8; 8192];
                let read = stream.read(&mut buffer).unwrap_or(0);
                let request = String::from_utf8_lossy(&buffer[..read]).to_string();
                let first_line = request.lines().next().unwrap_or("").to_string();
                log.lock().unwrap().push(first_line.clone());
                let (status, body): (String, String) = if queue.is_empty() {
                    ("404 Not Found".to_string(), "{}".to_string())
                } else {
                    let (body, path) = &queue[0];
                    if request.contains(path.as_str()) || first_line.ends_with(path.as_str()) || first_line.contains(&format!("{path} ")) {
                        let (matched_body, _) = queue.remove(0);
                        ("200 OK".to_string(), matched_body)
                    } else {
                        ("404 Not Found".to_string(), "{}".to_string())
                    }
                };
                let response = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                let _ = stream.write_all(response.as_bytes());
            }
        });
        (format!("http://{address}/v4"), seen)
    }

    #[test]
    fn change_feed_uses_cursor_and_updates_matched_catalog_rows() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE catalog(id INTEGER PRIMARY KEY, kind TEXT, provider TEXT, provider_id TEXT, title TEXT, metadata TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO catalog VALUES(7,'tv','tvdb','81189','Breaking Bad','{\"tvdbId\":81189,\"overview\":\"old\"}')",
            [],
        )
        .unwrap();
        let (base, seen) = spawn_mock(vec![
            ("{\"data\":{\"token\":\"tok\"}}".into(), "/v4/login".into()),
            (
                json!({"data": [
                    {"recordType": "series", "recordId": 81189, "timeStamp": 2000},
                    {"recordType": "episode", "recordId": 55, "timeStamp": 2001}
                ], "links": {"next": null}})
                .to_string(),
                "/v4/updates?since=1000".into(),
            ),
            (
                json!({"data": {"name": "Breaking Bad", "overview": "new overview", "year": "2008", "status": "Ended"}}).to_string(),
                "/v4/series/81189/extended".into(),
            ),
        ]);
        ensure_schema(&conn);
        set_setting(&conn, CURSOR_KEY, "1000");
        let report = sync_with_base(&conn, "test-key", &base, 3000).unwrap();
        assert_eq!(report["fetched"], json!(2));
        assert_eq!(report["matched"], json!(1));
        assert_eq!(report["refreshed"], json!(1));
        assert_eq!(report["cursor"], json!(2001));
        assert_eq!(cursor(&conn), Some(2001));
        let overview: String = conn
            .query_row("SELECT json_extract(metadata,'$.overview') FROM catalog WHERE id=7", [], |row| row.get(0))
            .unwrap();
        assert_eq!(overview, "new overview");
        let logged = recent_changes(&conn, 10);
        assert_eq!(logged["changes"].as_array().unwrap().len(), 2);
        let calls = seen.lock().unwrap().clone();
        assert!(calls.iter().any(|line| line.starts_with("POST /v4/login")));
        assert!(calls.iter().any(|line| line.contains("/v4/updates?since=1000")));
        assert!(calls.iter().any(|line| line.contains("/v4/series/81189/extended")));
    }

    #[test]
    fn missing_key_fails_closed() {
        let conn = Connection::open_in_memory().unwrap();
        let error = sync_with_base(&conn, "", BASE, 1).unwrap_err();
        assert!(error.contains("TVDB API key"));
    }
}
