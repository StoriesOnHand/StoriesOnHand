//! Administrator downloader routing controls and owned queue management.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use soh_core::services::ServiceError;

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn service_error(error: ServiceError) -> Response {
    let status = match error {
        ServiceError::DownloadClientUnavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::BAD_REQUEST,
    };
    json_error(status, &error.to_string())
}

/// `GET /api/admin/download-controls`.
pub async fn get_controls(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        db.read()
            .map(|conn| soh_core::engine_clients::download_controls(&conn))
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
    })
    .await
    {
        Ok(Ok(controls)) => Json(json!({"controls": controls})).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/download-controls`.
pub async fn save_controls(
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
        let controls = match soh_core::engine_clients::validate_controls(&body) {
            Ok(controls) => controls,
            Err(message) => return json_error(StatusCode::BAD_REQUEST, &message),
        };
        match db.write(|conn| {
            conn.execute(
                "INSERT INTO engine_setting VALUES('download-controls', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [controls.to_string()],
            )?;
            Ok(())
        }) {
            Ok(()) => Json(json!({
                "controls": controls,
                "message": "Downloader categories, priority and torrent retention saved. The next submissions use them."
            }))
            .into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/admin/downloads/queue`.
pub async fn queue(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let config = state.config.raw.clone();
    match tokio::task::spawn_blocking(move || soh_core::engine_clients::queue(&config)).await {
        Ok(value) => Json(value).into_response(),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/downloads/queue/action` with `{client, id, action}`.
pub async fn queue_action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let client = body.get("client").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let id = body.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let action_echo = action.clone();
    let config = state.config.raw.clone();
    match tokio::task::spawn_blocking(move || {
        soh_core::engine_clients::queue_action(&config, &client, &id, &action)
    })
    .await
    {
        Ok(Ok(())) => {
            let verb = match action_echo.as_str() {
                "pause" => "paused",
                "resume" => "resumed",
                _ => "removed",
            };
            Json(json!({"ok": true, "message": format!("Download {verb}.")})).into_response()
        }
        Ok(Err(error)) => service_error(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
