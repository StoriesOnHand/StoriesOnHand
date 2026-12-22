//! Metadata profile CRUD routes. Profiles gate which titles may be added.
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn profile_error(message: String) -> Response {
    if message == "Metadata profile not found." {
        json_error(StatusCode::NOT_FOUND, &message)
    } else {
        json_error(StatusCode::BAD_REQUEST, &message)
    }
}

async fn blocking(
    work: impl FnOnce() -> Result<Response, Response> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.unwrap_or_else(|response| response),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/metadata-profiles` and `/api/admin/metadata-profiles`.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = principal(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::metadata_profiles::list(&conn) {
            Ok(profiles) => Ok(Json(json!({"profiles": profiles})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/metadata-profiles`.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::metadata_profiles::create(conn, &body)
                .map_err(|message| soh_core::Error::Invalid(message))
        });
        match outcome {
            Ok(profile) => Ok(Json(json!({"profile": profile, "message": "Metadata profile saved."})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(profile_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `PUT /api/admin/metadata-profiles/{identity}`.
pub async fn update(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::metadata_profiles::update(conn, identity, &body)
                .map_err(|message| soh_core::Error::Invalid(message))
        });
        match outcome {
            Ok(profile) => Ok(Json(json!({"profile": profile, "message": "Metadata profile updated."})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(profile_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `DELETE /api/admin/metadata-profiles/{identity}`.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::metadata_profiles::delete(conn, identity)
                .map_err(|message| soh_core::Error::Invalid(message))
        });
        match outcome {
            Ok(()) => Ok(Json(json!({"ok": true, "message": "Metadata profile removed."})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(profile_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}
