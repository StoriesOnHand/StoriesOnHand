//! Per-protocol waiting periods for automatic indexer downloads.
//! Mirrors Python `release_timing.py`.

use fancy_regex::Regex;
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::sync::OnceLock;

pub const TAG_DELAYS_KEY: &str = "tag-release-delays";
pub const GRACE_HOURS_KEY: &str = "release-grace-hours";

fn clean_tag(input: &str) -> Result<String, String> {
    let name: String = input.trim().chars().filter(|c| !c.is_control()).collect();
    if name.is_empty() || name.chars().count() > 40 || name.contains(',') {
        return Err("Choose a tag name of 1–40 characters without commas.".to_string());
    }
    Ok(name)
}

fn validate_pair(usenet: Option<&Value>, torrent: Option<&Value>) -> Result<(i64, i64), String> {
    const ERR_RANGE: &str = "Use whole minutes from 0 to 10080 (one week).";
    let read = |value: Option<&Value>| -> Result<i64, String> {
        match value {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
                let v = n.as_i64().unwrap_or(-1);
                if (0..=10080).contains(&v) {
                    Ok(v)
                } else {
                    Err(ERR_RANGE.to_string())
                }
            }
            _ => Err(ERR_RANGE.to_string()),
        }
    };
    Ok((read(usenet)?, read(torrent)?))
}

/// Validate tag-scoped waiting-period rules (`tag`, `usenet`, `torrent`).
pub fn validate_tag_delays(value: &Value) -> Result<Value, String> {
    let rows = value
        .as_array()
        .ok_or_else(|| "Choose a list of tag waiting-period rules.".to_string())?;
    if rows.len() > 100 {
        return Err("Use at most 100 tag waiting-period rules.".to_string());
    }
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for row in rows {
        let object = row
            .as_object()
            .ok_or_else(|| "Choose a valid tag waiting-period rule.".to_string())?;
        if object
            .keys()
            .any(|k| !matches!(k.as_str(), "tag" | "usenet" | "torrent"))
        {
            return Err("Choose a valid tag waiting-period rule.".to_string());
        }
        let tag = clean_tag(
            object
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )?;
        if !seen.insert(tag.to_ascii_lowercase()) {
            return Err("Each tag can have one waiting-period rule.".to_string());
        }
        let (usenet, torrent) = validate_pair(object.get("usenet"), object.get("torrent"))?;
        out.push(json!({"tag": tag, "usenet": usenet, "torrent": torrent}));
    }
    Ok(Value::Array(out))
}

pub fn tag_delays(conn: &Connection) -> Value {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [TAG_DELAYS_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
    .and_then(|value| validate_tag_delays(&value).ok())
    .unwrap_or_else(|| json!([]))
}

/// Validate a pre-release grace period in hours (0–168). Accepts a number or
/// an object with `hours` / `graceHours`.
pub fn validate_grace_hours(value: &Value) -> Result<f64, String> {
    const ERR: &str = "Choose a pre-release grace period from 0 to 168 hours.";
    let hours = match value {
        Value::Number(n) => n.as_f64(),
        Value::Object(o) => o
            .get("hours")
            .or_else(|| o.get("graceHours"))
            .and_then(Value::as_f64),
        _ => None,
    };
    match hours {
        Some(v) if v.is_finite() && (0.0..=168.0).contains(&v) => Ok(v),
        _ => Err(ERR.to_string()),
    }
}

pub fn read_grace_hours(conn: &Connection) -> f64 {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [GRACE_HOURS_KEY],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|raw| raw.trim().parse::<f64>().ok())
    .filter(|v| v.is_finite() && *v >= 0.0)
    .unwrap_or(0.0)
}

pub fn save_grace_hours(conn: &Connection, value: &Value) -> Result<f64, String> {
    let hours = validate_grace_hours(value)?;
    conn.execute(
        "INSERT INTO engine_setting VALUES(?, ?) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![GRACE_HOURS_KEY, hours.to_string()],
    )
    .map_err(|e| e.to_string())?;
    wake_waiters(conn, Some("age"), None).map_err(|e| e.to_string())?;
    Ok(hours)
}

/// Effective waiting periods including any tag-scoped override for the item's
/// current tags. Untagging drops the override on the next evaluation.
pub fn effective_for_tags(
    conn: &Connection,
    definition: Option<&Value>,
    tags: &[String],
) -> Value {
    let mut base = effective(conn, definition);
    if let Some(rows) = tag_delays(conn).as_array() {
        for rule in rows {
            let tag = rule.get("tag").and_then(Value::as_str).unwrap_or("");
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                continue;
            }
            if let Some(object) = base.as_object_mut() {
                object.insert("usenet".into(), rule["usenet"].clone());
                object.insert("torrent".into(), rule["torrent"].clone());
            }
            break;
        }
    }
    base
}

pub fn validate(delays: &Value) -> Result<Value, String> {
    const ERR_CHOOSE: &str = "Choose a waiting period for both download routes.";
    const ERR_RANGE: &str = "Use whole minutes from 0 to 10080 (one week).";
    let obj = delays.as_object().ok_or_else(|| ERR_CHOOSE.to_string())?;
    if obj.len() != 2 || !obj.contains_key("usenet") || !obj.contains_key("torrent") {
        return Err(ERR_CHOOSE.to_string());
    }
    for key in ["usenet", "torrent"] {
        match obj.get(key) {
            Some(Value::Number(n)) if n.is_i64() || n.is_u64() => {
                let v = n.as_i64().unwrap_or(-1);
                if !(0..=10080).contains(&v) {
                    return Err(ERR_RANGE.to_string());
                }
            }
            _ => return Err(ERR_RANGE.to_string()),
        }
    }
    Ok(delays.clone())
}

pub fn read(conn: &Connection) -> Result<Value, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='release-delays'",
            [],
            |row| row.get(0),
        )
        .ok();
    match raw {
        Some(text) => {
            let parsed: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
            validate(&parsed)
        }
        None => Ok(json!({"usenet": 0, "torrent": 0})),
    }
}

pub fn save(conn: &mut Connection, delays: &Value) -> Result<(), String> {
    let value = validate(delays)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if read(&tx)? == value {
        return Ok(());
    }
    tx.execute(
        "INSERT INTO engine_setting VALUES('release-delays', ?) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![serde_json::to_string(&value).map_err(|e| e.to_string())?],
    )
    .map_err(|e| e.to_string())?;
    wake_waiters(&tx, Some("age"), None).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(())
}

/// Waiting periods that apply to one video profile.
///
/// A profile definition may carry its own `releaseDelays` object; when it is
/// absent or invalid the administrator's global waiting periods apply. This is
/// evaluated at assessment time so changing either setting takes effect on the
/// next search without rewriting queued jobs.
pub fn effective(conn: &Connection, definition: Option<&Value>) -> Value {
    if let Some(value) = definition.and_then(|d| d.get("releaseDelays")) {
        if let Ok(valid) = validate(value) {
            return valid;
        }
    }
    read(conn).unwrap_or_else(|_| json!({"usenet": 0, "torrent": 0}))
}

/// Set or clear the per-profile waiting periods inside the stored profile
/// definition. `None` removes the override so the global setting applies.
pub fn set_profile_delays(
    conn: &Connection,
    profile_id: i64,
    delays: Option<&Value>,
) -> Result<Value, String> {
    let validated = match delays {
        Some(value) => Some(validate(value)?),
        None => None,
    };
    let raw: Option<String> = conn
        .query_row(
            "SELECT definition FROM quality_profile WHERE id=?",
            params![profile_id],
            |row| row.get(0),
        )
        .ok();
    let raw = raw.ok_or_else(|| "Choose a video profile.".to_string())?;
    let mut definition: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let object = definition
        .as_object_mut()
        .ok_or_else(|| "The selected video profile is unavailable.".to_string())?;
    match &validated {
        Some(value) => {
            object.insert("releaseDelays".into(), value.clone());
        }
        None => {
            object.remove("releaseDelays");
        }
    }
    conn.execute(
        "UPDATE quality_profile SET definition=? WHERE id=?",
        params![definition.to_string(), profile_id],
    )
    .map_err(|e| e.to_string())?;
    wake_waiters(conn, Some("age"), None).map_err(|e| e.to_string())?;
    Ok(definition)
}

/// Call in the worker's transaction after verifying the policy is current.
pub fn hold(
    conn: &Connection,
    job_id: i64,
    message: &str,
    reason: &str,
    due: Option<f64>,
) -> Result<(), String> {
    // jobs.update_in_transaction(job_id, state='waiting', message=message)
    let updated = now_epoch();
    conn.execute(
        "UPDATE acquisition_job SET state='waiting', message=?, updated=? WHERE id=?",
        params![message, updated, job_id],
    )
    .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR REPLACE INTO acquisition_timing_wait(job_id,reason,due,job_updated) \
         SELECT id,?,?,updated FROM acquisition_job WHERE id=?",
        params![reason, due, job_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn wake_waiters(conn: &Connection, reason: Option<&str>, now: Option<f64>) -> Result<(), String> {
    crate::release_dates::reclassify(conn, &crate::calendar::today_utc())?;
    let (clause, value_str, value_num): (&str, Option<String>, Option<f64>) = match reason {
        Some(r) => ("reason=?", Some(r.to_string()), None),
        None => ("due<=?", None, Some(now.unwrap_or_else(now_epoch))),
    };
    let sql = format!(
        "UPDATE acquisition_job SET state='retrying' \
         WHERE state='waiting' AND detached=0 AND id IN \
         (SELECT t.job_id FROM acquisition_timing_wait t JOIN acquisition_job j \
          ON j.id=t.job_id AND j.updated=t.job_updated WHERE t.{clause})"
    );
    let delete_sql = format!("DELETE FROM acquisition_timing_wait WHERE {clause}");
    let ignore_missing = |text: String| -> Result<(), String> {
        if text.contains("no such table") {
            Ok(())
        } else {
            Err(text)
        }
    };
    match (value_str, value_num) {
        (Some(s), _) => {
            if let Err(e) = conn.execute(&sql, params![s]) {
                ignore_missing(e.to_string())?;
            }
            if let Err(e) = conn.execute(&delete_sql, params![s]) {
                ignore_missing(e.to_string())?;
            }
        }
        (_, Some(n)) => {
            if let Err(e) = conn.execute(&sql, params![n]) {
                ignore_missing(e.to_string())?;
            }
            if let Err(e) = conn.execute(&delete_sql, params![n]) {
                ignore_missing(e.to_string())?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn now_epoch() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn iso_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| {
        Regex::new(
            r"(?x)^(?P<y>\d{4})-(?P<m>\d{2})-(?P<d>\d{2})[T ](?P<H>\d{2}):(?P<M>\d{2})(?::(?P<S>\d{2})(?:[.,](?P<f>\d{1,9}))?)?(?:Z|(?P<sign>[+-])(?P<oh>\d{2}):?(?P<om>\d{2})(?::?(?P<os>\d{2}))?)?$",
        )
        .unwrap()
    })
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Python `release_timing.published_at(value)`.
pub fn published_at(value: &Value) -> Option<f64> {
    let value = value.as_str()?;
    if value.chars().count() > 64 {
        return None;
    }
    let caps = iso_re().captures(value).ok().flatten()?;
    let g = |name: &str| -> Option<String> {
        caps.name(name)
            .map(|m| value[m.start()..m.end()].to_string())
    };
    let y: i64 = g("y")?.parse().ok()?;
    let mo: i64 = g("m")?.parse().ok()?;
    let d: i64 = g("d")?.parse().ok()?;
    let h: i64 = g("H")?.parse().ok()?;
    let mi: i64 = g("M")?.parse().ok()?;
    let s: i64 = g("S").and_then(|v| v.parse().ok()).unwrap_or(0);
    let frac: f64 = match g("f") {
        Some(f) => format!("0.{f}").parse().ok()?,
        None => 0.0,
    };
    if !(1..=12).contains(&mo) || d < 1 || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    // Timezone required; otherwise Python returns None for a naive datetime.
    let offset: i64 = if let Some(sign) = g("sign") {
        let oh: i64 = g("oh")?.parse().ok()?;
        let om: i64 = g("om")?.parse().ok()?;
        let os: i64 = g("os").and_then(|v| v.parse().ok()).unwrap_or(0);
        if oh > 23 || om > 59 || os > 59 {
            return None;
        }
        (oh * 3600 + om * 60 + os) * if sign == "-" { -1 } else { 1 }
    } else if value.ends_with('Z') || value.ends_with('z') {
        0
    } else {
        return None;
    };
    let epoch = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + s - offset;
    Some(epoch as f64 + frac)
}

pub fn format_utc(epoch: f64) -> String {
    let secs = epoch.floor() as i64;
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rem / 3600,
        (rem % 3600) / 60
    )
}

/// Python `release_timing.evaluate(release, delays, now)`.
pub fn evaluate(release: &Value, delays: &Value, now: Option<f64>) -> (Option<String>, Option<f64>) {
    let protocol = release.get("protocol").and_then(Value::as_str).unwrap_or("");
    let minutes = delays.get(protocol).and_then(Value::as_f64).unwrap_or(0.0);
    if minutes == 0.0 {
        return (None, None);
    }
    let published = release.get("published");
    let now = now.unwrap_or_else(now_epoch);
    let published_ok = match published {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|f| f.is_finite() && *f > 0.0 && *f <= now + 86400.0),
        _ => None,
    };
    let published = match published_ok {
        Some(p) => p,
        None => {
            return (
                Some(
                    "Release age is unknown; automatic selection needs a publication date".to_string(),
                ),
                None,
            )
        }
    };
    let ready = published + minutes * 60.0;
    if now < ready {
        return (
            Some(format!(
                "Waiting for release age until {}",
                format_utc(ready)
            )),
            Some(ready),
        );
    }
    (None, None)
}

/// Parse an item/unit date as an epoch: ISO datetime with timezone, or a
/// calendar date treated as midnight UTC.
pub fn target_epoch(value: &Value) -> Option<f64> {
    let text = value.as_str()?;
    if let Some(epoch) = published_at(value) {
        return Some(epoch);
    }
    let text = text.trim();
    if text.len() < 10 {
        return None;
    }
    let parts: Vec<&str> = text[..10].split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
    {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 || d > 31 {
        return None;
    }
    Some((days_from_civil(y, m, d) * 86400) as f64)
}

/// Reject a release published before its target air/release date, allowing a
/// configurable grace period in hours. Releases with an unknown publication
/// date or no target date are not rejected here.
pub fn pre_release_reason(
    release: &Value,
    item: &Value,
    unit: &Value,
    grace_hours: f64,
    _now: Option<f64>,
) -> Option<String> {
    let published = release
        .get("published")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let raw = unit
        .get("airDate")
        .or_else(|| unit.get("air_date"))
        .or_else(|| item.get("airDate"))
        .or_else(|| item.get("air_date"))
        .or_else(|| item.get("releaseDate"))
        .or_else(|| item.get("release_date"))
        .or_else(|| item.get("date"))?;
    let target = target_epoch(raw)?;
    let grace = grace_hours.max(0.0) * 3600.0;
    if published + grace < target {
        return Some("Release was published before its air date".to_string());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_requires_both_integers() {
        assert_eq!(
            validate(&json!({"usenet": 0, "torrent": 60})).unwrap(),
            json!({"usenet": 0, "torrent": 60})
        );
        assert_eq!(
            validate(&json!({"usenet": 0})).unwrap_err(),
            "Choose a waiting period for both download routes."
        );
        assert_eq!(
            validate(&json!({"usenet": 0.5, "torrent": 0})).unwrap_err(),
            "Use whole minutes from 0 to 10080 (one week)."
        );
        assert_eq!(
            validate(&json!({"usenet": 0, "torrent": 10081})).unwrap_err(),
            "Use whole minutes from 0 to 10080 (one week)."
        );
    }

    #[test]
    fn published_times_require_timezone() {
        assert_eq!(
            published_at(&json!("2020-01-01T00:00:00Z")),
            Some(1577836800.0)
        );
        assert_eq!(
            published_at(&json!("2020-01-01T02:00:00+02:00")),
            Some(1577836800.0)
        );
        assert_eq!(published_at(&json!("2020-01-01T00:00:00")), None);
        assert_eq!(published_at(&json!("2020-13-01T00:00:00Z")), None);
        assert_eq!(published_at(&json!(123)), None);
        assert_eq!(format_utc(1577836800.0), "2020-01-01 00:00 UTC");
    }

    #[test]
    fn profile_delays_override_global_and_can_be_cleared() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY, source_key TEXT NOT NULL UNIQUE,
               name TEXT NOT NULL, description TEXT NOT NULL, media_types TEXT NOT NULL,
               definition TEXT NOT NULL);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, state TEXT, detached INTEGER DEFAULT 0, updated REAL);
             CREATE TABLE acquisition_timing_wait(job_id INTEGER, reason TEXT, due REAL, job_updated REAL);
             INSERT INTO quality_profile VALUES(1,'gather:movie-balanced','4K Balanced','', '[\"movie\"]', '{\"preferredResolution\":2160}');",
        )
        .unwrap();
        // With no profile override, the global waiting periods apply.
        let (_, due) = evaluate(&json!({"protocol":"usenet","published":1000.0}), &effective(&conn, None), Some(1100.0));
        assert_eq!(due, None);

        save(&mut conn, &json!({"usenet": 10, "torrent": 0})).unwrap();
        let global = effective(&conn, None);
        assert_eq!(global, json!({"usenet": 10, "torrent": 0}));
        let profile_without_override = json!({"preferredResolution": 2160});
        assert_eq!(effective(&conn, Some(&profile_without_override)), global);

        let definition = set_profile_delays(&conn, 1, Some(&json!({"usenet": 0, "torrent": 30}))).unwrap();
        assert_eq!(definition["releaseDelays"], json!({"usenet": 0, "torrent": 30}));
        assert_eq!(effective(&conn, Some(&definition)), json!({"usenet": 0, "torrent": 30}));
        // Global setting is untouched by the profile override.
        assert_eq!(read(&conn).unwrap(), json!({"usenet": 10, "torrent": 0}));

        // An invalid stored object falls back to the global setting.
        let broken = json!({"releaseDelays": {"usenet": -5, "torrent": 0}});
        assert_eq!(effective(&conn, Some(&broken)), json!({"usenet": 10, "torrent": 0}));

        let cleared = set_profile_delays(&conn, 1, None).unwrap();
        assert!(cleared.get("releaseDelays").is_none());
        assert_eq!(effective(&conn, Some(&cleared)), json!({"usenet": 10, "torrent": 0}));
        assert!(set_profile_delays(&conn, 1, Some(&json!({"usenet": 0}))).is_err());
        assert!(set_profile_delays(&conn, 99, Some(&json!({"usenet": 0, "torrent": 0}))).is_err());
    }

    #[test]
    fn evaluate_waits_until_age() {
        let delays = json!({"usenet": 10, "torrent": 0});
        let release = json!({"protocol": "usenet", "published": 1000.0});
        let (message, due) = evaluate(&release, &delays, Some(1100.0));
        assert_eq!(
            message.unwrap(),
            "Waiting for release age until 1970-01-01 00:26 UTC"
        );
        assert_eq!(due, Some(1600.0));
        assert_eq!(evaluate(&release, &delays, Some(1600.0)), (None, None));
        let (message, due) = evaluate(&json!({"protocol": "torrent"}), &delays, Some(1100.0));
        assert_eq!(message, None);
        assert_eq!(due, None);
        let (message, due) = evaluate(&json!({"protocol": "usenet"}), &delays, Some(1100.0));
        assert_eq!(
            message.unwrap(),
            "Release age is unknown; automatic selection needs a publication date"
        );
        assert_eq!(due, None);
    }

    #[test]
    fn tag_scoped_delays_apply_and_untagging_drops_them() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE acquisition_job(id INTEGER PRIMARY KEY, state TEXT, detached INTEGER DEFAULT 0, updated REAL);
             CREATE TABLE acquisition_timing_wait(job_id INTEGER, reason TEXT, due REAL, job_updated REAL);",
        )
        .unwrap();
        save(&mut conn, &json!({"usenet": 10, "torrent": 20})).unwrap();
        let rules = validate_tag_delays(&json!([{"tag":"hold","usenet":120,"torrent":60}])).unwrap();
        conn.execute(
            "INSERT INTO engine_setting VALUES(?, ?)",
            params![TAG_DELAYS_KEY, rules.to_string()],
        )
        .unwrap();
        let held = effective_for_tags(&conn, None, &["Hold".to_string()]);
        assert_eq!(held, json!({"usenet": 120, "torrent": 60}));
        // Untagged item keeps the global delays.
        assert_eq!(
            effective_for_tags(&conn, None, &[]),
            json!({"usenet": 10, "torrent": 20})
        );
        assert!(validate_tag_delays(&json!([{"tag":"x","usenet":0}])).is_err());
        assert!(validate_tag_delays(&json!([{"tag":"","usenet":0,"torrent":0}])).is_err());
        assert!(validate_tag_delays(&json!([{"tag":"x","usenet":0,"torrent":0,"extra":1}])).is_err());
    }

    #[test]
    fn grace_hours_controls_pre_release_rejection() {
        let air = 1767571200.0; // 2026-01-05T00:00:00Z
        let release = json!({"published": air - 2.0 * 3600.0});
        let item = json!({});
        let unit = json!({"airDate": "2026-01-05"});
        assert_eq!(
            pre_release_reason(&release, &item, &unit, 0.0, None).unwrap(),
            "Release was published before its air date"
        );
        assert_eq!(pre_release_reason(&release, &item, &unit, 6.0, None), None);
        // No target date or unknown publication date is not rejected.
        assert_eq!(
            pre_release_reason(&release, &item, &json!({}), 0.0, None),
            None
        );
        assert_eq!(
            pre_release_reason(&json!({}), &item, &unit, 0.0, None),
            None
        );
        assert_eq!(validate_grace_hours(&json!(6)).unwrap(), 6.0);
        assert_eq!(validate_grace_hours(&json!({"hours": 0})).unwrap(), 0.0);
        assert!(validate_grace_hours(&json!(-1)).is_err());
        assert!(validate_grace_hours(&json!(169)).is_err());
    }
}
