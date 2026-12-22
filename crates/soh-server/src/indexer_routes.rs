//! Per-indexer health and history view backed by the configured Prowlarr
//! connection. Indexer credentials and management stay in Prowlarr.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::indexer_health::{self, IndexerHealthError, ProwlarrIndexerTransport};

use crate::admin_routes::{administrator, json_error};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

/// `GET /api/admin/indexers/health` (and `/api/v1/indexers/health`).
pub async fn health(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let config = state.connections.lock().await.raw_config();
    let connector = config.get("indexer_connector").cloned().unwrap_or(Value::Null);
    let url = connector
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let api_key = connector
        .get("api_key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if url.trim().is_empty() || api_key.trim().is_empty() {
        return Json(json!({
            "configured": false,
            "items": [],
            "disabled": 0,
            "failing": 0,
            "message": "Connect Prowlarr to view indexer health.",
        }))
        .into_response();
    }
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, IndexerHealthError> {
        let transport = ProwlarrIndexerTransport::new(&url, &api_key)?;
        indexer_health::fetch_health(&transport)
    })
    .await;
    match outcome {
        Ok(Ok(mut report)) => {
            if let Some(object) = report.as_object_mut() {
                let disabled = object.get("disabled").and_then(Value::as_i64).unwrap_or(0);
                let failing = object.get("failing").and_then(Value::as_i64).unwrap_or(0);
                object.insert(
                    "message".into(),
                    json!(format!(
                        "{disabled} disabled, {failing} failing indexer(s)."
                    )),
                );
            }
            Json(report).into_response()
        }
        Ok(Err(error)) => json_error(
            StatusCode::from_u16(error.status()).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
            error.message(),
        ),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
