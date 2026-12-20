//! Reviewed, resumable import of legacy Seerr snapshots.
//! Network collection is deliberately outside this module; callers supply a snapshot and metadata callback.

use rand::{Rng, distributions::Alphanumeric};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS history_plan(id TEXT PRIMARY KEY,actor INTEGER NOT NULL,payload TEXT NOT NULL,status TEXT NOT NULL,expires INTEGER NOT NULL,progress INTEGER NOT NULL DEFAULT 0,total INTEGER NOT NULL DEFAULT 0,result TEXT NOT NULL DEFAULT '{}');
CREATE TABLE IF NOT EXISTS watchlist(user_id INTEGER,catalog_id INTEGER,created_at TEXT,PRIMARY KEY(user_id,catalog_id));
CREATE TABLE IF NOT EXISTS blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER,created_at TEXT);
CREATE TABLE IF NOT EXISTS seerr_list_import(source TEXT,list_kind TEXT,source_user_id INTEGER,media_type TEXT,tmdb_id TEXT,PRIMARY KEY(source,list_kind,source_user_id,media_type,tmdb_id));
CREATE TABLE IF NOT EXISTS user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT);
CREATE TABLE IF NOT EXISTS title_audience(ref TEXT PRIMARY KEY,min_age INTEGER);
"#;

#[derive(Debug, Clone, PartialEq)]
pub enum MigrationError {
    Invalid(String),
    Forbidden(String),
    Internal(String),
}
impl MigrationError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Forbidden(v) | Self::Internal(v) => v,
        }
    }
}
fn invalid(s: impl Into<String>) -> MigrationError {
    MigrationError::Invalid(s.into())
}
fn internal(e: impl std::fmt::Display) -> MigrationError {
    MigrationError::Internal(e.to_string())
}

pub fn initialize(db: &Connection) -> Result<(), MigrationError> {
    db.execute_batch(SCHEMA).map_err(internal)?;
    db.execute_batch(crate::history::SCHEMA).map_err(internal)?;
    db.execute(
        "UPDATE history_plan SET status='interrupted' WHERE status='running'",
        [],
    )
    .map_err(internal)?;
    Ok(())
}
fn token() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}
fn rows(data: &Value, key: &str) -> Vec<Value> {
    data.get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}
fn source_id(row: &Value) -> Option<i64> {
    row.get("userId").and_then(Value::as_i64)
}
fn source_users(data: &Value) -> Vec<Value> {
    rows(data, "users")
}

pub fn preview_snapshot(
    db: &Connection,
    actor: i64,
    data: &Value,
    now: i64,
) -> Result<Value, MigrationError> {
    initialize(db)?;
    if !data.is_object() || data.get("source").and_then(Value::as_str).is_none() {
        return Err(invalid(
            "The old server returned an unsupported Seerr response.",
        ));
    }
    if !crate::seerr_migration::is_admin(db, actor).map_err(|e| internal(e.message()))? {
        return Err(MigrationError::Forbidden(
            "Administrator access is required.".into(),
        ));
    }
    let requests = rows(data, "rows");
    let watches = rows(data, "watchlist");
    let mut accounts = Vec::new();
    let mut mappings = BTreeMap::new();
    let mut matched = 0usize;
    for user in source_users(data) {
        let Some(id) = user.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let request_count = requests.iter().filter(|r| source_id(r) == Some(id)).count();
        let watch_count = watches.iter().filter(|r| source_id(r) == Some(id)).count();
        if request_count == 0 && watch_count == 0 && user.get("videoPolicy").is_none() {
            continue;
        }
        let target =
            crate::history::match_account(db, user.get("identities").unwrap_or(&Value::Null))
                .map_err(internal)?;
        let name: Option<(String, i64)> = target
            .map(|target| {
                db.query_row(
                    "SELECT display_name,is_admin FROM gather_user WHERE id=?",
                    [target],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
            })
            .transpose()
            .map_err(internal)?;
        if let Some(target) = target {
            mappings.insert(id.to_string(), json!(target));
            matched += request_count;
        }
        accounts.push(json!({"sourceId":id,"sourceName":user.get("name").and_then(Value::as_str).unwrap_or("Seerr member"),"matched":target.is_some(),"targetName":name.as_ref().map(|v|v.0.clone()),"requests":request_count,"watchlist":watch_count,"videoPolicy":Value::Null}));
    }
    let mut staged = data.clone();
    staged["suggestions"] = serde_json::to_value(&mappings).map_err(internal)?;
    let plan = token();
    let total = requests.len() + watches.len() + rows(data, "blocklist").len();
    db.execute(
        "DELETE FROM history_plan WHERE status<>'running' AND expires<?",
        [now],
    )
    .map_err(internal)?;
    db.execute(
        "INSERT INTO history_plan(id,actor,payload,status,expires,total) VALUES(?,?,?,'ready',?,?)",
        params![plan, actor, staged.to_string(), now + 1800, total as i64],
    )
    .map_err(internal)?;
    Ok(
        json!({"planId":plan,"requests":requests.len(),"matchedRequests":matched,"unmatchedRequests":requests.len()-matched,"accounts":accounts,"watchlist":watches.len(),"blocklist":rows(data,"blocklist").len(),"warnings":data.get("warnings").cloned().unwrap_or_else(||json!([])),"message":"Only reviewed matches and selected data will import. No downloads will start. Optional video policies can restrict future requests but cannot grant roles or wider access."}),
    )
}

pub fn status(db: &Connection, actor: i64, plan: &str) -> Result<Value, MigrationError> {
    let row: Option<(String, i64, i64, String)> = db
        .query_row(
            "SELECT status,progress,total,result FROM history_plan WHERE id=? AND actor=?",
            params![plan, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((state, progress, total, result)) = row else {
        return Err(invalid(
            "This import preview is not available for your account.",
        ));
    };
    Ok(
        json!({"status":state,"progress":progress,"total":total,"result":serde_json::from_str::<Value>(&result).map_err(internal)?}),
    )
}

pub fn apply_plan<F>(
    db: &Connection,
    actor: i64,
    plan: &str,
    review: &Value,
    metadata: &F,
    now: i64,
) -> Result<Value, MigrationError>
where
    F: Fn(&(String, String)) -> Option<Value>,
{
    if !crate::seerr_migration::is_admin(db, actor).map_err(|e| internal(e.message()))? {
        return Err(MigrationError::Forbidden(
            "Administrator access changed.".into(),
        ));
    }
    let stored: Option<(String, String, i64)> = db
        .query_row(
            "SELECT payload,status,expires FROM history_plan WHERE id=? AND actor=?",
            params![plan, actor],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((raw, state, expires)) = stored else {
        return Err(invalid("The preview expired. Connect to Seerr again."));
    };
    if expires < now {
        return Err(invalid("The preview expired. Connect to Seerr again."));
    }
    if state == "completed" {
        return Ok(status(db, actor, plan)?["result"].clone());
    }
    let data: Value = serde_json::from_str(&raw).map_err(internal)?;
    let obj = review
        .as_object()
        .ok_or_else(|| invalid("Review the Seerr account matches and lists before starting."))?;
    if !["sourceAccounts", "watchlist", "blocklist"]
        .iter()
        .all(|k| obj.contains_key(*k))
    {
        return Err(invalid(
            "Review the Seerr account matches and lists before starting.",
        ));
    }
    let ids = obj
        .get("sourceAccounts")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid("Review the verified account matches before importing."))?;
    let suggestions = data
        .get("suggestions")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("Review this migration before applying it."))?;
    let mut owners = BTreeMap::new();
    let mut unique = BTreeSet::new();
    for id in ids {
        let Some(id) = id.as_i64() else {
            return Err(invalid(
                "Review the verified account matches before importing.",
            ));
        };
        if !unique.insert(id) {
            return Err(invalid(
                "Review the verified account matches before importing.",
            ));
        }
        let target = suggestions
            .get(&id.to_string())
            .and_then(Value::as_i64)
            .ok_or_else(|| invalid("Review the verified account matches before importing."))?;
        owners.insert(id, target);
    }
    let watch = obj
        .get("watchlist")
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid("Review the verified account matches before importing."))?;
    let block = obj
        .get("blocklist")
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid("Review the verified account matches before importing."))?;
    if owners.is_empty() && (!block || rows(&data, "blocklist").is_empty()) {
        return Err(invalid(
            "Choose a verified account or the reviewed title blocklist.",
        ));
    }
    db.execute(
        "UPDATE history_plan SET status='running',progress=0 WHERE id=?",
        [plan],
    )
    .map_err(internal)?;
    let mut result = json!({"importedRecords":0,"newRequests":0,"alreadyImported":0,"unmatchedRecords":0,"metadataUnavailable":0,"invalidRecords":0,"downloadsStarted":0,"watchlistAdded":0,"blocksAdded":0,"listSkipped":0,"policiesAdded":0,"policiesSkipped":0});
    let source = data["source"].as_str().unwrap();
    for row in rows(&data, "rows") {
        let Some(owner) = source_id(&row).and_then(|id| owners.get(&id).copied()) else {
            result["unmatchedRecords"] = json!(result["unmatchedRecords"].as_i64().unwrap() + 1);
            continue;
        };
        let Some(key) = crate::seerr_migration::catalog_key(&row) else {
            result["invalidRecords"] = json!(result["invalidRecords"].as_i64().unwrap() + 1);
            continue;
        };
        if !matches!(row.get("status").and_then(Value::as_i64), Some(1..=5)) {
            result["invalidRecords"] = json!(result["invalidRecords"].as_i64().unwrap() + 1);
            continue;
        }
        let Some(item) = metadata(&key) else {
            result["metadataUnavailable"] =
                json!(result["metadataUnavailable"].as_i64().unwrap() + 1);
            continue;
        };
        let imported =
            crate::history::import_record(db, source, &row, &item, owner).map_err(invalid)?;
        for (key, field) in [
            ("imported", "importedRecords"),
            ("newRequest", "newRequests"),
        ] {
            if imported[key].as_bool() == Some(true) {
                result[field] = json!(result[field].as_i64().unwrap() + 1)
            }
        }
    }
    let mut list_rows = Vec::new();
    if block {
        list_rows.extend(
            rows(&data, "blocklist")
                .into_iter()
                .map(|r| ("blocklist", r)),
        )
    }
    if watch {
        list_rows.extend(
            rows(&data, "watchlist")
                .into_iter()
                .map(|r| ("watchlist", r)),
        )
    }
    for (kind, row) in list_rows {
        let owner = if kind == "watchlist" {
            source_id(&row).and_then(|id| owners.get(&id).copied())
        } else {
            Some(actor)
        };
        let Some(owner) = owner else {
            result["listSkipped"] = json!(result["listSkipped"].as_i64().unwrap() + 1);
            continue;
        };
        let Some(key) = crate::seerr_migration::catalog_key(&row) else {
            result["listSkipped"] = json!(result["listSkipped"].as_i64().unwrap() + 1);
            continue;
        };
        let Some(item) = metadata(&key) else {
            result["metadataUnavailable"] =
                json!(result["metadataUnavailable"].as_i64().unwrap() + 1);
            continue;
        };
        if crate::seerr_migration::import_list(db, source, kind, &row, &item, owner, actor)
            .map_err(|e| internal(e.message()))?
        {
            let field = if kind == "watchlist" {
                "watchlistAdded"
            } else {
                "blocksAdded"
            };
            result[field] = json!(result[field].as_i64().unwrap() + 1)
        } else {
            result["listSkipped"] = json!(result["listSkipped"].as_i64().unwrap() + 1)
        }
    }
    db.execute(
        "UPDATE history_plan SET status='completed',progress=100,result=?,payload='{}' WHERE id=?",
        params![result.to_string(), plan],
    )
    .map_err(internal)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,display_name TEXT,is_admin INTEGER,disabled INTEGER,merged_into INTEGER);CREATE TABLE media_identity(provider TEXT,server_id TEXT,remote_id TEXT,user_id INTEGER);CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT,UNIQUE(kind,provider,provider_id));CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT,variant TEXT DEFAULT 'standard',edition TEXT DEFAULT 'any');CREATE TABLE request_state(request_id INTEGER,state TEXT,origin TEXT);CREATE TABLE job_subscription(request_id INTEGER);INSERT INTO gather_user VALUES(1,'Admin',1,0,NULL),(2,'Member',0,0,NULL);INSERT INTO media_identity VALUES('plex','server','remote',2);").unwrap();
        initialize(&db).unwrap();
        db
    }
    #[test]
    fn preview_matches_accounts_and_reports_python_shape() {
        let db = db();
        let data = json!({"source":"seerr:x","users":[{"id":7,"name":"Old","identities":[{"provider":"plex","server_id":"server","remote_id":"remote"}]}],"rows":[{"id":9,"userId":7,"type":"movie","tmdbId":"12","status":2,"createdAt":"2024-01-01T00:00:00Z"}],"watchlist":[],"blocklist":[],"warnings":[]});
        let out = preview_snapshot(&db, 1, &data, 1000).unwrap();
        assert_eq!(out["requests"], 1);
        assert_eq!(out["matchedRequests"], 1);
        assert_eq!(out["accounts"][0]["targetName"], "Member");
    }
    #[test]
    fn reviewed_import_is_idempotent_and_rejects_bad_review() {
        let db = db();
        let data = json!({"source":"seerr:x","users":[{"id":7,"name":"Old","identities":[{"provider":"plex","server_id":"server","remote_id":"remote"}]}],"rows":[{"id":9,"userId":7,"type":"movie","tmdbId":"12","status":2,"mediaStatus":3,"createdAt":"2024-01-01T00:00:00Z","updatedAt":"2024-01-01T00:00:00Z","seasons":[],"is4k":false}],"watchlist":[],"blocklist":[]});
        let p = preview_snapshot(&db, 1, &data, 1000).unwrap();
        let plan = p["planId"].as_str().unwrap();
        assert!(
            apply_plan(
                &db,
                1,
                plan,
                &json!({"sourceAccounts":[99],"watchlist":false,"blocklist":false}),
                &|_| None,
                1001
            )
            .is_err()
        );
        let item = json!({"provider":"tmdb","providerId":"12","kind":"movie","title":"Film","ref":"tmdb:movie:12"});
        let r = apply_plan(
            &db,
            1,
            plan,
            &json!({"sourceAccounts":[7],"watchlist":false,"blocklist":false}),
            &|_| Some(item.clone()),
            1001,
        )
        .unwrap();
        assert_eq!(r["importedRecords"], 1);
        assert_eq!(r["downloadsStarted"], 0);
    }
}
