//! Saved custom library filters and the per-user library view mode.
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::admin_routes::{json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn filter_error(message: String) -> Response {
    if message == "Saved filter not found." {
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

/// `GET /api/library/filters` — saved filters for this account plus presets.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::saved_filters::list(&conn, user.id) {
            Ok(filters) => Ok(Json(json!({
                "filters": filters,
                "presets": soh_core::saved_filters::presets(),
            }))
            .into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/library/filters`.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::saved_filters::create(conn, user.id, &body)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(filter) => Ok((StatusCode::CREATED, Json(json!({"filter": filter}))).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(filter_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `PUT /api/library/filters/{identity}`.
pub async fn update(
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
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::saved_filters::update(conn, user.id, identity, &body)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(filter) => Ok(Json(json!({"filter": filter})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(filter_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `DELETE /api/library/filters/{identity}`.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::saved_filters::delete(conn, user.id, identity)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(()) => Ok(Json(json!({"ok": true})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(filter_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `GET /api/library/view` — persisted table/poster/banner preference.
pub async fn view_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::saved_filters::view_mode(&conn, user.id) {
            Ok(mode) => Ok(Json(json!({"viewMode": mode})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/library/view` — body `{"viewMode":"table|poster|banner"}`.
pub async fn view_set(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let mode = body
        .get("viewMode")
        .or_else(|| body.get("mode"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::saved_filters::set_view_mode(conn, user.id, &mode)
                .map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(mode) => Ok(Json(json!({"viewMode": mode})).into_response()),
            Err(soh_core::Error::Invalid(message)) => Err(filter_error(message)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}
