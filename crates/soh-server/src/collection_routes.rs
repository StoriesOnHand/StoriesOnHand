//! Collection discovery, preview, expansion, deletion, and monitoring routes.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::catalog::Catalog;
use soh_core::collections::{Collections, CollectionsError, expand_request};
use soh_core::content_policy::ContentPolicies;
use soh_core::library::{Library, LibraryError, Principal};

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn collection_response(error: CollectionsError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(
        status,
        if status == StatusCode::INTERNAL_SERVER_ERROR {
            GENERIC
        } else {
            error.message()
        },
    )
}

fn library_response(error: LibraryError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(
        status,
        if status.is_server_error() {
            GENERIC
        } else {
            error.message()
        },
    )
}

fn actor(user: &soh_core::auth::User) -> Result<Principal, Response> {
    Principal::new(user.id, user.can_request, user.is_admin).map_err(library_response)
}

fn catalog_item(conn: &rusqlite::Connection, identity: i64) -> Result<Value, Response> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            [identity],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let raw =
        raw.ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Search for this title again."))?;
    serde_json::from_str(&raw).map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

async fn service(state: &AppState) -> Collections {
    let connections = state.connections.lock().await;
    let key = |name: &str| {
        connections
            .current(name)
            .ok()
            .and_then(|settings| {
                settings
                    .get("api_key")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default()
    };
    Collections::new(Catalog::new(key("tmdb")).with_cache(state.db.clone()), key("hardcover"))
}

fn visible_members(
    conn: &rusqlite::Connection,
    user_id: i64,
    plan: &Value,
) -> Result<Vec<Value>, Response> {
    let policies = ContentPolicies::new(conn)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policy = policies
        .get(user_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let members = plan
        .get("members")
        .and_then(Value::as_array)
        .ok_or_else(|| json_error(StatusCode::SERVICE_UNAVAILABLE, GENERIC))?;
    Ok(members
        .iter()
        .filter(|item| policies.permits(&policy, item).unwrap_or(false))
        .cloned()
        .collect())
}

fn remember(conn: &rusqlite::Connection, members: &[Value]) -> Result<Vec<Value>, Response> {
    let library = Library::new(conn);
    members
        .iter()
        .map(|member| {
            let kind = member
                .get("kind")
                .and_then(Value::as_str)
                .ok_or_else(|| json_error(StatusCode::SERVICE_UNAVAILABLE, GENERIC))?;
            let provider = member
                .get("provider")
                .and_then(Value::as_str)
                .ok_or_else(|| json_error(StatusCode::SERVICE_UNAVAILABLE, GENERIC))?;
            let provider_id = member
                .get("providerId")
                .and_then(Value::as_str)
                .ok_or_else(|| json_error(StatusCode::SERVICE_UNAVAILABLE, GENERIC))?;
            let title = member
                .get("title")
                .and_then(Value::as_str)
                .ok_or_else(|| json_error(StatusCode::SERVICE_UNAVAILABLE, GENERIC))?;
            let id = library
                .catalog(kind, provider, provider_id, title, Some(member), true)
                .map_err(library_response)?;
            let mut item = member.as_object().cloned().unwrap_or_default();
            item.insert("catalogId".into(), json!(id));
            Ok(Value::Object(item))
        })
        .collect()
}

/// `GET /api/catalog/{identity}/collections`.
pub async fn options(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = principal(&state, &ctx).await {
        return response;
    }
    let collections = service(&state).await;
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let item = catalog_item(&conn, identity)?;
        collections
            .options(&item)
            .map(|items| Json(json!({"items": items})).into_response())
            .map_err(collection_response)
    })
    .await
    {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/catalog/{identity}/collections/preview`.
pub async fn preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let reference = query.get("ref").cloned().unwrap_or_default();
    let collections = service(&state).await;
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Response, Response> {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let item = catalog_item(&conn, identity)?;
        let plan = collections.resolve(&item, &reference, "en").map_err(collection_response)?;
        let all = plan.get("members").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        let visible = visible_members(&conn, user.id, &plan)?;
        let items = remember(&conn, &visible)?;
        let field = |name: &str, fallback: Value| plan.get(name).cloned().unwrap_or(fallback);
        Ok(Json(json!({
            "ref": field("ref", Value::Null), "title": field("title", Value::Null),
            "type": field("type", Value::Null), "complete": field("complete", json!(false)),
            "expectedCount": field("expectedCount", Value::Null), "reason": field("reason", json!("")),
            "missingPositions": field("missingPositions", json!([])),
            "conflictingPositions": field("conflictingPositions", json!([])),
            "bibliographySource": field("bibliographySource", Value::Null),
            "confirmationSource": field("confirmationSource", Value::Null),
            "reconciliation": field("reconciliation", json!({})), "diagnostics": field("diagnostics", json!([])),
            "sourceEvidence": field("sourceEvidence", Value::Null), "unresolvedVolumes": field("unresolvedVolumes", json!([])),
            "description": field("description", json!("")), "items": items,
            "restricted": visible.len() != all, "knownCount": all
        })).into_response())
    }).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/catalog/{identity}/collections/request`.
pub async fn request(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let actor = match actor(&user) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(reference) = body.get("ref").and_then(Value::as_str).map(str::to_owned) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a collection.");
    };
    let known_only = match body.get("knownOnly") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Confirm the collection scope."),
    };
    let subset = body.get("catalogIds").is_some();
    let selection = if subset {
        let Some(values) = body.get("catalogIds").and_then(Value::as_array) else {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose the individual titles to request.",
            );
        };
        let ids: Vec<i64> = values.iter().filter_map(Value::as_i64).collect();
        if ids.len() != values.len()
            || ids.is_empty()
            || ids.len() > 1000
            || ids.iter().any(|id| *id <= 0)
            || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
        {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose the individual titles to request.",
            );
        }
        Some(ids)
    } else {
        None
    };
    let collections = service(&state).await;
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Response, Response> {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let item = catalog_item(&conn, identity)?;
        let mut plan = collections.resolve(&item, &reference, "en").map_err(collection_response)?;
        let all = plan.get("members").and_then(Value::as_array).map(Vec::len).unwrap_or(0);
        let visible = visible_members(&conn, user.id, &plan)?;
        if !subset && visible.len() != all {
            return Err(json_error(StatusCode::FORBIDDEN, "Content is unavailable for this account"));
        }
        plan["members"] = json!(visible);
        let expanded = expand_request(&conn, &actor, identity, &plan, known_only, selection.as_deref()).map_err(collection_response)?;
        let count = if subset { expanded.catalog_ids.len() } else { expanded.request_ids.len() };
        Ok((StatusCode::CREATED, Json(json!({
            "id": expanded.group_id, "requests": count,
            "completeCatalog": plan.get("complete").and_then(Value::as_bool).unwrap_or(false) && !subset,
            "message": format!("{count} {} requested.", if count == 1 { "title" } else { "titles" })
        }))).into_response())
    }).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `DELETE /api/collection-requests/{identity}`.
pub async fn delete_request(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let actor = match actor(&user) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Response, Response> {
        let conn = db.lock_writer().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        if !Library::new(&conn).delete_group(&actor, identity).map_err(library_response)? {
            return Err(json_error(StatusCode::NOT_FOUND, "Collection request not found."));
        }
        Ok(Json(json!({"ok":true,"message":"Collection removed. Existing individual requests, files and client downloads were kept."})).into_response())
    }).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/admin/collections/auto-add` — whether monitored collections add
/// newly discovered members as requests automatically (off by default).
pub async fn auto_add_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        soh_core::collection_auto_add::settings(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
    })
    .await
    {
        Ok(Ok(settings)) => Json(settings).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/collections/auto-add` — enable/disable automatic requests
/// for newly discovered members of monitored collections.
pub async fn save_auto_add_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            soh_core::collection_auto_add::save_settings(conn, &body)
                .map_err(soh_core::Error::Invalid)
        })
        .map_err(|error| match error {
            soh_core::Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
            _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        })
    })
    .await
    {
        Ok(Ok(settings)) => Json(json!({
            "ok": true,
            "enabled": settings["enabled"],
            "message": if settings["enabled"].as_bool() == Some(true) {
                "New members of monitored collections will be requested automatically."
            } else {
                "Automatic collection requests are off."
            }
        }))
        .into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/collection-requests/{identity}/monitor`.
pub async fn monitor(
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
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose whether to monitor this collection.",
        );
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Response, Response> {
        let conn = db.lock_writer().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let owner: Option<i64> = conn.query_row("SELECT owner_id FROM collection_request WHERE id=?", [identity], |row| row.get(0)).optional().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        if owner.is_none() || (owner != Some(user.id) && !user.is_admin) {
            return Err(json_error(StatusCode::FORBIDDEN, GENERIC));
        }
        let changed = conn.execute("UPDATE reading_collection_monitor SET enabled=?,next_check=0 WHERE group_id=?", rusqlite::params![enabled as i64, identity]).map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        if changed == 0 {
            return Err(json_error(StatusCode::BAD_REQUEST, "This is not a monitored reading collection."));
        }
        Ok(Json(json!({"ok":true,"message":if enabled {"Collection monitoring enabled."} else {"Collection monitoring paused. Existing requests are kept."}})).into_response())
    }).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
