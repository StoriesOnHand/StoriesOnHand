//! Metadata change-feed status and Calibre write-back routes.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::provider_integrations::{HttpCalibreWriteTransport, push_calibre_metadata};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

/// `GET /api/admin/metadata-refresh`: recent upstream metadata changes.
pub async fn refresh_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let Ok(conn) = db.read() else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let Ok(changes) = soh_core::metadata_refresh::recent_changes(&conn, 50) else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let status: Option<String> = conn
            .query_row(
                "SELECT value FROM engine_setting WHERE key='metadata-refresh-status'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        Json(json!({
            "changes": changes,
            "status": status
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(Value::Null)
        }))
        .into_response()
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/calibre/write-back` with
/// `{catalogId, calibreId, serverUrl, token}`.
pub async fn calibre_write_back(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let catalog_id = body.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
    let calibre_id = body.get("calibreId").and_then(Value::as_i64).unwrap_or(0);
    let server_url = body
        .get("serverUrl")
        .or_else(|| body.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let token = body
        .get("token")
        .or_else(|| body.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if catalog_id < 1 || calibre_id < 1 || server_url.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a reading item, a positive Calibre book id and the Calibre server URL.",
        );
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let item = {
            let Ok(conn) = db.read() else {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
            };
            let row: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT kind,title,metadata FROM catalog WHERE id=?",
                    [catalog_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((kind, title, raw)) = row else {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "Choose a stored reading item to write to Calibre.",
                );
            };
            let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            if let Some(object) = item.as_object_mut() {
                object.insert("kind".into(), json!(kind));
                object.insert("title".into(), json!(title));
            }
            item
        };
        match push_calibre_metadata(
            &HttpCalibreWriteTransport,
            &server_url,
            &token,
            calibre_id,
            &item,
        ) {
            Ok(result) => (StatusCode::OK, Json(result)).into_response(),
            Err(error) => {
                let status = StatusCode::from_u16(error.status())
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                json_error(status, error.message())
            }
        }
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
