//! Per-add request options persisted on the created request.
//!
//! Root folder, quality profile, monitor policy, tags and metadata-profile
//! selection are validated up front (including the metadata-profile gate) and
//! stored in `catalog_request_options`, `title_monitor` and `request_tag`.
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::auth::User;

pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS catalog_request_options(\
 request_id INTEGER PRIMARY KEY REFERENCES request(id) ON DELETE CASCADE,\
 settings TEXT NOT NULL);";

#[derive(Debug, Clone, PartialEq)]
pub enum AddOptionsError {
    Forbidden(String),
    Invalid(String),
    Internal(String),
}

impl AddOptionsError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(message) | Self::Invalid(message) | Self::Internal(message) => message,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}

fn internal(error: impl std::fmt::Display) -> AddOptionsError {
    AddOptionsError::Internal(error.to_string())
}

fn invalid(message: impl Into<String>) -> AddOptionsError {
    AddOptionsError::Invalid(message.into())
}

pub fn ensure(conn: &Connection) -> Result<(), AddOptionsError> {
    conn.execute_batch(SCHEMA).map_err(internal)
}

fn positive_id(value: Option<&Value>, field: &str) -> Result<Option<i64>, AddOptionsError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| invalid(format!("Choose a valid {field}."))),
        Some(Value::String(text)) => text
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .map(Some)
            .ok_or_else(|| invalid(format!("Choose a valid {field}."))),
        Some(_) => Err(invalid(format!("Choose a valid {field}."))),
    }
}

fn tag_names(value: Option<&Value>) -> Result<Option<Vec<String>>, AddOptionsError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let mut out = Vec::new();
            for item in items {
                let Some(text) = item.as_str() else {
                    return Err(invalid("Choose tag names as text."));
                };
                out.push(text.to_string());
            }
            Ok(Some(out))
        }
        Some(_) => Err(invalid("Choose a list of tag names.")),
    }
}

fn validate_folder(
    conn: &Connection,
    kind: &str,
    folder_id: i64,
) -> Result<(), AddOptionsError> {
    let folder: Option<String> = conn
        .query_row(
            "SELECT kind FROM library_folder WHERE id=?",
            params![folder_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    let scan_only = crate::profiles::scan_only_folder(conn, folder_id)
        .map_err(|e| invalid(e.message().to_string()))?;
    if folder.as_deref() != Some(kind) || scan_only {
        return Err(invalid(
            "Choose an import-enabled library folder for this media type.",
        ));
    }
    Ok(())
}

fn validate_profile(
    conn: &Connection,
    kind: &str,
    profile_id: i64,
) -> Result<(), AddOptionsError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT media_types FROM quality_profile WHERE id=?",
            params![profile_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(internal)?;
    let valid = raw
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_array().cloned())
        .is_some_and(|types| types.iter().any(|value| value.as_str() == Some(kind)));
    if !valid {
        return Err(invalid("Choose an approved quality profile."));
    }
    Ok(())
}

/// Validate add options against the catalog item, including the metadata
/// profile gate. Nothing is written here; call [`apply`] inside the request
/// transaction after the request row exists.
pub fn prepare(
    conn: &Connection,
    principal: &User,
    kind: &str,
    item: &Value,
    options: &Value,
) -> Result<Value, AddOptionsError> {
    ensure(conn)?;
    let body = options
        .as_object()
        .ok_or_else(|| invalid("Choose valid request options."))?;
    let folder_value = body
        .get("rootFolderId")
        .filter(|value| !value.is_null())
        .or_else(|| body.get("folderId"));
    let folder_id = positive_id(folder_value, "library folder")?;
    let profile_value = body
        .get("qualityProfileId")
        .filter(|value| !value.is_null())
        .or_else(|| body.get("profileId"));
    let profile_id = positive_id(profile_value, "quality profile")?;
    let metadata_profile_id =
        positive_id(body.get("metadataProfileId"), "metadata profile")?;
    let metadata_profile_inline = match body.get("metadataProfile") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            crate::metadata_profiles::validate_rules(value)
                .map_err(|message| invalid(message))?,
        ),
    };
    let advanced = folder_id.is_some()
        || profile_id.is_some()
        || metadata_profile_id.is_some()
        || metadata_profile_inline.is_some();
    if advanced && !principal.is_admin {
        return Err(AddOptionsError::Forbidden(
            "Only administrators can choose advanced request options.".to_string(),
        ));
    }
    if let Some(id) = folder_id {
        validate_folder(conn, kind, id)?;
    }
    if let Some(id) = profile_id {
        validate_profile(conn, kind, id)?;
    }
    let mut rules: Option<Value> = metadata_profile_inline.clone();
    if let Some(id) = metadata_profile_id {
        let stored = crate::metadata_profiles::rules_for(conn, id)
            .map_err(|message| invalid(message))?
            .ok_or_else(|| invalid("Choose an existing metadata profile."))?;
        rules = Some(stored);
    }
    if let Some(rules) = rules.as_ref() {
        crate::metadata_profiles::check(rules, item).map_err(|reason| {
            invalid(format!(
                "{}{}",
                crate::metadata_profiles::REJECTION_PREFIX,
                reason
            ))
        })?;
    }
    let monitor_policy = match body.get("monitorPolicy") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(
            crate::monitor::normalize_policy(text)
                .ok_or_else(|| {
                    invalid("Choose a monitor policy: All, Future, Missing, Existing, Recent, Pilot, First, Last or None.")
                })?
                .to_string(),
        ),
        Some(_) => {
            return Err(invalid(
                "Choose a monitor policy: All, Future, Missing, Existing, Recent, Pilot, First, Last or None.",
            ))
        }
    };
    let monitor_new = match body.get("monitorNew") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(
            crate::monitor::normalize_new(text)
                .ok_or_else(|| invalid("Choose a monitor-new rule: All, New or None."))?
                .to_string(),
        ),
        Some(_) => return Err(invalid("Choose a monitor-new rule: All, New or None.")),
    };
    if monitor_policy.is_none() && monitor_new.is_some() {
        return Err(invalid("Choose a monitor policy with the monitor-new rule."));
    }
    let tags = tag_names(body.get("tags"))?;
    if let Some(names) = tags.as_ref() {
        if names.len() > crate::user_tags::MAX_TAGS_PER_REQUEST {
            return Err(invalid(format!(
                "Choose up to {} tags for one request.",
                crate::user_tags::MAX_TAGS_PER_REQUEST
            )));
        }
        for name in names {
            let trimmed: String = name.trim().chars().filter(|c| !c.is_control()).collect();
            if trimmed.is_empty()
                || trimmed.chars().count() > crate::user_tags::MAX_NAME
                || trimmed.contains(',')
            {
                return Err(invalid("Choose a valid tag name."));
            }
        }
    }
    let mut prepared = Map::new();
    prepared.insert("folderId".into(), json!(folder_id));
    prepared.insert("qualityProfileId".into(), json!(profile_id));
    prepared.insert("monitorPolicy".into(), json!(monitor_policy));
    prepared.insert("monitorNew".into(), json!(monitor_new));
    prepared.insert("tags".into(), json!(tags));
    prepared.insert("metadataProfileId".into(), json!(metadata_profile_id));
    if let Some(inline) = metadata_profile_inline {
        prepared.insert("metadataProfile".into(), inline);
    }
    Ok(Value::Object(prepared))
}

/// Persist prepared options on a created request. Must run inside the same
/// transaction as the request insert so a failure rolls everything back.
pub fn apply(
    conn: &Connection,
    request_id: i64,
    catalog_id: i64,
    prepared: &Value,
) -> Result<(), AddOptionsError> {
    ensure(conn)?;
    conn.execute(
        "INSERT INTO catalog_request_options(request_id,settings) VALUES(?,?) \
         ON CONFLICT(request_id) DO UPDATE SET settings=excluded.settings",
        params![request_id, prepared.to_string()],
    )
    .map_err(internal)?;
    if let Some(policy) = prepared.get("monitorPolicy").and_then(Value::as_str) {
        let monitor_new = prepared
            .get("monitorNew")
            .and_then(Value::as_str)
            .unwrap_or("none");
        crate::monitor::set(conn, catalog_id, Some(request_id), policy, monitor_new)
            .map_err(invalid)?;
    }
    if let Some(tags) = prepared.get("tags").and_then(Value::as_array) {
        let names: Vec<String> = tags
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        crate::user_tags::set_request_tags(conn, request_id, &names).map_err(invalid)?;
    }
    Ok(())
}

pub fn get(conn: &Connection, request_id: i64) -> Option<Value> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT settings FROM catalog_request_options WHERE request_id=?",
            [request_id],
            |row| row.get(0),
        )
        .optional()
        .ok()
        .flatten();
    raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: "u".into(),
            display_name: "U".into(),
            is_admin: admin,
            can_request: true,
        }
    }

    fn conn() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER);
             CREATE TABLE quality_profile(id INTEGER PRIMARY KEY,media_types TEXT);
             CREATE TABLE library_folder(id INTEGER PRIMARY KEY,kind TEXT);
             CREATE TABLE library_scan_only(folder_id INTEGER PRIMARY KEY);
             INSERT INTO catalog VALUES(1,'book','{}'),(2,'movie','{}');
             INSERT INTO request VALUES(9,1,1);
             INSERT INTO quality_profile VALUES(5,'[\"book\",\"movie\"]');
             INSERT INTO library_folder VALUES(7,'book'),(8,'movie');",
        )
        .unwrap();
        conn
    }

    #[test]
    fn prepares_validates_and_persists_options() {
        let conn = conn();
        let item = json!({"kind":"book","pages":200,"isbn":["9780306406157"]});
        let options = json!({
            "rootFolderId":7,
            "qualityProfileId":5,
            "monitorPolicy":"first",
            "monitorNew":"new",
            "tags":["vip","favorites"]
        });
        let prepared = prepare(&conn, &user(1, true), "book", &item, &options).unwrap();
        assert_eq!(prepared["folderId"], 7);
        assert_eq!(prepared["qualityProfileId"], 5);
        assert_eq!(prepared["monitorPolicy"], "first");
        apply(&conn, 9, 1, &prepared).unwrap();
        assert_eq!(get(&conn, 9).unwrap()["folderId"], 7);
        assert_eq!(crate::monitor::get(&conn, 1).unwrap().unwrap().0, "first");
        assert_eq!(
            crate::user_tags::request_tags(&conn, 9),
            vec!["favorites".to_string(), "vip".to_string()]
        );
    }

    #[test]
    fn rejects_non_admin_advanced_and_wrong_kind_folder() {
        let conn = conn();
        let item = json!({"kind":"book"});
        assert_eq!(
            prepare(&conn, &user(2, false), "book", &item, &json!({"rootFolderId":7}))
                .unwrap_err()
                .message(),
            "Only administrators can choose advanced request options."
        );
        assert!(prepare(&conn, &user(1, true), "book", &item, &json!({"rootFolderId":8})).is_err());
        assert!(prepare(&conn, &user(1, true), "book", &item, &json!({"qualityProfileId":99})).is_err());
        // Monitor/tags are allowed for ordinary requesters.
        assert!(prepare(
            &conn,
            &user(2, false),
            "book",
            &item,
            &json!({"monitorPolicy":"all","tags":["vip"]})
        )
        .is_ok());
    }

    #[test]
    fn metadata_profile_gate_rejects_before_apply() {
        let conn = conn();
        conn.execute_batch(
            "CREATE TABLE metadata_profile(id INTEGER PRIMARY KEY,name TEXT,rules TEXT,created REAL,updated REAL);
             INSERT INTO metadata_profile VALUES(3,'Long','{\"minPages\":100,\"requireIsbn\":true,\"skipMissingIsbn\":true}',0,0);",
        )
        .unwrap();
        let short = json!({"kind":"book","pages":40,"isbn":["9780306406157"]});
        let error = prepare(
            &conn,
            &user(1, true),
            "book",
            &short,
            &json!({"metadataProfileId":3}),
        )
        .unwrap_err();
        assert_eq!(
            error.message(),
            "This title does not meet the metadata profile: at least 100 pages are required."
        );
        let good = json!({"kind":"book","pages":200,"isbn":["9780306406157"]});
        assert!(prepare(
            &conn,
            &user(1, true),
            "book",
            &good,
            &json!({"metadataProfileId":3})
        )
        .is_ok());
    }
}
