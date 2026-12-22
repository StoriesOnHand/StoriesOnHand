//! API key administration (Settings → API keys).
//!
//! Creating or rotating a key returns the plaintext token exactly once; the
//! database stores only its SHA-256 hash. Keys authenticate `/api/v1/*` (and
//! the rest of `/api/*`) through the `X-Api-Key` header or `?apikey=`.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(
    work: impl FnOnce() -> Result<Response, Response> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.unwrap_or_else(|response| response),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/admin/api-keys` — list keys (never the token or hash).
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
        match soh_core::api_keys::list(&conn) {
            Ok(keys) => Ok(Json(json!({"keys": keys})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/api-keys` — body `{"name": "...", "scope": "admin"|"read"}`.
pub async fn create(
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
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::api_keys::create(conn, user.id, &body).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(created) => Ok(Json(json!({
                "key": created["key"],
                "token": created["token"],
                "message": "API key created. Copy the key now — it is not shown again."
            }))
            .into_response()),
            Err(soh_core::Error::Invalid(message)) => {
                Ok(json_error(StatusCode::BAD_REQUEST, &message))
            }
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/api-keys/{identity}/rotate` — new token, same key.
pub async fn rotate(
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
            soh_core::api_keys::rotate(conn, identity).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(rotated) => Ok(Json(json!({
                "key": rotated["key"],
                "token": rotated["token"],
                "message": "API key rotated. The previous key stops working now."
            }))
            .into_response()),
            Err(soh_core::Error::Invalid(message)) if message == "API key not found." => {
                Ok(json_error(StatusCode::NOT_FOUND, &message))
            }
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `DELETE /api/admin/api-keys/{identity}` — revoke immediately.
pub async fn revoke(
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
            soh_core::api_keys::revoke(conn, identity).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(key) => Ok(Json(json!({"key": key, "message": "API key revoked."})).into_response()),
            Err(soh_core::Error::Invalid(message)) if message == "API key not found." => {
                Ok(json_error(StatusCode::NOT_FOUND, &message))
            }
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}
