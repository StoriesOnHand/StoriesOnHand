//! Append-only request provenance. Importing history never creates download jobs.
//! Mirrors Python `history.py`.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

pub const SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS history_import(
 source TEXT NOT NULL,source_request_id TEXT NOT NULL,request_id INTEGER REFERENCES request(id) ON DELETE SET NULL,
 source_status INTEGER NOT NULL,media_status INTEGER NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
 seasons TEXT NOT NULL,season_counts TEXT NOT NULL,is4k INTEGER NOT NULL,PRIMARY KEY(source,source_request_id));
 CREATE INDEX IF NOT EXISTS history_request ON history_import(request_id);"#;

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn timestamp(value: &str) -> Result<String, String> {
    let text = value.trim();
    let (main, offset) = if let Some(s) = text.strip_suffix('Z') {
        (s, 0i64)
    } else if text.len() >= 6 {
        let pos = text.len() - 6;
        let sign = &text[pos..pos + 1];
        if (sign == "+" || sign == "-") && &text[pos + 3..pos + 4] == ":" {
            let h: i64 = text[pos + 1..pos + 3]
                .parse()
                .map_err(|_| "Invalid timestamp")?;
            let m: i64 = text[pos + 4..].parse().map_err(|_| "Invalid timestamp")?;
            let seconds = (h * 60 + m) * 60 * if sign == "+" { 1 } else { -1 };
            (&text[..pos], seconds)
        } else {
            (text, 0)
        }
    } else {
        (text, 0)
    };
    if main.len() < 19
        || &main[4..5] != "-"
        || &main[7..8] != "-"
        || !matches!(&main[10..11], "T" | " ")
        || &main[13..14] != ":"
        || &main[16..17] != ":"
    {
        return Err("Invalid timestamp".into());
    }
    let year: i64 = main[0..4].parse().map_err(|_| "Invalid timestamp")?;
    let month: i64 = main[5..7].parse().map_err(|_| "Invalid timestamp")?;
    let day: i64 = main[8..10].parse().map_err(|_| "Invalid timestamp")?;
    let hour: i64 = main[11..13].parse().map_err(|_| "Invalid timestamp")?;
    let minute: i64 = main[14..16].parse().map_err(|_| "Invalid timestamp")?;
    let second: i64 = main[17..19].parse().map_err(|_| "Invalid timestamp")?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err("Invalid timestamp".into());
    }
    let suffix = &main[19..];
    if !suffix.is_empty()
        && (!suffix.starts_with('.')
            || suffix.len() == 1
            || !suffix[1..].chars().all(|c| c.is_ascii_digit()))
    {
        return Err("Invalid timestamp".into());
    }
    let fraction = if suffix.is_empty() {
        String::new()
    } else {
        let digits: String = suffix[1..].chars().take(6).collect();
        format!(".{digits:0<6}")
    };
    let utc =
        days_from_civil(year, month, day) * 86400 + hour * 3600 + minute * 60 + second - offset;
    let days = utc.div_euclid(86400);
    let rem = utc.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}{fraction}+00:00",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    ))
}

fn py_str(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    }
}

pub fn match_account(conn: &Connection, identities: &Value) -> Result<Option<i64>, String> {
    let mut matches = BTreeSet::new();
    for identity in identities.as_array().into_iter().flatten() {
        let provider = identity
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !matches!(provider, "plex" | "emby" | "jellyfin") {
            continue;
        }
        let remote: Option<i64> = conn.query_row(
            "SELECT user_id FROM media_identity WHERE provider=? AND server_id=? AND remote_id=?",
            params![provider, py_str(identity.get("server_id")), py_str(identity.get("remote_id"))], |r| r.get(0),
        ).optional().map_err(|e| e.to_string())?;
        let Some(mut user) = remote else { continue };
        let mut seen = BTreeSet::new();
        while seen.insert(user) {
            let target: Option<(Option<i64>, bool)> = conn
                .query_row(
                    "SELECT merged_into,disabled FROM gather_user WHERE id=?",
                    params![user],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            let Some((merged, disabled)) = target else {
                break;
            };
            if let Some(next) = merged {
                user = next;
            } else {
                if !disabled {
                    matches.insert(user);
                }
                break;
            }
        }
    }
    Ok(if matches.len() == 1 {
        matches.iter().next().copied()
    } else {
        None
    })
}

fn required_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(|v| match v {
        Value::Number(n) => n.as_i64(),
        _ => None,
    })
}

pub fn import_record(
    conn: &Connection,
    source: &str,
    row: &Value,
    item: &Value,
    owner: i64,
) -> Result<Value, String> {
    if source.is_empty() || source.chars().count() > 200 {
        return Err("Invalid history source".into());
    }
    let row_type = row.get("type").and_then(Value::as_str).unwrap_or("");
    let status = required_i64(row.get("status"));
    if !matches!(row_type, "movie" | "tv") || !matches!(status, Some(1..=5)) {
        return Err("Invalid source request".into());
    }
    if item.get("provider").and_then(Value::as_str) != Some("tmdb")
        || py_str(item.get("providerId")) != py_str(row.get("tmdbId"))
    {
        return Err("Metadata identity mismatch".into());
    }
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if (row_type == "movie" && kind != "movie")
        || (row_type == "tv" && !matches!(kind, "tv" | "anime"))
    {
        return Err("Metadata media type mismatch".into());
    }
    let valid_owner = conn
        .query_row(
            "SELECT 1 FROM gather_user WHERE id=? AND merged_into IS NULL AND disabled=0",
            params![owner],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if !valid_owner {
        return Err("Account match is no longer valid".into());
    }
    let source_id = py_str(row.get("id"));
    let previous: Option<Option<i64>> = conn
        .query_row(
            "SELECT request_id FROM history_import WHERE source=? AND source_request_id=?",
            params![source, source_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(request) = previous {
        return Ok(
            json!({"newRequest":false,"imported":false,"deletedPreviously":request.is_none()}),
        );
    }
    let provider_id = py_str(item.get("providerId"));
    let existing: Option<(i64, i64)> = conn.query_row(
        "SELECT r.id,r.catalog_id FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.owner_id=? AND c.provider='tmdb' AND c.provider_id=? AND (c.kind=? OR (?='tv' AND c.kind IN ('tv','anime'))) ORDER BY (c.kind=?) DESC,r.id LIMIT 1",
        params![owner, provider_id, kind, row_type, kind], |r| Ok((r.get(0)?, r.get(1)?)),
    ).optional().map_err(|e| e.to_string())?;
    let identity = if let Some((_, id)) = existing {
        id
    } else {
        let catalog_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM catalog WHERE kind=? AND provider='tmdb' AND provider_id=?",
                params![kind, provider_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        if let Some(id) = catalog_id {
            conn.execute(
                "UPDATE catalog SET title=?,metadata=? WHERE id=?",
                params![
                    item.get("title").and_then(Value::as_str).unwrap_or(""),
                    item.to_string(),
                    id
                ],
            )
            .map_err(|e| e.to_string())?;
            id
        } else {
            conn.execute("INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,'tmdb',?,?)", params![kind, item.get("title").and_then(Value::as_str).unwrap_or(""), provider_id, item.to_string()]).map_err(|e| e.to_string())?;
            conn.last_insert_rowid()
        }
    };
    let created = timestamp(
        row.get("createdAt")
            .and_then(Value::as_str)
            .ok_or("Invalid timestamp")?,
    )?;
    let updated_raw = row
        .get("updatedAt")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| row.get("createdAt").and_then(Value::as_str))
        .ok_or("Invalid timestamp")?;
    let updated = timestamp(updated_raw)?;
    let request_id = if let Some((id, _)) = existing {
        id
    } else {
        conn.execute(
            "INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?)",
            params![owner, identity, created],
        )
        .map_err(|e| e.to_string())?;
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO request_state VALUES(?,'imported','seerr-history')",
            params![id],
        )
        .map_err(|e| e.to_string())?;
        id
    };
    if existing.is_some() {
        let imported = conn
            .query_row(
                "SELECT 1 FROM request_state WHERE request_id=? AND origin='seerr-history'",
                params![request_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .is_some();
        let subscribed = conn
            .query_row(
                "SELECT 1 FROM job_subscription WHERE request_id=?",
                params![request_id],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .is_some();
        if imported && !subscribed {
            conn.execute(
                "UPDATE request SET created_at=min(created_at,?) WHERE id=?",
                params![created, request_id],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    let mut seasons = BTreeSet::new();
    for season in row
        .get("seasons")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(n) = required_i64(season.get("seasonNumber")) {
            if (0..=1000).contains(&n) {
                seasons.insert(n);
            }
        }
    }
    let mut counts = BTreeMap::new();
    for season in seasons {
        let count = item
            .get("seasonCounts")
            .and_then(|v| v.get(season.to_string()))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        counts.insert(season.to_string(), count);
    }
    conn.execute(
        "INSERT INTO history_import VALUES(?,?,?,?,?,?,?,?,?,?)",
        params![
            source,
            source_id,
            request_id,
            status.unwrap(),
            required_i64(row.get("mediaStatus")).unwrap_or(1),
            created,
            updated,
            row.get("seasons").cloned().unwrap_or(json!([])).to_string(),
            serde_json::to_string(&counts).unwrap(),
            i64::from(row.get("is4k").and_then(Value::as_bool).unwrap_or(false))
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({"newRequest":existing.is_none(),"imported":true,"deletedPreviously":false}))
}

pub type InventoryMatch = dyn Fn(&Value, Option<&Value>) -> bool;

pub fn imported_summary(
    conn: &Connection,
    request_id: i64,
    item: &Value,
    inventory: Option<&InventoryMatch>,
) -> Result<Option<Value>, String> {
    let table = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='history_import'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if !table {
        return Ok(None);
    }
    let mut stmt = conn
        .prepare(
            "SELECT source_status,seasons,season_counts FROM history_import WHERE request_id=?",
        )
        .map_err(|e| e.to_string())?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map(params![request_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .and_then(|r| r.collect())
        .map_err(|e| e.to_string())?;
    if rows.is_empty() {
        return Ok(None);
    }
    let base = "Imported from Seerr. No new download started.";
    let Some(matches) = inventory else {
        return Ok(Some(
            json!({"state":"imported","progress":0,"message":base,"total":0,"ready":0,"importedHistory":true}),
        ));
    };
    let (total, ready) = if item.get("kind").and_then(Value::as_str) == Some("movie") {
        (1, i64::from(matches(item, None)))
    } else {
        let mut counts: BTreeMap<String, i64> = BTreeMap::new();
        for (_, _, raw) in &rows {
            let parsed: Value = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            for (season, count) in parsed.as_object().into_iter().flatten() {
                let n = count.as_i64().unwrap_or(0).min(5000);
                counts
                    .entry(season.clone())
                    .and_modify(|v| *v = (*v).max(n))
                    .or_insert(n);
            }
        }
        let total = counts.values().sum();
        let mut ready = 0;
        for (season, count) in counts {
            for episode in 1..=count {
                ready += i64::from(matches(
                    item,
                    Some(&json!({"season":season.parse::<i64>().unwrap_or(0),"episode":episode})),
                ));
            }
        }
        (total, ready)
    };
    let found = ready > 0 || matches(item, None);
    let state = if total > 0 && ready == total {
        "available"
    } else if found {
        "partial"
    } else {
        "imported"
    };
    let message = if state == "available" {
        "In your library · imported from Seerr".to_string()
    } else if found {
        if total > 0 {
            format!("{ready} of {total} requested episodes in your library · imported from Seerr")
        } else {
            "Partly in your library · imported from Seerr".into()
        }
    } else if rows.iter().all(|r| r.0 == 3) {
        "Declined in Seerr · imported history only".into()
    } else if rows.iter().any(|r| r.0 == 4) {
        "Seerr reported a failed request · imported history only".into()
    } else {
        base.into()
    };
    let progress = if total > 0 {
        ((1000.0 * ready as f64 / total as f64).round()) / 10.0
    } else {
        0.0
    };
    Ok(Some(
        json!({"state":state,"progress":progress,"message":message,"total":total,"ready":ready,"importedHistory":true}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,merged_into INTEGER,disabled INTEGER);CREATE TABLE media_identity(provider TEXT,server_id TEXT,remote_id TEXT,user_id INTEGER);CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,provider TEXT,provider_id TEXT,metadata TEXT);CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT);CREATE TABLE request_state(request_id INTEGER,state TEXT,origin TEXT);CREATE TABLE job_subscription(request_id INTEGER); INSERT INTO gather_user VALUES(1,NULL,0),(2,1,1); INSERT INTO media_identity VALUES('plex','s','r',2);").unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db
    }

    #[test]
    fn timestamps_and_account_merges() {
        assert_eq!(
            timestamp("2024-01-02T03:04:05Z").unwrap(),
            "2024-01-02T03:04:05+00:00"
        );
        assert_eq!(
            timestamp("2024-01-02T05:04:05+02:00").unwrap(),
            "2024-01-02T03:04:05+00:00"
        );
        let db = db();
        assert_eq!(
            match_account(
                &db,
                &json!([{"provider":"plex","server_id":"s","remote_id":"r"}])
            )
            .unwrap(),
            Some(1)
        );
        assert_eq!(
            match_account(&db, &json!([{"provider":"other"}])).unwrap(),
            None
        );
    }

    #[test]
    fn import_is_append_only_and_validates() {
        let db = db();
        let row = json!({"id":7,"type":"tv","status":2,"mediaStatus":3,"tmdbId":99,"createdAt":"2024-01-02T03:04:05Z","seasons":[{"seasonNumber":1},{"seasonNumber":1},{"seasonNumber":-1}],"is4k":true});
        let item = json!({"provider":"tmdb","providerId":"99","kind":"anime","title":"Show","seasonCounts":{"1":3}});
        let first = import_record(&db, "seerr", &row, &item, 1).unwrap();
        assert_eq!(
            first,
            json!({"newRequest":true,"imported":true,"deletedPreviously":false})
        );
        let again = import_record(&db, "seerr", &row, &item, 1).unwrap();
        assert_eq!(again["imported"], false);
        assert_eq!(
            db.query_row("SELECT count(*) FROM request", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row("SELECT season_counts FROM history_import", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "{\"1\":3}"
        );
        assert_eq!(
            import_record(&db, "", &row, &item, 1).unwrap_err(),
            "Invalid history source"
        );
    }

    #[test]
    fn imported_summaries_report_inventory() {
        let db = db();
        let row = json!({"id":8,"type":"tv","status":2,"tmdbId":99,"createdAt":"2024-01-02T03:04:05Z","seasons":[{"seasonNumber":1}]});
        let item = json!({"provider":"tmdb","providerId":99,"kind":"tv","title":"Show","seasonCounts":{"1":2}});
        import_record(&db, "seerr", &row, &item, 1).unwrap();
        let request = db
            .query_row("SELECT id FROM request", [], |r| r.get::<_, i64>(0))
            .unwrap();
        let summary = imported_summary(
            &db,
            request,
            &item,
            Some(&|_, unit: Option<&Value>| unit.and_then(|u| u["episode"].as_i64()) == Some(1)),
        )
        .unwrap()
        .unwrap();
        assert_eq!(summary["state"], "partial");
        assert_eq!(summary["ready"], 1);
        assert_eq!(summary["total"], 2);
    }
}
