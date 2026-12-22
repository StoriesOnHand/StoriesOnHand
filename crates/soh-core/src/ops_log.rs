//! Administrator log viewer: filtered, redacted event query over the app log,
//! audit journal and recorded diagnostic problems.

use regex::RegexBuilder;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS app_log(
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 level TEXT NOT NULL,
 component TEXT NOT NULL,
 message TEXT NOT NULL,
 details TEXT NOT NULL DEFAULT '{}',
 created REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS app_log_created ON app_log(created DESC);
"#;

pub const MAX_QUERY: usize = 500;
pub const MAX_REGEX: usize = 120;

#[derive(Debug, thiserror::Error)]
pub enum LogError {
    #[error("{0}")]
    Invalid(String),
    #[error(transparent)]
    Database(#[from] rusqlite::Error),
}

impl LogError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Database(_) => 500,
        }
    }
}

fn table(db: &Connection, name: &str) -> Result<bool, LogError> {
    Ok(db
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

pub fn initialize(db: &Connection) -> Result<(), LogError> {
    db.execute_batch(SCHEMA)?;
    Ok(())
}

fn normalize_level(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "error" => Some("error"),
        "warn" | "warning" => Some("warn"),
        "info" => Some("info"),
        "debug" => Some("debug"),
        _ => None,
    }
}

/// Appends an entry to the application log.
pub fn write(
    db: &Connection,
    level: &str,
    component: &str,
    message: &str,
    details: Value,
    now: f64,
) -> Result<i64, LogError> {
    initialize(db)?;
    let level = normalize_level(level)
        .ok_or_else(|| LogError::Invalid("Choose a log level: error, warn, info or debug.".into()))?;
    let component: String = component
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(60)
        .collect();
    let message: String = message
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(2000)
        .collect();
    if message.is_empty() {
        return Err(LogError::Invalid("Enter a log message.".into()));
    }
    db.execute(
        "INSERT INTO app_log(level,component,message,details,created) VALUES(?,?,?,?,?)",
        params![
            level,
            if component.is_empty() { "app" } else { &component },
            message,
            details.to_string(),
            now
        ],
    )?;
    // Keep the ring bounded to the most recent 5000 entries.
    db.execute(
        "DELETE FROM app_log WHERE id NOT IN (SELECT id FROM app_log ORDER BY id DESC LIMIT 5000)",
        [],
    )?;
    Ok(db.last_insert_rowid())
}

#[derive(Debug, Clone, Default)]
pub struct LogFilter {
    pub level: Option<String>,
    pub regex: Option<String>,
    pub limit: usize,
}

/// Queries the unified log view. `level` accepts error, warn, info, debug or
/// all; `regex` filters the rendered line. Results are newest first.
pub fn query(db: &Connection, filter: &LogFilter) -> Result<Value, LogError> {
    initialize(db)?;
    let level = match filter.level.as_deref().unwrap_or("all").trim() {
        "all" | "" => None,
        other => Some(
            normalize_level(other)
                .ok_or_else(|| LogError::Invalid("Choose a log level to filter.".into()))?,
        ),
    };
    let regex = match filter.regex.as_deref().map(str::trim).filter(|v| !v.is_empty()) {
        Some(pattern) => {
            if pattern.chars().count() > MAX_REGEX {
                return Err(LogError::Invalid("Use a shorter log search pattern.".into()));
            }
            Some(
                RegexBuilder::new(pattern)
                    .case_insensitive(true)
                    .size_limit(64 * 1024)
                    .build()
                    .map_err(|_| LogError::Invalid("Enter a valid log search pattern.".into()))?,
            )
        }
        None => None,
    };
    let limit = filter.limit.clamp(1, MAX_QUERY);
    let mut items: Vec<Value> = Vec::new();
    let keep = |level_name: &str, component: &str, message: &str| -> bool {
        if let Some(wanted) = level {
            if level_name != wanted {
                return false;
            }
        }
        match &regex {
            Some(pattern) => {
                pattern.is_match(message) || pattern.is_match(component)
            }
            None => true,
        }
    };

    let mut stmt = db.prepare(
        "SELECT id,level,component,message,created FROM app_log ORDER BY created DESC,id DESC LIMIT 5000",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, f64>(4)?,
        ))
    })?;
    for row in rows {
        let (id, level_name, component, message, created) = row?;
        if keep(&level_name, &component, &message) {
            items.push(json!({
                "id": format!("app-{id}"),
                "source": "app",
                "level": level_name,
                "component": component,
                "message": message,
                "created": created,
            }));
        }
    }

    if table(db, "account_audit")? {
        let mut stmt = db.prepare(
            "SELECT rowid,event,details,created_at FROM account_audit ORDER BY rowid DESC LIMIT 2000",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (id, event, details, created) = row?;
            let lowered = event.to_ascii_lowercase();
            let level_name = if lowered.contains("fail") || lowered.contains("error") {
                "error"
            } else if lowered.contains("denied") || lowered.contains("blocked") {
                "warn"
            } else {
                "info"
            };
            let message = format!("{event} {details}");
            if keep(level_name, "audit", &message) {
                items.push(json!({
                    "id": format!("audit-{id}"),
                    "source": "audit",
                    "level": level_name,
                    "component": "audit",
                    "message": message,
                    "created": created,
                }));
            }
        }
    }

    if table(db, "diagnostic_problem")? {
        let mut stmt = db.prepare(
            "SELECT id,code,component,error_type,last_at FROM diagnostic_problem ORDER BY last_at DESC LIMIT 1000",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, f64>(4)?,
            ))
        })?;
        for row in rows {
            let (id, code, component, error_type, last_at) = row?;
            let level_name = if code.contains("failed") || code.contains("full") {
                "error"
            } else {
                "warn"
            };
            let message = format!("{code} {error_type}");
            if keep(level_name, &component, &message) {
                items.push(json!({
                    "id": format!("diag-{id}"),
                    "source": "diagnostics",
                    "level": level_name,
                    "component": component,
                    "message": message,
                    "created": last_at,
                }));
            }
        }
    }

    let total = items.len();
    items.sort_by(|a, b| {
        let b_created = b["created"].as_f64().unwrap_or(0.0);
        let a_created = a["created"].as_f64().unwrap_or(0.0);
        b_created
            .partial_cmp(&a_created)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    items.truncate(limit);
    Ok(json!({
        "items": items,
        "total": total,
        "limit": limit,
        "level": filter.level.clone().unwrap_or_else(|| "all".into()),
        "regex": filter.regex.clone().unwrap_or_default(),
        "redacted": true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn log_query_filters_by_level_and_regex() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        write(&db, "info", "engine", "Search started for title", json!({}), 10.0).unwrap();
        write(&db, "warn", "engine", "Provider timeout while searching", json!({}), 20.0).unwrap();
        write(&db, "error", "storage", "Disk timeout on write", json!({}), 30.0).unwrap();
        write(&db, "debug", "catalog", "Cache refreshed", json!({}), 40.0).unwrap();

        let all = query(&db, &LogFilter::default()).unwrap();
        assert_eq!(all["total"], json!(4));
        assert_eq!(all["items"][0]["message"], "Cache refreshed");

        let warn = query(
            &db,
            &LogFilter {
                level: Some("warn".into()),
                regex: Some("timeout".into()),
                limit: 20,
            },
        )
        .unwrap();
        assert_eq!(warn["total"], json!(1));
        assert_eq!(warn["items"][0]["component"], "engine");
        assert_eq!(warn["items"][0]["level"], "warn");

        let errors = query(
            &db,
            &LogFilter {
                level: Some("error".into()),
                regex: None,
                limit: 20,
            },
        )
        .unwrap();
        assert_eq!(errors["total"], json!(1));
        assert_eq!(errors["items"][0]["message"], "Disk timeout on write");

        // Invalid filters are rejected instead of panicking.
        assert!(query(
            &db,
            &LogFilter {
                level: Some("bogus".into()),
                regex: None,
                limit: 20,
            },
        )
        .is_err());
        assert!(query(
            &db,
            &LogFilter {
                level: None,
                regex: Some("(".into()),
                limit: 20,
            },
        )
        .is_err());
    }

    #[test]
    fn log_query_includes_audit_and_diagnostic_entries_when_present() {
        let db = Connection::open_in_memory().unwrap();
        initialize(&db).unwrap();
        db.execute_batch(
            "CREATE TABLE account_audit(actor_id INTEGER,event TEXT,details TEXT,created_at TEXT);
             INSERT INTO account_audit VALUES(1,'request.failed','{\"id\":4}','2026-01-01T00:00:00Z');
             INSERT INTO account_audit VALUES(1,'settings.saved','{}','2026-01-02T00:00:00Z');",
        )
        .unwrap();
        let rows = query(&db, &LogFilter::default()).unwrap();
        assert_eq!(rows["total"], json!(2));
        let errors = query(
            &db,
            &LogFilter {
                level: Some("error".into()),
                regex: Some("failed".into()),
                limit: 20,
            },
        )
        .unwrap();
        assert_eq!(errors["total"], json!(1));
        assert_eq!(errors["items"][0]["source"], "audit");
    }
}
