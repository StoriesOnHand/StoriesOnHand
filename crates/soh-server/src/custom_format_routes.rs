//! Administrator custom-format CRUD and per-profile score assignment.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::Error;

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn cf_error(error: Error) -> Error {
    match error {
        Error::Invalid(message) if !message.starts_with("__CF:") => {
            Error::Invalid(format!("__CF:400:{message}"))
        }
        other => other,
    }
}

fn invalid_marker(error: Error) -> Response {
    match error {
        Error::Invalid(message) if message.starts_with("__CF:") => {
            let (status, text) = message[5..]
                .split_once(':')
                .unwrap_or(("400", "Invalid custom format."));
            let status = StatusCode::from_u16(status.parse().unwrap_or(400))
                .unwrap_or(StatusCode::BAD_REQUEST);
            json_error(status, text)
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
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

/// `GET /api/admin/custom-formats`.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::custom_formats::store_list(&conn) {
            Ok(formats) => Ok(Json(json!({"formats": formats})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/custom-formats`.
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
            soh_core::custom_formats::store_create(conn, &body)
                .map_err(|m| cf_error(Error::Invalid(m)))
        });
        match outcome {
            Ok(format) => Ok(Json(json!({
                "format": format,
                "message": "Custom format saved."
            }))
            .into_response()),
            Err(error) => Err(invalid_marker(error)),
        }
    })
    .await
}

/// `PUT /api/admin/custom-formats/{identity}`.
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
            soh_core::custom_formats::store_update(conn, identity, &body)
                .map_err(|m| cf_error(Error::Invalid(m)))
        });
        match outcome {
            Ok(format) => Ok(Json(json!({
                "format": format,
                "message": "Custom format updated."
            }))
            .into_response()),
            Err(error) => Err(invalid_marker(error)),
        }
    })
    .await
}

/// `DELETE /api/admin/custom-formats/{identity}`.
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
            soh_core::custom_formats::store_delete(conn, identity)
                .map_err(|m| cf_error(Error::Invalid(m)))
        });
        match outcome {
            Ok(()) => Ok(Json(json!({
                "ok": true,
                "message": "Custom format removed from your profiles and library."
            }))
            .into_response()),
            Err(error) => Err(invalid_marker(error)),
        }
    })
    .await
}

/// `POST /api/admin/profiles/{identity}/formats`.
///
/// Body: `{"formats":[{"id":<custom format id>,"score":<int>}, ...]}`. An empty
/// list clears the profile's user-created format scores; guide-imported formats
/// are preserved.
pub async fn save_profile_formats(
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
            let media_types: String = conn
                .query_row(
                    "SELECT media_types FROM quality_profile WHERE id=?",
                    [identity],
                    |row| row.get(0),
                )
                .map_err(|_| Error::Invalid("__CF:400:Choose a video profile.".into()))?;
            let media_types: Value = serde_json::from_str(&media_types).unwrap_or(json!([]));
            let assignments = body.get("formats").cloned().unwrap_or(json!([]));
            soh_core::custom_formats::set_profile_formats(conn, identity, &media_types, &assignments)
                .map_err(|m| cf_error(Error::Invalid(m)))
        });
        match outcome {
            Ok(definition) => Ok(Json(json!({
                "definition": definition,
                "customFormatScores": definition.get("customFormatScores").cloned().unwrap_or(json!([])),
                "message": "Custom format scores saved. New searches use them; existing files are kept."
            }))
            .into_response()),
            Err(error) => Err(invalid_marker(error)),
        }
    })
    .await
}
