//! Inbound webhook administration and receiver.
//!
//! `GET/POST /api/admin/webhooks`, `DELETE /api/admin/webhooks/{id}`,
//! `POST /api/admin/webhooks/{id}/rotate` and
//! `GET /api/admin/webhooks/{id}/events` manage subscriptions.
//! `POST /api/webhooks/inbound/{id}` is the external receiver: it is
//! authenticated only by the per-webhook secret header (never a browser
//! session or CSRF token) and records every call.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const SECRET_HEADER: &str = "x-soh-webhook-secret";

async fn blocking(
    work: impl FnOnce() -> Result<Response, Response> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.unwrap_or_else(|response| response),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/admin/webhooks` — list webhooks and recent events summary.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::inbound_webhooks::list(&conn) {
            Ok(webhooks) => {
                let mut out = Vec::new();
                for webhook in webhooks {
                    let id = webhook["id"].as_i64().unwrap_or(0);
                    let recent = soh_core::inbound_webhooks::events(&conn, id, 5).unwrap_or_default();
                    let mut row = webhook;
                    row["recent"] = json!(recent);
                    out.push(row);
                }
                Ok(Json(json!({
                    "webhooks": out,
                    "actions": soh_core::inbound_webhooks::ACTIONS,
                    "secretHeader": "X-SOH-Webhook-Secret"
                }))
                .into_response())
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/webhooks` with `{name, actions? , catalogId?, enabled?}`.
/// The secret is returned once and never shown again.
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
            soh_core::inbound_webhooks::create(conn, user.id, &body).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(created) => Ok(Json(json!({
                "webhook": created["webhook"],
                "secret": created["secret"],
                "message": "Inbound webhook created. Copy the secret now — it is not shown again."
            }))
            .into_response()),
            Err(soh_core::Error::Invalid(message)) => Ok(json_error(StatusCode::BAD_REQUEST, &message)),
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `DELETE /api/admin/webhooks/{identity}`.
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
            soh_core::inbound_webhooks::remove(conn, identity).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(true) => Ok(Json(json!({"ok": true, "message": "Inbound webhook removed."})).into_response()),
            Ok(false) => Ok(json_error(StatusCode::NOT_FOUND, "Inbound webhook not found.")),
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/webhooks/{identity}/rotate` — new secret, same webhook.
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
            soh_core::inbound_webhooks::rotate(conn, identity).map_err(soh_core::Error::Invalid)
        });
        match outcome {
            Ok(rotated) => Ok(Json(json!({
                "webhook": rotated["webhook"],
                "secret": rotated["secret"],
                "message": "Inbound webhook secret rotated. The previous secret stops working now."
            }))
            .into_response()),
            Err(soh_core::Error::Invalid(message)) if message == "Inbound webhook not found." => {
                Ok(json_error(StatusCode::NOT_FOUND, &message))
            }
            Err(_) => Ok(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `GET /api/admin/webhooks/{identity}/events` — recorded calls for a webhook.
pub async fn events(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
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
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let exists = soh_core::inbound_webhooks::get(&conn, identity);
        if exists.is_err() {
            return Err(json_error(StatusCode::NOT_FOUND, "Inbound webhook not found."));
        }
        match soh_core::inbound_webhooks::events(&conn, identity, limit) {
            Ok(rows) => Ok(Json(json!({"webhookId": identity, "events": rows})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

fn user_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<soh_core::auth::User> {
    Ok(soh_core::auth::User {
        id: row.get(0)?,
        username: row.get(1)?,
        display_name: row.get(2)?,
        is_admin: row.get::<_, i64>(3)? != 0,
        can_request: row.get::<_, i64>(4)? != 0,
    })
}

/// `POST /api/webhooks/inbound/{identity}`. Authenticated by the
/// `X-SOH-Webhook-Secret` header. Records the call, writes an audit row, and
/// runs configured actions whose inputs are present in the JSON payload.
pub async fn inbound(
    State(state): State<Arc<AppState>>,
    Path(identity): Path<i64>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(secret) = headers
        .get(SECRET_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
    else {
        return json_error(StatusCode::UNAUTHORIZED, "Inbound webhook secret required.");
    };
    let db = state.db.clone();
    let verified = tokio::task::spawn_blocking(move || -> Result<Option<Value>, Response> {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        soh_core::inbound_webhooks::authenticate(&conn, identity, &secret)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
    })
    .await;
    let webhook = match verified {
        Ok(Ok(Some(webhook))) => webhook,
        Ok(Ok(None)) => {
            return json_error(StatusCode::UNAUTHORIZED, "Inbound webhook secret required.")
        }
        Ok(Err(response)) => return response,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    let payload_text = String::from_utf8_lossy(&body).to_string();
    let payload: Value = if payload_text.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str(&payload_text) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "Send a JSON webhook payload."),
        }
    };
    let event_name = payload
        .get("event")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("webhook")
        .to_string();
    let library_root = crate::catalog_actions_routes::library_root_of(&state.config);
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let outcome = db.write(|conn| -> Result<Value, soh_core::Error> {
            let actor_id = webhook
                .get("createdBy")
                .and_then(Value::as_i64)
                .ok_or_else(|| soh_core::Error::Invalid("The webhook has no owner.".into()))?;
            let actor = conn
                .query_row(
                    "SELECT id,username,display_name,is_admin,can_request FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
                    [actor_id],
                    user_from_row,
                )
                .optional()
                .map_err(soh_core::Error::Database)?
                .ok_or_else(|| soh_core::Error::Invalid("The webhook owner is unavailable.".into()))?;
            let actions: Vec<String> = webhook
                .get("actions")
                .and_then(Value::as_array)
                .map(|rows| rows.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let mut results = Vec::new();
            let mut notices = Vec::new();
            for action in &actions {
                match action.as_str() {
                    "audit" => results.push(json!({"action": "audit", "ok": true})),
                    "rescan" => {
                        let catalog_id = payload
                            .get("catalogId")
                            .and_then(Value::as_i64)
                            .or_else(|| webhook.get("catalogId").and_then(Value::as_i64));
                        match catalog_id.filter(|id| *id > 0) {
                            Some(id) => match soh_core::rescan::run(
                                conn,
                                &actor,
                                "item",
                                &[id],
                                &json!({}),
                            ) {
                                Ok(result) => results.push(json!({
                                    "action": "rescan",
                                    "catalogId": id,
                                    "ok": true,
                                    "result": result
                                })),
                                Err(message) => notices.push(format!("Rescan failed: {message}")),
                            },
                            None => notices.push(
                                "Rescan skipped: include a positive catalogId in the payload or webhook."
                                    .to_string(),
                            ),
                        }
                    }
                    "searchMissing" => {
                        let ids: Vec<i64> = payload
                            .get("jobIds")
                            .or_else(|| payload.get("job_ids"))
                            .and_then(Value::as_array)
                            .map(|rows| rows.iter().filter_map(Value::as_i64).collect())
                            .unwrap_or_default();
                        if ids.is_empty() || ids.len() > 500 {
                            notices.push(
                                "Missing search skipped: include 1–500 jobIds in the payload."
                                    .to_string(),
                            );
                        } else {
                            let kind = payload.get("kind").and_then(Value::as_str);
                            match soh_core::operations::Operations::new(conn)
                                .search_missing(&actor, Some(&ids), kind)
                            {
                                Ok(count) => results.push(json!({
                                    "action": "searchMissing",
                                    "queued": count,
                                    "ok": true
                                })),
                                Err(message) => notices.push(format!("Missing search failed: {message}")),
                            }
                        }
                    }
                    "subtitleSearch" => {
                        match library_root.clone() {
                            Some(root) => match crate::subtitle_routes::webhook_subtitle_search(
                                conn,
                                &root,
                                actor.id,
                                &payload,
                                &webhook,
                                crate::app::now_unix() as f64,
                            ) {
                                Ok(result) => {
                                    let queued = result.get("queued").and_then(Value::as_u64).unwrap_or(0);
                                    results.push(json!({
                                        "action": "subtitleSearch",
                                        "catalogId": result.get("catalogId"),
                                        "queued": queued,
                                        "ok": true
                                    }));
                                }
                                Err(message) => notices.push(message),
                            },
                            None => notices.push(
                                "Subtitle search skipped: configure the video library root first."
                                    .to_string(),
                            ),
                        }
                    }
                    other => notices.push(format!("Unsupported action: {other}")),
                }
            }
            let status = if notices.is_empty() {
                "ok"
            } else if results.is_empty() {
                "failed"
            } else {
                "partial"
            };
            let event_id = soh_core::inbound_webhooks::record_event(
                conn,
                identity,
                &event_name,
                &payload_text,
                status,
                &notices.join("; "),
            )
            .map_err(soh_core::Error::Invalid)?;
            soh_core::admin::audit(
                conn,
                actor.id,
                "inbound-webhook",
                json!({
                    "webhookId": identity,
                    "webhook": webhook.get("name"),
                    "event": event_name,
                    "actions": actions,
                    "status": status,
                    "eventId": event_id
                }),
            )
            .map_err(|_| soh_core::Error::Invalid("The webhook audit row could not be saved.".into()))?;
            Ok(json!({
                "ok": true,
                "eventId": event_id,
                "webhookId": identity,
                "event": event_name,
                "status": status,
                "results": results,
                "notices": notices
            }))
        });
        match outcome {
            Ok(value) => Ok(value),
            Err(soh_core::Error::Invalid(message)) => {
                Err(json_error(StatusCode::CONFLICT, &message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
    {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
