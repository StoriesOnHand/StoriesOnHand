//! Auto-add newly discovered members of monitored collections.
//!
//! The admin setting is stored in `engine_setting` under `collection-auto-add`
//! and is disabled by default. When enabled, the collection monitor worker
//! resolves due monitored collections and appends any new members as requests
//! for the group owner without touching existing requests.

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::collections::{Collections, CollectionsError};
use crate::library::{Library, Principal};
use crate::reading_web::{self, MonitorClaim};

const SETTING_KEY: &str = "collection-auto-add";

fn ensure_setting_table(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
    )
    .map_err(|e| e.to_string())
}

/// Current collection auto-add setting. Defaults to disabled.
pub fn settings(conn: &Connection) -> Result<Value, String> {
    ensure_setting_table(conn)?;
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key=?",
            [SETTING_KEY],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let enabled = raw
        .as_deref()
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|value| value.get("enabled").and_then(Value::as_bool))
        .unwrap_or(false);
    Ok(json!({"enabled": enabled}))
}

/// Validate and persist the collection auto-add setting.
pub fn save_settings(conn: &Connection, body: &Value) -> Result<Value, String> {
    let Some(object) = body.as_object() else {
        return Err("Choose whether new collection titles are requested automatically.".into());
    };
    if object.keys().any(|key| key != "enabled") {
        return Err("Choose whether new collection titles are requested automatically.".into());
    }
    let Some(enabled) = object.get("enabled").and_then(Value::as_bool) else {
        return Err("Choose whether new collection titles are requested automatically.".into());
    };
    ensure_setting_table(conn)?;
    conn.execute(
        "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![SETTING_KEY, json!({"enabled": enabled}).to_string()],
    )
    .map_err(|e| e.to_string())?;
    Ok(json!({"enabled": enabled}))
}

/// Append any members in `plan` that are not already in the group as requests.
/// Existing members, requests and files are preserved.
pub fn add_new_members(
    conn: &Connection,
    principal: &Principal,
    group_id: i64,
    plan: &Value,
) -> Result<Value, String> {
    let group: Option<(i64, i64, String, i64)> = conn
        .query_row(
            "SELECT owner_id,root_catalog_id,source_ref,collection_id FROM collection_request WHERE id=?",
            [group_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((owner_id, root_catalog_id, source_ref, collection_id)) = group else {
        return Err("Choose a monitored collection.".into());
    };
    if owner_id != principal.id && !principal.is_admin {
        return Err("You cannot update another account collection.".into());
    }
    let mut previous: Vec<i64> = conn
        .prepare("SELECT catalog_id FROM collection_member WHERE collection_id=? ORDER BY position")
        .map_err(|e| e.to_string())?
        .query_map([collection_id], |row| row.get(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let members = plan
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| "The collection has no catalog members.".to_string())?;
    if members.is_empty() || members.len() > 1000 {
        return Err("The collection needs 1 to 1,000 titles.".into());
    }
    let library = Library::new(conn);
    let mut ids = Vec::new();
    for member in members {
        let kind = member
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| "A collection title has no media kind.".to_string())?;
        let provider = member
            .get("provider")
            .and_then(Value::as_str)
            .ok_or_else(|| "A collection title has no provider.".to_string())?;
        let provider_id = member
            .get("providerId")
            .and_then(Value::as_str)
            .ok_or_else(|| "A collection title has no provider identity.".to_string())?;
        let title = member
            .get("title")
            .and_then(Value::as_str)
            .ok_or_else(|| "A collection title has no name.".to_string())?;
        let id = library
            .catalog(kind, provider, provider_id, title, Some(member), true)
            .map_err(|e| e.message().to_string())?;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    let new_ids: Vec<i64> = ids
        .iter()
        .copied()
        .filter(|id| !previous.contains(id))
        .collect();
    previous.clear();
    let title = plan
        .get("title")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .unwrap_or("Collection");
    let expected = plan.get("expectedCount").and_then(Value::as_i64);
    let complete = plan
        .get("complete")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (returned_group, _requests) = library
        .request_group(
            principal,
            root_catalog_id,
            &source_ref,
            title,
            &ids,
            expected,
            complete,
            true,
        )
        .map_err(|e| e.message().to_string())?;
    Ok(json!({
        "groupId": returned_group,
        "added": new_ids.len(),
        "newCatalogIds": new_ids,
        "members": ids.len(),
    }))
}

/// Process one due monitored reading collection when auto-add is enabled.
pub fn process_due(
    conn: &Connection,
    collections: &Collections,
    now: f64,
    stamp: &str,
) -> Result<Option<Value>, String> {
    let enabled = settings(conn)?
        .get("enabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return Ok(None);
    }
    let Some(claim): Option<MonitorClaim> = reading_web::claim_due_monitor(conn, now, stamp)
        .map_err(|error| error.message().to_string())?
    else {
        return Ok(None);
    };
    let result = (|| -> Result<Value, String> {
        let option = json!({"ref": claim.source_ref});
        let plan = collections
            .resolve_option(&claim.metadata, &option, "en")
            .map_err(|error: CollectionsError| error.message().to_string())?;
        let owner: Option<(bool, bool)> = conn
            .query_row(
                "SELECT can_request,is_admin FROM gather_user WHERE id=? AND disabled=0",
                [claim.owner_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| e.to_string())?;
        let Some((can_request, is_admin)) = owner else {
            return Err("The collection owner is no longer active.".into());
        };
        let principal = Principal::new(claim.owner_id, can_request, is_admin)
            .map_err(|e| e.message().to_string())?;
        add_new_members(conn, &principal, claim.group_id, &plan)
    })();
    match &result {
        Ok(value) => {
            let added = value.get("added").and_then(Value::as_i64).unwrap_or(0);
            let message = if added == 0 {
                "Collection checked; no new titles.".to_string()
            } else {
                format!("Added {added} new collection {} automatically.", if added == 1 { "title" } else { "titles" })
            };
            let _ = reading_web::finish_monitor(conn, claim.group_id, &message);
            Ok(Some(value.clone()))
        }
        Err(message) => {
            let _ = reading_web::finish_monitor(conn, claim.group_id, message);
            Err(message.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Connection {        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER,merged_into INTEGER); INSERT INTO gather_user VALUES(1,'owner','Owner',1,1,0,NULL);")
            .unwrap();
        conn.execute_batch(crate::library::SCHEMA).unwrap();
        conn.execute_batch(crate::request_policy::SCHEMA).unwrap();
        conn.execute_batch(crate::reading_web::SCHEMA).unwrap();
        conn
    }

    fn plan(members: Vec<Value>) -> Value {
        json!({
            "ref": "hardcover:series:10",
            "title": "Series",
            "complete": true,
            "expectedCount": members.len(),
            "members": members
        })
    }

    fn member(id: &str, title: &str) -> Value {
        json!({
            "kind": "book", "provider": "hardcover", "providerId": id,
            "title": title, "ref": format!("hardcover:book:{id}")
        })
    }

    #[test]
    fn setting_defaults_off_and_persists() {
        let conn = fixture();
        assert_eq!(settings(&conn).unwrap(), json!({"enabled": false}));
        assert!(save_settings(&conn, &json!({"enabled": "yes"})).is_err());
        assert_eq!(
            save_settings(&conn, &json!({"enabled": true})).unwrap(),
            json!({"enabled": true})
        );
        assert_eq!(settings(&conn).unwrap(), json!({"enabled": true}));
    }

    #[test]
    fn new_members_are_added_without_touching_existing_requests() {
        let conn = fixture();
        let principal = Principal::new(1, true, true).unwrap();
        let root_plan = plan(vec![member("1", "First")]);
        let root = Library::new(&conn)
            .catalog("book", "hardcover", "10", "Series", Some(&root_plan), true)
            .unwrap();
        let expanded = crate::collections::expand_request(
            &conn,
            &principal,
            root,
            &root_plan,
            false,
            None,
        )
        .unwrap();
        // `expand_request` registers the reading collection monitor itself.
        let before: i64 = conn
            .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
            .unwrap();

        let second = plan(vec![member("1", "First"), member("2", "Second")]);
        let outcome = add_new_members(&conn, &principal, expanded.group_id, &second).unwrap();
        assert_eq!(outcome["added"], 1);
        assert_eq!(outcome["members"], 2);
        let after: i64 = conn
            .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
            .unwrap();
        assert_eq!(after, before + 1);
        let members: i64 = conn
            .query_row("SELECT count(*) FROM collection_member", [], |r| r.get(0))
            .unwrap();
        assert_eq!(members, 2);
        // Re-running the same plan is idempotent.
        let again = add_new_members(&conn, &principal, expanded.group_id, &second).unwrap();
        assert_eq!(again["added"], 0);
        let still: i64 = conn
            .query_row("SELECT count(*) FROM request", [], |r| r.get(0))
            .unwrap();
        assert_eq!(still, after);
    }
}
