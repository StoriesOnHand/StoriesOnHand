//! Conservative mapping from Seerr's public permission and quota contracts.
//! Mirrors Python `imported_video_policy.py`.
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::seasons::includes;

/// Python raises PermissionError for blocked modes and ValueError for quota and
/// selection problems; the handler maps these to 403 and 400.
#[derive(Debug, Clone, PartialEq)]
pub enum PolicyError {
    Forbidden(String),
    Invalid(String),
}

impl PolicyError {
    pub fn message(&self) -> &str {
        match self {
            PolicyError::Forbidden(m) | PolicyError::Invalid(m) => m,
        }
    }
}

fn is_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) if n.as_i64().is_some() => n.as_i64(),
        _ => None,
    }
}

/// Python `source_policy(permissions, settings, effective=False)`.
pub fn source_policy(permissions: i64, settings: &Value, effective: bool) -> Option<Value> {
    if !(0..2_147_483_648).contains(&permissions) {
        return None;
    }
    if permissions & (2 | 8) != 0 {
        return None;
    }
    let settings = settings.as_object()?;
    let mut quotas = Map::new();
    for (kind, prefix) in [("movie", "Movie"), ("series", "Tv")] {
        let lower = prefix.to_lowercase();
        let (limit, days, used_src): (Option<i64>, Option<i64>, i64) = if effective {
            let Some(group) = settings.get(&lower).and_then(Value::as_object) else {
                return None;
            };
            let used = is_int(group.get("used"))?;
            if used < 0 || !matches!(group.get("restricted"), Some(Value::Bool(_))) {
                return None;
            }
            // A real Seerr unlimited quota omits both limit and period.
            let limit = match group.get("limit") {
                None => 0,
                Some(v) => is_int(Some(v))?,
            };
            let days = match group.get("days") {
                None => 0,
                Some(v) => is_int(Some(v))?,
            };
            (Some(limit), Some(days), used)
        } else {
            let raw_limit = settings.get(&format!("{lower}QuotaLimit"));
            let raw_days = settings.get(&format!("{lower}QuotaDays"));
            let present_days = raw_days.map(|v| !v.is_null()).unwrap_or(false);
            let (limit_v, days_v) = match raw_limit {
                None | Some(Value::Null) => {
                    if present_days {
                        return None;
                    }
                    (
                        settings.get(&format!("global{prefix}QuotaLimit")).cloned(),
                        settings.get(&format!("global{prefix}QuotaDays")).cloned(),
                    )
                }
                Some(v) => (Some(v.clone()), raw_days.cloned()),
            };
            let limit = is_int(limit_v.as_ref())?;
            let days = match days_v {
                Some(Value::Null) | None => None,
                Some(v) => Some(is_int(Some(&v))?),
            };
            (Some(limit), days, 0)
        };
        let limit = limit?;
        if !(0..=10000).contains(&limit) {
            return None;
        }
        let days = if limit != 0 {
            let days = days?;
            if !(0..=365).contains(&days) {
                return None;
            }
            days
        } else {
            0
        };
        let mut quota = json!({"limit": limit, "days": days});
        if effective && limit != 0 && days == 0 && used_src != 0 {
            quota["sourceUsed"] = json!(limit.min(used_src));
        }
        quotas.insert(kind.to_string(), quota);
    }
    let mut modes = Map::new();
    for (kind, request, approve, request4k, approve4k) in [
        ("movie", 262144i64, 256i64, 2048i64, 65536i64),
        ("series", 524288, 512, 4096, 131072),
    ] {
        let standard = if permissions & (32 | request) != 0 {
            if permissions & (128 | approve) != 0 { "auto" } else { "review" }
        } else {
            "blocked"
        };
        let fourk = if permissions & (1024 | request4k) != 0 {
            if permissions & (32768 | approve4k) != 0 { "auto" } else { "review" }
        } else {
            "blocked"
        };
        modes.insert(kind.to_string(), json!({"standard": standard, "4k": fourk}));
    }
    Some(json!({"modes": Value::Object(modes), "quotas": Value::Object(quotas)}))
}

pub fn read(conn: &Connection, owner_id: i64) -> Result<Option<Value>, String> {
    if owner_id == 0 {
        return Ok(None);
    }
    let exists = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE name='imported_video_policy'",
            [],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if !exists {
        return Ok(None);
    }
    let row: Option<String> = conn
        .query_row(
            "SELECT settings FROM imported_video_policy WHERE owner_id=?",
            params![owner_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    match row {
        Some(text) => Ok(Some(serde_json::from_str(&text).map_err(|e| e.to_string())?)),
        None => Ok(None),
    }
}

/// Called inside the reviewed import transaction. Never overwrites an
/// administrator's existing overlay or constrains local admins.
pub fn add(conn: &Connection, owner_id: i64, policy: &Value) -> Result<bool, String> {
    let eligible = conn
        .query_row(
            "SELECT 1 FROM gather_user WHERE id=? AND is_admin=0 AND disabled=0 AND merged_into IS NULL",
            params![owner_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| e.to_string())?
        .is_some();
    if !eligible {
        return Ok(false);
    }
    let changed = conn
        .execute(
            "INSERT OR IGNORE INTO imported_video_policy VALUES(?,?)",
            params![owner_id, serde_json::to_string(policy).unwrap()],
        )
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

/// Python `check(db, owner_id, policy, catalog_kinds, counts, variant, stamp, scoped_series)`.
pub fn check(
    conn: &Connection,
    owner_id: i64,
    policy: &Value,
    catalog_kinds: &[String],
    counts: &std::collections::BTreeMap<String, i64>,
    variant: &str,
    stamp: f64,
    scoped_series: bool,
) -> Result<bool, PolicyError> {
    let mut requires_review = false;
    for (group, kinds) in [("movie", vec!["movie"]), ("series", vec!["tv", "anime"])] {
        if !kinds.iter().any(|k| catalog_kinds.iter().any(|c| c == k)) {
            continue;
        }
        let mode = policy["modes"][group][variant].as_str().unwrap_or("blocked");
        if mode == "blocked" {
            return Err(PolicyError::Forbidden(
                "Your imported video policy does not allow this request type.".to_string(),
            ));
        }
        let count: i64 = kinds.iter().map(|k| counts.get(*k).copied().unwrap_or(0)).sum();
        if count == 0 {
            continue;
        }
        requires_review |= mode == "review";
        let limit = policy["quotas"][group]["limit"].as_i64().unwrap_or(0);
        let days = policy["quotas"][group]["days"].as_i64().unwrap_or(0);
        if limit == 0 {
            continue;
        }
        if group == "series" {
            if !scoped_series {
                return Err(PolicyError::Invalid(
                    "Choose specific seasons or episodes for your imported series limit.".to_string(),
                ));
            }
            continue;
        }
        let cutoff = if days != 0 { stamp - (days * 86400) as f64 } else { 0.0 };
        let mut used: i64 = conn
            .query_row(
                "SELECT count(*) FROM request_budget WHERE owner_id=? AND kind='movie' AND created>?",
                params![owner_id, cutoff],
                |r| r.get(0),
            )
            .map_err(|e| PolicyError::Invalid(e.to_string()))?;
        if days == 0 {
            used += policy["quotas"][group]["sourceUsed"].as_i64().unwrap_or(0);
        }
        if used + count > limit {
            let window = if days != 0 { format!("{days}-day") } else { "lifetime".to_string() };
            return Err(PolicyError::Invalid(format!(
                "This request exceeds your imported {window} {group} limit."
            )));
        }
    }
    Ok(requires_review)
}

/// Count newly selected seasons, including a season with only one episode.
pub fn reserve_seasons(
    conn: &Connection,
    owner_id: i64,
    quota: &Value,
    previous: Option<&Value>,
    selection: &Value,
    existing_whole: bool,
) -> Result<(), PolicyError> {
    let limit = quota["limit"].as_i64().unwrap_or(0);
    let days = quota["days"].as_i64().unwrap_or(0);
    if limit == 0 {
        return Ok(());
    }
    let future = match selection.get("futureSeasons") {
        Some(Value::Bool(b)) => *b,
        Some(Value::Null) | None => false,
        Some(Value::Number(n)) => n.as_i64().map(|i| i != 0).unwrap_or(true),
        Some(Value::String(s)) => !s.is_empty(),
        _ => true,
    };
    if selection.get("mode").and_then(Value::as_str) != Some("selected") || future {
        return Err(PolicyError::Invalid(
            "Choose specific seasons or episodes without future monitoring for your imported series limit."
                .to_string(),
        ));
    }
    let mut selected: Vec<i64> = selection
        .get("seasons")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    if let Some(eps) = selection.get("episodes").and_then(Value::as_object) {
        for key in eps.keys() {
            if let Ok(n) = key.parse::<i64>() {
                selected.push(n);
            }
        }
    }
    selected.sort_unstable();
    selected.dedup();
    let whole_previous = if existing_whole {
        Some(json!({"mode": "all", "includeSpecials": false}))
    } else {
        previous.cloned()
    };
    let count = selected
        .iter()
        .filter(|number| match &whole_previous {
            None => true,
            Some(prev) => !includes(Some(prev), **number, None),
        })
        .count() as i64;
    if count == 0 {
        return Ok(());
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let cutoff = if days != 0 { stamp - (days * 86400) as f64 } else { 0.0 };
    let mut used: i64 = conn
        .query_row(
            "SELECT coalesce(sum(seasons),0) FROM imported_series_budget WHERE owner_id=? AND created>?",
            params![owner_id, cutoff],
            |r| r.get(0),
        )
        .map_err(|e| PolicyError::Invalid(e.to_string()))?;
    if days == 0 {
        used += quota["sourceUsed"].as_i64().unwrap_or(0);
    }
    if used + count > limit {
        let window = if days != 0 { format!("{days}-day") } else { "lifetime".to_string() };
        return Err(PolicyError::Invalid(format!(
            "This request exceeds your imported {window} series limit of {limit} seasons."
        )));
    }
    conn.execute(
        "INSERT INTO imported_series_budget VALUES(?,?,?)",
        params![owner_id, stamp, count],
    )
    .map_err(|e| PolicyError::Invalid(e.to_string()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_policy_maps_modes_and_quotas() {
        // Only request (32/262144/524288) and auto-approve (128/256/512).
        let perms = 128 | 256 | 32 | 262144 | 524288 | 512;
        let settings = json!({
            "movieQuotaLimit": 5, "movieQuotaDays": 7,
            "tvQuotaLimit": 0, "tvQuotaDays": 0
        });
        let policy = source_policy(perms, &settings, false).unwrap();
        assert_eq!(policy["modes"]["movie"]["standard"], "auto");
        assert_eq!(policy["modes"]["movie"]["4k"], "blocked");
        assert_eq!(policy["modes"]["series"]["standard"], "auto");
        assert_eq!(policy["quotas"]["movie"], json!({"limit": 5, "days": 7}));
        assert_eq!(policy["quotas"]["series"], json!({"limit": 0, "days": 0}));
        // Effective shape with aggregate lifetime usage.
        let effective = json!({
            "movie": {"used": 3, "restricted": false, "limit": 2},
            "tv": {"used": 0, "restricted": true, "limit": 0, "days": 0}
        });
        let policy = source_policy(perms, &effective, true).unwrap();
        assert_eq!(policy["quotas"]["movie"], json!({"limit": 2, "days": 0, "sourceUsed": 2}));
        // Missing effective group, non-dict settings, and admin flags fail closed.
        assert!(source_policy(perms, &json!({"movie": {"used": 0, "restricted": false}}), true).is_none());
        assert!(source_policy(perms, &json!([]), false).is_none());
        assert!(source_policy(perms | 2, &settings, false).is_none());
        assert!(source_policy(perms, &settings, false).is_some());
        // Local-only days without a limit is rejected, global fallback accepted.
        let bad = json!({"movieQuotaDays": 3});
        assert!(source_policy(perms, &bad, false).is_none());
        let global = json!({"globalMovieQuotaLimit": 4, "globalMovieQuotaDays": 30,
                            "globalTvQuotaLimit": 0, "globalTvQuotaDays": 0});
        let policy = source_policy(perms, &global, false).unwrap();
        assert_eq!(policy["quotas"]["movie"], json!({"limit": 4, "days": 30}));
    }

    #[test]
    fn check_respects_limits_and_variant() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE request_budget(owner_id INTEGER, kind TEXT, created REAL);\
             CREATE TABLE imported_series_budget(owner_id INTEGER, created REAL, seasons INTEGER);",
        )
        .unwrap();
        let policy = json!({
            "modes": {"movie": {"standard": "review", "4k": "blocked"}, "series": {"standard": "auto", "4k": "blocked"}},
            "quotas": {"movie": {"limit": 2, "days": 0}, "series": {"limit": 0, "days": 0}}
        });
        let now = 1_800_000_000.0f64;
        conn.execute("INSERT INTO request_budget VALUES(1,'movie',?)", params![now - 10.0]).unwrap();
        let mut counts = std::collections::BTreeMap::new();
        counts.insert("movie".to_string(), 1i64);
        let kinds = vec!["movie".to_string()];
        assert!(check(&conn, 1, &policy, &kinds, &counts, "standard", now, false).unwrap());
        // Over lifetime limit.
        counts.insert("movie".to_string(), 2);
        let err = check(&conn, 1, &policy, &kinds, &counts, "standard", now, false).unwrap_err();
        assert!(matches!(err, PolicyError::Invalid(_)));
        // Variant blocked.
        assert!(matches!(
            check(&conn, 1, &policy, &kinds, &counts, "4k", now, false).unwrap_err(),
            PolicyError::Forbidden(_)
        ));
        let tv_kinds = vec!["tv".to_string()];
        let mut tv_counts = std::collections::BTreeMap::new();
        tv_counts.insert("tv".to_string(), 1);
        assert!(!check(&conn, 1, &policy, &tv_kinds, &tv_counts, "standard", now, false).unwrap());
    }
}
