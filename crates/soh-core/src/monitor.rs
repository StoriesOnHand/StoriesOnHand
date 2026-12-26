//! Title monitor policy and ongoing monitor-new rule.
//!
//! A monitor policy is chosen when a title is added and persisted per catalog
//! title. It governs which units (episodes) of that title are scheduled for
//! acquisition. The ongoing monitor-new rule evaluates on metadata refresh and
//! schedules newly discovered units without resurrecting user-unmonitored ones.
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const POLICIES: [&str; 9] = [
    "all", "future", "missing", "existing", "recent", "pilot", "first", "last", "none",
];
pub const MONITOR_NEW: [&str; 3] = ["all", "new", "none"];

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS title_monitor(\
 catalog_id INTEGER PRIMARY KEY,\
 request_id INTEGER,\
 policy TEXT NOT NULL,\
 monitor_new TEXT NOT NULL DEFAULT 'none',\
 updated TEXT NOT NULL DEFAULT '');";

pub fn ensure(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(SCHEMA).map_err(|e| e.to_string())
}

/// Normalise a user-supplied policy name. Accepts the *arr names and a few
/// common aliases (`firstSeason`, `lastSeason`, `monitorAll`).
pub fn normalize_policy(input: &str) -> Option<&'static str> {
    let key: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Some(match key.as_str() {
        "all" | "monitorall" => "all",
        "future" => "future",
        "missing" => "missing",
        "existing" => "existing",
        "recent" => "recent",
        "pilot" => "pilot",
        "first" | "firstseason" | "firstepisode" => "first",
        "last" | "lastseason" => "last",
        "none" => "none",
        _ => return None,
    })
}

pub fn normalize_new(input: &str) -> Option<&'static str> {
    let key: String = input
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    Some(match key.as_str() {
        "all" | "monitornewall" => "all",
        "new" | "newitems" | "monitornew" => "new",
        "none" | "off" => "none",
        _ => return None,
    })
}

fn now_text() -> String {
    crate::acquisition::now()
}

pub fn set(
    conn: &Connection,
    catalog_id: i64,
    request_id: Option<i64>,
    policy: &str,
    monitor_new: &str,
) -> Result<(), String> {
    ensure(conn)?;
    let policy = normalize_policy(policy)
        .ok_or_else(|| "Choose a monitor policy: All, Future, Missing, Existing, Recent, Pilot, First, Last or None.".to_string())?;
    let monitor_new = normalize_new(monitor_new)
        .ok_or_else(|| "Choose a monitor-new rule: All, New or None.".to_string())?;
    conn.execute(
        "INSERT INTO title_monitor(catalog_id,request_id,policy,monitor_new,updated) VALUES(?,?,?,?,?)
         ON CONFLICT(catalog_id) DO UPDATE SET request_id=COALESCE(excluded.request_id,title_monitor.request_id),policy=excluded.policy,monitor_new=excluded.monitor_new,updated=excluded.updated",
        params![catalog_id, request_id, policy, monitor_new, now_text()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn row(conn: &Connection, sql: &str, key: i64) -> Result<Option<(String, String, Option<i64>)>, String> {
    if conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='title_monitor'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(None);
    }
    conn.query_row(sql, [key], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()
        .map_err(|e| e.to_string())
}

/// Fetch the monitor policy for a title: `(policy, monitor_new)`.
pub fn get(conn: &Connection, catalog_id: i64) -> Result<Option<(String, String)>, String> {
    Ok(row(
        conn,
        "SELECT policy,monitor_new,request_id FROM title_monitor WHERE catalog_id=?",
        catalog_id,
    )?
    .map(|(policy, monitor_new, _)| (policy, monitor_new)))
}

/// Fetch the monitor policy for one request's catalog title.
pub fn get_for_request(conn: &Connection, request_id: i64) -> Result<Option<(String, String)>, String> {
    let catalog_id: Option<i64> = conn
        .query_row("SELECT catalog_id FROM request WHERE id=?", [request_id], |row| row.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    match catalog_id {
        Some(id) => get(conn, id),
        None => Ok(None),
    }
}

fn unit_available(conn: &Connection, catalog_id: i64, unit_key: &str) -> Result<bool, String> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE catalog_id=? AND unit_key=? AND detached=0 AND state IN ('available','importing'))",
        params![catalog_id, unit_key],
        |row| row.get::<_, i64>(0),
    )
    .map(|v| v != 0)
    .or_else(|error| {
        if error.to_string().contains("no such table") {
            Ok(false)
        } else {
            Err(error.to_string())
        }
    })
}

fn air_dates(item: &Value) -> std::collections::HashMap<(i64, i64), String> {
    let mut out = std::collections::HashMap::new();
    let rows = item
        .get("episodes")
        .and_then(Value::as_array)
        .or_else(|| item.get("seasonEpisodes").and_then(Value::as_array));
    if let Some(rows) = rows {
        for row in rows {
            let season = row
                .get("season")
                .or_else(|| row.get("seasonNumber"))
                .and_then(Value::as_i64);
            let episode = row
                .get("number")
                .or_else(|| row.get("episode"))
                .or_else(|| row.get("episodeNumber"))
                .and_then(Value::as_i64);
            if let (Some(season), Some(episode)) = (season, episode) {
                if let Some(date) = row.get("airDate").or_else(|| row.get("air_date")).and_then(Value::as_str) {
                    out.insert((season, episode), date.to_string());
                }
            }
        }
    }
    out
}

fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Civil date from Unix days (UTC).
    let z = secs.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn recent_cutoff() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
        - 90 * 86400;
    let z = secs.div_euclid(86400) + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Filter planned episode units `(season, episode)` according to the policy.
pub fn filter_units(
    conn: &Connection,
    catalog_id: i64,
    policy: &str,
    item: &Value,
    planned: &[(i64, i64)],
) -> Result<Vec<(i64, i64)>, String> {
    let policy = normalize_policy(policy).unwrap_or("all");
    let dates = air_dates(item);
    let today = today();
    let recent = recent_cutoff();
    let mut out = Vec::new();
    match policy {
        "none" => {}
        "pilot" => {
            if let Some(first) = planned.first() {
                out.push(*first);
            }
        }
        "first" => {
            if let Some(min) = planned.iter().map(|(s, _)| *s).min() {
                out.extend(planned.iter().filter(|(s, _)| *s == min).copied());
            }
        }
        "last" => {
            if let Some(max) = planned.iter().map(|(s, _)| *s).max() {
                out.extend(planned.iter().filter(|(s, _)| *s == max).copied());
            }
        }
        "missing" | "existing" => {
            let local = crate::inventory::local_episodes(conn, catalog_id, item);
            for (season, episode) in planned {
                let key = format!("s{season:02}e{episode:02}");
                let available = local.contains(&(*season, *episode)) || unit_available(conn, catalog_id, &key)?;
                if (policy == "missing" && !available) || (policy == "existing" && available) {
                    out.push((*season, *episode));
                }
            }
        }
        "future" => {
            for (season, episode) in planned {
                match dates.get(&(*season, *episode)) {
                    Some(date) => {
                        if date.as_str() > today.as_str() {
                            out.push((*season, *episode));
                        }
                    }
                    // No air date means not yet aired.
                    None => out.push((*season, *episode)),
                }
            }
        }
        "recent" => {
            for (season, episode) in planned {
                if let Some(date) = dates.get(&(*season, *episode)) {
                    if date.as_str() >= recent.as_str() && date.as_str() <= today.as_str() {
                        out.push((*season, *episode));
                    }
                }
            }
        }
        _ => out.extend_from_slice(planned),
    }
    Ok(out)
}

/// Apply the ongoing monitor-new rule after a metadata refresh. Creates child
/// jobs for newly discovered units; an existing job for a unit (even one the
/// user detached or unmonitored) is never recreated or re-enabled.
pub fn apply_refresh(conn: &Connection, catalog_id: i64) -> Result<usize, String> {
    ensure(conn)?;
    let Some((policy, monitor_new, stored_request)) = row(
        conn,
        "SELECT policy,monitor_new,request_id FROM title_monitor WHERE catalog_id=?",
        catalog_id,
    )?
    else {
        return Ok(0);
    };
    if monitor_new == "none" {
        return Ok(0);
    }
    let Some(request_id) = stored_request.or_else(|| {
        conn.query_row(
            "SELECT id FROM request WHERE catalog_id=? ORDER BY id DESC LIMIT 1",
            [catalog_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten()
    }) else {
        return Ok(0);
    };
    let (kind, raw): (String, String) = conn
        .query_row("SELECT kind,metadata FROM catalog WHERE id=?", [catalog_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .map_err(|e| e.to_string())?;
    if !matches!(kind.as_str(), "tv" | "anime") {
        return Ok(0);
    }
    let item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let Some(seasons) = item.get("seasonList").and_then(Value::as_array) else {
        return Ok(0);
    };
    // Template from the title job when present so scope/language keys carry over.
    let template: Option<(String, String, Option<i64>)> = conn
        .query_row(
            "SELECT language_key,scope_key,request_id FROM acquisition_job WHERE catalog_id=? AND unit_key='title' AND detached=0 ORDER BY id DESC LIMIT 1",
            [catalog_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let (language_key, scope_key, request_id) = match template {
        Some((language_key, scope_key, Some(request_id))) => (language_key, scope_key, request_id),
        _ => (String::new(), String::new(), request_id),
    };
    let scope_policy = crate::seasons::SeasonRequests::new(conn)
        .ok()
        .and_then(|store| store.get(request_id).ok().flatten());
    let mut created = 0usize;
    for season in seasons {
        let Some(number) = season.get("number").and_then(Value::as_i64) else {
            continue;
        };
        if number == 0 {
            continue;
        }
        let count = season
            .get("episodeCount")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, 2000);
        for episode in 1..=count {
            if !crate::seasons::includes(scope_policy.as_ref(), number, Some(episode)) {
                continue;
            }
            let key = format!("s{number:02}e{episode:02}");
            let exists: i64 = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE catalog_id=? AND unit_key=?)",
                    params![catalog_id, key],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            if exists != 0 {
                continue;
            }
            let unit = json!({"key": key, "season": number, "episode": episode, "manual": false, "_monitor": policy});
            let job_id: i64 = conn
                .query_row(
                    "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,updated,language_key,scope_key)
                     VALUES(?,?,?,?,?,?,?) RETURNING id",
                    params![request_id, catalog_id, key, unit.to_string(), now_text(), language_key, scope_key],
                    |row| row.get(0),
                )
                .map_err(|e| e.to_string())?;
            conn.execute(
                "INSERT INTO job_subscription(request_id,job_id) VALUES(?,?) ON CONFLICT DO NOTHING",
                params![request_id, job_id],
            )
            .map_err(|e| e.to_string())?;
            created += 1;
        }
    }
    Ok(created)
}

/// Apply monitor-new rules for every title that has one.
pub fn apply_all_refreshes(conn: &Connection) -> Result<usize, String> {
    ensure(conn)?;
    let ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT catalog_id FROM title_monitor WHERE monitor_new<>'none'")
            .map_err(|e| e.to_string())?;
        stmt.query_map([], |row| row.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
    };
    let mut total = 0;
    for id in ids {
        total += apply_refresh(conn, id)?;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,catalog_id INTEGER);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,request_id INTEGER,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT DEFAULT 'queued',updated TEXT,language_key TEXT DEFAULT '',scope_key TEXT DEFAULT '',detached INTEGER DEFAULT 0);
             CREATE TABLE job_subscription(request_id INTEGER,job_id INTEGER,PRIMARY KEY(request_id,job_id));
             CREATE TABLE request_tv_scope(request_id INTEGER PRIMARY KEY,policy TEXT NOT NULL);
             INSERT INTO catalog VALUES(1,'tv','Show','{}');
             INSERT INTO request VALUES(5,1);",
        )
        .unwrap();
        ensure(&conn).unwrap();
        conn
    }

    #[test]
    fn policies_filter_planned_units() {
        let conn = db();
        let item = json!({"episodes":[
            {"season":1,"episode":1,"airDate":"2020-01-01"},
            {"season":1,"episode":2,"airDate":"2026-12-20"},
            {"season":2,"episode":1,"airDate":"2030-01-01"}
        ]});
        let planned = vec![(1, 1), (1, 2), (2, 1)];
        assert_eq!(filter_units(&conn, 1, "all", &item, &planned).unwrap(), planned);
        assert!(filter_units(&conn, 1, "none", &item, &planned).unwrap().is_empty());
        assert_eq!(filter_units(&conn, 1, "pilot", &item, &planned).unwrap(), vec![(1, 1)]);
        assert_eq!(filter_units(&conn, 1, "first", &item, &planned).unwrap(), vec![(1, 1), (1, 2)]);
        assert_eq!(filter_units(&conn, 1, "last", &item, &planned).unwrap(), vec![(2, 1)]);
        assert_eq!(
            filter_units(&conn, 1, "future", &item, &planned).unwrap(),
            vec![(2, 1)]
        );
        assert_eq!(
            filter_units(&conn, 1, "recent", &item, &planned).unwrap(),
            vec![(1, 2)]
        );
        // An available episode is excluded by Missing and kept by Existing.
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated) VALUES(5,1,'s01e01','{}','available','now')",
            [],
        )
        .unwrap();
        assert_eq!(
            filter_units(&conn, 1, "missing", &item, &planned).unwrap(),
            vec![(1, 2), (2, 1)]
        );
        assert_eq!(
            filter_units(&conn, 1, "existing", &item, &planned).unwrap(),
            vec![(1, 1)]
        );
        assert_eq!(normalize_policy("firstSeason"), Some("first"));
        assert_eq!(normalize_policy("bogus"), None);
    }

    #[test]
    fn refresh_creates_new_units_and_preserves_unmonitored() {
        let conn = db();
        conn.execute(
            "INSERT INTO catalog VALUES(1,'tv','Show','{\"seasonList\":[{\"number\":1,\"episodeCount\":2}]}') ON CONFLICT(id) DO UPDATE SET metadata=excluded.metadata",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO acquisition_job(request_id,catalog_id,unit_key,unit,state,updated,language_key,scope_key) VALUES(5,1,'title','{}','expanded','now','','')",
            [],
        )
        .unwrap();
        set(&conn, 1, Some(5), "all", "new").unwrap();
        // First refresh creates the two season-1 units.
        assert_eq!(apply_refresh(&conn, 1).unwrap(), 2);
        // Detach one unit as if the user unmonitored it.
        conn.execute("UPDATE acquisition_job SET detached=1 WHERE unit_key='s01e02'", []).unwrap();
        // Metadata gains season 2.
        conn.execute(
            "UPDATE catalog SET metadata='{\"seasonList\":[{\"number\":1,\"episodeCount\":2},{\"number\":2,\"episodeCount\":1}]}' WHERE id=1",
            [],
        )
        .unwrap();
        assert_eq!(apply_refresh(&conn, 1).unwrap(), 1);
        let s02: i64 = conn
            .query_row(
                "SELECT count(*) FROM acquisition_job WHERE unit_key='s02e01' AND detached=0",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(s02, 1);
        // The unmonitored episode stays detached and is not recreated.
        let detached: i64 = conn
            .query_row(
                "SELECT count(*) FROM acquisition_job WHERE unit_key='s01e02' AND detached=1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(detached, 1);
        // monitor_new=none creates nothing.
        set(&conn, 1, Some(5), "all", "none").unwrap();
        conn.execute("UPDATE catalog SET metadata='{\"seasonList\":[{\"number\":3,\"episodeCount\":1}]}' WHERE id=1", []).unwrap();
        assert_eq!(apply_refresh(&conn, 1).unwrap(), 0);
    }
}
