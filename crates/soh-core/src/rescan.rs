//! Scoped library rescans (one item, a filtered selection, or everything).
//!
//! A scoped rescan checks the filesystem paths matched by inventory for only
//! the resolved catalog ids and persists a per-item check record, so an item
//! rescan never touches unrelated titles.
use std::collections::HashSet;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::auth::User;
use crate::inventory::Inventory;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS catalog_rescan(
 catalog_id INTEGER PRIMARY KEY,
 scope TEXT NOT NULL,
 checked_at REAL NOT NULL,
 checked_text TEXT NOT NULL DEFAULT '',
 files INTEGER NOT NULL DEFAULT 0,
 missing INTEGER NOT NULL DEFAULT 0,
 detail TEXT NOT NULL DEFAULT '{}'
);
CREATE TABLE IF NOT EXISTS library_rescan(
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 actor_id INTEGER NOT NULL,
 scope TEXT NOT NULL,
 query TEXT NOT NULL DEFAULT '{}',
 matched INTEGER NOT NULL,
 scanned INTEGER NOT NULL,
 files INTEGER NOT NULL DEFAULT 0,
 missing INTEGER NOT NULL DEFAULT 0,
 created REAL NOT NULL
);";

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    // Also make sure the inventory table exists for entries() lookups.
    Inventory::new(conn)?;
    Ok(())
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn recycled(path: &str) -> bool {
    path.replace('\\', "/")
        .split('/')
        .any(|part| part == ".storiesonhand-recycle")
}

/// Rescan the supplied catalog ids (already resolved and permission-checked by
/// the caller) and persist a check record for each. Unknown ids are reported
/// as skipped rather than treated as an error so stale selections are safe.
pub fn run(
    conn: &Connection,
    actor: &User,
    scope: &str,
    catalog_ids: &[i64],
    query: &Value,
) -> Result<Value, String> {
    if !matches!(scope, "item" | "filter" | "all") {
        return Err("Choose a rescan scope: item, filter or all.".to_string());
    }
    if scope == "item" && catalog_ids.len() != 1 {
        return Err("Choose a library item to rescan.".to_string());
    }
    ensure(conn)?;
    let inventory = Inventory::new(conn)?;
    let stamp = now_epoch();
    let checked_text = crate::acquisition::now();
    let mut scanned_ids = Vec::new();
    let mut seen = HashSet::new();
    let mut items = Vec::new();
    let mut total_files = 0i64;
    let mut total_missing = 0i64;
    for &catalog_id in catalog_ids {
        if !seen.insert(catalog_id) {
            continue;
        }
        let row: Option<(String, String, String, String, String)> = conn
            .query_row(
                "SELECT kind,title,COALESCE(provider,''),COALESCE(provider_id,''),metadata FROM catalog WHERE id=?",
                [catalog_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()
            .or_else(|error| {
                if error.to_string().contains("no such column") {
                    conn.query_row(
                        "SELECT kind,title,'','',metadata FROM catalog WHERE id=?",
                        [catalog_id],
                        |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                            ))
                        },
                    )
                    .optional()
                } else {
                    Err(error)
                }
            })
            .map_err(|e| e.to_string())?;
        let Some((kind, title, provider, provider_id, raw)) =
            row.filter(|row| crate::catalog::VIDEO_KINDS.contains(&row.0.as_str()))
        else {
            if scope == "item" {
                return Err("Title not found.".to_string());
            }
            continue;
        };
        let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        if let Some(object) = item.as_object_mut() {
            object.insert("kind".into(), json!(kind));
            object.entry("title").or_insert(json!(title));
            if object.get("ref").is_none() && !provider.is_empty() && !provider_id.is_empty() {
                object.insert("ref".into(), json!(format!("{provider}:{kind}:{provider_id}")));
            }
        }
        let entries = inventory.entries(&item, None).unwrap_or_default();
        let mut files = HashSet::new();
        let mut missing = Vec::new();
        let mut present = Vec::new();
        for entry in entries {
            for path in strings(entry.get("paths")) {
                if recycled(&path) || !files.insert(path.clone()) {
                    continue;
                }
                if Path::new(&path).is_file() {
                    present.push(path);
                } else {
                    missing.push(path);
                }
            }
        }
        let file_count = (present.len() + missing.len()) as i64;
        let missing_count = missing.len() as i64;
        let detail = json!({
            "present": present.iter().take(100).collect::<Vec<_>>(),
            "missing": missing.iter().take(100).collect::<Vec<_>>(),
            "title": title,
        });
        conn.execute(
            "INSERT INTO catalog_rescan(catalog_id,scope,checked_at,checked_text,files,missing,detail) VALUES(?,?,?,?,?,?,?)
             ON CONFLICT(catalog_id) DO UPDATE SET scope=excluded.scope,checked_at=excluded.checked_at,checked_text=excluded.checked_text,files=excluded.files,missing=excluded.missing,detail=excluded.detail",
            params![
                catalog_id,
                scope,
                stamp,
                checked_text,
                file_count,
                missing_count,
                detail.to_string()
            ],
        )
        .map_err(|e| e.to_string())?;
        total_files += file_count;
        total_missing += missing_count;
        scanned_ids.push(catalog_id);
        items.push(json!({
            "catalogId": catalog_id,
            "title": title,
            "files": file_count,
            "missing": missing_count,
            "missingPaths": missing.into_iter().take(20).collect::<Vec<_>>(),
            "checkedAt": checked_text,
            "scope": scope,
        }));
    }
    let scanned = scanned_ids.len();
    conn.execute(
        "INSERT INTO library_rescan(actor_id,scope,query,matched,scanned,files,missing,created) VALUES(?,?,?,?,?,?,?,?)",
        params![
            actor.id,
            scope,
            query.to_string(),
            scanned as i64,
            scanned as i64,
            total_files,
            total_missing,
            stamp
        ],
    )
    .map_err(|e| e.to_string())?;
    let message = if scanned == 0 {
        "No library items matched this rescan.".to_string()
    } else {
        format!(
            "Rescanned {scanned} library item{} ({} file{}, {total_missing} missing).",
            if scanned == 1 { "" } else { "s" },
            total_files,
            if total_files == 1 { "" } else { "s" }
        )
    };
    let _ = crate::ops_log::write(
        conn,
        "info",
        "library",
        &format!("Scoped library rescan ({scope}): {message}"),
        json!({"scope": scope, "catalogIds": scanned_ids, "query": query, "scanned": scanned, "files": total_files, "missing": total_missing}),
        stamp,
    );
    Ok(json!({
        "ok": true,
        "scope": scope,
        "matched": scanned,
        "scanned": scanned,
        "files": total_files,
        "missing": total_missing,
        "items": items,
        "message": message,
    }))
}

/// Latest persisted check per catalog id.
pub fn status(conn: &Connection, catalog_ids: &[i64]) -> Result<Vec<Value>, String> {
    ensure(conn)?;
    let mut out = Vec::new();
    for id in catalog_ids {
        let row = conn
            .query_row(
                "SELECT scope,checked_at,checked_text,files,missing,detail FROM catalog_rescan WHERE catalog_id=?",
                [id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, f64>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some((scope, checked_at, checked_text, files, missing, detail)) = row {
            out.push(json!({
                "catalogId": id,
                "scope": scope,
                "checkedAt": checked_at,
                "checkedText": checked_text,
                "files": files,
                "missing": missing,
                "detail": serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null),
            }));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: true,
            can_request: true,
        }
    }

    #[test]
    fn rescan_ignores_nonvideo_rows_even_when_metadata_claims_video() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
               INSERT INTO catalog VALUES(3,'retired','Old','{"kind":"tv"}'),(4,'anime','Show','{}');"#,
        )
        .unwrap();
        crate::ops_log::initialize(&conn).unwrap();
        assert!(run(&conn, &user(), "item", &[3], &json!({})).is_err());
        let result = run(&conn, &user(), "all", &[3, 4, 4], &json!({})).unwrap();
        assert_eq!(result["matched"], 1);
        assert_eq!(result["scanned"], 1);
        assert_eq!(result["items"][0]["catalogId"], 4);
        assert!(status(&conn, &[3]).unwrap().is_empty());
        let history: (i64, i64, i64) = conn
            .query_row(
                "SELECT count(*),matched,scanned FROM library_rescan",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(history, (1, 1, 1));
        let logged: String = conn
            .query_row(
                "SELECT details FROM app_log WHERE component='library'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&logged).unwrap()["catalogIds"],
            json!([4])
        );
    }

    #[test]
    fn scoped_rescan_only_records_selected_item() {
        let dir = tempfile::tempdir().unwrap();
        let present = dir.path().join("one.mkv");
        std::fs::write(&present, b"0123456789").unwrap();
        let missing = dir.path().join("gone.mkv");
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,provider TEXT,provider_id TEXT,metadata TEXT);
             CREATE TABLE inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));
             CREATE TABLE inventory_status(source TEXT PRIMARY KEY,ok INTEGER NOT NULL,checked_at TEXT NOT NULL,count INTEGER NOT NULL);
             INSERT INTO catalog VALUES(1,'movie','One','tmdb','1','{}'),(2,'movie','Two','tmdb','2','{}');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO inventory_item VALUES('filesystem','tmdb:movie:1',?)",
            [json!({"refs":["tmdb:movie:1"],"kind":"movie","paths":[present.to_string_lossy(), missing.to_string_lossy()]}).to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO inventory_item VALUES('filesystem','tmdb:movie:2',?)",
            [json!({"refs":["tmdb:movie:2"],"kind":"movie","paths":[present.to_string_lossy()]}).to_string()],
        )
        .unwrap();
        crate::ops_log::initialize(&conn).unwrap();
        let result = run(&conn, &user(), "item", &[1], &json!({})).unwrap();
        assert_eq!(result["scanned"], 1);
        assert_eq!(result["files"], 2);
        assert_eq!(result["missing"], 1);
        assert_eq!(result["items"][0]["catalogId"], 1);
        assert_eq!(status(&conn, &[1, 2]).unwrap().len(), 1);
        assert_eq!(status(&conn, &[1]).unwrap()[0]["files"], 2);
        // Second item is untouched by the scoped scan.
        let second: i64 = conn
            .query_row("SELECT count(*) FROM catalog_rescan WHERE catalog_id=2", [], |r| r.get(0))
            .unwrap();
        assert_eq!(second, 0);
        assert!(run(&conn, &user(), "all", &[2], &json!({})).unwrap()["items"][0]["files"] == 1);
        assert!(run(&conn, &user(), "bogus", &[1], &json!({})).is_err());
    }
}
