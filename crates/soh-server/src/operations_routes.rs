//! Wanted queue, recycle-bin, and inventory routes backed by ported core services.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::error::Error;
use soh_core::operations::Operations;
use soh_core::recycle_bin::{RecycleBin, RecycleBinError};

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn operation_error(message: String) -> Response {
    let status = if message == "This permission is required." {
        StatusCode::FORBIDDEN
    } else {
        StatusCode::BAD_REQUEST
    };
    json_error(status, &message)
}

fn recycle_error(error: RecycleBinError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, error.message())
    }
}

fn recycle_bin<'a>(
    conn: &'a rusqlite::Connection,
    config: &soh_core::Config,
) -> Result<RecycleBin<'a>, RecycleBinError> {
    let setup = soh_core::library_setup::LibrarySetup::new(config.clone());
    let root = setup.root();
    if !root.is_dir() {
        return Err(RecycleBinError::Invalid(
            "Configure an available library root first.".into(),
        ));
    }
    RecycleBin::new(conn, root, setup.approved())
}

/// `GET /api/wanted/missing`.
pub async fn wanted_missing(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    wanted_page(state, ctx, query, false).await
}

/// `GET /api/wanted/cutoff` (the cutoff-unmet queue).
pub async fn wanted_cutoff(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    wanted_page(state, ctx, query, true).await
}

async fn wanted_page(
    state: Arc<AppState>,
    ctx: SessionCtx,
    query: HashMap<String, String>,
    cutoff: bool,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let page = query.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
    let size = query
        .get("per_page")
        .and_then(|v| v.parse().ok())
        .unwrap_or(50);
    let kind = query.get("kind").filter(|v| !v.is_empty()).cloned();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let result = if cutoff {
            Operations::new(&conn).cutoff(&user, page, size, kind.as_deref())
        } else {
            Operations::new(&conn).missing(&user, page, size, kind.as_deref())
        };
        match result {
            Ok(value) => Json(value).into_response(),
            Err(message) => operation_error(message),
        }
    })
    .await
}

/// `POST /api/wanted/search` for missing searches and upgrade checks.
pub async fn wanted_search(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(object) = body.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose what to search.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "jobIds" | "all" | "kind" | "upgrades"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose what to search.");
    }
    let ids = match object.get("jobIds") {
        None => None,
        Some(Value::Array(values))
            if values.len() <= 500 && values.iter().all(|v| v.as_i64().is_some()) =>
        {
            Some(values.iter().filter_map(Value::as_i64).collect::<Vec<_>>())
        }
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose up to 500 items."),
    };
    let upgrades = object.get("upgrades") == Some(&Value::Bool(true));
    if !upgrades && ids.is_none() && object.get("all") != Some(&Value::Bool(true)) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose items or confirm searching all missing items.",
        );
    }
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .map(str::to_string);
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let operations = Operations::new(conn);
            if upgrades {
                operations.search_upgrades(&user, ids.as_deref().unwrap_or(&[]))
            } else {
                if !soh_core::engine::downloads_enabled(conn).map_err(Error::Invalid)? {
                    return Err(Error::Invalid("Downloads are paused. Resume them in Connections first.".into()));
                }
                operations.search_missing(&user, ids.as_deref(), kind.as_deref())
            }.map_err(Error::Invalid)
        });
        match result {
            Ok(count) => Json(if upgrades {
                json!({"ok":true,"count":count,"message":format!("Upgrade check scheduled for {count} item(s). Existing files are kept until a better copy is verified.")})
            } else {
                json!({"ok":true,"count":count,"message":format!("{count} missing item(s) queued for a new search.")})
            }).into_response(),
            Err(Error::Invalid(message)) => operation_error(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

/// `POST /api/admin/jobs/{identity}/{operation}` for retry/cancel/remove.
pub async fn job_operation(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, operation)): Path<(i64, String)>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    if !matches!(operation.as_str(), "retry" | "cancel" | "remove") {
        return json_error(StatusCode::BAD_REQUEST, "Choose retry, cancel or remove.");
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let operations = Operations::new(conn);
            match operation.as_str() {
                "retry" => operations.retry(&user, identity),
                "cancel" => operations.cancel(&user, identity),
                _ => operations.remove(&user, identity),
            }
            .map_err(Error::Invalid)
        });
        match result {
            Ok(true) => Json(json!({"ok":true,"message":match operation.as_str() {
                "retry" => "Retry queued.", "cancel" => "Job canceled.", _ => "Job removed."
            }}))
            .into_response(),
            Ok(false) => json_error(StatusCode::NOT_FOUND, "Choose an active request job."),
            Err(Error::Invalid(message)) => operation_error(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/library/inventory`.
pub async fn inventory_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::inventory::Inventory::new(&conn)
            .and_then(|inventory| inventory.summary(false))
        {
            Ok(value) => Json(value).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/library/recycle-bin`.
pub async fn recycle_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let offset = match query.get("offset").map(|v| v.parse::<usize>()) {
        Some(Err(_)) => {
            return json_error(StatusCode::BAD_REQUEST, "Choose a valid recycle-bin page.");
        }
        Some(Ok(value)) => value,
        None => 0,
    };
    let db = state.db.clone();
    let config = (*state.config).clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match recycle_bin(&conn, &config).and_then(|bin| bin.list(&user, offset)) {
            Ok(value) => Json(value).into_response(),
            Err(error) => recycle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/library/recycle-bin/policy`.
pub async fn recycle_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let config = (*state.config).clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        match recycle_bin(&conn, &config).and_then(|bin| bin.set_policy(&user, &body)) {
            Ok(policy) => Json(json!({
                "retentionDays": policy.retention_days,
                "sizeLimitBytes": policy.size_limit_bytes,
                "message": "Retention saved. It also applies to files already in the recycle bin; expired files are removed by background cleanup."
            })).into_response(),
            Err(error) => recycle_error(error),
        }
    }).await
}

/// Direct restore/purge using the core's verified filesystem operations.
pub async fn recycle_operation(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, operation)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    if !matches!(operation.as_str(), "restore" | "purge") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose restore or permanent deletion.",
        );
    }
    let body = parse_body(&body);
    let Some(confirmation) = body
        .get("confirmation")
        .and_then(Value::as_str)
        .filter(|v| v.len() <= 500)
        .map(str::to_string)
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm the exact title before changing retained files.",
        );
    };
    if body.as_object().is_none_or(|object| object.len() != 1) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm the exact title before changing retained files.",
        );
    }
    let db = state.db.clone();
    let config = (*state.config).clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let result = recycle_bin(&conn, &config).and_then(|bin| {
            if operation == "restore" {
                bin.restore(&user, &identity, &confirmation)
                    .and_then(|value| {
                        serde_json::to_value(value)
                            .map_err(|e| RecycleBinError::Internal(e.to_string()))
                    })
            } else {
                bin.purge(
                    &user,
                    &identity,
                    &confirmation,
                    10_000,
                    false,
                    soh_core::auth::now_secs(),
                )
                .and_then(|value| {
                    serde_json::to_value(value)
                        .map_err(|e| RecycleBinError::Internal(e.to_string()))
                })
            }
        });
        match result {
            Ok(value) => Json(value).into_response(),
            Err(error) => recycle_error(error),
        }
    })
    .await
}
