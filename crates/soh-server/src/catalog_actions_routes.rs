//! Administrative catalog action HTTP adapters.
//!
//! Filesystem-changing handlers only call core operations with verified files and
//! the real recycle-bin executor. Routes whose core still requires unavailable
//! provider or media-execution callbacks return 501 rather than reporting fake
//! per-file success.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const CALLBACK_UNAVAILABLE: &str =
    "This action needs a filesystem or provider executor that is not available in the Rust server.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn typed_error(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, message)
    }
}

fn catalog_item(conn: &rusqlite::Connection, identity: i64) -> Result<Option<Value>, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            [identity],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    raw.map(|value| serde_json::from_str(&value).map_err(|error| error.to_string()))
        .transpose()
}

fn roots(state: &AppState) -> Result<(PathBuf, Vec<PathBuf>), Response> {
    let root = state
        .config
        .raw
        .pointer("/engine/library_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                "Configure the video library root first.",
            )
        })?;
    let approved = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    Ok((root, approved))
}

fn imported_library_paths(
    conn: &rusqlite::Connection,
    catalog_id: i64,
) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare("SELECT imported FROM acquisition_job WHERE catalog_id=? AND detached=0 AND imported IS NOT NULL")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([catalog_id], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    let mut paths = BTreeSet::new();
    for raw in rows {
        let value: Value = serde_json::from_str(&raw.map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        if value.get("root").and_then(Value::as_str) != Some("library")
            || value.get("existing").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        for path in value
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(path) = path.as_str() {
                paths.insert(path.to_string());
            }
        }
    }
    Ok(paths.into_iter().collect())
}

/// `GET /api/admin/catalog/{identity}/audience/nfo`.
pub async fn audience_nfo(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Title not found."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if !soh_core::content_policy::VIDEO.contains(&kind)
            || item.get("provider").and_then(Value::as_str) != Some("tmdb")
        {
            return json_error(StatusCode::BAD_REQUEST, "Only a verified movie or show rating can be exported.");
        }
        let Some(certification) = soh_core::content_policy::video_certification(&item) else {
            return json_error(StatusCode::BAD_REQUEST, "Refresh this title to get a verified US certificate before exporting.");
        };
        let tmdb = item.get("providerId").and_then(Value::as_str).unwrap_or("");
        if item.get("usRatingChecked").and_then(Value::as_bool) != Some(true)
            || tmdb.is_empty()
            || tmdb.len() > 13
            || tmdb.starts_with('0')
            || !tmdb.bytes().all(|byte| byte.is_ascii_digit())
        {
            return json_error(StatusCode::BAD_REQUEST, "Refresh this title to get a verified US certificate before exporting.");
        }
        fn xml(value: &str) -> String {
            value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
                .replace('"', "&quot;").replace('\'', "&apos;")
                .chars().filter(|character| !character.is_control() || matches!(character, '\t' | '\n' | '\r')).collect()
        }
        let node = if kind == "movie" { "movie" } else { "tvshow" };
        let title = xml(item.get("title").and_then(Value::as_str).unwrap_or(""));
        let body = format!("<?xml version='1.0' encoding='utf-8'?>\n<{node}><title>{title}</title><tmdbid>{tmdb}</tmdbid><mpaa>{certification}</mpaa></{node}>");
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/xml")
            .header(header::CONTENT_DISPOSITION, "attachment; filename=\"audience-preview.nfo\"")
            .body(Body::from(body))
            .unwrap()
    }).await
}

/// `POST /api/admin/catalog/{identity}/removal-preview`.
pub async fn removal_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let (root, approved) = match roots(&state) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "This title is no longer in the catalog.",
                );
            }
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let recycle = match soh_core::recycle_bin::RecycleBin::new(&conn, &root, approved) {
            Ok(recycle) => recycle,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let retention = match recycle.policy() {
            Ok(policy) => policy.retention_days,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let paths = match imported_library_paths(&conn, identity) {
            Ok(paths) => paths,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let mut files = Vec::new();
        for relative in paths {
            let relative_path = match soh_core::recycle_bin::relative_path(&relative) {
                Ok(path) => path,
                Err(error) => return typed_error(error.status(), error.message()),
            };
            let fingerprint = match soh_core::recycle_bin::fingerprint(&root.join(relative_path)) {
                Ok(value) => value,
                Err(error) => return typed_error(error.status(), error.message()),
            };
            files.push(soh_core::library_ops_web::RemovalFile {
                path: relative,
                fingerprint,
            });
        }
        match soh_core::library_ops_web::preview_removal(
            &conn,
            &actor,
            identity,
            reference,
            title,
            files,
            retention,
            soh_core::auth::now_secs(),
        ) {
            Ok(value) => Json(serde_json::to_value(value).unwrap_or(Value::Null)).into_response(),
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

/// `POST /api/admin/catalog/{identity}/remove-library`.
pub async fn remove_library(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let plan_id = body
        .get("planId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let confirmation = body
        .get("confirmation")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (Some(plan_id), Some(confirmation)) = (plan_id, confirmation) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm a current removal preview and its exact title.",
        );
    };
    let (root, approved) = match roots(&state) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "This title is no longer in the catalog.",
                );
            }
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let recycle = match soh_core::recycle_bin::RecycleBin::new(&conn, &root, approved) {
            Ok(recycle) => recycle,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let now = soh_core::auth::now_secs();
        match soh_core::library_ops_web::execute_removal(
            &conn,
            &actor,
            identity,
            reference,
            title,
            &plan_id,
            &confirmation,
            now,
            |files, _days| {
                let inputs = files
                    .iter()
                    .map(|file| soh_core::recycle_bin::RecycleInput {
                        path: file.path.clone(),
                    })
                    .collect::<Vec<_>>();
                recycle
                    .recycle(&actor, identity, title, &inputs, now)
                    .map(Some)
                    .map_err(|error| match error.status() {
                        403 => soh_core::library_ops_web::LibraryOpsError::Forbidden(
                            error.message().into(),
                        ),
                        400 => soh_core::library_ops_web::LibraryOpsError::Invalid(
                            error.message().into(),
                        ),
                        409 => soh_core::library_ops_web::LibraryOpsError::Conflict(
                            error.message().into(),
                        ),
                        _ => soh_core::library_ops_web::LibraryOpsError::Internal(
                            error.message().into(),
                        ),
                    })
            },
        ) {
            Ok(value) => Json(serde_json::to_value(value).unwrap_or(Value::Null)).into_response(),
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

async fn unavailable(state: Arc<AppState>, ctx: SessionCtx) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    json_error(StatusCode::NOT_IMPLEMENTED, CALLBACK_UNAVAILABLE)
}

pub async fn unavailable_catalog_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_): Path<i64>,
) -> Response {
    unavailable(state, ctx).await
}
pub async fn unavailable_catalog_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_): Path<i64>,
    _body: Bytes,
) -> Response {
    unavailable(state, ctx).await
}
pub async fn unavailable_sync_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_): Path<(i64, String)>,
) -> Response {
    unavailable(state, ctx).await
}
pub async fn unavailable_sync_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_): Path<(i64, String)>,
    _body: Bytes,
) -> Response {
    unavailable(state, ctx).await
}

/// `POST /api/admin/catalog/{identity}/request-for`.
pub async fn request_for(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(member_id) = body
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("memberId"))
        .and_then(Value::as_i64)
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose one member.");
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Search for this title again."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if item.get("provider").and_then(Value::as_str) == Some("free-source") {
            return json_error(StatusCode::BAD_REQUEST, "The member must confirm the publisher terms for this edition.");
        }
        let recipient: Option<(bool, bool)> = conn.query_row(
            "SELECT can_request,is_admin FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
            [member_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().unwrap_or(None);
        let Some((can_request, is_admin)) = recipient else { return json_error(StatusCode::BAD_REQUEST, "Choose one member.") };
        let principal = match soh_core::library::Principal::new(member_id, can_request, is_admin) {
            Ok(value) => value,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        match soh_core::library::Library::new(&conn).request(&principal, identity, "standard", "any", None, None) {
            Ok(request_id) => {
                let status = soh_core::request_policy::state(&conn, request_id).unwrap_or_else(|_| "pending".into());
                (StatusCode::CREATED, Json(json!({"id":request_id,"status":status,"message":if status == "approved" { "Request saved for this member." } else { "Request is pending." }}))).into_response()
            }
            Err(error) => typed_error(error.status(), error.message()),
        }
    }).await
}
