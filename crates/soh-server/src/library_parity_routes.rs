//! HTTP adapters for mass editing, audited library work and unmapped files.
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn core_error(error: soh_core::Error) -> Response {
    match error {
        soh_core::Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn mass_error(error: soh_core::mass_editor::MassEditError) -> Response {
    match error.status() {
        400 => json_error(StatusCode::BAD_REQUEST, error.message()),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/library/mass-edit/preview`.
pub async fn mass_edit_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::mass_editor::ensure(conn).map_err(|error| {
                soh_core::Error::Invalid(error.message().to_string())
            })?;
            soh_core::mass_editor::preview(conn, &actor, &body)
                .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))
        });
        match outcome {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => {
                // Prefer the precise validation message; the core maps preview
                // validation failures to Invalid.
                if message == "The requested page or operation is unavailable." {
                    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
                } else {
                    json_error(StatusCode::BAD_REQUEST, &message)
                }
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/library/mass-edit/apply`.
pub async fn mass_edit_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::mass_editor::ensure(conn).map_err(|error| {
                soh_core::Error::Invalid(error.message().to_string())
            })?;
            soh_core::mass_editor::apply(conn, &actor, &body)
                .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))
        });
        match outcome {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/library/mass-edit/journal`.
pub async fn mass_edit_journal(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let limit = query
        .get("limit")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(20);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::mass_editor::journal(&conn, limit) {
            Ok(entries) => Json(json!({"items": entries})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/library/unmapped/add-missing` — create a local title and
/// library request from an unmapped file without moving the file.
pub async fn unmapped_add_missing(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let payload = parse_body(&body);
    let Some(path) = payload.get("path").and_then(Value::as_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a file to add.");
    };
    let path = path.to_string();
    let db = state.db.clone();
    blocking(move || {
        let now = crate::app::now_unix() as f64;
        let outcome = db.write(|conn| {
            soh_core::rename_tools::add_missing_unmapped(conn, &path, actor.id, now)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(value) => Json(value).into_response(),
            Err(error) => core_error(error),
        }
    })
    .await
}

/// Map a validation message to a 400 (kept for future route helpers).
#[allow(dead_code)]
fn bad_request(message: &str) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

#[allow(dead_code)]
fn mapped_mass_error(error: soh_core::mass_editor::MassEditError) -> Response {
    mass_error(error)
}
