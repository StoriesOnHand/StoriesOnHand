//! Owner-scoped durable notices. Mirrors Python `notifications.py`.
//! Transport credentials never enter event data.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS notification_event(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,
 category TEXT NOT NULL,title TEXT NOT NULL,message TEXT NOT NULL,catalog_id INTEGER,
 created REAL NOT NULL,event_key TEXT NOT NULL UNIQUE);
CREATE INDEX IF NOT EXISTS notification_owner_date ON notification_event(owner_id,id);
CREATE TABLE IF NOT EXISTS notification_read(owner_id INTEGER NOT NULL,event_id INTEGER NOT NULL REFERENCES notification_event(id) ON DELETE CASCADE,
 PRIMARY KEY(owner_id,event_id));
CREATE TABLE IF NOT EXISTS notification_delivery(event_id INTEGER NOT NULL,channel_id TEXT NOT NULL,
 revision TEXT NOT NULL,state TEXT NOT NULL DEFAULT 'queued',attempts INTEGER NOT NULL DEFAULT 0,next_attempt REAL NOT NULL DEFAULT 0,
 PRIMARY KEY(event_id,channel_id));
CREATE TABLE IF NOT EXISTS notification_email_challenge(owner_id INTEGER PRIMARY KEY,address TEXT NOT NULL,
 proof TEXT NOT NULL,expires REAL NOT NULL,created REAL NOT NULL,attempts INTEGER NOT NULL DEFAULT 0);
CREATE TABLE IF NOT EXISTS notification_test_rate(owner_id INTEGER PRIMARY KEY,last_test REAL NOT NULL);
"#;

pub const CATEGORIES: [&str; 5] = ["request", "approval", "ready", "problem", "issue"];

/// Full automation event vocabulary. The first five are the classic in-app
/// categories; the rest are *arr-style automation triggers delivered to
/// notification channels (scripts, webhooks, chat, etc.).
pub const EVENTS: [&str; 16] = [
    "request",
    "approval",
    "ready",
    "problem",
    "issue",
    "grab",
    "import",
    "upgrade",
    "rename",
    "download_failure",
    "import_failure",
    "delete",
    "health_issue",
    "health_restored",
    "update",
    "manual_interaction",
];

/// A principal as far as notification ownership is concerned.
pub struct Principal {
    pub id: i64,
    pub is_admin: bool,
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

pub fn initialize(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

fn has_event_table(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE name='notification_event'",
        [],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

pub fn emit(
    conn: &Connection,
    owner: i64,
    category: &str,
    title: &str,
    message: &str,
    catalog_id: Option<i64>,
    key: &str,
) -> Result<(), String> {
    if !EVENTS.contains(&category) {
        return Err("Unknown notification category.".to_string());
    }
    if !has_event_table(conn) {
        return Ok(());
    }
    let clean = |s: &str, max: usize| -> String {
        let joined = s.split_whitespace().collect::<Vec<_>>().join(" ");
        joined.chars().take(max).collect()
    };
    conn.execute(
        "INSERT OR IGNORE INTO notification_event(owner_id,category,title,message,catalog_id,created,event_key) \
         VALUES(?,?,?,?,?,?,?)",
        params![
            owner,
            category,
            clean(title, 250),
            clean(message, 2000),
            catalog_id,
            now(),
            key
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Python `request_event`.
pub fn request_event(
    conn: &Connection,
    request_id: i64,
    category: &str,
    message: &str,
    key: &str,
    administrators: bool,
) -> Result<(), String> {
    let row: Option<(i64, i64, String)> = conn
        .query_row(
            "SELECT r.owner_id,c.id,c.title FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id=?",
            params![request_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((owner_id, catalog_id, title)) = row else {
        return Ok(());
    };
    emit(
        conn,
        owner_id,
        category,
        &title,
        message,
        Some(catalog_id),
        &format!("{key}:owner:{owner_id}"),
    )?;
    if administrators {
        emit(
            conn,
            0,
            category,
            &title,
            message,
            Some(catalog_id),
            &format!("{key}:administrators"),
        )?;
    }
    Ok(())
}

/// Python `list_events`. `permits` filters items after read-state counting is
/// applied (matching Python: unread is counted before the filter).
pub fn list_events<F>(
    conn: &Connection,
    principal: &Principal,
    page: i64,
    permits: Option<F>,
) -> Result<Value, String>
where
    F: Fn(&Value) -> bool,
{
    if !(1..=10000).contains(&page) {
        return Err("Choose a notification page.".to_string());
    }
    let admin_scope = if principal.is_admin { 0 } else { principal.id };
    let offset = (page - 1) * 40;
    let mut visible = 0i64;
    let mut unread = 0i64;
    let mut rows: Vec<Value> = Vec::new();
    let mut stmt = conn
        .prepare(
            "SELECT e.id,e.owner_id,e.category,e.title,e.message,e.catalog_id,e.created, \
             CASE WHEN r.event_id IS NULL THEN 0 ELSE 1 END AS isRead FROM notification_event e \
             LEFT JOIN notification_read r ON r.event_id=e.id AND r.owner_id=? \
             WHERE e.owner_id IN (?,?) AND e.created>=? ORDER BY e.id DESC LIMIT 10000",
        )
        .map_err(|e| e.to_string())?;
    let mapped = stmt
        .query_map(
            params![principal.id, principal.id, admin_scope, now() - 90.0 * 86400.0],
            |r| {
                Ok(json!({
                    "id": r.get::<_, i64>(0)?,
                    "owner_id": r.get::<_, i64>(1)?,
                    "category": r.get::<_, String>(2)?,
                    "title": r.get::<_, String>(3)?,
                    "message": r.get::<_, String>(4)?,
                    "catalog_id": r.get::<_, Option<i64>>(5)?,
                    "created": r.get::<_, f64>(6)?,
                    "isRead": r.get::<_, i64>(7)?,
                }))
            },
        )
        .map_err(|e| e.to_string())?;
    for item in mapped {
        let mut item = item.map_err(|e| e.to_string())?;
        if let Some(filter) = &permits {
            if !filter(&item) {
                continue;
            }
        }
        if item["isRead"].as_i64() != Some(1) {
            unread += 1;
        }
        if offset <= visible && visible < offset + 41 {
            item["catalogId"] = item["catalog_id"].take();
            item.as_object_mut().unwrap().remove("owner_id");
            rows.push(item);
        }
        visible += 1;
    }
    let has_more = rows.len() > 40;
    rows.truncate(40);
    Ok(json!({"items": rows, "hasMore": has_more, "page": page, "unread": unread}))
}

/// Python `mark_read`.
pub fn mark_read(conn: &Connection, principal: &Principal, identity: Option<i64>) -> Result<(), String> {
    let non_admin = if principal.is_admin { 0 } else { principal.id };
    conn.execute(
        "INSERT OR IGNORE INTO notification_read(owner_id,event_id) \
         SELECT ?,id FROM notification_event WHERE owner_id IN (?,?) AND (? IS NULL OR id=?)",
        params![principal.id, principal.id, non_admin, identity, identity],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

/// Emit a system-wide event (owner 0, delivered to administrator channels).
pub fn event(
    conn: &Connection,
    category: &str,
    title: &str,
    message: &str,
    catalog_id: Option<i64>,
    key: &str,
) -> Result<(), String> {
    emit(conn, 0, category, title, message, catalog_id, key)
}

/// Emit an event for one request's owner and an administrator copy.
pub fn event_for_owner(
    conn: &Connection,
    owner_id: i64,
    category: &str,
    title: &str,
    message: &str,
    catalog_id: Option<i64>,
    key: &str,
) -> Result<(), String> {
    emit(
        conn,
        owner_id,
        category,
        title,
        message,
        catalog_id,
        &format!("{key}:owner:{owner_id}"),
    )?;
    emit(
        conn,
        0,
        category,
        title,
        message,
        catalog_id,
        &format!("{key}:administrators"),
    )
}

/// Record an administrator-visible automation event (rename, delete, health,
/// update) so configured script/webhook/chat channels receive it.
pub fn automation_event(
    conn: &Connection,
    category: &str,
    title: &str,
    message: &str,
    catalog_id: Option<i64>,
    key: &str,
) -> Result<(), String> {
    emit(
        conn,
        0,
        category,
        title,
        message,
        catalog_id,
        &format!("{key}:administrators"),
    )
}

/// Python `job_event`.
pub fn job_event(conn: &Connection, job_id: i64, state: &str) -> Result<(), String> {
    if !matches!(state, "available" | "failed" | "blocked") {
        return Ok(());
    }
    if !has_event_table(conn) {
        return Ok(());
    }
    let row: Option<(i64, String, Option<String>, Option<i64>, String)> = conn
        .query_row(
            "SELECT c.id,c.title,j.client_id,j.selected_release,COALESCE(j.unit,'{}') FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=?",
            params![job_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((catalog_id, title, client_id, selected_release, unit_text)) = row else {
        return Ok(());
    };
    let unit_key: Option<String> = conn
        .query_row(
            "SELECT unit_key FROM acquisition_job WHERE id=?",
            params![job_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(unit_key) = unit_key else {
        return Ok(());
    };
    let automation_event = match state {
        "downloading" if selected_release.is_some() => Some("grab"),
        "available" => {
            let upgrading = unit_text.contains("\"_upgrade\"")
                || conn
                    .query_row(
                        "SELECT 1 FROM acquisition_upgrade WHERE job_id=? AND previous IS NOT NULL",
                        params![job_id],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?
                    .is_some();
            Some(if upgrading { "upgrade" } else { "import" })
        }
        "failed" if client_id.is_some() => Some("download_failure"),
        "failed" | "blocked" => Some("import_failure"),
        "manual" => Some("manual_interaction"),
        _ => None,
    };
    if let Some(event_name) = automation_event {
        let message = match event_name {
            "grab" => format!("Release selected for {title}."),
            "import" => format!("{title} was imported into the library."),
            "upgrade" => format!("{title} was upgraded to a better copy."),
            "download_failure" => format!("The download for {title} failed."),
            "import_failure" => format!("Import needs attention for {title}."),
            "manual_interaction" => format!("{title} needs a manual selection."),
            _ => format!("{title} changed state."),
        };
        let owners: Vec<i64> = {
            let mut stmt = conn
                .prepare("SELECT DISTINCT r.owner_id FROM job_subscription s JOIN request r ON r.id=s.request_id WHERE s.job_id=?")
                .map_err(|e| e.to_string())?;
            stmt.query_map(params![job_id], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?
        };
        for owner_id in owners {
            let key = format!("{event_name}:job:{job_id}:{state}");
            let _ = event_for_owner(conn, owner_id, event_name, &title, &message, Some(catalog_id), &key);
        }
    }
    if unit_key.starts_with("season-pack:") {
        return Ok(());
    }
    let requests: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT request_id FROM job_subscription WHERE job_id=?")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(params![job_id], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    for request in requests {
        if state == "available" {
            let pending_title = conn
                .query_row(
                    "SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
                     WHERE s.request_id=? AND j.detached=0 AND j.unit_key='title' \
                     AND j.state IN ('queued','expanding','searching')",
                    params![request],
                    |_| Ok(()),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .is_some();
            if pending_title {
                continue;
            }
            let mut stmt = conn
                .prepare(
                    "SELECT state FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
                     WHERE s.request_id=? AND j.detached=0 AND j.unit_key<>'title' \
                     AND j.unit_key NOT LIKE 'season-pack:%'",
                )
                .map_err(|e| e.to_string())?;
            let states: Vec<String> = stmt
                .query_map(params![request], |r| r.get(0))
                .map_err(|e| e.to_string())?
                .collect::<Result<_, _>>()
                .map_err(|e| e.to_string())?;
            if !states.is_empty() && states.iter().any(|s| s != "available") {
                continue;
            }
            let monitoring = conn
                .query_row(
                    "SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
                     WHERE s.request_id=? AND j.detached=0 AND j.state='monitoring'",
                    params![request],
                    |_| Ok(()),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .is_some();
            let message = if monitoring {
                "New episodes or chapters are ready in your library."
            } else {
                "Ready in your library."
            };
            let key = format!("ready:{request}:{}", (now() / 3600.0) as i64);
            request_event(conn, request, "ready", message, &key, false)?;
        } else {
            let key = format!("problem:{request}:{}", (now() / 3600.0) as i64);
            request_event(
                conn,
                request,
                "problem",
                "This request needs attention. Open Requests for details.",
                &key,
                true,
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE request(id INTEGER PRIMARY KEY, owner_id INTEGER, catalog_id INTEGER); \
             CREATE TABLE catalog(id INTEGER PRIMARY KEY, title TEXT); \
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, unit_key TEXT, detached INTEGER DEFAULT 0, state TEXT, catalog_id INTEGER, client_id TEXT, selected_release INTEGER, unit TEXT DEFAULT '{}'); \
             CREATE TABLE acquisition_upgrade(job_id INTEGER, previous TEXT); \
             CREATE TABLE job_subscription(request_id INTEGER, job_id INTEGER);",
        )
        .unwrap();
        conn.execute("INSERT INTO catalog VALUES(1,'Dune')", []).unwrap();
        conn.execute("INSERT INTO request VALUES(10,5,1),(11,6,1)", []).unwrap();
        conn
    }

    #[test]
    fn request_events_and_read_state() {
        let conn = db();
        request_event(&conn, 10, "request", "Your request was saved.", "request:10", true).unwrap();
        // Duplicate key is ignored.
        request_event(&conn, 10, "request", "Your request was saved.", "request:10", true).unwrap();
        assert_eq!(conn.query_row("SELECT count(*) FROM notification_event", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
        let member = Principal { id: 5, is_admin: false };
        let listed = list_events(&conn, &member, 1, None::<fn(&Value) -> bool>).unwrap();
        assert_eq!(listed["unread"], 1);
        assert_eq!(listed["items"].as_array().unwrap().len(), 1);
        assert_eq!(listed["items"][0]["catalogId"], 1);
        assert!(listed["items"][0].get("owner_id").is_none());
        mark_read(&conn, &member, None).unwrap();
        let after = list_events(&conn, &member, 1, None::<fn(&Value) -> bool>).unwrap();
        assert_eq!(after["unread"], 0);
        assert!(list_events(&conn, &member, 0, None::<fn(&Value) -> bool>).is_err());
        let admin = Principal { id: 1, is_admin: true };
        let admin_list = list_events(&conn, &admin, 1, None::<fn(&Value) -> bool>).unwrap();
        assert_eq!(admin_list["items"].as_array().unwrap().len(), 1);
        assert_eq!(admin_list["items"][0]["owner_id"], Value::Null);
        assert!(emit(&conn, 1, "bogus", "t", "m", None, "k").is_err());
    }

    #[test]
    fn job_events_respect_completion_and_hourly_key() {
        let conn = db();
        conn.execute("INSERT INTO acquisition_job(id,unit_key,detached,state,catalog_id,unit) VALUES(1,'s01e01',0,'available',1,'{}'),(2,'title',0,'monitoring',1,'{}')", []).unwrap();
        conn.execute("INSERT INTO job_subscription VALUES(10,1),(10,2),(11,1)", []).unwrap();
        job_event(&conn, 1, "available").unwrap();
        let counts: Vec<(i64, i64)> = {
            let mut stmt = conn.prepare("SELECT owner_id,count(*) FROM notification_event GROUP BY owner_id ORDER BY owner_id").unwrap();
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
            rows.collect::<Result<_, _>>().unwrap()
        };
        assert_eq!(counts, vec![(0, 1), (5, 2), (6, 2)]);
        job_event(&conn, 1, "failed").unwrap();
        let problems: i64 = conn
            .query_row("SELECT count(*) FROM notification_event WHERE category='problem' AND owner_id=0", [], |r| r.get(0))
            .unwrap();
        assert_eq!(problems, 2);
    }
}
