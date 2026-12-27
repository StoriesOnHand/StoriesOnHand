//! Watchlist, issue and administrator blocklist HTTP routes.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use soh_core::community::{CommError, Community, ISSUE_TYPES};
use soh_core::content_policy::ContentPolicies;
use soh_core::error::Error;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn comm_response(error: CommError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let message = if status == StatusCode::INTERNAL_SERVER_ERROR {
        GENERIC
    } else {
        error.message()
    };
    json_error(status, message)
}

fn encode_comm(error: CommError) -> Error {
    Error::Invalid(format!("__COMM:{}:{}", error.status(), error.message()))
}

fn write_response(error: Error) -> Response {
    match error {
        Error::Invalid(message) if message.starts_with("__COMM:") => {
            let rest = &message[7..];
            let (status, message) = rest.split_once(':').unwrap_or(("500", GENERIC));
            let status = StatusCode::from_u16(status.parse().unwrap_or(500))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            if status == StatusCode::INTERNAL_SERVER_ERROR {
                json_error(status, GENERIC)
            } else {
                json_error(status, message)
            }
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

async fn wait(work: impl FnOnce() -> Result<Response, Response> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn valid_page(
    query: &HashMap<String, String>,
    maximum: i64,
    message: &str,
) -> Result<i64, Response> {
    let page = query
        .get("page")
        .map(String::as_str)
        .unwrap_or("1")
        .parse::<i64>();
    match page {
        Ok(page) if (1..=maximum).contains(&page) => Ok(page),
        _ => Err(json_error(StatusCode::BAD_REQUEST, message)),
    }
}

fn parse_catalog_metadata(text: &str, catalog_id: i64) -> Result<Value, Response> {
    let mut item: Value = serde_json::from_str(text)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    if let Some(map) = item.as_object_mut() {
        map.insert("catalogId".into(), json!(catalog_id));
    }
    Ok(item)
}

fn visible_item(
    conn: &rusqlite::Connection,
    user_id: i64,
    catalog_id: i64,
) -> Result<Value, Response> {
    let metadata: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            params![catalog_id],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let Some(metadata) = metadata else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose an existing title.",
        ));
    };
    let item = parse_catalog_metadata(&metadata, catalog_id)?;
    let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
    let blocked = Community::new(conn).blocks().map_err(comm_response)?;
    let policies = ContentPolicies::new(conn)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policy = policies
        .get(user_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    if blocked.contains(reference) || !policies.permits(&policy, &item).unwrap_or(false) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "This title is not available to this account.",
        ));
    }
    Ok(item)
}

/// `GET /api/watchlist`.
pub async fn watchlist(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let page = match valid_page(&query, 1000, "Choose a valid watchlist page.") {
        Ok(page) => page,
        Err(response) => return response,
    };
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    wait(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let policies = ContentPolicies::new(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let policy = policies
            .get(user.id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let blocked = Community::new(&conn).blocks().map_err(comm_response)?;
        let mut stmt = conn
            .prepare(
                "SELECT c.id,c.metadata FROM watchlist w JOIN catalog c ON c.id=w.catalog_id \
                 WHERE w.user_id=? ORDER BY w.created_at DESC LIMIT 49 OFFSET ?",
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = stmt
            .query_map(params![user.id, (page - 1) * 48], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut candidates = Vec::new();
        for row in rows {
            candidates
                .push(row.map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?);
        }
        let has_more = candidates.len() > 48;
        let mut items = Vec::new();
        for (catalog_id, metadata) in candidates.into_iter().take(48) {
            let item = parse_catalog_metadata(&metadata, catalog_id)?;
            let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
            if !blocked.contains(reference) && policies.permits(&policy, &item).unwrap_or(false) {
                items.push(item);
            }
        }
        soh_core::search::annotate_with_config(&conn, &mut items, &config);
        Ok(Json(json!({"items": items, "hasMore": has_more, "page": page})).into_response())
    })
    .await
}

/// `POST /api/catalog/{identity}/watchlist`.
pub async fn update_watchlist(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose save or remove.");
    };
    let db = state.db.clone();
    wait(move || {
        {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            visible_item(&conn, user.id, identity)?;
        }
        db.write(|conn| Community::new(conn).watch(user.id, identity, enabled).map_err(encode_comm))
            .map_err(write_response)?;
        Ok(Json(json!({
            "ok": true,
            "message": if enabled { "Saved to your watchlist." } else { "Removed from your watchlist." }
        }))
        .into_response())
    })
    .await
}

/// `GET /api/admin/blocklist`.
pub async fn blocklist(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    wait(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut stmt = conn
            .prepare(
                "SELECT c.id,c.title,c.kind,b.created_at FROM blocked_title b \
                 JOIN catalog c ON c.id=b.catalog_id ORDER BY b.created_at DESC LIMIT 1000",
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(json!({
                    "id": row.get::<_, i64>(0)?,
                    "title": row.get::<_, String>(1)?,
                    "kind": row.get::<_, String>(2)?,
                    "created_at": row.get::<_, String>(3)?,
                }))
            })
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        Ok(Json(json!({"items": rows})).into_response())
    })
    .await
}

/// `POST /api/admin/catalog/{identity}/block`.
pub async fn update_block(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose block or unblock.");
    };
    let db = state.db.clone();
    wait(move || {
        let outcome = db.write(|conn| {
            let metadata: Option<String> = conn
                .query_row(
                    "SELECT metadata FROM catalog WHERE id=?",
                    params![identity],
                    |row| row.get(0),
                )
                .optional()?;
            let Some(metadata) = metadata else {
                return Err(Error::Invalid("__COMM:400:Choose a catalog title.".into()));
            };
            let item: Value = serde_json::from_str(&metadata)?;
            let reference = item
                .get("ref")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Invalid("__COMM:400:Choose a catalog title.".into()))?;
            if enabled {
                conn.execute(
                    "INSERT INTO blocked_title VALUES(?,?,?) ON CONFLICT DO NOTHING",
                    params![reference, identity, soh_core::community::stamp()],
                )?;
            } else {
                conn.execute("DELETE FROM blocked_title WHERE ref=?", params![reference])?;
            }
            soh_core::admin::audit(
                conn,
                admin.id,
                if enabled {
                    "title-blocked"
                } else {
                    "title-unblocked"
                },
                json!({"catalogId": identity}),
            )?;
            Ok(())
        });
        outcome.map_err(write_response)?;
        Ok(Json(json!({
            "ok": true,
            "message": if enabled {
                "Title hidden and new acquisition blocked. Existing files are kept."
            } else {
                "Title unblocked. Existing requests can be retried."
            }
        }))
        .into_response())
    })
    .await
}

/// `GET /api/issues`.
pub async fn issues(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let page = match valid_page(&query, 1000, "Choose a valid issue filter.") {
        Ok(page) => page,
        Err(response) => return response,
    };
    let issue_state = query
        .get("state")
        .map(String::as_str)
        .unwrap_or("open")
        .to_string();
    if !matches!(issue_state.as_str(), "open" | "resolved" | "all") {
        return json_error(StatusCode::BAD_REQUEST, "Choose a valid issue filter.");
    }
    let db = state.db.clone();
    wait(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let caps = soh_core::auth::capabilities(&conn, &user)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let can_view = caps.get("issues.view").and_then(Value::as_bool).unwrap_or(false);
        let policies = ContentPolicies::new(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let policy = policies
            .get(user.id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut stmt = conn
            .prepare(
                "SELECT i.id,i.catalog_id,i.owner_id,i.type,i.state,i.body,i.created_at,i.updated_at,\
                 c.title,c.kind,c.metadata,u.display_name FROM media_issue i JOIN catalog c ON c.id=i.catalog_id \
                 LEFT JOIN gather_user u ON u.id=i.owner_id WHERE (? OR i.owner_id=?) \
                 AND (?='all' OR i.state=?) ORDER BY i.updated_at DESC LIMIT 41 OFFSET ?",
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = stmt
            .query_map(
                params![can_view, user.id, issue_state, issue_state, (page - 1) * 40],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?, row.get::<_, String>(4)?, row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?, row.get::<_, String>(7)?, row.get::<_, String>(8)?,
                        row.get::<_, String>(9)?, row.get::<_, String>(10)?, row.get::<_, Option<String>>(11)?,
                    ))
                },
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut raw = Vec::new();
        for row in rows {
            raw.push(row.map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?);
        }
        let has_more = raw.len() > 40;
        let mut items = Vec::new();
        for (id, catalog_id, owner_id, kind, state_value, body, created_at, updated_at, title, catalog_kind, metadata, owner) in
            raw.into_iter().take(40)
        {
            let item: Value = serde_json::from_str(&metadata)
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            if !policies.permits(&policy, &item).unwrap_or(false) {
                continue;
            }
            let mut value = json!({
                "id": id, "catalog_id": catalog_id, "title": title, "kind": catalog_kind,
                "type": kind, "state": state_value, "body": body,
                "created_at": created_at, "updated_at": updated_at,
            });
            if user.is_admin {
                value["owner"] = owner.map(Value::String).unwrap_or(Value::Null);
                value["owner_id"] = json!(owner_id);
            }
            items.push(value);
        }
        Ok(Json(json!({
            "items": items,
            "page": page,
            "hasMore": has_more,
            "types": ISSUE_TYPES,
        }))
        .into_response())
    })
    .await
}

/// `POST /api/issues`.
pub async fn create_issue(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(catalog_id) = body.get("catalogId").and_then(Value::as_i64) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a title to report.");
    };
    let kind = body
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let description = body.get("body").cloned().unwrap_or(Value::Null);
    let db = state.db.clone();
    wait(move || {
        {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            visible_item(&conn, user.id, catalog_id)?;
        }
        let identity = db
            .write(|conn| Community::new(conn).create(&user, catalog_id, &kind, &description).map_err(encode_comm))
            .map_err(write_response)?;
        Ok((
            StatusCode::CREATED,
            Json(json!({"id": identity, "message": "Issue reported. You can follow replies under Issues."})),
        )
            .into_response())
    })
    .await
}

/// `GET /api/issues/{identity}`.
pub async fn issue_detail(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    wait(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut issue = Community::new(&conn)
            .issue(&user, identity)
            .map_err(comm_response)?;
        let catalog_id = issue.get("catalog_id").and_then(Value::as_i64).unwrap_or(0);
        let item = visible_item(&conn, user.id, catalog_id)?;
        let caps = soh_core::auth::capabilities(&conn, &user)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let can_reply = issue.get("owner_id").and_then(Value::as_i64) == Some(user.id)
            || caps
                .get("issues.reply")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let can_resolve = caps
            .get("issues.resolve")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut stmt = conn
            .prepare(
                "SELECT c.body,c.created_at,c.author_id,u.display_name FROM issue_comment c \
                 LEFT JOIN gather_user u ON u.id=c.author_id WHERE issue_id=? ORDER BY c.id",
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = stmt
            .query_map(params![identity], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut comments = Vec::new();
        for row in rows {
            let (body, created_at, author_id, author) =
                row.map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let mut comment = Map::new();
            comment.insert("body".into(), Value::String(body));
            comment.insert("created_at".into(), Value::String(created_at));
            comment.insert("byYou".into(), Value::Bool(author_id == user.id));
            if user.is_admin {
                comment.insert(
                    "author".into(),
                    author.map(Value::String).unwrap_or(Value::Null),
                );
            }
            comments.push(Value::Object(comment));
        }
        if !user.is_admin {
            issue.as_object_mut().map(|map| map.remove("owner_id"));
        }
        Ok(Json(json!({
            "issue": issue,
            "title": item.get("title").cloned().unwrap_or(Value::Null),
            "comments": comments,
            "canReply": can_reply,
            "canResolve": can_resolve,
        }))
        .into_response())
    })
    .await
}

/// `POST /api/issues/{identity}/comments`.
pub async fn add_comment(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body)
        .get("body")
        .cloned()
        .unwrap_or(Value::Null);
    let db = state.db.clone();
    wait(move || {
        {
            let conn = db
                .read()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let issue = Community::new(&conn)
                .issue(&user, identity)
                .map_err(comm_response)?;
            let catalog_id = issue.get("catalog_id").and_then(Value::as_i64).unwrap_or(0);
            visible_item(&conn, user.id, catalog_id)?;
        }
        db.write(|conn| {
            Community::new(conn)
                .comment(&user, identity, &body)
                .map_err(encode_comm)
        })
        .map_err(write_response)?;
        Ok(Json(json!({"ok": true, "message": "Reply added."})).into_response())
    })
    .await
}

/// `POST /api/issues/{identity}/state`.
pub async fn update_issue_state(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let issue_state = parse_body(&body)
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let db = state.db.clone();
    wait(move || {
        {
            let conn = db
                .read()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let issue = Community::new(&conn)
                .issue(&user, identity)
                .map_err(comm_response)?;
            let catalog_id = issue.get("catalog_id").and_then(Value::as_i64).unwrap_or(0);
            visible_item(&conn, user.id, catalog_id)?;
        }
        db.write(|conn| {
            Community::new(conn)
                .state(&user, identity, &issue_state)
                .map_err(encode_comm)
        })
        .map_err(write_response)?;
        Ok(Json(json!({"ok": true, "message": "Issue updated."})).into_response())
    })
    .await
}
