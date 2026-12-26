//! Per-season / per-volume breakdown for a catalog title.
use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |row| row.get::<_, bool>(0),
    )
    .unwrap_or(false)
}

fn jobs(conn: &Connection, catalog_id: i64) -> Vec<(String, Value, String)> {
    if !table_exists(conn, "acquisition_job") {
        return Vec::new();
    }
    let sql = "SELECT unit_key,unit,state FROM acquisition_job WHERE catalog_id=? AND detached=0 ORDER BY id";
    let sql_fallback = "SELECT unit_key,unit,state FROM acquisition_job WHERE catalog_id=? ORDER BY id";
    let run = |statement: &str| -> Option<Vec<(String, Value, String)>> {
        let mut stmt = conn.prepare(statement).ok()?;
        let rows = stmt
            .query_map([catalog_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .ok()?
            .filter_map(Result::ok)
            .map(|(key, unit, state)| {
                (
                    key,
                    serde_json::from_str::<Value>(&unit).unwrap_or_else(|_| json!({})),
                    state,
                )
            })
            .collect();
        Some(rows)
    };
    run(sql).or_else(|| run(sql_fallback)).unwrap_or_default()
}

fn job_season_episode(key: &str, unit: &Value) -> Option<(i64, i64)> {
    if let (Some(season), Some(episode)) = (
        unit.get("season")
            .or_else(|| unit.get("seasonNumber"))
            .and_then(Value::as_i64),
        unit.get("episode")
            .or_else(|| unit.get("episodeNumber"))
            .or_else(|| unit.get("number"))
            .and_then(Value::as_i64),
    ) {
        if unit.get("chapterId").is_none() {
            return Some((season, episode));
        }
    }
    let lower = key.to_ascii_lowercase();
    let rest = lower.strip_prefix('s')?;
    let e = rest.find('e')?;
    let season = rest[..e].parse().ok()?;
    let episode = rest[e + 1..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .ok()?;
    Some((season, episode))
}

fn season_breakdown(conn: &Connection, catalog_id: i64, item: &Value) -> Vec<Value> {
    let rows = jobs(conn, catalog_id);
    let mut available = crate::inventory::local_episodes(conn, catalog_id, item);
    let mut queued = HashSet::new();
    for (key, unit, state) in &rows {
        if state == "queued" {
            if let Some(pair) = job_season_episode(key, unit) {
                queued.insert(pair);
            }
        }
        if state == "available" {
            if let Some(pair) = job_season_episode(key, unit) {
                available.insert(pair);
            }
        }
    }
    let monitored = crate::monitor::get(conn, catalog_id)
        .ok()
        .flatten()
        .is_some_and(|(policy, _)| policy != "none");
    let episodes = item
        .get("episodes")
        .and_then(Value::as_array)
        .or_else(|| item.get("seasonEpisodes").and_then(Value::as_array));
    let season_rows = item
        .get("seasonList")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if season_rows.is_empty() {
        // Derive seasons from any stored episode rows or job units.
        let mut seasons: Vec<i64> = episodes
            .into_iter()
            .flatten()
            .filter_map(|row| {
                row.get("season")
                    .or_else(|| row.get("seasonNumber"))
                    .and_then(Value::as_i64)
            })
            .collect();
        seasons.extend(available.iter().map(|(season, _)| *season));
        seasons.sort_unstable();
        seasons.dedup();
        return seasons
            .into_iter()
            .map(|season| {
                let total = episodes
                    .into_iter()
                    .flatten()
                    .filter(|row| {
                        row.get("season")
                            .or_else(|| row.get("seasonNumber"))
                            .and_then(Value::as_i64)
                            == Some(season)
                    })
                    .count() as i64;
                let ready = available
                    .iter()
                    .filter(|(s, _)| *s == season)
                    .count() as i64;
                // Owned files establish a numerator, never the catalog denominator.
                let known = total > 0 && total >= ready;
                let missing = (total - ready).max(0);
                json!({
                    "season": season,
                    "name": if season == 0 { "Specials".to_string() } else { format!("Season {season}") },
                    "episodeCount": known.then_some(total),
                    "availableEpisodes": ready,
                    "missingEpisodes": known.then_some(missing),
                    "monitored": monitored && season != 0,
                    "queuedEpisodes": queued.difference(&available).filter(|(s, _)| *s == season).count(),
                    "status": if known && missing == 0 { "complete" } else if ready > 0 { "partial" } else { "missing" },
                })
            })
            .collect();
    }
    let mut out = Vec::new();
    for row in season_rows {
        let Some(season) = row
            .get("number")
            .or_else(|| row.get("season"))
            .or_else(|| row.get("seasonNumber"))
            .and_then(Value::as_i64)
        else {
            continue;
        };
        let listed = row
            .get("episodeCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let ready = available.iter().filter(|(s, e)| *s == season && *e > 0 && (listed <= 0 || *e <= listed)).count() as i64;
        let pending = queued.difference(&available).filter(|(s, e)| *s == season && *e > 0 && (listed <= 0 || *e <= listed)).count();
        let total = listed.max(0);
        let missing = (total - ready).max(0);
        let name = row
            .get("name")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                if season == 0 {
                    "Specials".into()
                } else {
                    format!("Season {season}")
                }
            });
        out.push(json!({
            "season": season,
            "name": name,
            "episodeCount": (total > 0).then_some(total),
            "availableEpisodes": ready,
            "missingEpisodes": (total > 0).then_some(missing),
            "monitored": monitored && season != 0,
            "queuedEpisodes": pending,
            "status": if total > 0 && missing == 0 { "complete" } else if ready > 0 { "partial" } else if total == 0 { "unknown" } else { "missing" },
        }));
    }
    out
}

fn volume_job_matches(unit: &Value, key: &str, volume: i64) -> bool {
    let number = unit
        .get("volume")
        .or_else(|| unit.get("volumeNumber"))
        .and_then(Value::as_i64);
    if let Some(number) = number {
        return number == volume;
    }
    let key = key.to_ascii_lowercase();
    for prefix in ["v", "vol", "volume"] {
        if let Some(rest) = key.strip_prefix(prefix) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if !digits.is_empty() {
                return digits.parse::<i64>().ok() == Some(volume);
            }
        }
    }
    false
}

fn volume_breakdown(conn: &Connection, catalog_id: i64, item: &Value) -> Option<Vec<Value>> {
    let rows = jobs(conn, catalog_id);
    let available_jobs: Vec<(String, Value)> = rows
        .into_iter()
        .filter(|(_, _, state)| state == "available" || state == "importing")
        .map(|(key, unit, _)| (key, unit))
        .collect();
    if let Some(volumes) = item.get("volumes").and_then(Value::as_array) {
        let mut out = Vec::new();
        for (index, row) in volumes.iter().enumerate() {
            let number = row
                .get("number")
                .or_else(|| row.get("volume"))
                .and_then(Value::as_i64)
                .unwrap_or(index as i64 + 1);
            let chapters = row
                .get("chapters")
                .and_then(Value::as_array)
                .map(|values| values.len() as i64)
                .or_else(|| row.get("chapterCount").and_then(Value::as_i64))
                .unwrap_or(0);
            let ready = available_jobs
                .iter()
                .filter(|(key, unit)| volume_job_matches(unit, key, number))
                .count() as i64;
            let total = chapters.max(ready);
            let missing = (total - ready).max(0);
            out.push(json!({
                "volume": number,
                "name": row.get("title").or_else(|| row.get("name")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("Volume {number}")),
                "chapterCount": total,
                "availableChapters": ready,
                "missingChapters": missing,
                "status": if total > 0 && missing == 0 { "complete" } else if ready > 0 { "partial" } else if total == 0 { "unknown" } else { "missing" },
            }));
        }
        return Some(out);
    }
    if let Some(books) = item.get("books").and_then(Value::as_array) {
        let mut out = Vec::new();
        for (index, row) in books.iter().enumerate() {
            let number = row
                .get("position")
                .or_else(|| row.get("number"))
                .and_then(Value::as_i64)
                .unwrap_or(index as i64 + 1);
            let ready = available_jobs
                .iter()
                .filter(|(key, unit)| volume_job_matches(unit, key, number) || key == &format!("volume:{number}"))
                .count()
                > 0;
            out.push(json!({
                "volume": number,
                "name": row.get("title").or_else(|| row.get("name")).and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| format!("Volume {number}")),
                "chapterCount": 1,
                "availableChapters": if ready { 1 } else { 0 },
                "missingChapters": if ready { 0 } else { 1 },
                "status": if ready { "complete" } else { "missing" },
            }));
        }
        return Some(out);
    }
    let series_ref = item
        .get("seriesRef")
        .or_else(|| item.get("series").and_then(|series| series.get("ref")))
        .or_else(|| item.pointer("/series/name"))
        .and_then(Value::as_str)?;
    let mut stmt = conn
        .prepare("SELECT id,title,kind,metadata FROM catalog ORDER BY id")
        .ok()?;
    let mut rows_out: Vec<(i64, i64, String, bool)> = Vec::new();
    let catalog_rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .ok()?;
    for row in catalog_rows.filter_map(Result::ok) {
        let (id, title, kind, raw) = row;
        let meta: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        let meta_ref = meta
            .get("seriesRef")
            .or_else(|| meta.get("series").and_then(|series| series.get("ref")))
            .or_else(|| meta.pointer("/series/name"))
            .and_then(Value::as_str);
        if meta_ref != Some(series_ref) && id != catalog_id {
            continue;
        }
        let position = meta
            .get("seriesPosition")
            .or_else(|| meta.get("volume"))
            .or_else(|| meta.get("number"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let ready = if !table_exists(conn, "acquisition_job") {
            false
        } else {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM acquisition_job WHERE catalog_id=? AND state IN ('available','importing') AND detached=0)",
                [id],
                |row| row.get::<_, bool>(0),
            )
            .unwrap_or(false)
        };
        if !rows_out.iter().any(|(existing, ..)| *existing == id) {
            rows_out.push((position, id, if title.is_empty() { format!("{kind} #{id}") } else { title }, ready));
        }
    }
    rows_out.sort_by_key(|(position, id, _, _)| (*position, *id));
    Some(
        rows_out
            .into_iter()
            .enumerate()
            .map(|(index, (position, id, title, ready))| {
                let volume = if position > 0 { position } else { index as i64 + 1 };
                json!({
                    "volume": volume,
                    "catalogId": id,
                    "name": title,
                    "chapterCount": 1,
                    "availableChapters": if ready { 1 } else { 0 },
                    "missingChapters": if ready { 0 } else { 1 },
                    "status": if ready { "complete" } else { "missing" },
                })
            })
            .collect(),
    )
}

/// Full breakdown for a title: season rows for television/anime, volume rows
/// for reading series or metadata volumes.
pub fn breakdown(conn: &Connection, catalog_id: i64) -> Result<Value, String> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT kind,title,metadata FROM catalog WHERE id=?",
            [catalog_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((kind, title, raw)) = row else {
        return Err("Title not found.".to_string());
    };
    let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    if let Some(object) = item.as_object_mut() {
        object.insert("kind".into(), json!(kind));
        object.entry("title").or_insert(json!(title));
    }
    let (breakdown_type, items) = if matches!(kind.as_str(), "tv" | "anime") {
        ("seasons", season_breakdown(conn, catalog_id, &item))
    } else if let Some(rows) = volume_breakdown(conn, catalog_id, &item) {
        ("volumes", rows)
    } else {
        ("", Vec::new())
    };
    let known = breakdown_type != "seasons" || items.iter().all(|row| row["episodeCount"].is_number());
    let total: i64 = items
        .iter()
        .map(|row| {
            row.get(if breakdown_type == "seasons" { "episodeCount" } else { "chapterCount" })
                .and_then(Value::as_i64)
                .unwrap_or(0)
        })
        .sum();
    let available: i64 = items
        .iter()
        .map(|row| {
            row.get(if breakdown_type == "seasons" { "availableEpisodes" } else { "availableChapters" })
                .and_then(Value::as_i64)
                .unwrap_or(0)
        })
        .sum();
    Ok(json!({
        "catalogId": catalog_id,
        "kind": kind,
        "title": title,
        "breakdownType": if breakdown_type.is_empty() { Value::Null } else { json!(breakdown_type) },
        "items": items,
        "summary": {
            "total": known.then_some(total),
            "available": available,
            "missing": known.then_some((total - available).max(0)),
            "units": items.len(),
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,detached INTEGER DEFAULT 0);
             INSERT INTO catalog VALUES(1,'tv','Show','{\"seasonList\":[{\"number\":1,\"episodeCount\":3},{\"number\":2,\"episodeCount\":2}]}');
             INSERT INTO acquisition_job VALUES(1,1,'s01e01','{\"season\":1,\"episode\":1}','available',0),(2,1,'s01e02','{\"season\":1,\"episode\":2}','available',0),(3,1,'s01e03','{\"season\":1,\"episode\":3}','queued',0);",
        )
        .unwrap();
        conn
    }

    #[test]
    fn owned_episodes_do_not_define_unknown_season_totals() {
        let conn = conn();
        for metadata in [json!({}), json!({"seasonList":[{"number":1}]}),
            json!({"seasonList":[{"number":1,"episodeCount":0},{"number":2,"episodeCount":2}]})] {
            conn.execute("UPDATE catalog SET metadata=? WHERE id=1", [metadata.to_string()]).unwrap();
            let detail = breakdown(&conn, 1).unwrap();
            assert_eq!(detail["summary"]["available"], 2);
            assert!(detail["summary"]["total"].is_null());
            assert!(detail["summary"]["missing"].is_null());
            assert_eq!(detail["items"][0]["status"], "partial");
            assert!(detail["items"][0]["episodeCount"].is_null());
        }
    }

    #[test]
    fn seasons_report_missing_episodes() {
        let conn = conn();
        let value = breakdown(&conn, 1).unwrap();
        assert_eq!(value["breakdownType"], "seasons");
        assert_eq!(value["items"].as_array().unwrap().len(), 2);
        assert_eq!(value["items"][0]["availableEpisodes"], 2);
        assert_eq!(value["items"][0]["missingEpisodes"], 1);
        assert_eq!(value["items"][0]["status"], "partial");
        assert_eq!(value["items"][1]["missingEpisodes"], 2);
        assert_eq!(value["summary"]["total"], 5);
        assert_eq!(value["summary"]["available"], 2);
    }

    #[test]
    fn volumes_report_chapter_progress() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,metadata TEXT);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY,catalog_id INTEGER,unit_key TEXT,unit TEXT,state TEXT,detached INTEGER DEFAULT 0);
             INSERT INTO catalog VALUES(2,'manga','Series','{\"volumes\":[{\"number\":1,\"title\":\"One\",\"chapters\":[{},{}]},{\"number\":2,\"title\":\"Two\",\"chapters\":[{}]}]}');
             INSERT INTO acquisition_job VALUES(1,2,'v1','{\"volume\":1,\"chapterId\":1}','available',0),(2,2,'v1c2','{\"volume\":1,\"chapterId\":2}','available',0);",
        )
        .unwrap();
        let value = breakdown(&conn, 2).unwrap();
        assert_eq!(value["breakdownType"], "volumes");
        assert_eq!(value["items"][0]["status"], "complete");
        assert_eq!(value["items"][1]["missingChapters"], 1);
        assert_eq!(value["summary"]["total"], 3);
        assert_eq!(value["summary"]["available"], 2);
        assert!(breakdown(&conn, 999).is_err());
    }
}
