//! Native Profilarr lifecycle: repository state, sync schedule, conflict
//! strategies, entity history, import rollback, diagnostics and mapping.
//!
//! Profilarr's PCD layer keeps an append-only op log with align/override/ask
//! conflict strategies, change history and drift diagnostics. Stories on Hand
//! owns its own acquisition engine instead of pushing to Arr, so the equivalent
//! native behaviour is: tracked imports with pre-import backups and rollback,
//! selectable conflict strategies, a readable history feed, a scheduled snapshot
//! sync, and diagnostics/mapping that prove imported rules are wired into the
//! release evaluator.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::types::{Value as SqlValue, ValueRef};
use serde_json::{Map, Value, json};

pub const DATABASE: &str = "trash-guides";
pub const STRATEGIES: [&str; 3] = ["ask", "align", "override"];

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS guide_conflict_setting(
  database TEXT PRIMARY KEY,
  strategy TEXT NOT NULL DEFAULT 'ask',
  updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS guide_sync_schedule(
  database TEXT PRIMARY KEY,
  enabled INTEGER NOT NULL DEFAULT 0,
  interval_hours REAL NOT NULL DEFAULT 24,
  last_run_at REAL NOT NULL DEFAULT 0,
  next_run_at REAL NOT NULL DEFAULT 0,
  updated REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS guide_import_backup(
  run_id INTEGER PRIMARY KEY,
  created REAL NOT NULL,
  tables TEXT NOT NULL,
  rolled_back INTEGER NOT NULL DEFAULT 0,
  rolled_back_at REAL
);
CREATE TABLE IF NOT EXISTS guide_entity_history(
  id INTEGER PRIMARY KEY,
  at REAL NOT NULL,
  database TEXT NOT NULL DEFAULT 'trash-guides',
  entity_type TEXT NOT NULL,
  entity_id INTEGER NOT NULL DEFAULT 0,
  entity_name TEXT NOT NULL DEFAULT '',
  action TEXT NOT NULL,
  field TEXT NOT NULL DEFAULT '',
  old_value TEXT NOT NULL DEFAULT '',
  new_value TEXT NOT NULL DEFAULT '',
  run_id INTEGER,
  detail TEXT NOT NULL DEFAULT '{}'
);
CREATE INDEX IF NOT EXISTS guide_history_at ON guide_entity_history(at DESC, id DESC);
CREATE TABLE IF NOT EXISTS quality_definition(
  quality TEXT PRIMARY KEY COLLATE NOCASE,
  minimum REAL NOT NULL,
  preferred REAL NOT NULL,
  maximum REAL NOT NULL,
  updated REAL NOT NULL
);
"#;

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn internal<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(internal)
}

// ---------------------------------------------------------------------------
// Conflict strategy
// ---------------------------------------------------------------------------

pub fn conflict_strategy(conn: &Connection) -> Result<String, String> {
    ensure(conn)?;
    let value: Option<String> = conn
        .query_row(
            "SELECT strategy FROM guide_conflict_setting WHERE database=?",
            [DATABASE],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(value
        .filter(|value| STRATEGIES.contains(&value.as_str()))
        .unwrap_or_else(|| "ask".to_string()))
}

pub fn set_conflict_strategy(conn: &Connection, strategy: &str) -> Result<Value, String> {
    ensure(conn)?;
    if !STRATEGIES.contains(&strategy) {
        return Err("Choose ask, align or override for upstream conflicts.".to_string());
    }
    conn.execute(
        "INSERT INTO guide_conflict_setting(database,strategy,updated) VALUES(?,?,?) \
         ON CONFLICT(database) DO UPDATE SET strategy=excluded.strategy,updated=excluded.updated",
        rusqlite::params![DATABASE, strategy, now_epoch()],
    )
    .map_err(internal)?;
    Ok(json!({"conflictStrategy": strategy}))
}

// ---------------------------------------------------------------------------
// Sync schedule
// ---------------------------------------------------------------------------

fn schedule_value(conn: &Connection) -> Result<Value, String> {
    let row: Option<(i64, f64, f64, f64)> = conn
        .query_row(
            "SELECT enabled,interval_hours,last_run_at,next_run_at FROM guide_sync_schedule WHERE database=?",
            [DATABASE],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let (enabled, interval_hours, last_run_at, next_run_at) =
        row.unwrap_or((0, 24.0, 0.0, 0.0));
    let due = enabled != 0 && next_run_at > 0.0 && now_epoch() >= next_run_at;
    Ok(json!({
        "enabled": enabled != 0,
        "intervalHours": interval_hours,
        "lastRunAt": if last_run_at > 0.0 { Some(last_run_at) } else { None },
        "nextRunAt": if enabled != 0 && next_run_at > 0.0 { Some(next_run_at) } else { None },
        "due": due
    }))
}

pub fn schedule(conn: &Connection) -> Result<Value, String> {
    ensure(conn)?;
    schedule_value(conn)
}

/// Persist conflict strategy and/or schedule settings. Accepts either a flat
/// `conflictStrategy` key or a nested `schedule` object.
pub fn save_settings(conn: &Connection, body: &Value) -> Result<Value, String> {
    ensure(conn)?;
    let Some(object) = body.as_object() else {
        return Err("Check the Profilarr settings.".to_string());
    };
    if let Some(strategy) = object.get("conflictStrategy") {
        let Some(strategy) = strategy.as_str() else {
            return Err("Choose ask, align or override for upstream conflicts.".to_string());
        };
        set_conflict_strategy(conn, strategy)?;
    }
    if let Some(schedule) = object.get("schedule") {
        let Some(schedule) = schedule.as_object() else {
            return Err("Check the sync schedule fields.".to_string());
        };
        let current = schedule_value(conn)?;
        let enabled = schedule
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(current["enabled"] == json!(true));
        let interval_hours = schedule
            .get("intervalHours")
            .and_then(Value::as_f64)
            .or_else(|| current.get("intervalHours").and_then(Value::as_f64))
            .unwrap_or(24.0);
        if !(0.25..=720.0).contains(&interval_hours) {
            return Err("Use a sync interval between 0.25 and 720 hours.".to_string());
        }
        let now = now_epoch();
        let last_run_at = current
            .get("lastRunAt")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let next_run_at = if enabled {
            if last_run_at > 0.0 && last_run_at + interval_hours * 3600.0 > now {
                last_run_at + interval_hours * 3600.0
            } else {
                now + interval_hours * 3600.0
            }
        } else {
            0.0
        };
        conn.execute(
            "INSERT INTO guide_sync_schedule(database,enabled,interval_hours,last_run_at,next_run_at,updated) \
             VALUES(?,?,?,?,?,?) ON CONFLICT(database) DO UPDATE SET \
             enabled=excluded.enabled,interval_hours=excluded.interval_hours,next_run_at=excluded.next_run_at,updated=excluded.updated",
            rusqlite::params![
                DATABASE,
                if enabled { 1 } else { 0 },
                interval_hours,
                last_run_at,
                next_run_at,
                now
            ],
        )
        .map_err(internal)?;
    }
    summary(conn)
}

/// Return the interval in hours when a scheduled guide sync is due.
pub fn due_interval_hours(conn: &Connection) -> Result<Option<f64>, String> {
    let value = schedule(conn)?;
    if value["due"] == json!(true) {
        Ok(value.get("intervalHours").and_then(Value::as_f64).or(Some(24.0)))
    } else {
        Ok(None)
    }
}

pub fn mark_scheduled_run(conn: &Connection, interval_hours: f64) -> Result<(), String> {
    ensure(conn)?;
    let now = now_epoch();
    conn.execute(
        "INSERT INTO guide_sync_schedule(database,enabled,interval_hours,last_run_at,next_run_at,updated) \
         VALUES(?,1,?,?,?,?) ON CONFLICT(database) DO UPDATE SET \
         last_run_at=excluded.last_run_at,next_run_at=excluded.next_run_at,updated=excluded.updated",
        rusqlite::params![
            DATABASE,
            interval_hours,
            now,
            now + interval_hours * 3600.0,
            now
        ],
    )
    .map_err(internal)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Entity history
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn record_history(
    conn: &Connection,
    entity_type: &str,
    entity_id: i64,
    entity_name: &str,
    action: &str,
    field: &str,
    old_value: &str,
    new_value: &str,
    run_id: Option<i64>,
    detail: Value,
) -> Result<(), String> {
    ensure(conn)?;
    conn.execute(
        "INSERT INTO guide_entity_history(database,at,entity_type,entity_id,entity_name,action,field,old_value,new_value,run_id,detail) \
         VALUES(?,?,?,?,?,?,?,?,?,?,?)",
        rusqlite::params![
            DATABASE,
            now_epoch(),
            entity_type,
            entity_id,
            entity_name,
            action,
            field,
            old_value,
            new_value,
            run_id,
            detail.to_string()
        ],
    )
    .map_err(internal)?;
    Ok(())
}

pub fn history(conn: &Connection, limit: i64, entity_type: Option<&str>) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let limit = limit.clamp(1, 500);
    let mut stmt = conn
        .prepare(
            "SELECT id,at,entity_type,entity_id,entity_name,action,field,old_value,new_value,run_id,detail \
             FROM guide_entity_history WHERE (?1='' OR entity_type=?1) ORDER BY id DESC LIMIT ?2",
        )
        .map_err(internal)?;
    let rows = stmt
        .query_map(rusqlite::params![entity_type.unwrap_or(""), limit], |row| {
            let detail: String = row.get(10)?;
            Ok(json!({
                "id": row.get::<_, i64>(0)?,
                "at": row.get::<_, f64>(1)?,
                "entityType": row.get::<_, String>(2)?,
                "entityId": row.get::<_, i64>(3)?,
                "entityName": row.get::<_, String>(4)?,
                "action": row.get::<_, String>(5)?,
                "field": row.get::<_, String>(6)?,
                "oldValue": row.get::<_, String>(7)?,
                "newValue": row.get::<_, String>(8)?,
                "runId": row.get::<_, Option<i64>>(9)?,
                "detail": serde_json::from_str::<Value>(&detail).unwrap_or(json!({}))
            }))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Import backup + rollback
// ---------------------------------------------------------------------------

/// Tables captured before an applying import. The `quality_profile` filter only
/// touches guide-backed profiles so local profiles are never part of a rollback.
const BACKUP_TABLES: [(&str, &str); 10] = [
    ("regular_expression", ""),
    ("custom_format", ""),
    ("custom_format_condition", ""),
    ("guide_quality_definition", ""),
    ("quality_definition", ""),
    ("guide_profile", ""),
    (
        "quality_profile",
        "source_key LIKE 'profilarr:%' OR id IN (SELECT quality_profile_id FROM guide_profile WHERE quality_profile_id IS NOT NULL)",
    ),
    ("imported_entity_link", ""),
    ("imported_database", ""),
    ("guide_pending_change", ""),
];

/// Insert order respects dependencies; delete order is the reverse with
/// `quality_profile` removed before `guide_profile` (its filter reads it).
const RESTORE_ORDER: [&str; 10] = [
    "regular_expression",
    "custom_format",
    "custom_format_condition",
    "guide_quality_definition",
    "quality_definition",
    "guide_profile",
    "quality_profile",
    "imported_entity_link",
    "imported_database",
    "guide_pending_change",
];
const DELETE_ORDER: [&str; 10] = [
    "guide_pending_change",
    "imported_entity_link",
    "imported_database",
    "custom_format_condition",
    "custom_format",
    "regular_expression",
    "guide_quality_definition",
    "quality_definition",
    "quality_profile",
    "guide_profile",
];

fn filter_for(table: &str) -> &'static str {
    BACKUP_TABLES
        .iter()
        .find(|(name, _)| *name == table)
        .map(|(_, filter)| *filter)
        .unwrap_or("")
}

fn cell_to_json(value: ValueRef<'_>) -> Result<Value, String> {
    Ok(match value {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => json!(f),
        ValueRef::Text(t) => Value::String(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(_) => return Err("Binary columns cannot be backed up.".to_string()),
    })
}

fn json_to_sql(value: &Value) -> Result<SqlValue, String> {
    Ok(match value {
        Value::Null => SqlValue::Null,
        Value::Bool(flag) => SqlValue::Integer(if *flag { 1 } else { 0 }),
        Value::Number(number) => match number.as_i64() {
            Some(i) => SqlValue::Integer(i),
            None => SqlValue::Real(number.as_f64().unwrap_or(0.0)),
        },
        Value::String(text) => SqlValue::Text(text.clone()),
        other => SqlValue::Text(other.to_string()),
    })
}

fn dump_table(conn: &Connection, table: &str, filter: &str) -> Result<Vec<Value>, String> {
    let sql = if filter.is_empty() {
        format!("SELECT * FROM {table}")
    } else {
        format!("SELECT * FROM {table} WHERE {filter}")
    };
    let mut stmt = conn.prepare(&sql).map_err(internal)?;
    let columns: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
    let mut rows = stmt.query([]).map_err(internal)?;
    let mut out = Vec::new();
    while let Some(row) = rows.next().map_err(internal)? {
        let mut object = Map::new();
        for (index, column) in columns.iter().enumerate() {
            object.insert(
                column.clone(),
                cell_to_json(row.get_ref(index).map_err(internal)?)?,
            );
        }
        out.push(Value::Object(object));
    }
    Ok(out)
}

fn restore_table(
    conn: &Connection,
    table: &str,
    filter: &str,
    rows: &[Value],
) -> Result<usize, String> {
    let delete = if filter.is_empty() {
        format!("DELETE FROM {table}")
    } else {
        format!("DELETE FROM {table} WHERE {filter}")
    };
    conn.execute(&delete, []).map_err(internal)?;
    let mut inserted = 0usize;
    for row in rows {
        let Some(object) = row.as_object() else {
            continue;
        };
        let columns: Vec<&String> = object.keys().collect();
        if columns.is_empty() {
            continue;
        }
        let names = columns
            .iter()
            .map(|column| format!("\"{column}\""))
            .collect::<Vec<_>>()
            .join(",");
        let placeholders = vec!["?"; columns.len()].join(",");
        let sql = format!("INSERT INTO {table}({names}) VALUES({placeholders})");
        let values: Vec<SqlValue> = columns
            .iter()
            .map(|column| json_to_sql(&object[*column]))
            .collect::<Result<_, _>>()?;
        let params: Vec<&dyn rusqlite::ToSql> = values
            .iter()
            .map(|value| value as &dyn rusqlite::ToSql)
            .collect();
        conn.execute(&sql, params.as_slice()).map_err(internal)?;
        inserted += 1;
    }
    Ok(inserted)
}

/// Capture the pre-import state for `run_id`. Called by the importer before it
/// mutates any Profilarr table.
pub fn backup_run(conn: &Connection, run_id: i64) -> Result<(), String> {
    ensure(conn)?;
    let mut tables = Map::new();
    for (table, filter) in BACKUP_TABLES {
        let rows = dump_table(conn, table, filter)?;
        tables.insert(table.to_string(), Value::Array(rows));
    }
    conn.execute(
        "INSERT INTO guide_import_backup(run_id,created,tables,rolled_back) VALUES(?,?,?,0) \
         ON CONFLICT(run_id) DO UPDATE SET created=excluded.created,tables=excluded.tables,rolled_back=0,rolled_back_at=NULL",
        rusqlite::params![run_id, now_epoch(), json!({"tables": Value::Object(tables)}).to_string()],
    )
    .map_err(internal)?;
    Ok(())
}

/// Import runs newest first with a `canRollback` flag for the latest applied
/// import that still has an unspent backup.
pub fn runs(conn: &Connection, limit: i64) -> Result<Vec<Value>, String> {
    crate::profilarr::ensure(conn)?;
    let limit = limit.clamp(1, 200);
    let latest: Option<i64> = conn
        .query_row(
            "SELECT id FROM guide_import_run WHERE database=? AND mode='apply' AND status='done' \
             AND id NOT IN (SELECT run_id FROM guide_import_backup WHERE rolled_back=1) \
             ORDER BY id DESC LIMIT 1",
            [DATABASE],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    let mut stmt = conn
        .prepare(
            "SELECT r.id,r.started,r.finished,r.status,r.mode,r.revision,r.previous_revision,r.counts,r.detail, \
                    COALESCE(b.rolled_back,0), b.run_id IS NOT NULL \
             FROM guide_import_run r LEFT JOIN guide_import_backup b ON b.run_id=r.id \
             WHERE r.database=? ORDER BY r.id DESC LIMIT ?",
        )
        .map_err(internal)?;
    let rows = stmt
        .query_map(rusqlite::params![DATABASE, limit], |row| {
            let id: i64 = row.get(0)?;
            let mode: String = row.get(4)?;
            let status: String = row.get(3)?;
            let rolled_back: i64 = row.get(9)?;
            let has_backup: i64 = row.get(10)?;
            Ok(json!({
                "id": id,
                "started": row.get::<_, f64>(1)?,
                "finished": row.get::<_, Option<f64>>(2)?,
                "status": status,
                "mode": mode,
                "revision": row.get::<_, String>(5)?,
                "previousRevision": row.get::<_, String>(6)?,
                "counts": serde_json::from_str::<Value>(&row.get::<_, String>(7)?).unwrap_or(json!({})),
                "detail": serde_json::from_str::<Value>(&row.get::<_, String>(8)?).unwrap_or(json!({})),
                "rolledBack": rolled_back != 0,
                "canRollback": has_backup != 0 && rolled_back == 0 && mode == "apply" && status == "done" && latest == Some(id)
            }))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?;
    Ok(rows)
}

/// Restore the pre-import state captured for `run_id`. Only the newest applied
/// import that has not already been rolled back can be reverted, so a rollback
/// never discards a newer upstream sync.
pub fn rollback_import(conn: &Connection, run_id: i64) -> Result<Value, String> {
    crate::profilarr::ensure(conn)?;
    let run: Option<(String, String, String)> = conn
        .query_row(
            "SELECT mode,status,revision FROM guide_import_run WHERE id=? AND database=?",
            rusqlite::params![run_id, DATABASE],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((mode, status, revision)) = run else {
        return Err("Import run not found.".to_string());
    };
    if mode != "apply" || status != "done" {
        return Err("Only a completed import can be rolled back.".to_string());
    }
    let backup: Option<(String, i64)> = conn
        .query_row(
            "SELECT tables,rolled_back FROM guide_import_backup WHERE run_id=?",
            [run_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((tables_text, rolled_back)) = backup else {
        return Err("This import has no rollback backup.".to_string());
    };
    if rolled_back != 0 {
        return Err("This import was already rolled back.".to_string());
    }
    let newer: Option<i64> = conn
        .query_row(
            "SELECT id FROM guide_import_run WHERE database=? AND mode='apply' AND status='done' AND id>? \
             AND id NOT IN (SELECT run_id FROM guide_import_backup WHERE rolled_back=1) \
             ORDER BY id DESC LIMIT 1",
            rusqlite::params![DATABASE, run_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    if let Some(newer_id) = newer {
        return Err(format!(
            "Roll back the newer import (run {newer_id}) before reverting this one."
        ));
    }
    let backup_value: Value = serde_json::from_str(&tables_text)
        .map_err(|error| format!("The rollback backup is damaged: {error}"))?;
    let Some(tables) = backup_value.get("tables").and_then(Value::as_object) else {
        return Err("The rollback backup is damaged: missing tables.".to_string());
    };
    let current_revision: String = conn
        .query_row(
            "SELECT revision FROM imported_database WHERE slug=?",
            [DATABASE],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?
        .unwrap_or_default();

    // `Db::write` already wraps callers in a transaction, so use a savepoint
    // that works both nested (server) and standalone (tests/direct callers).
    conn.execute_batch("SAVEPOINT soh_profilarr_rollback")
        .map_err(internal)?;
    let outcome = (|| -> Result<(Map<String, Value>, i64, i64), String> {
        for table in DELETE_ORDER {
            let filter = filter_for(table);
            let delete = if filter.is_empty() {
                format!("DELETE FROM {table}")
            } else {
                format!("DELETE FROM {table} WHERE {filter}")
            };
            conn.execute(&delete, []).map_err(internal)?;
        }
        let mut restored = Map::new();
        let mut total_rows = 0i64;
        for table in RESTORE_ORDER {
            let rows = tables
                .get(table)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let count = restore_table(conn, table, filter_for(table), &rows)?;
            total_rows += count as i64;
            restored.insert(table.to_string(), json!(count));
        }
        conn.execute(
            "UPDATE guide_import_backup SET rolled_back=1,rolled_back_at=? WHERE run_id=?",
            rusqlite::params![now_epoch(), run_id],
        )
        .map_err(internal)?;
        conn.execute(
            "INSERT INTO guide_import_run(database,started,finished,status,mode,revision,previous_revision,schema_version,counts,detail) \
             VALUES(?,?,?,'done','rollback',?,?,?,?,?)",
            rusqlite::params![
                DATABASE,
                now_epoch(),
                now_epoch(),
                current_revision,
                revision,
                crate::profilarr::SCHEMA_VERSION,
                json!({"restoredRows": total_rows, "tables": restored}).to_string(),
                json!({"rolledBackRunId": run_id, "revision": revision}).to_string()
            ],
        )
        .map_err(internal)?;
        let rollback_run_id = conn.last_insert_rowid();
        Ok((restored, total_rows, rollback_run_id))
    })();
    let (restored, total_rows, rollback_run_id) = match outcome {
        Ok(value) => {
            conn.execute_batch("RELEASE soh_profilarr_rollback")
                .map_err(internal)?;
            value
        }
        Err(error) => {
            let _ = conn.execute_batch(
                "ROLLBACK TO soh_profilarr_rollback; RELEASE soh_profilarr_rollback",
            );
            return Err(error);
        }
    };
    record_history(
        conn,
        "database",
        run_id,
        "TRaSH Guides",
        "rollback",
        "",
        &current_revision,
        &revision,
        Some(rollback_run_id),
        json!({"rolledBackRunId": run_id, "restoredRows": total_rows}),
    )?;
    Ok(json!({
        "ok": true,
        "runId": rollback_run_id,
        "rolledBackRunId": run_id,
        "revision": revision,
        "previousRevision": current_revision,
        "restored": restored,
        "message": format!("Import run {run_id} rolled back to revision {}", revision.chars().take(12).collect::<String>())
    }))
}

// ---------------------------------------------------------------------------
// Regex → custom format propagation
// ---------------------------------------------------------------------------

/// Apply a regex pattern change to every custom format condition linked to the
/// regex, then propagate the updated specifications into shared profiles.
/// Returns the number of formats updated.
pub fn propagate_regex_update(
    conn: &Connection,
    regex_id: i64,
    old_pattern: &str,
    new_pattern: &str,
) -> Result<usize, String> {
    if old_pattern == new_pattern {
        return Ok(0);
    }
    let rows: Vec<(i64, String, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT cf.id,cf.name,cf.application,cf.specifications \
                 FROM custom_format_condition c JOIN custom_format cf ON cf.id=c.format_id \
                 WHERE c.regex_id=? AND c.type IN ('release_title','release_group','edition')",
            )
            .map_err(internal)?;
        stmt.query_map([regex_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?
    };
    let mut updated = 0usize;
    for (format_id, name, application, text) in rows {
        let mut specs: Value = serde_json::from_str(&text).unwrap_or(json!([]));
        let mut changed = false;
        if let Some(items) = specs.as_array_mut() {
            for spec in items.iter_mut() {
                let pattern_type = matches!(
                    spec.get("implementation").and_then(Value::as_str),
                    Some(
                        "ReleaseTitleSpecification"
                            | "ReleaseGroupSpecification"
                            | "EditionSpecification"
                    )
                );
                if !pattern_type {
                    continue;
                }
                if let Some(fields) = spec.get_mut("fields").and_then(Value::as_object_mut) {
                    if fields.get("value").and_then(Value::as_str) == Some(old_pattern) {
                        fields.insert("value".into(), json!(new_pattern));
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            continue;
        }
        conn.execute(
            "UPDATE custom_format SET specifications=?,user_owned=1,updated=? WHERE id=?",
            rusqlite::params![specs.to_string(), now_epoch(), format_id],
        )
        .map_err(internal)?;
        crate::profilarr::sync_conditions(conn, format_id, &specs)?;
        crate::profilarr::propagate_format_update(conn, format_id, &name, &application, &specs)?;
        record_history(
            conn,
            "custom_format",
            format_id,
            &name,
            "regex-cascade",
            "specifications",
            old_pattern,
            new_pattern,
            None,
            json!({"regexId": regex_id}),
        )?;
        updated += 1;
    }
    Ok(updated)
}

// ---------------------------------------------------------------------------
// Diagnostics + repair
// ---------------------------------------------------------------------------

fn reachable_qualities(application: &str) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = ["Unknown", "DVD", "HDTV", "SDTV", "Raw-HD", "BR-DISK"]
        .into_iter()
        .map(str::to_string)
        .collect();
    for resolution in [480, 576, 720, 1080, 2160] {
        for source in ["Bluray", "WEBDL", "WEBRip"] {
            names.insert(format!("{source}-{resolution}p"));
        }
        if application == "sonarr" {
            names.insert(format!("Bluray-{resolution}p Remux"));
        } else {
            names.insert(format!("Remux-{resolution}p"));
        }
    }
    names
}

fn tier_names(tier: &Value) -> Vec<String> {
    match tier.get("items").and_then(Value::as_array) {
        Some(items) if !items.is_empty() => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect(),
        _ => tier
            .get("name")
            .and_then(Value::as_str)
            .map(|name| vec![name.to_string()])
            .unwrap_or_default(),
    }
}

fn push_limited(items: &mut Vec<Value>, value: Value) {
    if items.len() < 25 {
        items.push(value);
    }
}

fn check(id: &str, label: &str, status: &str, count: i64, message: String, items: Vec<Value>) -> Value {
    json!({
        "id": id,
        "label": label,
        "status": status,
        "count": count,
        "message": message,
        "items": items
    })
}

/// Validate the imported Profilarr data and its mapping into the native
/// evaluator. Pure read; repairs are explicit via `repair`.
pub fn diagnostics(conn: &Connection) -> Result<Value, String> {
    crate::profilarr::ensure(conn)?;
    let mut checks: Vec<Value> = Vec::new();
    let has_database: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM imported_database WHERE slug=?)",
            [DATABASE],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let (revision, last_sync, snapshot_date): (String, f64, String) = conn
        .query_row(
            "SELECT revision,last_sync_at,snapshot_date FROM imported_database WHERE slug=?",
            [DATABASE],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(internal)?
        .unwrap_or_default();

    checks.push(check(
        "repository",
        "Guide database imported",
        if has_database { "ok" } else { "warn" },
        if has_database { 1 } else { 0 },
        if has_database {
            format!(
                "Revision {} · snapshot {} · synced {}",
                revision.chars().take(12).collect::<String>(),
                snapshot_date,
                last_sync as i64
            )
        } else {
            "No guide database has been imported yet.".to_string()
        },
        vec![],
    ));

    // --- regex validity ---
    let mut invalid_regexes: Vec<Value> = Vec::new();
    let mut invalid_count = 0i64;
    {
        let mut stmt = conn
            .prepare("SELECT id,name,pattern FROM regular_expression ORDER BY id")
            .map_err(internal)?;
        let mut rows = stmt.query([]).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            let id: i64 = row.get(0).map_err(internal)?;
            let name: String = row.get(1).map_err(internal)?;
            let pattern: String = row.get(2).map_err(internal)?;
            if let Err(error) = crate::custom_formats::validate_pattern(&pattern) {
                invalid_count += 1;
                push_limited(
                    &mut invalid_regexes,
                    json!({"id": id, "name": name, "error": error}),
                );
            }
        }
    }
    checks.push(check(
        "regexes",
        "Regular expressions compile",
        if invalid_count == 0 { "ok" } else { "error" },
        invalid_count,
        if invalid_count == 0 {
            "Every stored expression compiles in the evaluator.".to_string()
        } else {
            format!("{invalid_count} expression(s) fail to compile.")
        },
        invalid_regexes,
    ));

    // --- custom format conditions ---
    let mut condition_issues: Vec<Value> = Vec::new();
    let zero_conditions: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM custom_format cf WHERE NOT EXISTS (SELECT 1 FROM custom_format_condition c WHERE c.format_id=cf.id)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let unsupported: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM custom_format_condition WHERE type NOT IN ('release_title','release_group','edition','source','resolution','quality_modifier','indexer_flag','release_type','size','language','year')",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let unlinked_patterns: Vec<(i64, String, String)> = {
        let mut stmt = conn
            .prepare(
                "SELECT cf.id,cf.name,c.name FROM custom_format_condition c JOIN custom_format cf ON cf.id=c.format_id \
                 WHERE c.type IN ('release_title','release_group','edition') AND c.regex_id IS NULL ORDER BY cf.id LIMIT 25",
            )
            .map_err(internal)?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    let unlinked_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM custom_format_condition WHERE type IN ('release_title','release_group','edition') AND regex_id IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let orphan_links: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM custom_format_condition c WHERE c.regex_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM regular_expression r WHERE r.id=c.regex_id)",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    for (id, format, condition) in &unlinked_patterns {
        push_limited(
            &mut condition_issues,
            json!({"formatId": id, "format": format, "condition": condition, "issue": "pattern condition has no linked regex"}),
        );
    }
    let condition_error = unsupported > 0 || orphan_links > 0;
    checks.push(check(
        "conditions",
        "Custom format conditions",
        if condition_error {
            "error"
        } else if zero_conditions > 0 || unlinked_count > 0 {
            "warn"
        } else {
            "ok"
        },
        zero_conditions + unsupported + unlinked_count + orphan_links,
        format!(
            "{zero_conditions} format(s) with no conditions · {unsupported} unsupported type(s) · {unlinked_count} unlinked pattern condition(s) · {orphan_links} broken regex link(s)"
        ),
        condition_issues,
    ));

    // --- profile integrity ---
    let mut profile_issues: Vec<Value> = Vec::new();
    let mut profile_errors = 0i64;
    let mut profile_warnings = 0i64;
    let mut stale_profiles = 0i64;
    let cf_names: BTreeMap<String, BTreeSet<String>> = {
        let mut stmt = conn
            .prepare("SELECT application,name FROM custom_format")
            .map_err(internal)?;
        let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let rows = stmt
            .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        for (application, name) in rows {
            map.entry(application).or_default().insert(name.to_lowercase());
        }
        map
    };
    {
        let mut stmt = conn
            .prepare("SELECT id,name,application,definition,stale,upgrade_allowed,quality_profile_id FROM guide_profile ORDER BY id")
            .map_err(internal)?;
        let mut rows = stmt.query([]).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            let id: i64 = row.get(0).map_err(internal)?;
            let name: String = row.get(1).map_err(internal)?;
            let application: String = row.get(2).map_err(internal)?;
            let text: String = row.get(3).map_err(internal)?;
            let stale: i64 = row.get(4).map_err(internal)?;
            let upgrade_allowed: i64 = row.get(5).map_err(internal)?;
            let quality_id: Option<i64> = row.get(6).map_err(internal)?;
            if stale != 0 {
                stale_profiles += 1;
            }
            let definition: Value = serde_json::from_str(&text).unwrap_or(json!({}));
            let tiers = definition
                .pointer("/profile/items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let allowed: Vec<String> = tiers
                .iter()
                .filter(|tier| tier.get("allowed").and_then(Value::as_bool) == Some(true))
                .filter_map(|tier| tier.get("name").and_then(Value::as_str).map(str::to_string))
                .collect();
            let mut issues: Vec<String> = Vec::new();
            if allowed.is_empty() {
                issues.push("no allowed quality tier".into());
            }
            let cutoff = definition
                .pointer("/profile/cutoff")
                .and_then(Value::as_str)
                .unwrap_or("");
            if !cutoff.is_empty() && !allowed.iter().any(|name| name == cutoff) {
                issues.push(format!("cutoff quality '{cutoff}' is not an allowed tier"));
            }
            let formats = definition
                .get("formats")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for format in &formats {
                let fmt_name = format.get("name").and_then(Value::as_str).unwrap_or("");
                if fmt_name.is_empty() {
                    issues.push("scored format has no name".into());
                } else if !cf_names
                    .get(&application)
                    .is_some_and(|names| names.contains(&fmt_name.to_lowercase()))
                {
                    issues.push(format!("scored format '{fmt_name}' is not in the database"));
                }
                let specs = format
                    .get("specifications")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                if specs == 0 {
                    issues.push(format!("scored format '{fmt_name}' has no conditions"));
                }
            }
            if definition.get("videoPolicy").is_none() && upgrade_allowed != 0 {
                issues.push("upgrade policy missing from definition (upgrades would be disabled)".into());
            }
            if quality_id.is_none() {
                issues.push("not linked to a quality profile".into());
            } else if let Some(qid) = quality_id {
                let exists: bool = conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM quality_profile WHERE id=?)",
                        [qid],
                        |row| row.get(0),
                    )
                    .unwrap_or(false);
                if !exists {
                    issues.push(format!("quality profile {qid} is missing"));
                }
            }
            if !issues.is_empty() {
                let hard = issues.iter().any(|issue| {
                    issue.contains("no allowed")
                        || issue.contains("not an allowed tier")
                        || issue.contains("is missing")
                        || issue.contains("not in the database")
                });
                if hard {
                    profile_errors += 1;
                } else {
                    profile_warnings += 1;
                }
                push_limited(
                    &mut profile_issues,
                    json!({"id": id, "name": name, "application": application, "issues": issues}),
                );
            }
        }
    }
    let profile_items_total = profile_issues.len();
    checks.push(check(
        "profiles",
        "Quality profiles are evaluable",
        if profile_errors > 0 {
            "error"
        } else if profile_warnings > 0 || stale_profiles > 0 {
            "warn"
        } else {
            "ok"
        },
        profile_errors + profile_warnings + stale_profiles,
        format!(
            "{profile_errors} profile error(s) · {profile_warnings} warning(s) · {stale_profiles} stale (missing upstream)"
        ),
        if profile_items_total > 0 {
            profile_issues
        } else if stale_profiles > 0 {
            Vec::new()
        } else {
            Vec::new()
        },
    ));

    // --- quality definitions ---
    let mut definition_issues: Vec<Value> = Vec::new();
    let mut definition_errors = 0i64;
    {
        let mut stmt = conn
            .prepare("SELECT quality,minimum,preferred,maximum FROM quality_definition ORDER BY quality")
            .map_err(internal)?;
        let mut rows = stmt.query([]).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            let quality: String = row.get(0).map_err(internal)?;
            let minimum: f64 = row.get(1).map_err(internal)?;
            let preferred: f64 = row.get(2).map_err(internal)?;
            let maximum: f64 = row.get(3).map_err(internal)?;
            let mut issues: Vec<String> = Vec::new();
            if maximum > 0.0 && maximum < minimum {
                issues.push(format!("maximum {maximum} is below minimum {minimum}"));
            }
            if preferred < minimum {
                issues.push(format!("preferred {preferred} is below minimum {minimum}"));
            }
            if maximum > 0.0 && preferred > maximum {
                issues.push(format!("preferred {preferred} is above maximum {maximum}"));
            }
            if !issues.is_empty() {
                definition_errors += 1;
                push_limited(
                    &mut definition_issues,
                    json!({"quality": quality, "issues": issues}),
                );
            }
        }
    }
    checks.push(check(
        "qualityDefinitions",
        "Quality size definitions",
        if definition_errors > 0 { "error" } else { "ok" },
        definition_errors,
        if definition_errors == 0 {
            "All editable size limits satisfy minimum ≤ preferred ≤ maximum.".to_string()
        } else {
            format!("{definition_errors} quality definition(s) have inconsistent bounds.")
        },
        definition_issues,
    ));

    // --- mapping coverage ---
    let mapping = mappings(conn)?;
    let mapping_missing = mapping
        .pointer("/coverage/missingLinks")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let unmapped = mapping
        .pointer("/qualityMapping/unmappedCount")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    checks.push(check(
        "mapping",
        "Guide → native mapping",
        if mapping_missing > 0 { "warn" } else if unmapped > 0 { "warn" } else { "ok" },
        mapping_missing + unmapped,
        format!(
            "{mapping_missing} guide entit(ies) without an external-id link · {unmapped} profile quality tier name(s) not reachable by the release parser"
        ),
        mapping
            .pointer("/qualityMapping/unmapped")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    ));

    // --- pending conflicts / strategy ---
    let pending: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM guide_pending_change WHERE status='pending'",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);
    let strategy = conflict_strategy(conn)?;
    let schedule = schedule(conn)?;
    checks.push(check(
        "conflicts",
        "Upstream conflict handling",
        "ok",
        pending,
        format!(
            "{pending} pending upstream change(s) · conflict strategy '{strategy}' · scheduled sync {}",
            if schedule["enabled"] == json!(true) {
                format!("every {}h", schedule["intervalHours"])
            } else {
                "off".to_string()
            }
        ),
        vec![],
    ));

    let error_count = checks
        .iter()
        .filter(|c| c["status"] == "error")
        .count();
    let warning_count = checks
        .iter()
        .filter(|c| c["status"] == "warn")
        .count();
    Ok(json!({
        "ok": error_count == 0,
        "generatedAt": now_epoch(),
        "revision": revision,
        "conflictStrategy": strategy,
        "schedule": schedule,
        "errorCount": error_count,
        "warningCount": warning_count,
        "checks": checks
    }))
}

/// Repair derived state in place: relink typed conditions to their regex rows,
/// sync condition rows from the stored specifications and add a default video
/// policy to guide-backed definitions that lack one (so upgrades work).
pub fn repair(conn: &Connection) -> Result<Value, String> {
    crate::profilarr::ensure(conn)?;
    let formats: Vec<(i64, String)> = {
        let mut stmt = conn
            .prepare("SELECT id,specifications FROM custom_format ORDER BY id")
            .map_err(internal)?;
        stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    let mut synced = 0i64;
    for (id, text) in &formats {
        let specs: Value = serde_json::from_str(text).unwrap_or(json!([]));
        crate::profilarr::sync_conditions(conn, *id, &specs)?;
        synced += 1;
    }
    let mut healed = 0i64;
    {
        let rows: Vec<(i64, String, Option<i64>, i64)> = {
            let mut stmt = conn
                .prepare("SELECT id,definition,quality_profile_id,upgrade_allowed FROM guide_profile")
                .map_err(internal)?;
            stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
                .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                .map_err(internal)?
        };
        for (id, text, quality_id, upgrade_allowed) in rows {
            let mut definition: Value = serde_json::from_str(&text).unwrap_or(json!({}));
            if definition.get("videoPolicy").is_some() {
                continue;
            }
            let Some(object) = definition.as_object_mut() else {
                continue;
            };
            let upgrades = upgrade_allowed != 0
                || object
                    .get("profile")
                    .and_then(|profile| profile.get("upgradeAllowed"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            object.insert(
                "videoPolicy".into(),
                json!({"sizes": [], "upgrades": upgrades, "seasonPacks": false, "corrections": "ignore"}),
            );
            conn.execute(
                "UPDATE guide_profile SET definition=?,updated=? WHERE id=?",
                rusqlite::params![definition.to_string(), now_epoch(), id],
            )
            .map_err(internal)?;
            if let Some(qid) = quality_id {
                let stored: Option<String> = conn
                    .query_row(
                        "SELECT definition FROM quality_profile WHERE id=?",
                        [qid],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(internal)?;
                if let Some(stored) = stored {
                    let mut merged: Value = serde_json::from_str(&stored).unwrap_or(json!({}));
                    if let Some(obj) = merged.as_object_mut() {
                        obj.insert("videoPolicy".into(), definition["videoPolicy"].clone());
                        conn.execute(
                            "UPDATE quality_profile SET definition=? WHERE id=?",
                            rusqlite::params![merged.to_string(), qid],
                        )
                        .map_err(internal)?;
                    }
                }
            }
            healed += 1;
        }
    }
    Ok(json!({
        "ok": true,
        "conditionsSynced": synced,
        "definitionsHealed": healed,
        "message": format!("Relinked {synced} custom formats and restored upgrade policy on {healed} profiles.")
    }))
}

// ---------------------------------------------------------------------------
// Mapping report
// ---------------------------------------------------------------------------

pub fn mappings(conn: &Connection) -> Result<Value, String> {
    crate::profilarr::ensure(conn)?;
    let mut link_rows: Vec<Value> = Vec::new();
    let mut missing_links = 0i64;
    {
        let mut stmt = conn
            .prepare(
                "SELECT entity_type,COUNT(*),SUM(CASE WHEN external_id='' THEN 1 ELSE 0 END) FROM imported_entity_link GROUP BY entity_type ORDER BY entity_type",
            )
            .map_err(internal)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                ))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?;
        for (entity_type, count, empty_external) in rows {
            // Check the target still exists.
            let (table, column) = match entity_type.as_str() {
                "custom_format" => ("custom_format", "id"),
                "profile" => ("guide_profile", "id"),
                "quality_profile" => ("quality_profile", "id"),
                _ => ("", ""),
            };
            let orphans = if table.is_empty() {
                0
            } else {
                conn.query_row(
                    &format!(
                        "SELECT COUNT(*) FROM imported_entity_link l WHERE l.entity_type=? AND NOT EXISTS (SELECT 1 FROM {table} t WHERE t.{column}=l.local_id)"
                    ),
                    [&entity_type],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap_or(0)
            };
            link_rows.push(json!({
                "entityType": entity_type,
                "count": count,
                "emptyExternalId": empty_external,
                "missingTarget": orphans
            }));
        }
    }
    let cf_without_link: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM custom_format WHERE database=? AND external_id<>'' \
                 AND NOT EXISTS (SELECT 1 FROM imported_entity_link l WHERE l.entity_type='custom_format' AND l.local_id=custom_format.id) LIMIT 25",
            )
            .map_err(internal)?;
        stmt.query_map([DATABASE], |row| row.get(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    let profiles_without_link: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM guide_profile WHERE database=? AND external_id<>'' \
                 AND NOT EXISTS (SELECT 1 FROM imported_entity_link l WHERE l.entity_type='profile' AND l.local_id=guide_profile.id) LIMIT 25",
            )
            .map_err(internal)?;
        stmt.query_map([DATABASE], |row| row.get(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    missing_links += cf_without_link.len() as i64 + profiles_without_link.len() as i64;

    // Quality tier names used by guide profiles vs names the release parser can emit.
    let mut used: BTreeMap<String, BTreeMap<String, i64>> = BTreeMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT application,definition FROM guide_profile")
            .map_err(internal)?;
        let mut rows = stmt.query([]).map_err(internal)?;
        while let Some(row) = rows.next().map_err(internal)? {
            let application: String = row.get(0).map_err(internal)?;
            let text: String = row.get(1).map_err(internal)?;
            let definition: Value = serde_json::from_str(&text).unwrap_or(json!({}));
            if let Some(tiers) = definition.pointer("/profile/items").and_then(Value::as_array) {
                for tier in tiers {
                    for name in tier_names(tier) {
                        *used
                            .entry(application.clone())
                            .or_default()
                            .entry(name)
                            .or_insert(0) += 1;
                    }
                }
            }
        }
    }
    let local_definitions: BTreeSet<String> = {
        let mut stmt = conn
            .prepare("SELECT quality FROM quality_definition")
            .map_err(internal)?;
        stmt.query_map([], |row| row.get(0))
            .and_then(|rows| rows.collect::<Result<BTreeSet<_>, _>>())
            .map_err(internal)?
    };
    let mut quality_map: Map<String, Value> = Map::new();
    let mut unmapped: Vec<Value> = Vec::new();
    for application in ["radarr", "sonarr"] {
        let reachable = reachable_qualities(application);
        let mut mapped: Vec<Value> = Vec::new();
        if let Some(names) = used.get(application) {
            for (name, count) in names {
                let reachable_flag = reachable.contains(name);
                if !reachable_flag {
                    push_limited(
                        &mut unmapped,
                        json!({"application": application, "quality": name, "usedByProfiles": count}),
                    );
                }
                mapped.push(json!({
                    "quality": name,
                    "reachable": reachable_flag,
                    "localDefinition": local_definitions.contains(name),
                    "usedByProfiles": count
                }));
            }
        }
        quality_map.insert(application.to_string(), json!(mapped));
    }
    let unmapped_count = unmapped.len() as i64;

    // Guide size rows that have not reached the editable local table.
    let missing_local_sizes: Vec<String> = {
        let mut stmt = conn
            .prepare(
                "SELECT DISTINCT g.quality FROM guide_quality_definition g \
                 WHERE g.application='radarr' AND g.set_key='movie' \
                 AND NOT EXISTS (SELECT 1 FROM quality_definition q WHERE q.quality=g.quality COLLATE NOCASE) LIMIT 25",
            )
            .map_err(internal)?;
        stmt.query_map([], |row| row.get(0))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(internal)?
    };
    let guide_size_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM guide_quality_definition", [], |row| row.get(0))
        .unwrap_or(0);
    let local_size_rows: i64 = conn
        .query_row("SELECT COUNT(*) FROM quality_definition", [], |row| row.get(0))
        .unwrap_or(0);

    Ok(json!({
        "entityLinks": link_rows,
        "missingLinks": {
            "customFormats": cf_without_link,
            "profiles": profiles_without_link
        },
        "coverage": {
            "missingLinks": missing_links
        },
        "qualityMapping": {
            "radarr": quality_map.get("radarr").cloned().unwrap_or(json!([])),
            "sonarr": quality_map.get("sonarr").cloned().unwrap_or(json!([])),
            "unmapped": unmapped,
            "unmappedCount": unmapped_count
        },
        "qualityDefinitions": {
            "guideRows": guide_size_rows,
            "localRows": local_size_rows,
            "missingLocal": missing_local_sizes
        }
    }))
}

// ---------------------------------------------------------------------------
// Summary (attached to /status)
// ---------------------------------------------------------------------------

pub fn summary(conn: &Connection) -> Result<Value, String> {
    crate::profilarr::ensure(conn)?;
    let history_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM guide_entity_history", [], |row| row.get(0))
        .unwrap_or(0);
    let repositories: Vec<Value> = {
        let mut stmt = conn
            .prepare(
                "SELECT slug,name,source_url,branch,schema_version,revision,license,snapshot_date,last_sync_at,counts FROM imported_database ORDER BY slug",
            )
            .map_err(internal)?;
        stmt.query_map([], |row| {
            Ok(json!({
                "slug": row.get::<_, String>(0)?,
                "name": row.get::<_, String>(1)?,
                "sourceUrl": row.get::<_, String>(2)?,
                "branch": row.get::<_, String>(3)?,
                "schemaVersion": row.get::<_, String>(4)?,
                "revision": row.get::<_, String>(5)?,
                "license": row.get::<_, String>(6)?,
                "snapshotDate": row.get::<_, String>(7)?,
                "lastSyncAt": row.get::<_, f64>(8)?,
                "counts": serde_json::from_str::<Value>(&row.get::<_, String>(9)?).unwrap_or(json!({})),
                "active": true,
                "source": "bundled snapshot"
            }))
        })
        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
        .map_err(internal)?
    };
    let last_run = runs(conn, 1)?.into_iter().next();
    Ok(json!({
        "conflictStrategy": conflict_strategy(conn)?,
        "schedule": schedule_value(conn)?,
        "repositories": repositories,
        "historyCount": history_count,
        "rollbackAvailable": last_run.as_ref().is_some_and(|run| run["canRollback"] == json!(true))
    }))
}

// ---------------------------------------------------------------------------
// Readable preview/diff for pending upstream changes
// ---------------------------------------------------------------------------

fn format_scores(definition: &Value) -> BTreeMap<String, i64> {
    definition
        .get("formats")
        .and_then(Value::as_array)
        .map(|formats| {
            formats
                .iter()
                .filter_map(|format| {
                    let name = format.get("name").and_then(Value::as_str)?;
                    Some((
                        name.to_string(),
                        format.get("score").and_then(Value::as_i64).unwrap_or(0),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Describe an old→new value pair from `guide_pending_change` in a stable,
/// human-readable diff shape used by the pending-changes UI.
pub fn describe_change(entity_type: &str, field: &str, old_value: &str, new_value: &str) -> Value {
    match entity_type {
        "regular_expression" => json!({
            "kind": "regular_expression",
            "summary": "Pattern changed",
            "old": old_value,
            "new": new_value
        }),
        "quality_definition" => {
            let old: Value = serde_json::from_str(old_value).unwrap_or(json!({}));
            let new: Value = serde_json::from_str(new_value).unwrap_or(json!({}));
            let fields: Vec<Value> = ["minimum", "preferred", "maximum"]
                .into_iter()
                .filter(|key| old.get(*key) != new.get(*key))
                .map(|key| json!({"field": key, "old": old.get(key).cloned().unwrap_or(Value::Null), "new": new.get(key).cloned().unwrap_or(Value::Null)}))
                .collect();
            json!({
                "kind": "quality_definition",
                "summary": "Size limits changed",
                "fields": fields
            })
        }
        "custom_format" => {
            let old: Value = serde_json::from_str(old_value).unwrap_or(json!({}));
            let new: Value = serde_json::from_str(new_value).unwrap_or(json!([]));
            let conditions = |value: &Value| -> Vec<Value> {
                value
                    .as_array()
                    .map(|rows| {
                        rows.iter()
                            .map(|spec| {
                                json!({
                                    "name": spec.get("name").cloned().unwrap_or(Value::Null),
                                    "implementation": spec.get("implementation").cloned().unwrap_or(Value::Null),
                                    "negate": spec.get("negate").cloned().unwrap_or(Value::Null),
                                    "required": spec.get("required").cloned().unwrap_or(Value::Null),
                                    "fields": spec.get("fields").cloned().unwrap_or(json!({}))
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let old_conditions = conditions(&old);
            let new_conditions = conditions(&new);
            let key = |condition: &Value| {
                format!(
                    "{}|{}|{}|{}",
                    condition["name"].as_str().unwrap_or(""),
                    condition["implementation"].as_str().unwrap_or(""),
                    condition["negate"],
                    condition["fields"]
                )
            };
            let old_keys: BTreeSet<String> = old_conditions.iter().map(key).collect();
            let new_keys: BTreeSet<String> = new_conditions.iter().map(key).collect();
            let added: Vec<Value> = new_conditions
                .iter()
                .filter(|condition| !old_keys.contains(&key(condition)))
                .cloned()
                .collect();
            let removed: Vec<Value> = old_conditions
                .iter()
                .filter(|condition| !new_keys.contains(&key(condition)))
                .cloned()
                .collect();
            let changed = added.len() + removed.len();
            json!({
                "kind": "custom_format",
                "summary": format!("{changed} condition change(s)"),
                "oldCount": old_conditions.len(),
                "newCount": new_conditions.len(),
                "addedConditions": added.into_iter().take(15).collect::<Vec<_>>(),
                "removedConditions": removed.into_iter().take(15).collect::<Vec<_>>()
            })
        }
        "profile" => {
            let old: Value = serde_json::from_str(old_value).unwrap_or(json!({}));
            let new: Value = serde_json::from_str(new_value).unwrap_or(json!({}));
            let mut fields: Vec<Value> = Vec::new();
            for key in [
                "cutoff",
                "minFormatScore",
                "cutoffFormatScore",
                "minUpgradeFormatScore",
                "upgradeAllowed",
                "language",
            ] {
                let old_v = old.pointer(&format!("/profile/{key}")).cloned().unwrap_or(Value::Null);
                let new_v = new.pointer(&format!("/profile/{key}")).cloned().unwrap_or(Value::Null);
                if old_v != new_v {
                    fields.push(json!({"field": key, "old": old_v, "new": new_v}));
                }
            }
            let old_scores = format_scores(&old);
            let new_scores = format_scores(&new);
            let mut added_formats = Vec::new();
            let mut removed_formats = Vec::new();
            let mut changed_scores = Vec::new();
            for (name, score) in &new_scores {
                match old_scores.get(name) {
                    None => added_formats.push(json!({"name": name, "score": score})),
                    Some(old_score) if old_score != score => {
                        changed_scores.push(json!({"name": name, "old": old_score, "new": score}))
                    }
                    _ => {}
                }
            }
            for (name, score) in &old_scores {
                if !new_scores.contains_key(name) {
                    removed_formats.push(json!({"name": name, "score": score}));
                }
            }
            let tiers = |definition: &Value| -> Vec<(String, bool)> {
                definition
                    .pointer("/profile/items")
                    .and_then(Value::as_array)
                    .map(|tiers| {
                        tiers
                            .iter()
                            .filter_map(|tier| {
                                Some((
                                    tier.get("name").and_then(Value::as_str)?.to_string(),
                                    tier.get("allowed").and_then(Value::as_bool).unwrap_or(false),
                                ))
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let old_tiers = tiers(&old);
            let new_tiers = tiers(&new);
            let mut tier_changes = Vec::new();
            for (name, allowed) in &new_tiers {
                match old_tiers.iter().find(|(old_name, _)| old_name == name) {
                    None => tier_changes.push(json!({"name": name, "change": "added", "allowed": allowed})),
                    Some((_, old_allowed)) if old_allowed != allowed => {
                        tier_changes.push(json!({"name": name, "change": "allowed", "old": old_allowed, "new": allowed}))
                    }
                    _ => {}
                }
            }
            for (name, _) in &old_tiers {
                if !new_tiers.iter().any(|(new_name, _)| new_name == name) {
                    tier_changes.push(json!({"name": name, "change": "removed"}));
                }
            }
            let old_order: Vec<String> = old_tiers.iter().map(|(name, _)| name.clone()).collect();
            let new_order: Vec<String> = new_tiers.iter().map(|(name, _)| name.clone()).collect();
            if old_order != new_order && tier_changes.is_empty() {
                tier_changes.push(json!({"name": "(order)", "change": "reordered", "old": old_order, "new": new_order}));
            }
            let summary = format!(
                "{} field(s), {} score(s) changed, {} format(s) added, {} removed",
                fields.len(),
                changed_scores.len(),
                added_formats.len(),
                removed_formats.len()
            );
            let _ = field;
            json!({
                "kind": "profile",
                "summary": summary,
                "fields": fields,
                "addedFormats": added_formats,
                "removedFormats": removed_formats,
                "changedScores": changed_scores,
                "tierChanges": tier_changes
            })
        }
        other => json!({
            "kind": other,
            "summary": "Value changed",
            "old": old_value,
            "new": new_value
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profilarr::{self, Snapshot};

    fn memory() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        crate::custom_formats::ensure_store(&conn).unwrap();
        conn.execute_batch(
            "CREATE TABLE quality_definition(quality TEXT PRIMARY KEY COLLATE NOCASE, minimum REAL NOT NULL, preferred REAL NOT NULL, maximum REAL NOT NULL, updated REAL NOT NULL);
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,source_key TEXT NOT NULL UNIQUE,name TEXT NOT NULL,description TEXT NOT NULL,media_types TEXT NOT NULL,definition TEXT NOT NULL);
             CREATE TABLE profile_default(kind TEXT PRIMARY KEY,profile_id INTEGER NOT NULL);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,name TEXT NOT NULL,path TEXT NOT NULL UNIQUE,kind TEXT NOT NULL,profile_id INTEGER,routing_tags TEXT NOT NULL DEFAULT '[]');",
        )
        .unwrap();
        profilarr::ensure(&conn).unwrap();
        conn
    }

    fn snapshot(score: i64, pattern: &str, profile_flags: Value) -> Snapshot {
        Snapshot::from_value(&json!({
            "license": "MIT",
            "revision": "a".repeat(40),
            "retrieved": "2026-12-24",
            "source": profilarr::SOURCE_URL,
            "files": {
                "docs/json/radarr/cf/hdr.json": {
                    "trash_id": "11111111111111111111111111111111",
                    "name": "HDR",
                    "includeCustomFormatWhenRenaming": false,
                    "trash_scores": {"default": score},
                    "specifications": [{
                        "name": "HDR",
                        "implementation": "ReleaseTitleSpecification",
                        "negate": false,
                        "required": true,
                        "fields": {"value": pattern}
                    }]
                },
                "docs/json/radarr/quality-profiles/hd.json": {
                    "trash_id": "22222222222222222222222222222222",
                    "name": "HD Test",
                    "trash_description": "<p>Test profile</p>",
                    "upgradeAllowed": true,
                    "minFormatScore": profile_flags["minFormatScore"].as_i64().unwrap_or(0),
                    "cutoffFormatScore": profile_flags["cutoffFormatScore"].as_i64().unwrap_or(100),
                    "minUpgradeFormatScore": profile_flags["minUpgradeFormatScore"].as_i64().unwrap_or(10),
                    "cutoff": "Bluray-1080p",
                    "trash_score_set": "default",
                    "items": [
                        {"name": "Bluray-1080p", "allowed": true},
                        {"name": "WEBDL-1080p", "allowed": true}
                    ],
                    "formatItems": {"HDR": "11111111111111111111111111111111"}
                },
                "docs/json/radarr/quality-size/movie.json": {
                    "trash_id": "33333333333333333333333333333333",
                    "type": "movie",
                    "qualities": [{"quality": "Bluray-1080p", "min": 50.8, "preferred": 1999, "max": 2000}]
                }
            }
        }))
        .unwrap()
    }

    #[test]
    fn rollback_restores_the_previous_import_state() {
        let conn = memory();
        profilarr::import(&conn, &snapshot(100, r"\bHDR\b", json!({})), true).unwrap();
        let first_profile: String = conn
            .query_row("SELECT definition FROM quality_profile WHERE source_key LIKE 'profilarr:%'", [], |r| r.get(0))
            .unwrap();
        // Second import changes the score and the pattern.
        profilarr::import(&conn, &snapshot(250, r"\bDV\b", json!({})), true).unwrap();
        let updated_profile: String = conn
            .query_row("SELECT definition FROM quality_profile WHERE source_key LIKE 'profilarr:%'", [], |r| r.get(0))
            .unwrap();
        assert_ne!(first_profile, updated_profile);
        let forms: i64 = conn
            .query_row("SELECT COUNT(*) FROM custom_format", [], |r| r.get(0))
            .unwrap();
        assert_eq!(forms, 1, "second import must update, not duplicate");
        let first_runs = runs(&conn, 10).unwrap();
        let second_run = first_runs.iter().find(|run| run["canRollback"] == json!(true)).unwrap();
        assert_eq!(second_run["id"], 2);
        let rollback = rollback_import(&conn, 2).unwrap();
        assert_eq!(rollback["rolledBackRunId"], 2);
        let restored: String = conn
            .query_row("SELECT definition FROM quality_profile WHERE source_key LIKE 'profilarr:%'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(restored, first_profile);
        let regex: String = conn
            .query_row("SELECT pattern FROM regular_expression LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(regex.contains("HDR"));
        // The same run cannot be rolled back twice; the older backup is now available.
        assert!(rollback_import(&conn, 2).is_err());
        let next_runs = runs(&conn, 10).unwrap();
        assert!(next_runs.iter().any(|run| run["id"] == 1 && run["canRollback"] == json!(true)));
        // Rollback is itself in the run history and entity history.
        assert!(next_runs.iter().any(|run| run["mode"] == "rollback"));
        let events = history(&conn, 10, None).unwrap();
        assert!(events.iter().any(|event| event["action"] == "rollback"));
    }

    #[test]
    fn conflict_strategies_align_override_and_ask() {
        let conn = memory();
        profilarr::import(&conn, &snapshot(100, r"\bHDR\b", json!({})), true).unwrap();
        let guide_id: i64 = conn
            .query_row("SELECT id FROM guide_profile", [], |r| r.get(0))
            .unwrap();
        profilarr::update_profile(
            &conn,
            guide_id,
            &json!({"name": "My HD Test", "minFormatScore": 75}),
        )
        .unwrap();

        // ask (default): keeps local edit and records a proposal.
        let mut changed = snapshot(125, r"\bHDR\b", json!({}));
        changed.revision = "b".repeat(40);
        let preview = profilarr::import(&conn, &changed, true).unwrap();
        assert_eq!(preview["counts"]["profiles"]["proposed"], 1);
        assert_eq!(profilarr::list_changes(&conn, Some("pending")).unwrap().len(), 1);
        assert_eq!(profilarr::get_profile(&conn, guide_id).unwrap()["minFormatScore"], 75);

        // dismiss and test override: local wins, nothing pending.
        let pending = profilarr::list_changes(&conn, Some("pending")).unwrap();
        profilarr::decide_change(&conn, pending[0]["id"].as_i64().unwrap(), "dismiss").unwrap();
        save_settings(&conn, &json!({"conflictStrategy": "override"})).unwrap();
        let mut next = changed.clone();
        next.revision = "c".repeat(40);
        let result = profilarr::import(&conn, &next, true).unwrap();
        assert_eq!(result["counts"]["profiles"]["kept"], 1);
        assert_eq!(profilarr::list_changes(&conn, Some("pending")).unwrap().len(), 0);
        assert_eq!(profilarr::get_profile(&conn, guide_id).unwrap()["minFormatScore"], 75);

        // align: upstream always wins, local edit is replaced and the pending list stays empty.
        save_settings(&conn, &json!({"conflictStrategy": "align"})).unwrap();
        let mut aligned = changed.clone();
        aligned.revision = "d".repeat(40);
        aligned.files.get_mut("docs/json/radarr/quality-profiles/hd.json").unwrap()["name"] = json!("HD Test");
        let result = profilarr::import(&conn, &aligned, true).unwrap();
        assert_eq!(result["counts"]["profiles"]["updated"], 1);
        assert_eq!(profilarr::get_profile(&conn, guide_id).unwrap()["name"], "HD Test");
        assert_eq!(profilarr::get_profile(&conn, guide_id).unwrap()["userOwned"], false);
    }

    #[test]
    fn regex_edit_cascades_into_formats_and_profiles() {
        let conn = memory();
        profilarr::import(&conn, &snapshot(100, r"\bHDR\b", json!({})), true).unwrap();
        let regex_id: i64 = conn
            .query_row("SELECT id FROM regular_expression WHERE pattern LIKE '%HDR%'", [], |r| r.get(0))
            .unwrap();
        let updated = profilarr::update_regex(&conn, regex_id, &json!({"pattern": r"\bDV\b"})).unwrap();
        assert_eq!(updated["pattern"], r"\bDV\b");
        let format: Value = profilarr::list_formats(&conn, Some("HDR"), None, 5).unwrap().remove(0);
        assert_eq!(format["specifications"][0]["fields"]["value"], r"\bDV\b");
        let profile = profilarr::get_profile(&conn, profilarr::list_profiles(&conn, None).unwrap().remove(0)["id"].as_i64().unwrap()).unwrap();
        assert_eq!(profile["formats"][0]["conditions"][0]["name"], "HDR");
        let definition_text: String = conn
            .query_row("SELECT definition FROM guide_profile", [], |r| r.get(0))
            .unwrap();
        let definition: Value = serde_json::from_str(&definition_text).unwrap();
        assert_eq!(definition["formats"][0]["specifications"][0]["fields"]["value"], r"\bDV\b");
        let cascades = history(&conn, 10, Some("custom_format")).unwrap();
        assert!(cascades.iter().any(|event| event["action"] == "regex-cascade"));
    }

    #[test]
    fn diagnostics_detect_invalid_data_and_repair_fixes_links() {
        let conn = memory();
        profilarr::import(&conn, &snapshot(100, r"\bHDR\b", json!({})), true).unwrap();
        // Force an unlinked condition and a broken regex to prove diagnostics see it.
        conn.execute("UPDATE custom_format_condition SET regex_id=NULL", []).unwrap();
        conn.execute("UPDATE regular_expression SET pattern='(unclosed'", []).unwrap();
        let report = diagnostics(&conn).unwrap();
        assert_eq!(report["ok"], false);
        let checks = report["checks"].as_array().unwrap();
        let regex_check = checks.iter().find(|c| c["id"] == "regexes").unwrap();
        assert_eq!(regex_check["status"], "error");
        assert_eq!(regex_check["count"], 1);
        let condition_check = checks.iter().find(|c| c["id"] == "conditions").unwrap();
        assert_eq!(condition_check["status"], "warn");
        assert_eq!(condition_check["count"], 1);
        // Restore a valid pattern and run repair: links and video policy are healed.
        conn.execute("UPDATE regular_expression SET pattern=? ", [r"\bHDR\b"]).unwrap();
        let repaired = repair(&conn).unwrap();
        assert_eq!(repaired["conditionsSynced"], 1);
        let report = diagnostics(&conn).unwrap();
        let condition_check = report["checks"].as_array().unwrap().iter().find(|c| c["id"] == "conditions").unwrap();
        assert_eq!(condition_check["status"], "ok", "{condition_check}");
        assert_eq!(report["checks"].as_array().unwrap().iter().find(|c| c["id"] == "regexes").unwrap()["status"], "ok");
    }

    #[test]
    fn import_definition_carries_upgrade_policy_for_evaluator() {
        let conn = memory();
        profilarr::import(&conn, &snapshot(100, r"\bHDR\b", json!({})), true).unwrap();
        let text: String = conn
            .query_row("SELECT definition FROM quality_profile WHERE source_key LIKE 'profilarr:%'", [], |r| r.get(0))
            .unwrap();
        let definition: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(definition["videoPolicy"]["upgrades"], json!(true));
        let policy = crate::quality_policy::policy(&definition).unwrap();
        assert_eq!(policy["upgrades"], json!(true));
    }

    #[test]
    fn readable_diff_describes_profile_and_format_changes() {
        let old = json!({
            "profile": {"cutoff": "Bluray-1080p", "minFormatScore": 0, "cutoffFormatScore": 100, "minUpgradeFormatScore": 10, "upgradeAllowed": true,
                        "items": [{"name": "Bluray-1080p", "allowed": true}, {"name": "WEBDL-1080p", "allowed": true}]},
            "formats": [{"name": "HDR", "score": 100}, {"name": "LQ", "score": -1000}]
        });
        let new = json!({
            "profile": {"cutoff": "WEBDL-1080p", "minFormatScore": 50, "cutoffFormatScore": 100, "minUpgradeFormatScore": 10, "upgradeAllowed": true,
                        "items": [{"name": "Bluray-1080p", "allowed": true}, {"name": "WEBDL-1080p", "allowed": true}]},
            "formats": [{"name": "HDR", "score": 250}, {"name": "DV", "score": 50}]
        });
        let diff = describe_change("profile", "definition", &old.to_string(), &new.to_string());
        assert_eq!(diff["kind"], "profile");
        let fields = diff["fields"].as_array().unwrap();
        assert!(fields.iter().any(|f| f["field"] == "cutoff" && f["new"] == "WEBDL-1080p"));
        assert!(fields.iter().any(|f| f["field"] == "minFormatScore"));
        let changed = diff["changedScores"].as_array().unwrap();
        assert!(changed.iter().any(|f| f["name"] == "HDR" && f["new"] == 250));
        assert_eq!(diff["addedFormats"][0]["name"], "DV");
        assert_eq!(diff["removedFormats"][0]["name"], "LQ");
        let format_diff = describe_change(
            "custom_format",
            "specifications",
            &json!([{"name": "HDR", "implementation": "ReleaseTitleSpecification", "negate": false, "fields": {"value": "HDR"}}]).to_string(),
            &json!([{"name": "HDR", "implementation": "ReleaseTitleSpecification", "negate": false, "fields": {"value": "DV"}}]).to_string(),
        );
        assert_eq!(format_diff["addedConditions"].as_array().unwrap().len(), 1);
        assert_eq!(format_diff["removedConditions"].as_array().unwrap().len(), 1);
    }
}
