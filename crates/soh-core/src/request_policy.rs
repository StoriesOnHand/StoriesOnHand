//! Transactional request budgets and approval decisions, independent of downloads.
//! Mirrors Python `request_policy.py`.
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Map, Value};

use crate::auth::User;
use crate::content_policy::ContentPolicies;
use crate::imported_video_policy::{self, PolicyError};
use crate::notifications::request_event;

pub const KINDS: [&str; 9] = [
    "movie", "tv", "anime", "book", "audiobook", "manga", "manhwa", "comic", "webtoon",
];
pub const SCHEMA: &str = "\
CREATE TABLE IF NOT EXISTS request_policy(scope INTEGER PRIMARY KEY,settings TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS request_budget(id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,\
 kind TEXT NOT NULL,catalog_id INTEGER NOT NULL,created REAL NOT NULL);
CREATE INDEX IF NOT EXISTS request_budget_owner_date ON request_budget(owner_id,created);
CREATE INDEX IF NOT EXISTS request_budget_owner_kind_date ON request_budget(owner_id,kind,created);
CREATE TABLE IF NOT EXISTS request_approval(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,\
 state TEXT NOT NULL CHECK(state IN ('pending','approved','declined')),decided_by INTEGER,decided_at REAL);
CREATE TABLE IF NOT EXISTS free_request_rights(request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,\
 source_id TEXT NOT NULL,rights_url TEXT NOT NULL,confirmed_at REAL NOT NULL);";

#[derive(Debug, Clone, PartialEq)]
pub enum RpError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl RpError {
    pub fn message(&self) -> &str {
        match self {
            RpError::Forbidden(m) | RpError::Invalid(m) | RpError::Internal(m) => m,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            RpError::Forbidden(_) => 403,
            RpError::Invalid(_) => 400,
            RpError::Internal(_) => 500,
        }
    }
}

impl From<PolicyError> for RpError {
    fn from(e: PolicyError) -> Self {
        match e {
            PolicyError::Forbidden(m) => RpError::Forbidden(m),
            PolicyError::Invalid(m) => RpError::Invalid(m),
        }
    }
}

fn internal<E: std::fmt::Display>(e: E) -> RpError {
    RpError::Internal(e.to_string())
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

fn is_int(v: Option<&Value>) -> Option<i64> {
    match v {
        Some(Value::Number(n)) => n.as_i64(),
        _ => None,
    }
}

pub fn default_settings() -> Value {
    let mut limits = Map::new();
    let mut periods = Map::new();
    for kind in KINDS {
        limits.insert(kind.to_string(), json!(0));
        periods.insert(kind.to_string(), json!(7));
    }
    json!({
        "approvalRequired": false,
        "approve4k": false,
        "pendingLimit": 0,
        "weeklyLimits": Value::Object(limits),
        "periodDays": Value::Object(periods)
    })
}

pub fn settings(conn: &Connection, owner_id: i64) -> Result<Value, RpError> {
    let mut value = default_settings();
    let mut row: Option<String> = conn
        .query_row(
            "SELECT settings FROM request_policy WHERE scope=?",
            params![owner_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if row.is_none() && owner_id != 0 {
        row = conn
            .query_row("SELECT settings FROM request_policy WHERE scope=0", [], |r| r.get(0))
            .optional()
            .map_err(internal)?;
    }
    if let Some(text) = row {
        let stored: Value = serde_json::from_str(&text).map_err(internal)?;
        if let (Some(target), Some(over)) = (value.as_object_mut(), stored.as_object()) {
            for (k, v) in over {
                target.insert(k.clone(), v.clone());
            }
        }
    }
    Ok(value)
}

pub fn check_scope(conn: &Connection, owner_id: i64) -> Result<(), RpError> {
    if !(0..i64::MAX).contains(&owner_id) {
        return Err(RpError::Invalid("Choose a request policy scope.".to_string()));
    }
    if owner_id != 0 {
        let exists = conn
            .query_row("SELECT 1 FROM gather_user WHERE id=?", params![owner_id], |_| Ok(()))
            .optional()
            .map_err(internal)?
            .is_some();
        if !exists {
            return Err(RpError::Invalid("Choose an existing account.".to_string()));
        }
    }
    Ok(())
}

pub fn save(conn: &Connection, principal: &User, owner_id: i64, value: &Value) -> Result<Value, RpError> {
    if !principal.is_admin {
        return Err(RpError::Forbidden(
            "Only administrators can change request policies.".to_string(),
        ));
    }
    check_scope(conn, owner_id)?;
    let invalid_fields = || RpError::Invalid("Choose approval requirements and request limits.".to_string());
    let Some(obj) = value.as_object() else {
        return Err(invalid_fields());
    };
    if !obj.contains_key("approvalRequired")
        || !obj.contains_key("weeklyLimits")
        || obj
            .keys()
            .any(|k| !matches!(k.as_str(), "approvalRequired" | "approve4k" | "pendingLimit" | "weeklyLimits" | "periodDays"))
        || !matches!(obj.get("approvalRequired"), Some(Value::Bool(_)))
    {
        return Err(invalid_fields());
    }
    // Older clients post only the original fields. Preserve newer controls.
    let mut merged = settings(conn, owner_id)?;
    {
        let target = merged.as_object_mut().unwrap();
        for (k, v) in obj {
            target.insert(k.clone(), v.clone());
        }
    }
    let approve4k_ok = matches!(merged.get("approve4k"), Some(Value::Bool(_)));
    let pending_ok = is_int(merged.get("pendingLimit")).is_some_and(|v| (0..=10000).contains(&v));
    if !approve4k_ok || !pending_ok {
        return Err(RpError::Invalid(
            "Choose a pending limit from 0 to 10,000 and a 4K approval setting.".to_string(),
        ));
    }
    let periods_ok = merged.get("periodDays").and_then(Value::as_object).is_some_and(|p| {
        p.len() == KINDS.len()
            && KINDS.iter().all(|k| is_int(p.get(*k)).is_some_and(|d| (1..=365).contains(&d)))
    });
    if !periods_ok {
        return Err(RpError::Invalid(
            "Choose a period of 1 to 365 whole days for every category.".to_string(),
        ));
    }
    let limits_ok = merged.get("weeklyLimits").and_then(Value::as_object).is_some_and(|p| {
        p.len() == KINDS.len()
            && KINDS.iter().all(|k| is_int(p.get(*k)).is_some_and(|d| (0..=10000).contains(&d)))
    });
    if !limits_ok {
        return Err(RpError::Invalid(
            "Request limits must be whole numbers from 0 to 10,000; 0 means unlimited.".to_string(),
        ));
    }
    conn.execute(
        "INSERT INTO request_policy VALUES(?,?) ON CONFLICT(scope) DO UPDATE SET settings=excluded.settings",
        params![owner_id, serde_json::to_string(&merged).unwrap()],
    )
    .map_err(internal)?;
    settings(conn, owner_id)
}

fn allows(conn: &Connection, user: &User, capability: &str) -> Result<bool, RpError> {
    let caps = crate::auth::capabilities(conn, user).map_err(internal)?;
    Ok(caps.get(capability).and_then(Value::as_bool).unwrap_or(false))
}

/// Caller holds BEGIN IMMEDIATE. Count every new collection member once.
/// The rolling ledger survives deletion; imported old history is not charged.
/// An administrator requesting for themselves is exempt, not a member bypass.
pub fn reserve(
    conn: &Connection,
    principal: &User,
    catalog_ids: &[i64],
    variant: &str,
    edition: &str,
    scoped_series: bool,
) -> Result<bool, RpError> {
    let mut identities: Vec<i64> = Vec::new();
    for id in catalog_ids {
        if !identities.contains(id) {
            identities.push(*id);
        }
    }
    let mut pending: Vec<(i64, String)> = Vec::new();
    let mut counts: BTreeMap<String, i64> = BTreeMap::new();
    let stamp = now();
    let overlay = if !principal.is_admin {
        imported_video_policy::read(conn, principal.id).map_err(internal)?
    } else {
        None
    };
    let mut kinds: Vec<String> = Vec::new();
    for identity in &identities {
        let existing = conn
            .query_row(
                "SELECT 1 FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?",
                params![principal.id, identity, variant, edition],
                |_| Ok(()),
            )
            .optional()
            .map_err(internal)?
            .is_some();
        if existing && overlay.is_none() {
            continue;
        }
        let kind: Option<String> = conn
            .query_row("SELECT kind FROM catalog WHERE id=?", params![identity], |r| r.get(0))
            .optional()
            .map_err(internal)?;
        let Some(kind) = kind else {
            return Err(RpError::Invalid(
                "Choose cataloged titles before requesting.".to_string(),
            ));
        };
        if !kinds.contains(&kind) {
            kinds.push(kind.clone());
        }
        if existing {
            continue;
        }
        *counts.entry(kind.clone()).or_insert(0) += 1;
        pending.push((*identity, kind));
    }
    let policy = settings(conn, principal.id)?;
    let mut approval = !principal.is_admin
        && (policy["approvalRequired"].as_bool().unwrap_or(false)
            || (variant == "4k" && policy["approve4k"].as_bool().unwrap_or(false)));
    if let Some(overlay) = &overlay {
        let needs = imported_video_policy::check(
            conn,
            principal.id,
            overlay,
            &kinds,
            &counts,
            variant,
            stamp,
            scoped_series,
        )?;
        approval = needs || approval;
    }
    let pending_limit = policy["pendingLimit"].as_i64().unwrap_or(0);
    if approval && !pending.is_empty() && pending_limit != 0 {
        let outstanding: i64 = conn
            .query_row(
                "SELECT count(*) FROM request_approval a JOIN request r ON r.id=a.request_id \
                 WHERE r.owner_id=? AND a.state='pending'",
                params![principal.id],
                |r| r.get(0),
            )
            .map_err(internal)?;
        if outstanding + pending.len() as i64 > pending_limit {
            return Err(RpError::Invalid(
                "This would exceed your limit for requests awaiting approval.".to_string(),
            ));
        }
    }
    if !principal.is_admin {
        for (kind, count) in &counts {
            let maximum = policy["weeklyLimits"][kind].as_i64().unwrap_or(0);
            if maximum == 0 {
                continue;
            }
            let days = policy["periodDays"][kind].as_i64().unwrap_or(7);
            let used: i64 = conn
                .query_row(
                    "SELECT count(*) FROM request_budget WHERE owner_id=? AND kind=? AND created>?",
                    params![principal.id, kind, stamp - (days as f64) * 86400.0],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if used + count > maximum {
                return Err(RpError::Invalid(format!(
                    "This request exceeds your {days}-day {kind} limit. A collection counts each title separately."
                )));
            }
        }
    }
    for (identity, kind) in &pending {
        conn.execute(
            "INSERT INTO request_budget(owner_id,kind,catalog_id,created) VALUES(?,?,?,?)",
            params![principal.id, kind, identity, stamp],
        )
        .map_err(internal)?;
    }
    Ok(approval)
}

pub fn register(conn: &Connection, request_id: i64, pending: bool) -> Result<(), RpError> {
    let state = if pending { "pending" } else { "approved" };
    let inserted = conn
        .execute(
            "INSERT OR IGNORE INTO request_approval(request_id,state) VALUES(?,?)",
            params![request_id, state],
        )
        .map_err(internal)?;
    // A previously declined request can be requested again. Reopen the
    // decision instead of silently echoing the stale declined row as pending.
    let reopened = if inserted == 0 {
        conn.execute(
            "UPDATE request_approval SET state=?,decided_by=NULL,decided_at=NULL WHERE request_id=? AND state='declined'",
            params![state, request_id],
        )
        .map_err(internal)?
    } else {
        0
    };
    if inserted > 0 || reopened > 0 {
        let (category, message) = if pending {
            ("approval", "Waiting for administrator approval.")
        } else {
            ("request", "Your request was saved.")
        };
        let _ = request_event(
            conn,
            request_id,
            category,
            message,
            &format!("request:{request_id}"),
            pending,
        );
    }
    Ok(())
}

pub fn state(conn: &Connection, request_id: i64) -> Result<String, RpError> {
    let value: Option<String> = conn
        .query_row(
            "SELECT state FROM request_approval WHERE request_id=?",
            params![request_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    Ok(value.unwrap_or_else(|| "approved".to_string()))
}

pub fn allowed(conn: &Connection, request_id: i64) -> Result<bool, RpError> {
    Ok(state(conn, request_id)? == "approved")
}

pub fn fresh_rating(item: &Value) -> bool {
    let check = now();
    let checked = item.get("usRatingCheckedAt").and_then(Value::as_f64);
    item.get("usRatingChecked") == Some(&Value::Bool(true))
        && checked.is_some_and(|v| check - 3600.0 <= v && v <= check + 60.0)
}

/// Commit only an eligible, freshly reviewed title for both actors.
pub fn check_delegated_title(
    conn: &Connection,
    catalog_id: i64,
    actor: &User,
    recipient: &User,
    checked: &Value,
) -> Result<(), RpError> {
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT kind,provider,provider_id,metadata FROM catalog WHERE id=?",
            params![catalog_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((kind, provider, provider_id, metadata)) = row else {
        return Err(RpError::Invalid(
            "This catalog title no longer exists.".to_string(),
        ));
    };
    let mut item: Value = serde_json::from_str(&metadata).map_err(internal)?;
    let reference = format!("{provider}:{kind}:{provider_id}");
    if provider == "free-source" {
        return Err(RpError::Invalid(
            "The member must confirm the publisher terms for this edition.".to_string(),
        ));
    }
    let blocked = conn
        .query_row(
            "SELECT 1 FROM blocked_title WHERE ref=? OR catalog_id=?",
            params![reference, catalog_id],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if blocked {
        return Err(RpError::Forbidden("This title has been blocked.".to_string()));
    }
    let alternate = if kind == "tv" || kind == "anime" {
        format!("{provider}:{}:{provider_id}", if kind == "anime" { "tv" } else { "anime" })
    } else {
        reference.clone()
    };
    let retired = conn
        .query_row(
            "SELECT 1 FROM media_retirement WHERE ref IN (?,?)",
            params![reference, alternate],
            |_| Ok(()),
        )
        .optional()
        .map_err(internal)?
        .is_some();
    if retired {
        return Err(RpError::Invalid(
            "Resume this title before creating a request for a member.".to_string(),
        ));
    }
    let policies = ContentPolicies::new(conn).map_err(internal)?;
    let needs = policies.needs_rating(&policies.get(actor.id).map_err(internal)?, &item)
        || policies.needs_rating(&policies.get(recipient.id).map_err(internal)?, &item);
    if !needs {
        return Ok(());
    }
    if fresh_rating(&item) {
        return Ok(());
    }
    let checked_ok = checked.get("ref").and_then(Value::as_str) == Some(reference.as_str())
        && fresh_rating(checked);
    if !checked_ok {
        return Err(RpError::Invalid(
            "A current US rating is required for this request. Try again after the catalog is available.".to_string(),
        ));
    }
    item["usRatings"] = checked.get("usRatings").cloned().unwrap_or(json!([]));
    item["certification"] = checked.get("certification").cloned().unwrap_or(json!(""));
    item["usRatingChecked"] = json!(true);
    item["usRatingCheckedAt"] = checked.get("usRatingCheckedAt").cloned().unwrap_or(Value::Null);
    conn.execute(
        "UPDATE catalog SET metadata=? WHERE id=?",
        params![serde_json::to_string(&item).unwrap(), catalog_id],
    )
    .map_err(internal)?;
    Ok(())
}

/// Recheck the existing content grant inside a management transaction.
pub fn check_actor_content(conn: &Connection, principal: &User, catalog_ids: &[i64]) -> Result<(), RpError> {
    let policies = ContentPolicies::new(conn).map_err(internal)?;
    let policy = policies.get(principal.id).map_err(internal)?;
    for identity in catalog_ids {
        let row: Option<(String, String, String, String)> = conn
            .query_row(
                "SELECT kind,provider,provider_id,metadata FROM catalog WHERE id=?",
                params![identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(internal)?;
        let Some((kind, provider, provider_id, metadata)) = row else {
            return Err(RpError::Invalid(
                "This catalog title no longer exists.".to_string(),
            ));
        };
        let mut item: Value = serde_json::from_str(&metadata).map_err(internal)?;
        if let Some(obj) = item.as_object_mut() {
            obj.insert("kind".to_string(), json!(kind));
            obj.entry("ref".to_string())
                .or_insert_with(|| json!(format!("{provider}:{kind}:{provider_id}")));
        }
        if !policies.permits(&policy, &item).map_err(internal)? {
            return Err(RpError::Forbidden(
                "Current content settings prevent managing this request.".to_string(),
            ));
        }
    }
    Ok(())
}

pub fn decide(conn: &Connection, principal: &User, request_id: i64, decision: &str) -> Result<(), RpError> {
    if !allows(conn, principal, "requests.approve")? {
        return Err(RpError::Forbidden(
            "Request approval permission is required.".to_string(),
        ));
    }
    if decision != "approved" && decision != "declined" {
        return Err(RpError::Invalid("Choose approve or decline.".to_string()));
    }
    let exists = conn
        .query_row("SELECT 1 FROM request WHERE id=?", params![request_id], |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some();
    if !exists {
        return Err(RpError::Invalid("This request no longer exists.".to_string()));
    }
    let own_tx = conn.is_autocommit();
    if own_tx {
        conn.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    }
    let outcome = (|| -> Result<(), RpError> {
        if !allows(conn, principal, "requests.approve")? {
            return Err(RpError::Forbidden(
                "Request approval permission is required.".to_string(),
            ));
        }
        let catalog_id: Option<i64> = conn
            .query_row("SELECT catalog_id FROM request WHERE id=?", params![request_id], |r| r.get(0))
            .optional()
            .map_err(internal)?;
        let Some(catalog_id) = catalog_id else {
            return Err(RpError::Invalid("This request no longer exists.".to_string()));
        };
        check_actor_content(conn, principal, &[catalog_id])?;
        if state(conn, request_id)? != "pending" {
            return Err(RpError::Invalid("This request has already been reviewed.".to_string()));
        }
        conn.execute(
            "UPDATE request_approval SET state=?,decided_by=?,decided_at=? WHERE request_id=? AND state='pending'",
            params![decision, principal.id, now(), request_id],
        )
        .map_err(internal)?;
        let _ = request_event(
            conn,
            request_id,
            "approval",
            &format!("Your request was {decision}."),
            &format!("decision:{request_id}:{decision}"),
            false,
        );
        Ok(())
    })();
    if own_tx {
        match &outcome {
            Ok(()) => conn.execute_batch("COMMIT").map_err(internal)?,
            Err(_) => {
                let _ = conn.execute_batch("ROLLBACK");
            }
        }
    }
    outcome
}

pub fn usage(conn: &Connection, owner_id: i64) -> Result<Value, RpError> {
    let policy = settings(conn, owner_id)?;
    let stamp = now();
    let periods = policy["periodDays"].as_object().cloned().unwrap_or_default();
    let mut used = Map::new();
    let mut window_values = std::collections::BTreeSet::new();
    for kind in KINDS {
        let days = periods.get(kind).and_then(Value::as_i64).unwrap_or(0);
        window_values.insert(days);
        let count: i64 = conn
            .query_row(
                "SELECT count(*) FROM request_budget WHERE owner_id=? AND kind=? AND created>?",
                params![owner_id, kind, stamp - (days as f64) * 86400.0],
                |r| r.get(0),
            )
            .map_err(internal)?;
        used.insert(kind.to_string(), json!(count));
    }
    let window_days = if window_values.len() == 1 {
        json!(window_values.into_iter().next())
    } else {
        Value::Null
    };
    Ok(json!({
        "settings": policy,
        "used": Value::Object(used),
        "windowDays": window_days,
        "windowDaysByKind": policy["periodDays"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,is_admin INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);\
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT);\
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT);\
             CREATE TABLE blocked_title(ref TEXT,catalog_id INTEGER);\
             CREATE TABLE media_retirement(ref TEXT);",
        )
        .unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn.execute_batch(
            "CREATE TABLE notification(id INTEGER PRIMARY KEY,owner_id INTEGER,request_id INTEGER,category TEXT,message TEXT,event_key TEXT,created REAL,payload TEXT);",
        )
        .ok();
        conn.execute("INSERT INTO gather_user VALUES(1,1,0,NULL)", []).unwrap();
        conn.execute("INSERT INTO gather_user VALUES(5,0,0,NULL)", []).unwrap();
        conn
    }

    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: "u".to_string(),
            display_name: "U".to_string(),
            is_admin: admin,
            can_request: !admin,
        }
    }

    #[test]
    fn settings_defaults_merge_and_save_validation() {
        let conn = setup();
        let defaults = settings(&conn, 0).unwrap();
        assert_eq!(defaults["approvalRequired"], false);
        let admin = user(1, true);
        let mut body = defaults.clone();
        body["weeklyLimits"]["movie"] = json!(3);
        let saved = save(&conn, &admin, 0, &body).unwrap();
        assert_eq!(saved["weeklyLimits"]["movie"], 3);
        // Member without per-user policy inherits the global row.
        assert_eq!(settings(&conn, 5).unwrap()["weeklyLimits"]["movie"], 3);
        // Partial legacy payload preserves newer controls.
        let legacy = save(&conn, &admin, 0, &json!({"approvalRequired": true, "weeklyLimits": body["weeklyLimits"].clone()})).unwrap();
        assert_eq!(legacy["approvalRequired"], true);
        assert_eq!(legacy["periodDays"]["movie"], 7);
        assert!(save(&conn, &user(5, false), 0, &body).is_err());
        assert!(matches!(save(&conn, &admin, 0, &json!({"approvalRequired": true})).unwrap_err(), RpError::Invalid(_)));
        let mut bad = body.clone();
        bad["weeklyLimits"]["movie"] = json!(10001);
        assert!(save(&conn, &admin, 0, &bad).is_err());
        let mut bad = body.clone();
        bad["periodDays"]["book"] = json!(0);
        assert!(save(&conn, &admin, 0, &bad).is_err());
        assert!(save(&conn, &admin, 99, &body).is_err());
    }

    #[test]
    fn reserve_enforces_limits_and_counts_collections() {
        let conn = setup();
        conn.execute_batch("INSERT INTO catalog VALUES(10,'movie'),(11,'movie'),(12,'tv');").unwrap();
        let admin = user(1, true);
        let member = user(5, false);
        // Configure a 1-title movie limit and approval for 4k.
        let mut body = settings(&conn, 0).unwrap();
        body["weeklyLimits"]["movie"] = json!(1);
        body["approve4k"] = json!(true);
        save(&conn, &admin, 0, &body).unwrap();
        let err = reserve(&conn, &member, &[10, 11], "standard", "any", false).unwrap_err();
        assert!(err.message().contains("movie limit"));
        assert!(!reserve(&conn, &member, &[10], "standard", "any", false).unwrap());
        // Duplicate request of the same title is not charged again.
        conn.execute("INSERT INTO request VALUES(1,5,10,'standard','any')", []).unwrap();
        assert!(!reserve(&conn, &member, &[10], "standard", "any", false).unwrap());
        // Administrators are exempt and requests without catalog rows fail.
        assert!(!reserve(&conn, &admin, &[11], "standard", "any", false).unwrap());
        assert!(reserve(&conn, &member, &[999], "standard", "any", false).is_err());
        let used = usage(&conn, 5).unwrap();
        assert_eq!(used["used"]["movie"], 1);
        assert_eq!(used["windowDays"], 7);
    }

    #[test]
    fn register_decide_and_content_checks() {
        let conn = setup();
        conn.execute_batch(
            "CREATE TABLE catalog_ext(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,metadata TEXT);\
             DROP TABLE catalog; ALTER TABLE catalog_ext RENAME TO catalog;\
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);\
             CREATE TABLE title_audience(ref TEXT PRIMARY KEY,min_age INTEGER NOT NULL);\
             INSERT INTO catalog VALUES(20,'movie','tmdb','20','{\"certification\":\"PG-13\"}');\
             INSERT INTO catalog VALUES(21,'movie','free-source','1','{}');\
             INSERT INTO request VALUES(3,5,20,'standard','any');",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO user_content_policy VALUES(5,?)",
            params![r#"{"age":10,"allowedKinds":["movie"],"movieRating":"PG","tvRating":"TV-PG","matureSources":false}"#],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO user_content_policy VALUES(1,?)",
            params![r#"{"age":10,"allowedKinds":["movie"],"movieRating":"PG","tvRating":"TV-PG","matureSources":false}"#],
        )
        .unwrap();
        let admin = user(1, true);
        // PG-13 exceeds member's PG cap → forbidden inside decide.
        register(&conn, 3, true).unwrap();
        let err = decide(&conn, &admin, 3, "approved").unwrap_err();
        assert!(matches!(err, RpError::Forbidden(_)));
        // Relax the member to PG-13 and approve.
        let relaxed = r#"{"age":14,"allowedKinds":["movie"],"movieRating":"PG-13","tvRating":"TV-14","matureSources":false}"#;
        conn.execute("UPDATE user_content_policy SET settings=? WHERE user_id IN (1,5)", params![relaxed]).unwrap();
        decide(&conn, &admin, 3, "approved").unwrap();
        assert_eq!(state(&conn, 3).unwrap(), "approved");
        assert!(allowed(&conn, 3).unwrap());
        assert!(decide(&conn, &admin, 3, "declined").is_err());
        assert!(decide(&conn, &admin, 999, "approved").is_err());
        assert!(decide(&conn, &admin, 3, "maybe").is_err());
        let member = user(5, false);
        assert!(matches!(decide(&conn, &member, 3, "approved").unwrap_err(), RpError::Forbidden(_)));
        // Delegated title: free-source rejected; blocked rejected; fresh rating accepted.
        let member_full = user(5, false);
        assert!(matches!(
            check_delegated_title(&conn, 21, &admin, &member_full, &json!({})).unwrap_err(),
            RpError::Invalid(_)
        ));
        conn.execute("INSERT INTO blocked_title VALUES('tmdb:movie:20',20)", []).unwrap();
        assert!(matches!(
            check_delegated_title(&conn, 20, &admin, &member_full, &json!({})).unwrap_err(),
            RpError::Forbidden(_)
        ));
    }

    #[test]
    fn fresh_rating_window() {
        let t = now();
        assert!(fresh_rating(&json!({"usRatingChecked": true, "usRatingCheckedAt": t})));
        assert!(!fresh_rating(&json!({"usRatingChecked": false, "usRatingCheckedAt": t})));
        assert!(!fresh_rating(&json!({"usRatingChecked": true, "usRatingCheckedAt": t - 4000.0})));
        assert!(!fresh_rating(&json!({"usRatingChecked": true, "usRatingCheckedAt": "x"})));
    }
}
