//! Local, opt-in, privacy-safe usage analytics.
//!
//! Only aggregate daily counters for a fixed set of event names are stored.
//! No user IDs, IP addresses, titles, queries, device data or timestamps are
//! recorded, and nothing is ever sent off the instance.

use rusqlite::{Connection, params};
use serde_json::{Value, json};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS analytics_daily (
    day TEXT NOT NULL,
    event TEXT NOT NULL,
    count INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (day, event)
);
";

pub const EVENTS: [&str; 10] = [
    "app_open",
    "search",
    "request_create",
    "request_approve",
    "library_view",
    "download_complete",
    "subtitle_download",
    "provider_refresh",
    "tvdb_change",
    "feed_request",
];

const SETTING_KEY: &str = "analytics-enabled";

pub fn ensure_schema(conn: &Connection) {
    let _ = conn.execute_batch(SCHEMA);
}

pub fn enabled(conn: &Connection) -> bool {
    conn.query_row("SELECT value FROM engine_setting WHERE key=?", [SETTING_KEY], |row| row.get::<_, String>(0))
        .map(|value| value == "1" || value == "true")
        .unwrap_or(false)
}

pub fn set_enabled(conn: &Connection, on: bool) -> Result<(), String> {
    ensure_schema(conn);
    conn.execute(
        "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![SETTING_KEY, if on { "1" } else { "0" }],
    )
    .map(|_| ())
    .map_err(|_| "The analytics preference could not be saved.".to_string())
}

/// Record one aggregate event. Unknown event names and non-opted-in instances
/// are silently ignored so callers never need to branch.
pub fn record(conn: &Connection, event: &str) {
    if !EVENTS.contains(&event) {
        return;
    }
    if !enabled(conn) {
        return;
    }
    ensure_schema(conn);
    let day = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let _ = conn.execute(
        "INSERT INTO analytics_daily(day,event,count) VALUES(?,?,1)
         ON CONFLICT(day,event) DO UPDATE SET count=count+1",
        params![day, event],
    );
}

pub fn record_many(conn: &Connection, events: &[&str]) {
    for event in events {
        record(conn, event);
    }
}

pub fn summary(conn: &Connection, days: i64) -> Value {
    ensure_schema(conn);
    let days = days.clamp(1, 365);
    let cutoff = (chrono::Utc::now() - chrono::Duration::days(days)).format("%Y-%m-%d").to_string();
    let Ok(mut statement) = conn.prepare(
        "SELECT day, event, count FROM analytics_daily WHERE day>=? ORDER BY day DESC, event",
    ) else {
        return json!({"enabled": enabled(conn), "days": days, "totals": {}, "daily": []});
    };
    let rows: Vec<(String, String, i64)> = statement
        .query_map([cutoff], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let mut totals: serde_json::Map<String, Value> = serde_json::Map::new();
    let mut daily: Vec<Value> = Vec::new();
    for (day, event, count) in &rows {
        let current = totals.get(event).and_then(Value::as_i64).unwrap_or(0);
        totals.insert(event.clone(), json!(current + count));
        daily.push(json!({"day": day, "event": event, "count": count}));
    }
    json!({
        "enabled": enabled(conn),
        "days": days,
        "events": EVENTS,
        "totals": totals,
        "daily": daily,
        "privacy": "Aggregate counters only: no users, IP addresses, media names, queries or per-request records."
    })
}

pub fn reset(conn: &Connection) -> usize {
    ensure_schema(conn);
    conn.execute("DELETE FROM analytics_daily", []).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        ensure_schema(&conn);
        conn
    }

    #[test]
    fn analytics_is_opt_in_and_aggregate_only() {
        let conn = setup();
        assert!(!enabled(&conn));
        record(&conn, "search");
        assert_eq!(summary(&conn, 7)["daily"].as_array().unwrap().len(), 0);

        set_enabled(&conn, true).unwrap();
        record(&conn, "search");
        record(&conn, "search");
        record(&conn, "not-a-real-event");
        let report = summary(&conn, 7);
        assert_eq!(report["totals"]["search"], json!(2));
        assert!(report.get("users").is_none());
        let text = report.to_string();
        assert!(!text.contains("127.0.0.1"));
        assert!(!text.contains("\"title\""));
        let columns: Vec<String> = conn
            .prepare("PRAGMA table_info(analytics_daily)")
            .unwrap()
            .query_map([], |row| row.get(1))
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(columns, vec!["day", "event", "count"]);
        assert_eq!(reset(&conn), 1);
        assert_eq!(summary(&conn, 7)["daily"].as_array().unwrap().len(), 0);
        // Turning the preference off stops recording immediately.
        set_enabled(&conn, false).unwrap();
        record(&conn, "library_view");
        assert_eq!(summary(&conn, 7)["daily"].as_array().unwrap().len(), 0);
    }
}
