//! In-app Newznab / Torznab indexer management.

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

fn error_response(error: soh_core::Error) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::BAD_REQUEST);
    json_error(status, &error.to_string())
}

/// `GET /api/admin/indexers` — native indexers plus Prowlarr status.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.connections.lock().await;
    let items = match settings.native_indexer_rows() {
        Ok(rows) => rows,
        Err(error) => return error_response(error),
    };
    let prowlarr_configured = settings
        .current("prowlarr")
        .ok()
        .and_then(|row| row.get("url").and_then(|v| v.as_str()).map(str::to_string))
        .is_some_and(|url| !url.trim().is_empty());
    Json(json!({
        "items": items,
        "prowlarrConfigured": prowlarr_configured,
        "kinds": ["newznab", "torznab", "cardigann"]
    }))
    .into_response()
}

/// `POST /api/admin/indexers` — add or update an indexer.
pub async fn save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let saved = working.save_native_indexer(&payload)?;
        Ok::<_, soh_core::Error>((working, saved))
    })
    .await;
    match result {
        Ok(Ok((updated, saved))) => {
            *settings = updated;
            let label = saved.get("name").and_then(|v| v.as_str()).unwrap_or("Indexer");
            Json(json!({"item": saved, "items": settings.native_indexer_rows().unwrap_or_default(), "message": format!("{label} saved.")})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `DELETE /api/admin/indexers/{identity}`.
pub async fn remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.delete_native_indexer(identity)?;
        Ok::<_, soh_core::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            *settings = updated;
            Json(json!({"ok": true, "items": settings.native_indexer_rows().unwrap_or_default(), "message": "Indexer removed."})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/indexers/test` — verify URL and API key without saving.
pub async fn test(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let settings = state.connections.lock().await;
    let prepared = settings.native_indexer_for_test(&payload);
    let indexer = match prepared {
        Ok(row) => row,
        Err(error) => return error_response(error),
    };
    let result = tokio::task::spawn_blocking(move || -> Result<serde_json::Value, String> {
        match soh_core::native_indexers::test(&indexer) {
            Ok(value) => Ok(value),
            Err(first) => match soh_core::native_indexers::quick_probe(&indexer) {
                Ok(_) => Ok(json!({"ok": true, "message": "Connection verified.", "categories": 0})),
                Err(_) => Err(first),
            },
        }
    })
    .await;
    match result {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
