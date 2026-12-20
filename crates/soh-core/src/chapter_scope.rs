//! Account-owned chapter ranges for verified native series.
//! Mirrors Python `chapter_scope.py`.

use std::cmp::Ordering;

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS request_chapter_scope(\
    request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,\
    policy TEXT NOT NULL)";

fn decimal_places(text: &str) -> i32 {
    let lower = text.to_ascii_lowercase();
    let (mantissa, exponent) = lower
        .split_once('e')
        .map(|(m, e)| (m, e.parse::<i32>().unwrap_or(0)))
        .unwrap_or((lower.as_str(), 0));
    let fraction = mantissa
        .split_once('.')
        .map(|(_, f)| f.trim_end_matches('0').len())
        .unwrap_or(0);
    (fraction as i32 - exponent).max(0)
}

pub fn chapter_number(value: &Value) -> Result<Value, String> {
    let Value::Number(number) = value else {
        return Err("Choose a chapter number between 0 and 999999.".to_string());
    };
    let Some(n) = number
        .as_f64()
        .filter(|n| n.is_finite() && (0.0..=999_999.0).contains(n))
    else {
        return Err("Choose a chapter number between 0 and 999999.".to_string());
    };
    if decimal_places(&number.to_string()) > 3 {
        return Err("Chapter numbers support up to three decimal places.".to_string());
    }
    if n.fract() == 0.0 {
        Ok(json!(n as i64))
    } else {
        Ok(value.clone())
    }
}

pub fn get(db: &Connection, request_id: i64) -> Result<Option<Value>, String> {
    let raw: Option<String> = db
        .query_row(
            "SELECT policy FROM request_chapter_scope WHERE request_id=?",
            params![request_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    raw.map(|text| serde_json::from_str(&text).map_err(|e| e.to_string()))
        .transpose()
}

pub fn includes(policy: Option<&Value>, unit: &Value) -> bool {
    let Some(policy) = policy.filter(|p| truthy(Some(p))) else {
        return true;
    };
    if unit.get("sourceMangaId") != policy.get("source") {
        return false;
    }
    let Some(number) = unit.get("number").and_then(Value::as_f64) else {
        return false;
    };
    policy
        .get("ranges")
        .and_then(Value::as_array)
        .is_some_and(|ranges| {
            ranges.iter().any(|range| {
                range.as_array().is_some_and(|pair| {
                    pair.len() == 2
                        && pair[0].as_f64().is_some_and(|start| start <= number)
                        && pair[1].as_f64().is_some_and(|end| number <= end)
                })
            })
        })
}

pub fn cutover_allows(
    db: &Connection,
    catalog_id: i64,
    migration: Option<&Value>,
    unit: &Value,
) -> Result<bool, String> {
    let Some(migration) = migration.filter(|m| !m.is_null()) else {
        return Ok(false);
    };
    let Some(chapter) = unit
        .get("chapterId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Ok(false);
    };
    if unit
        .get("_native")
        .and_then(|v| v.get("id"))
        .and_then(Value::as_str)
        != Some(chapter)
        || unit.get("sourceMangaId") != migration.get("sourceKey")
        || unit.get("key").and_then(Value::as_str) != Some(format!("chapter:{chapter}").as_str())
    {
        return Ok(false);
    }
    let number = chapter_number(unit.get("number").unwrap_or(&Value::Null))?;
    let number_f = number.as_f64().unwrap();
    let after = migration
        .get("after")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if number_f <= after
        || db
            .query_row(
                "SELECT 1 FROM native_cutover_chapter WHERE catalog_id=? AND chapter_id=?",
                params![catalog_id, chapter],
                |_| Ok(()),
            )
            .optional()
            .map_err(|e| e.to_string())?
            .is_some()
    {
        return Ok(false);
    }
    let conflict = db
        .query_row(
            "SELECT 1 FROM acquisition_job WHERE catalog_id=? \
             AND json_valid(unit) AND json_type(unit,'$._native')='object' \
             AND json_extract(unit,'$.number')=? AND unit_key<>? \
             UNION ALL SELECT 1 FROM acquisition_job WHERE catalog_id=? AND unit_key=? \
             AND json_extract(unit,'$.number')<>? LIMIT 1",
            params![
                catalog_id,
                number_f,
                unit["key"].as_str().unwrap(),
                catalog_id,
                unit["key"].as_str().unwrap(),
                number_f
            ],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    Ok(!conflict)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(Value::String(v)) => !v.is_empty(),
        Some(Value::Array(v)) => !v.is_empty(),
        Some(Value::Object(v)) => !v.is_empty(),
        Some(Value::Number(v)) => v.as_f64() != Some(0.0),
    }
}

pub fn save(
    db: &Connection,
    request_id: i64,
    item: &Value,
    selection: &Value,
    existing: bool,
) -> Result<(), String> {
    let binding = item.get("nativeSource").and_then(Value::as_object);
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if !["manga", "manhwa", "webtoon"].contains(&kind)
        || !truthy(binding.and_then(|b| b.get("key")))
    {
        return Err("Chapter ranges require a series with a built-in reading source.".to_string());
    }
    if selection == "all" {
        db.execute(
            "DELETE FROM request_chapter_scope WHERE request_id=?",
            params![request_id],
        )
        .map_err(|e| e.to_string())?;
        return Ok(());
    }
    let Some(selection) = selection
        .as_object()
        .filter(|o| o.len() == 2 && o.contains_key("from") && o.contains_key("through"))
    else {
        return Err("Choose the first and last chapter to monitor.".to_string());
    };
    let start = chapter_number(&selection["from"])?;
    let end = chapter_number(&selection["through"])?;
    let start_n = start.as_f64().unwrap();
    let end_n = end.as_f64().unwrap();
    if item
        .get("nativeMigration")
        .and_then(|m| m.get("after"))
        .and_then(Value::as_f64)
        .is_some_and(|after| start_n <= after)
    {
        return Err(
            "Choose a range after the chapter protected during source migration.".to_string(),
        );
    }
    if start_n > end_n {
        return Err("The last chapter must be at or after the first.".to_string());
    }
    let previous = get(db, request_id)?;
    if existing && previous.is_none() {
        return Err("Your request already monitors the whole series.".to_string());
    }
    let source = binding.unwrap()["key"].clone();
    if previous
        .as_ref()
        .is_some_and(|p| p.get("source") != Some(&source))
    {
        return Err(
            "The source changed. Review this series before adding more chapters.".to_string(),
        );
    }
    let mut ranges: Vec<Vec<Value>> = previous
        .as_ref()
        .and_then(|p| p.get("ranges"))
        .and_then(Value::as_array)
        .map(|rows| rows.iter().filter_map(|r| r.as_array().cloned()).collect())
        .unwrap_or_default();
    ranges.push(vec![start, end]);
    ranges.sort_by(|a, b| {
        a[0].as_f64()
            .partial_cmp(&b[0].as_f64())
            .unwrap_or(Ordering::Equal)
    });
    let mut merged: Vec<Vec<Value>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut() {
            if range[0].as_f64().unwrap() <= last[1].as_f64().unwrap() {
                if range[1].as_f64().unwrap() > last[1].as_f64().unwrap() {
                    last[1] = range[1].clone();
                }
                continue;
            }
        }
        merged.push(range);
    }
    if merged.len() > 64 {
        return Err("Choose up to 64 separate chapter ranges.".to_string());
    }
    let policy = json!({"source": source, "ranges": merged});
    db.execute(
        "INSERT INTO request_chapter_scope VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET policy=excluded.policy",
        params![request_id, serde_json::to_string(&policy).unwrap()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use serde_json::json;

    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE request(id INTEGER PRIMARY KEY);\
             INSERT INTO request VALUES(1),(2);\
             CREATE TABLE native_cutover_chapter(catalog_id INTEGER,chapter_id TEXT);\
             CREATE TABLE acquisition_job(catalog_id INTEGER,unit_key TEXT,unit TEXT);",
        )
        .unwrap();
        db.execute_batch(SCHEMA).unwrap();
        db
    }

    #[test]
    fn chapter_numbers_validate_bounds_and_precision() {
        assert_eq!(chapter_number(&json!(12)).unwrap(), json!(12));
        assert_eq!(chapter_number(&json!(12.125)).unwrap(), json!(12.125));
        assert_eq!(chapter_number(&json!(12.0)).unwrap(), json!(12));
        assert_eq!(chapter_number(&json!(0.001)).unwrap(), json!(0.001));
        assert_eq!(
            chapter_number(&json!(12.1234)).unwrap_err(),
            "Chapter numbers support up to three decimal places."
        );
        assert_eq!(
            chapter_number(&json!(-1)).unwrap_err(),
            "Choose a chapter number between 0 and 999999."
        );
        assert!(chapter_number(&json!(true)).is_err());
    }

    #[test]
    fn save_merges_ranges_and_includes_only_matching_source() {
        let db = db();
        let item = json!({"kind":"manga","nativeSource":{"key":"publisher:1"}});
        save(&db, 1, &item, &json!({"from": 1, "through": 3}), false).unwrap();
        save(&db, 1, &item, &json!({"from": 3, "through": 5.5}), true).unwrap();
        let policy = get(&db, 1).unwrap().unwrap();
        assert_eq!(policy, json!({"source":"publisher:1","ranges":[[1,5.5]]}));
        assert!(includes(
            Some(&policy),
            &json!({"sourceMangaId":"publisher:1","number":4})
        ));
        assert!(!includes(
            Some(&policy),
            &json!({"sourceMangaId":"other","number":4})
        ));
        save(&db, 1, &item, &json!("all"), true).unwrap();
        assert_eq!(get(&db, 1).unwrap(), None);
        assert!(includes(None, &json!({})));
    }

    #[test]
    fn save_rejects_invalid_series_ranges_and_existing_whole_series() {
        let db = db();
        let item = json!({"kind":"manga","nativeSource":{"key":"publisher:1"}});
        assert_eq!(
            save(&db, 1, &json!({"kind":"book"}), &json!("all"), false).unwrap_err(),
            "Chapter ranges require a series with a built-in reading source."
        );
        assert_eq!(
            save(&db, 1, &item, &json!({"from":5,"through":4}), false).unwrap_err(),
            "The last chapter must be at or after the first."
        );
        assert_eq!(
            save(&db, 1, &item, &json!({"from":1}), false).unwrap_err(),
            "Choose the first and last chapter to monitor."
        );
        assert_eq!(
            save(&db, 1, &item, &json!({"from":1,"through":2}), true).unwrap_err(),
            "Your request already monitors the whole series."
        );
        let migrated = json!({"kind":"webtoon","nativeSource":{"key":"publisher:1"},"nativeMigration":{"after":10}});
        assert_eq!(
            save(&db, 2, &migrated, &json!({"from":10,"through":12}), false).unwrap_err(),
            "Choose a range after the chapter protected during source migration."
        );
    }

    #[test]
    fn cutover_preserves_native_identity_and_rejects_conflicts() {
        let db = db();
        let migration = json!({"sourceKey":"publisher:1","after":10});
        let unit = json!({"chapterId":"c11","_native":{"id":"c11"},"sourceMangaId":"publisher:1","key":"chapter:c11","number":11});
        assert!(cutover_allows(&db, 7, Some(&migration), &unit).unwrap());
        db.execute("INSERT INTO native_cutover_chapter VALUES(7,'c11')", [])
            .unwrap();
        assert!(!cutover_allows(&db, 7, Some(&migration), &unit).unwrap());
        db.execute("DELETE FROM native_cutover_chapter", [])
            .unwrap();
        db.execute(
            "INSERT INTO acquisition_job VALUES(7,'chapter:other',?)",
            params![json!({"_native":{},"number":11}).to_string()],
        )
        .unwrap();
        assert!(!cutover_allows(&db, 7, Some(&migration), &unit).unwrap());
    }
}
