//! Reviewed alternate release numbers attached to canonical episode IDs.
//! Mirrors Python `episode_numbering.py`.
use std::collections::{BTreeMap, BTreeSet};

use rand::RngCore;
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS episode_numbering(catalog_id INTEGER NOT NULL,season INTEGER NOT NULL,episode INTEGER NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(catalog_id,season,episode));\
CREATE TABLE IF NOT EXISTS episode_numbering_revision(catalog_id INTEGER PRIMARY KEY,revision TEXT NOT NULL,scheme TEXT NOT NULL DEFAULT 'canonical');";

pub fn initialize(db: &Connection) -> Result<(), String> {
    db.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let mut stmt = db
        .prepare("PRAGMA table_info(episode_numbering_revision)")
        .map_err(|e| e.to_string())?;
    let columns: Vec<String> = stmt
        .query_map([], |r| r.get(1))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    if !columns.iter().any(|c| c == "scheme") {
        db.execute("ALTER TABLE episode_numbering_revision ADD COLUMN scheme TEXT NOT NULL DEFAULT 'canonical'", []).map_err(|e|e.to_string())?;
    }
    Ok(())
}

pub fn revision(db: &Connection, catalog_id: i64) -> Result<String, String> {
    db.query_row(
        "SELECT revision FROM episode_numbering_revision WHERE catalog_id=?",
        params![catalog_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
    .map(|v| v.unwrap_or_else(|| "default".to_string()))
}

fn scheme(db: &Connection, catalog_id: i64) -> Result<String, String> {
    db.query_row(
        "SELECT scheme FROM episode_numbering_revision WHERE catalog_id=?",
        params![catalog_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|e| e.to_string())
    .map(|v| v.unwrap_or_else(|| "canonical".to_string()))
}

pub fn apply(db: &Connection, catalog_id: i64, unit: &Value) -> Result<Value, String> {
    let mut value = unit.as_object().cloned().unwrap_or_default();
    value.insert(
        "_numberingSignature".into(),
        json!(revision(db, catalog_id)?),
    );
    value.insert("_numberingScheme".into(), json!(scheme(db, catalog_id)?));
    value.remove("scene");
    value.remove("absolute");
    value.remove("absoluteVerified");
    value.insert("dateUnique".into(), json!(false));
    if let (Some(season), Some(episode)) = (
        value.get("season").and_then(Value::as_i64),
        value.get("episode").and_then(Value::as_i64),
    ) {
        let raw:Option<String>=db.query_row("SELECT payload FROM episode_numbering WHERE catalog_id=? AND season=? AND episode=?",params![catalog_id,season,episode],|r|r.get(0)).optional().map_err(|e|e.to_string())?;
        if let Some(raw) = raw {
            let mapping: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
            let canonical = value.get("episodeId");
            if mapping.get("canonicalId").is_some_and(|id| !id.is_null())
                && (canonical.is_none() || canonical == mapping.get("canonicalId"))
            {
                value.insert("episodeId".into(), mapping["canonicalId"].clone());
                if mapping
                    .get("scene")
                    .is_some_and(|v| !v.is_null() && v != &Value::Bool(false))
                {
                    value.insert("scene".into(), mapping["scene"].clone());
                }
                if mapping.get("absolute").is_some_and(|v| !v.is_null()) {
                    value.insert("absolute".into(), mapping["absolute"].clone());
                    value.insert("absoluteVerified".into(), json!(true));
                }
                if let Some(date) = mapping.get("airDate").and_then(Value::as_str) {
                    if value.get("airDate").and_then(Value::as_str).unwrap_or(date) == date {
                        value.insert("airDate".into(), json!(date));
                        value.insert("dateUnique".into(), json!(true));
                    }
                }
            }
        }
    }
    if let Some(pack) = value.get("_pack").and_then(Value::as_array).cloned() {
        let rows = pack
            .iter()
            .map(|r| apply(db, catalog_id, r))
            .collect::<Result<Vec<_>, _>>()?;
        value.insert("_pack".into(), Value::Array(rows));
    }
    if let Some(seasons) = value.get("packSeasons").and_then(Value::as_object).cloned() {
        let mut mapped = Map::new();
        for (k, rows) in seasons {
            let Some(rows) = rows.as_array() else {
                continue;
            };
            mapped.insert(
                k,
                Value::Array(
                    rows.iter()
                        .map(|r| apply(db, catalog_id, r))
                        .collect::<Result<Vec<_>, _>>()?,
                ),
            );
        }
        value.insert("packSeasons".into(), Value::Object(mapped));
    }
    value.remove("seasonOffsets");
    Ok(Value::Object(value))
}

fn valid_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || b.iter()
            .enumerate()
            .any(|(i, c)| i != 4 && i != 7 && !c.is_ascii_digit())
    {
        return false;
    }
    let y = s[0..4].parse::<i32>().ok();
    let m = s[5..7].parse::<u32>().ok();
    let d = s[8..10].parse::<u32>().ok();
    let (Some(y), Some(m), Some(d)) = (y, m, d) else {
        return false;
    };
    if !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let leap = y % 4 == 0 && y % 100 != 0 || y % 400 == 0;
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d <= max
}

pub fn validate(
    rows: &Value,
    canonical: &BTreeMap<i64, Value>,
    dates: Option<&BTreeMap<i64, String>>,
) -> Result<BTreeMap<i64, Value>, String> {
    let rows = rows
        .as_array()
        .filter(|r| r.len() <= 50)
        .ok_or_else(|| "Save at most one episode page at a time.".to_string())?;
    let mut result = BTreeMap::new();
    for row in rows {
        let Some(o) = row.as_object() else {
            return Err("Check the episode mapping fields.".into());
        };
        let allowed = ["episode", "sceneSeason", "sceneEpisode", "absolute", "date"];
        if o.keys().any(|k| !allowed.contains(&k.as_str()))
            || !["episode", "sceneSeason", "sceneEpisode", "absolute"]
                .iter()
                .all(|k| o.contains_key(*k))
        {
            return Err("Check the episode mapping fields.".into());
        }
        let Some(number) = o["episode"].as_i64() else {
            return Err("Choose distinct listed canonical episodes.".into());
        };
        if !canonical.contains_key(&number) || result.contains_key(&number) {
            return Err("Choose distinct listed canonical episodes.".into());
        }
        let ss = &o["sceneSeason"];
        let se = &o["sceneEpisode"];
        if ss.is_null() != se.is_null() {
            return Err("Enter both alternate season and episode numbers.".into());
        }
        let scene = if ss.is_null() {
            Value::Null
        } else {
            let (Some(a), Some(b)) = (ss.as_i64(), se.as_i64()) else {
                return Err("Check alternate episode numbers.".into());
            };
            if !(0..=1000).contains(&a) || !(1..=10000).contains(&b) {
                return Err("Check alternate episode numbers.".into());
            }
            json!({"season":a,"episode":b})
        };
        let absolute = if o["absolute"].is_null() {
            Value::Null
        } else {
            let Some(a) = o["absolute"].as_i64() else {
                return Err("Check the absolute episode number.".into());
            };
            if !(1..=10000).contains(&a) {
                return Err("Check the absolute episode number.".into());
            }
            json!(a)
        };
        let date_flag = match o.get("date") {
            None => false,
            Some(Value::Bool(v)) => *v,
            _ => return Err("Confirm the daily air-date mapping.".into()),
        };
        let air = if date_flag {
            let Some(date) = dates
                .and_then(|d| d.get(&number))
                .filter(|d| valid_iso_date(d))
            else {
                return Err("A verified catalog air date is required for daily matching.".into());
            };
            json!(date)
        } else {
            Value::Null
        };
        result.insert(number,json!({"canonicalId":canonical[&number],"scene":scene,"absolute":absolute,"airDate":air}));
    }
    Ok(result)
}

pub fn save(
    db: &Connection,
    catalog_id: i64,
    season: i64,
    rows: &Value,
    canonical: &BTreeMap<i64, Value>,
    expected: &str,
    dates: Option<&BTreeMap<i64, String>>,
) -> Result<String, String> {
    let changes = validate(rows, canonical, dates)?;
    if revision(db, catalog_id)? != expected {
        return Err("Episode numbering changed. Reload before saving.".into());
    }
    if changes.is_empty() {
        return Ok(expected.to_string());
    }
    let mut all: BTreeMap<(i64, i64), Value> = BTreeMap::new();
    {
        let mut stmt = db
            .prepare("SELECT season,episode,payload FROM episode_numbering WHERE catalog_id=?")
            .map_err(|e| e.to_string())?;
        let got = stmt
            .query_map(params![catalog_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in got {
            let (s, e, p) = row.map_err(|e| e.to_string())?;
            all.insert((s, e), serde_json::from_str(&p).map_err(|e| e.to_string())?);
        }
    }
    for (e, m) in changes {
        if m["scene"].is_null() && m["absolute"].is_null() && m["airDate"].is_null() {
            all.remove(&(season, e));
        } else {
            all.insert((season, e), m);
        }
    }
    if all.len() > 5000 {
        return Err("This title exceeds the reviewed mapping limit.".into());
    }
    let mut scenes = BTreeSet::new();
    let mut absolute = BTreeSet::new();
    let mut air_dates = BTreeSet::new();
    for m in all.values() {
        if let Some(s) = m["scene"].as_object() {
            let pair = (
                s["season"].as_i64().unwrap(),
                s["episode"].as_i64().unwrap(),
            );
            if !scenes.insert(pair) {
                return Err(
                    "Two canonical episodes cannot share an alternate episode number.".into(),
                );
            }
        }
        if let Some(a) = m["absolute"].as_i64() {
            if !absolute.insert(a) {
                return Err("Two canonical episodes cannot share an absolute number.".into());
            }
        }
        if let Some(d) = m["airDate"].as_str() {
            if !air_dates.insert(d.to_string()) {
                return Err("Two canonical episodes cannot share a daily release date.".into());
            }
        }
    }
    db.execute(
        "DELETE FROM episode_numbering WHERE catalog_id=?",
        params![catalog_id],
    )
    .map_err(|e| e.to_string())?;
    for ((s, e), m) in &all {
        db.execute(
            "INSERT INTO episode_numbering VALUES(?,?,?,?)",
            params![catalog_id, s, e, serde_json::to_string(m).unwrap()],
        )
        .map_err(|e| e.to_string())?;
    }
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    let stamp = bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let mode = if scenes.is_empty() {
        "canonical"
    } else {
        "alternate"
    };
    db.execute("INSERT INTO episode_numbering_revision(catalog_id,revision,scheme) VALUES(?,?,?) ON CONFLICT(catalog_id) DO UPDATE SET revision=excluded.revision,scheme=excluded.scheme",params![catalog_id,stamp,mode]).map_err(|e|e.to_string())?;
    if let Ok(mut stmt) =
        db.prepare("SELECT id,unit,state FROM acquisition_job WHERE catalog_id=? AND detached=0")
    {
        let jobs = stmt
            .query_map(params![catalog_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        for (id, unit, state) in jobs {
            let parsed: Value = serde_json::from_str(&unit).map_err(|e| e.to_string())?;
            db.execute(
                "UPDATE acquisition_job SET unit=? WHERE id=?",
                params![
                    serde_json::to_string(&apply(db, catalog_id, &parsed)?).unwrap(),
                    id
                ],
            )
            .map_err(|e| e.to_string())?;
            if !["available", "expanded", "monitoring"].contains(&state.as_str()) {
                db.execute("UPDATE acquisition_release SET payload=json_set(payload,'$.assessment.eligible',json('false'),'$.assessment.selectable',json('false'),'$.assessment.reasons',json('[\"Episode numbering changed; refresh versions\"]')) WHERE job_id=?",params![id]).map_err(|e|e.to_string())?;
            }
        }
    }
    Ok(stamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    #[test]
    fn validates_mapping_fields_and_dates() {
        let canonical = BTreeMap::from([(1, json!("ep-1"))]);
        let dates = BTreeMap::from([(1, "2024-02-29".to_string())]);
        let result = validate(
            &json!([{"episode":1,"sceneSeason":2,"sceneEpisode":3,"absolute":7,"date":true}]),
            &canonical,
            Some(&dates),
        )
        .unwrap();
        assert_eq!(result[&1]["airDate"], "2024-02-29");
        assert_eq!(
            validate(
                &json!([{"episode":1,"sceneSeason":2,"sceneEpisode":null,"absolute":null}]),
                &canonical,
                None
            )
            .unwrap_err(),
            "Enter both alternate season and episode numbers."
        );
    }
    #[test]
    fn saves_and_applies_reviewed_numbering() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        let canonical = BTreeMap::from([(1, json!("ep-1"))]);
        let stamp = save(
            &conn,
            8,
            1,
            &json!([{"episode":1,"sceneSeason":2,"sceneEpisode":3,"absolute":7}]),
            &canonical,
            "default",
            None,
        )
        .unwrap();
        assert_ne!(stamp, "default");
        let unit = apply(
            &conn,
            8,
            &json!({"season":1,"episode":1,"episodeId":"ep-1","scene":{"season":9,"episode":9}}),
        )
        .unwrap();
        assert_eq!(unit["scene"], json!({"season":2,"episode":3}));
        assert_eq!(unit["absoluteVerified"], true);
        assert_eq!(unit["_numberingScheme"], "alternate");
    }
    #[test]
    fn rejects_duplicate_release_numbers() {
        let conn = Connection::open_in_memory().unwrap();
        initialize(&conn).unwrap();
        let canonical = BTreeMap::from([(1, json!("a")), (2, json!("b"))]);
        let err=save(&conn,1,1,&json!([{"episode":1,"sceneSeason":1,"sceneEpisode":5,"absolute":null},{"episode":2,"sceneSeason":1,"sceneEpisode":5,"absolute":null}]),&canonical,"default",None).unwrap_err();
        assert_eq!(
            err,
            "Two canonical episodes cannot share an alternate episode number."
        );
    }
}
