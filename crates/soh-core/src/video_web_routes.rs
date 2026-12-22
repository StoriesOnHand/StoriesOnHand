//! Core route adapters for the Flask video route modules.
//!
//! The functions here expose JSON-only boundaries for handlers whose work is
//! fully represented by SQLite-backed core services. Provider discovery,
//! filesystem organization/recycle operations, and signed release-block
//! previews remain orchestration concerns and are intentionally not invented.

use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};

use crate::auth::User;
use crate::content_policy::ContentPolicies;
use crate::profiles::{ProfileError, Profiles};
use crate::request_options::{RequestOptions, RequestOptionsError};
use crate::video_library_actions::{self, ActionError};

pub const VIDEO_OPERATION_SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS video_operation(
 id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,
 phase TEXT NOT NULL,state TEXT NOT NULL,result TEXT NOT NULL,created REAL NOT NULL,updated REAL NOT NULL);"#;

#[derive(Debug, Clone, PartialEq)]
pub enum VideoWebRouteError {
    Forbidden(String),
    Invalid(String),
    NotFound(String),
    Conflict(String),
    Internal(String),
}

impl VideoWebRouteError {
    pub fn message(&self) -> &str {
        match self {
            Self::Forbidden(v) | Self::Invalid(v) | Self::NotFound(v) | Self::Conflict(v) | Self::Internal(v) => v,
        }
    }

    pub fn status(&self) -> u16 {
        match self {
            Self::Forbidden(_) => 403,
            Self::Invalid(_) => 400,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::Internal(_) => 500,
        }
    }
}

fn internal(error: impl std::fmt::Display) -> VideoWebRouteError {
    VideoWebRouteError::Internal(error.to_string())
}

fn map_options(error: RequestOptionsError) -> VideoWebRouteError {
    match error {
        RequestOptionsError::Forbidden(v) => VideoWebRouteError::Forbidden(v),
        RequestOptionsError::Invalid(v) => VideoWebRouteError::Invalid(v),
        RequestOptionsError::Internal(v) => VideoWebRouteError::Internal(v),
    }
}

fn map_action(error: ActionError) -> VideoWebRouteError {
    match error {
        ActionError::Forbidden(v) => VideoWebRouteError::Forbidden(v),
        ActionError::Invalid(v) => VideoWebRouteError::Invalid(v),
        ActionError::NotFound(v) => VideoWebRouteError::NotFound(v),
        ActionError::Conflict(v) => VideoWebRouteError::Conflict(v),
        ActionError::Internal(v) => VideoWebRouteError::Internal(v),
    }
}

fn live_user(conn: &Connection, actor: &User) -> Result<(bool, bool), VideoWebRouteError> {
    let row: Option<(i64, i64, Option<i64>)> = conn
        .query_row(
            "SELECT is_admin,disabled,merged_into FROM gather_user WHERE id=?",
            [actor.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    Ok(match row {
        Some((admin, 0, None)) => (true, admin != 0),
        _ => (false, false),
    })
}

fn require_active(conn: &Connection, actor: &User) -> Result<bool, VideoWebRouteError> {
    let (active, admin) = live_user(conn, actor)?;
    if !active {
        return Err(VideoWebRouteError::Forbidden("An active account is required.".into()));
    }
    Ok(admin)
}

fn require_admin(conn: &Connection, actor: &User) -> Result<(), VideoWebRouteError> {
    if !require_active(conn, actor)? {
        return Err(VideoWebRouteError::Forbidden("Administrator access is required.".into()));
    }
    Ok(())
}

fn integer(value: &Value, key: &str, message: &str) -> Result<i64, VideoWebRouteError> {
    value
        .get(key)
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .ok_or_else(|| VideoWebRouteError::Invalid(message.into()))
}

fn catalog_item(conn: &Connection, actor: &User, identity: i64) -> Result<(String, Value), VideoWebRouteError> {
    let row: Option<(String, String)> = conn
        .query_row("SELECT kind,metadata FROM catalog WHERE id=?", [identity], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(internal)?;
    let Some((kind, text)) = row else {
        return Err(VideoWebRouteError::Invalid("Choose an existing title.".into()));
    };
    let mut item: Value = serde_json::from_str(&text).map_err(internal)?;
    if let Some(object) = item.as_object_mut() {
        if !object.contains_key("kind") {
            object.insert("kind".into(), json!(kind));
        }
    }
    let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
    let blocked = conn
        .query_row("SELECT 1 FROM blocked_title WHERE ref=?", [reference], |_| Ok(()))
        .optional()
        .map_err(internal)?
        .is_some();
    let policies = ContentPolicies::new(conn).map_err(internal)?;
    let permitted = policies
        .permits(&policies.get(actor.id).map_err(internal)?, &item)
        .map_err(internal)?;
    if blocked || !permitted {
        return Err(VideoWebRouteError::Forbidden("This title is unavailable to this account.".into()));
    }
    Ok((kind, item))
}

fn request_row(conn: &Connection, actor: &User, request_id: i64) -> Result<(i64, i64), VideoWebRouteError> {
    let row: Option<(i64, i64)> = conn
        .query_row("SELECT owner_id,catalog_id FROM request WHERE id=?", [request_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()
        .map_err(internal)?;
    let Some((owner, catalog_id)) = row else {
        return Err(VideoWebRouteError::Invalid("Choose an existing request.".into()));
    };
    let allowed = owner == actor.id
        || crate::auth::capabilities(conn, actor)
            .map_err(internal)?
            .get("requests.manage")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    if !allowed {
        return Err(VideoWebRouteError::Forbidden("This request belongs to another account.".into()));
    }
    catalog_item(conn, actor, catalog_id)?;
    Ok((owner, catalog_id))
}

fn profile_kind_choices(conn: &Connection, kind: &str) -> Result<Value, VideoWebRouteError> {
    let profiles = Profiles::new(conn).map_err(|error| match error {
        ProfileError::Forbidden(message) => VideoWebRouteError::Forbidden(message),
        ProfileError::Invalid(message) => VideoWebRouteError::Invalid(message),
        ProfileError::Internal(message) => VideoWebRouteError::Internal(message),
    })?;
    let profile_values: Vec<Value> = profiles
        .all()
        .map_err(|error| match error {
            ProfileError::Forbidden(message) => VideoWebRouteError::Forbidden(message),
            ProfileError::Invalid(message) => VideoWebRouteError::Invalid(message),
            ProfileError::Internal(message) => VideoWebRouteError::Internal(message),
        })?
        .into_iter()
        .filter(|profile| {
            profile["mediaTypes"].as_array().is_some_and(|types| {
                types
                    .iter()
                    .any(|value| value.as_str() == Some(kind))
            })
        })
        .map(|profile| json!({"id":profile["id"],"name":profile["name"]}))
        .collect();
    let folder_values: Vec<Value> = profiles
        .folders()
        .map_err(|error| match error {
            ProfileError::Forbidden(message) => VideoWebRouteError::Forbidden(message),
            ProfileError::Invalid(message) => VideoWebRouteError::Invalid(message),
            ProfileError::Internal(message) => VideoWebRouteError::Internal(message),
        })?
        .into_iter()
        .filter(|folder| {
            folder.get("kind").and_then(Value::as_str) == Some(kind)
                && folder.get("scanOnly") != Some(&Value::Bool(true))
        })
        .map(|folder| json!({"id":folder["id"],"name":folder["name"]}))
        .collect();
    Ok(json!({
        "variants":[{"id":"standard","name":"Standard"}],
        "editions":[],
        "profiles":profile_values,
        "folders":folder_values
    }))
}

fn capitalized(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn visible_options(
    conn: &Connection,
    actor: &User,
    catalog_id: i64,
    request_id: Option<i64>,
) -> Result<Value, VideoWebRouteError> {
    let admin = require_active(conn, actor)?;
    let options = RequestOptions::new(conn).map_err(map_options)?;
    let kind: String = conn
        .query_row("SELECT kind FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
        .optional()
        .map_err(internal)?
        .unwrap_or_default();
    let choices = match options.choices(catalog_id) {
        Ok(value) => value,
        Err(RequestOptionsError::Invalid(message)) if message == "Choose a video title." => {
            profile_kind_choices(conn, &kind)?
        }
        Err(error) => return Err(map_options(error)),
    };
    let mut choices = choices.as_object().cloned().unwrap_or_default();
    choices.insert("kind".into(), json!(kind));
    choices.insert(
        "monitorPolicies".into(),
        json!(crate::monitor::POLICIES
            .iter()
            .map(|policy| json!({"id": policy, "name": capitalized(policy)}))
            .collect::<Vec<_>>()),
    );
    choices.insert(
        "monitorNew".into(),
        json!(crate::monitor::MONITOR_NEW
            .iter()
            .map(|policy| json!({"id": policy, "name": capitalized(policy)}))
            .collect::<Vec<_>>()),
    );
    let tags: Vec<Value> = crate::user_tags::list(conn)
        .map_err(VideoWebRouteError::Internal)?
        .into_iter()
        .map(|tag| json!({"id": tag["id"], "name": tag["name"]}))
        .collect();
    choices.insert("tags".into(), json!(tags));
    let metadata_profiles: Vec<Value> = crate::metadata_profiles::list(conn)
        .map_err(VideoWebRouteError::Internal)?
        .into_iter()
        .map(|profile| json!({"id": profile["id"], "name": profile["name"]}))
        .collect();
    choices.insert("metadataProfiles".into(), json!(metadata_profiles));
    if !admin {
        choices.retain(|key, _| {
            matches!(
                key.as_str(),
                "variants" | "monitorPolicies" | "monitorNew" | "tags" | "kind"
            )
        });
    }
    if let Some(request_id) = request_id {
        let saved = options.get(request_id).map_err(map_options)?;
        choices.insert(
            "options".into(),
            if admin {
                saved
            } else {
                json!({
                    "variant": saved.get("variant").cloned().unwrap_or_else(|| json!("standard")),
                    "advancedConfigured": saved.get("profileId").is_some_and(|v| !v.is_null())
                        || saved.get("folderId").is_some_and(|v| !v.is_null())
                        || saved.get("edition").and_then(Value::as_str).is_some_and(|v| v != "any")
                })
            },
        );
    }
    choices.insert("canConfigure".into(), json!(admin));
    Ok(Value::Object(choices))
}

pub fn video_policy(conn: &Connection, actor: &User, _params: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    serde_json::to_value(video_library_actions::policy(conn).map_err(map_action)?).map_err(internal)
}

pub fn save_video_policy(conn: &Connection, actor: &User, body: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    let value = serde_json::to_value(video_library_actions::set_policy(conn, actor, &body).map_err(map_action)?)
        .map_err(internal)?;
    let mut object = value.as_object().cloned().unwrap_or_default();
    object.insert("message".into(), json!("Video file policies saved. Existing files were not changed."));
    Ok(Value::Object(object))
}

pub fn managed_copy_requests(conn: &Connection, actor: &User, params: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    let catalog_id = integer(&params, "catalogId", "Choose a video title.")?;
    let (kind, _) = catalog_item(conn, actor, catalog_id)?;
    if !["movie", "tv", "anime"].contains(&kind.as_str()) {
        return Err(VideoWebRouteError::Invalid("Choose a video title.".into()));
    }
    let mut statement = conn
        .prepare("SELECT id,variant FROM request WHERE catalog_id=? ORDER BY id LIMIT 100")
        .map_err(internal)?;
    let rows = statement
        .query_map([catalog_id], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(internal)?;
    let mut requests = Vec::new();
    for row in rows {
        let (id, variant) = row.map_err(internal)?;
        if crate::request_policy::allowed(conn, id).map_err(|e| internal(e.message()))? {
            requests.push(json!({"id":id,"variant":variant}));
        }
    }
    Ok(json!({"requests": requests}))
}

pub fn video_operation_status(conn: &Connection, actor: &User, params: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    let identity = params.get("identity").and_then(Value::as_str).unwrap_or("");
    if identity.len() != 32 || !identity.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(VideoWebRouteError::Invalid("Choose an existing library operation.".into()));
    }
    let row: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT id,state,phase,result FROM video_operation WHERE id=? AND actor_id=?",
            params![identity, actor.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(internal)?;
    let Some((task_id, state, phase, result)) = row else {
        return Err(VideoWebRouteError::Invalid("This library operation is unavailable.".into()));
    };
    Ok(json!({"taskId":task_id,"state":state,"phase":phase,"result":serde_json::from_str::<Value>(&result).map_err(internal)?}))
}

pub fn request_choices(conn: &Connection, actor: &User, params: Value) -> Result<Value, VideoWebRouteError> {
    require_active(conn, actor)?;
    let catalog_id = integer(&params, "catalogId", "Choose a video title.")?;
    let (kind, _) = catalog_item(conn, actor, catalog_id)?;
    let mut visible = visible_options(conn, actor, catalog_id, None)?;
    visible.as_object_mut().unwrap().insert("kind".into(), json!(kind));
    Ok(visible)
}

pub fn request_options(conn: &Connection, actor: &User, params: Value) -> Result<Value, VideoWebRouteError> {
    require_active(conn, actor)?;
    let request_id = integer(&params, "requestId", "Choose an existing request.")?;
    let (_, catalog_id) = request_row(conn, actor, request_id)?;
    visible_options(conn, actor, catalog_id, Some(request_id))
}

pub fn save_request_options(conn: &Connection, actor: &User, body: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor).map_err(|_| VideoWebRouteError::Forbidden("Only administrators can edit request profiles or destinations.".into()))?;
    let request_id = integer(&body, "requestId", "Choose an existing request.")?;
    let options_body = body.get("options").cloned().unwrap_or(Value::Null);
    let (_, catalog_id) = request_row(conn, actor, request_id)?;
    crate::engine::initialize(conn).map_err(internal)?;
    RequestOptions::new(conn)
        .map_err(map_options)?
        .save(actor, request_id, &options_body)
        .map_err(map_options)?;
    conn.execute(
        "INSERT INTO saved_request_start(request_id,manual,pending) VALUES(?,0,0) ON CONFLICT(request_id) DO UPDATE SET pending=0",
        [request_id],
    )
    .map_err(internal)?;
    let mut result = visible_options(conn, actor, catalog_id, Some(request_id))?;
    result.as_object_mut().unwrap().insert(
        "message".into(),
        json!("Request options saved. Start the request when ready; active and existing files are kept."),
    );
    Ok(result)
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|v| v.as_secs() as i64)
        .unwrap_or(0)
}

pub fn release_listing(conn: &Connection, actor: &User, params_value: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    let view = params_value.get("view").and_then(Value::as_str).unwrap_or("history");
    let event = params_value.get("event").and_then(Value::as_str).unwrap_or("all");
    if !["history", "blocks"].contains(&view)
        || (event != "all" && !crate::release_management::EVENTS.contains(&event))
    {
        return Err(VideoWebRouteError::Invalid("Choose a release view.".into()));
    }
    let requested_page = params_value.get("page").and_then(Value::as_i64).unwrap_or(1);
    let mut visible = Vec::new();
    let sql = if view == "history" {
        "SELECT h.id,h.catalog_id,h.fingerprint,h.title,h.provider,h.protocol,h.created_at,h.event,(b.fingerprint IS NOT NULL) FROM release_history h LEFT JOIN release_block b USING(fingerprint) WHERE h.created_at>=? AND (?='all' OR h.event=?) ORDER BY h.id DESC"
    } else {
        "SELECT NULL,catalog_id,fingerprint,title,provider,protocol,created_at,NULL,1 FROM release_block ORDER BY created_at DESC,fingerprint"
    };
    let mut statement = conn.prepare(sql).map_err(internal)?;
    let mut rows = if view == "history" {
        statement.query(params![now_secs() - crate::release_management::HISTORY_DAYS * 86400, event, event]).map_err(internal)?
    } else {
        statement.query([]).map_err(internal)?
    };
    while let Some(row) = rows.next().map_err(internal)? {
        let catalog_id: i64 = row.get(1).map_err(internal)?;
        if catalog_item(conn, actor, catalog_id).is_err() {
            continue;
        }
        visible.push(json!({
            "id": row.get::<_, Option<i64>>(0).map_err(internal)?,
            "fingerprint": row.get::<_, String>(2).map_err(internal)?,
            "title": row.get::<_, String>(3).map_err(internal)?,
            "provider": row.get::<_, String>(4).map_err(internal)?,
            "protocol": row.get::<_, String>(5).map_err(internal)?,
            "createdAt": row.get::<_, i64>(6).map_err(internal)?,
            "event": row.get::<_, Option<String>>(7).map_err(internal)?,
            "blocked": row.get::<_, i64>(8).map_err(internal)? != 0,
        }));
    }
    let total = visible.len() as i64;
    let pages = std::cmp::max(1, (total + 24) / 25);
    let page = requested_page.clamp(1, pages);
    let items = visible.into_iter().skip(((page - 1) * 25) as usize).take(25).collect::<Vec<_>>();
    Ok(json!({"items":items,"total":total,"pages":pages,"page":page}))
}

pub fn release_unblock(conn: &Connection, actor: &User, params_value: Value) -> Result<Value, VideoWebRouteError> {
    require_admin(conn, actor)?;
    let key = params_value.get("key").and_then(Value::as_str).unwrap_or("");
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
        return Err(VideoWebRouteError::Invalid("Choose a blocked release.".into()));
    }
    conn.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let result = (|| {
        require_admin(conn, actor)?;
        let catalog_id: Option<i64> = conn
            .query_row("SELECT catalog_id FROM release_block WHERE fingerprint=?", [key], |r| r.get(0))
            .optional()
            .map_err(internal)?;
        let Some(catalog_id) = catalog_id else {
            return Err(VideoWebRouteError::Invalid("This release block is unavailable.".into()));
        };
        if catalog_item(conn, actor, catalog_id).is_err() {
            return Err(VideoWebRouteError::Invalid("This release block is unavailable.".into()));
        }
        conn.execute("DELETE FROM release_block WHERE fingerprint=?", [key]).map_err(internal)?;
        Ok(json!({"message":"Release block removed. Profile rules and previous failures still apply."}))
    })();
    match result {
        Ok(value) => {
            conn.execute_batch("COMMIT").map_err(internal)?;
            Ok(value)
        }
        Err(error) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::User;
    use rusqlite::Connection;
    use serde_json::json;

    fn user(id: i64, admin: bool) -> User {
        User { id, username: format!("u{id}"), display_name: format!("User {id}"), is_admin: admin, can_request: true }
    }

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,can_request INTEGER,disabled INTEGER DEFAULT 0,merged_into INTEGER);
             CREATE TABLE user_privilege(user_id INTEGER,capability TEXT,PRIMARY KEY(user_id,capability));
             CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,provider TEXT,provider_id TEXT,title TEXT,metadata TEXT);
             CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,variant TEXT,edition TEXT);
             CREATE TABLE blocked_title(ref TEXT PRIMARY KEY,catalog_id INTEGER);
             CREATE TABLE user_content_policy(user_id INTEGER PRIMARY KEY,settings TEXT NOT NULL);
             CREATE TABLE title_audience(ref TEXT PRIMARY KEY,min_age INTEGER NOT NULL);
             CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
             INSERT INTO gather_user VALUES(1,'admin','Admin',1,1,0,NULL),(2,'member','Member',0,1,0,NULL),(3,'manager','Manager',0,1,0,NULL);
             INSERT INTO user_privilege VALUES(3,'requests.manage');
             INSERT INTO catalog VALUES(10,'movie','tmdb','10','Movie','{\"ref\":\"tmdb:movie:10\",\"kind\":\"movie\",\"certification\":\"PG\"}');
             INSERT INTO request VALUES(20,2,10,'standard','any');"
        ).unwrap();
        conn
    }

    #[test]
    fn video_policy_routes_require_live_admin_and_shape_messages() {
        let conn = db();
        assert_eq!(video_policy(&conn, &user(1, true), json!({})).unwrap(), json!({"replaceUpgrades":false,"hardlinkImports":false,"writeNfo":false}));
        let saved = save_video_policy(&conn, &user(1, true), json!({"replaceUpgrades":true,"hardlinkImports":false,"writeNfo":true})).unwrap();
        assert_eq!(saved["message"], "Video file policies saved. Existing files were not changed.");
        let err = video_policy(&conn, &user(2, false), json!({})).unwrap_err();
        assert_eq!(err.status(), 403);
    }

    #[test]
    fn request_option_routes_hide_advanced_choices_and_enforce_permissions() {
        let conn = db();
        let member = request_choices(&conn, &user(2, false), json!({"catalogId":10})).unwrap();
        assert_eq!(member["kind"], "movie");
        assert_eq!(member["canConfigure"], false);
        assert!(member.get("profiles").is_none());
        let own = request_options(&conn, &user(2, false), json!({"requestId":20})).unwrap();
        assert_eq!(own["options"]["advancedConfigured"], false);
        assert_eq!(request_options(&conn, &user(1, true), json!({"requestId":20})).unwrap()["canConfigure"], true);
        assert_eq!(request_options(&conn, &user(3, false), json!({"requestId":20})).unwrap()["canConfigure"], false);
        assert_eq!(request_options(&conn, &user(99, false), json!({"requestId":20})).unwrap_err().status(), 403);
    }

    #[test]
    fn save_request_options_holds_request_and_returns_visible_state() {
        let conn = db();
        let result = save_request_options(&conn, &user(1, true), json!({"requestId":20,"options":{"variant":"standard","edition":"directors"}})).unwrap();
        assert_eq!(result["message"], "Request options saved. Start the request when ready; active and existing files are kept.");
        assert_eq!(result["options"]["variant"], "standard");
        assert_eq!(conn.query_row("SELECT pending FROM saved_request_start WHERE request_id=20", [], |r| r.get::<_,i64>(0)).unwrap(), 0);
        assert_eq!(save_request_options(&conn, &user(2, false), json!({"requestId":20,"options":{}})).unwrap_err().status(), 403);
    }

    #[test]
    fn release_listing_filters_content_and_unblock_rechecks_admin() {
        let conn = db();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS release_block (
                 fingerprint TEXT PRIMARY KEY, catalog_id INTEGER NOT NULL, title TEXT NOT NULL,
                 provider TEXT NOT NULL, protocol TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS release_history (
                 id INTEGER PRIMARY KEY, catalog_id INTEGER NOT NULL, job_id INTEGER NOT NULL,
                 fingerprint TEXT NOT NULL, title TEXT NOT NULL, provider TEXT NOT NULL,
                 protocol TEXT NOT NULL, event TEXT NOT NULL, created_at INTEGER NOT NULL);",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO release_history(id,catalog_id,job_id,fingerprint,title,provider,protocol,event,created_at) VALUES(1,10,1,'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','Movie.Release','indexer','torrent','grabbed',strftime('%s','now'));
             INSERT INTO release_block(fingerprint,catalog_id,title,provider,protocol,created_at) VALUES('aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',10,'Movie.Release','indexer','torrent',strftime('%s','now'));"
        ).unwrap();
        let page = release_listing(&conn, &user(1, true), json!({"view":"history","event":"all","page":1})).unwrap();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0]["blocked"], true);
        let removed = release_unblock(&conn, &user(1, true), json!({"key":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"})).unwrap();
        assert_eq!(removed["message"], "Release block removed. Profile rules and previous failures still apply.");
        assert_eq!(release_listing(&conn, &user(2, false), json!({})).unwrap_err().status(), 403);
    }

    #[test]
    fn managed_requests_and_operation_status_match_routes() {
        let conn = db();
        conn.execute_batch(crate::request_policy::SCHEMA).unwrap();
        crate::request_policy::register(&conn, 20, false).unwrap();
        let rows = managed_copy_requests(&conn, &user(1, true), json!({"catalogId":10})).unwrap();
        assert_eq!(rows, json!({"requests":[{"id":20,"variant":"standard"}]}));
        conn.execute_batch(VIDEO_OPERATION_SCHEMA).unwrap();
        conn.execute("INSERT INTO video_operation VALUES('0123456789abcdef0123456789abcdef',1,10,'preview','complete','{\"ok\":true}',1,2)", []).unwrap();
        let status = video_operation_status(&conn, &user(1, true), json!({"identity":"0123456789abcdef0123456789abcdef"})).unwrap();
        assert_eq!(status["phase"], "preview");
        assert_eq!(video_operation_status(&conn, &user(2, false), json!({"identity":"0123456789abcdef0123456789abcdef"})).unwrap_err().status(), 403);
    }
}
