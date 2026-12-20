//! Authenticated notification inbox routes.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::community::Community;
use soh_core::content_policy::ContentPolicies;
use soh_core::notifications::{self, Principal};

use crate::admin_routes::{json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn internal_error() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

/// `GET /api/notifications`.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let page = query
        .get("page")
        .map(String::as_str)
        .unwrap_or("1")
        .parse::<i64>()
        .unwrap_or(0);
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| internal_error())?;
        let policies = ContentPolicies::new(&conn).map_err(|_| internal_error())?;
        let policy = policies.get(user.id).map_err(|_| internal_error())?;
        let blocked = Community::new(&conn)
            .blocks()
            .map_err(|_| internal_error())?;
        let notification_principal = Principal {
            id: user.id,
            is_admin: user.is_admin,
        };
        let mut response = notifications::list_events(
            &conn,
            &notification_principal,
            page,
            Some(|event: &Value| {
                let Some(catalog_id) = event.get("catalog_id").and_then(Value::as_i64) else {
                    return true;
                };
                let metadata = conn.query_row(
                    "SELECT metadata FROM catalog WHERE id=?",
                    rusqlite::params![catalog_id],
                    |row| row.get::<_, String>(0),
                );
                let Ok(metadata) = metadata else {
                    return false;
                };
                let Ok(item) = serde_json::from_str::<Value>(&metadata) else {
                    return false;
                };
                let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
                !blocked.contains(reference) && policies.permits(&policy, &item).unwrap_or(false)
            }),
        )
        .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?;
        if let Some(items) = response.get_mut("items").and_then(Value::as_array_mut) {
            for item in items {
                if let Some(map) = item.as_object_mut() {
                    map.remove("catalog_id");
                }
            }
        }
        Ok(response)
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => internal_error(),
    }
}

/// `POST /api/notifications/read`. An absent or null `id` marks all visible
/// notifications read; an integer marks only that notification.
pub async fn mark_read(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let identity = match body.get("id") {
        None | Some(Value::Null) => None,
        Some(value) => match value.as_i64() {
            Some(identity) => Some(identity),
            None => return json_error(StatusCode::BAD_REQUEST, "Choose a notification."),
        },
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        let notification_principal = Principal {
            id: user.id,
            is_admin: user.is_admin,
        };
        db.write(|conn| {
            notifications::mark_read(conn, &notification_principal, identity)
                .map_err(soh_core::error::Error::Invalid)
        })
    })
    .await
    {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(_)) | Err(_) => internal_error(),
    }
}
