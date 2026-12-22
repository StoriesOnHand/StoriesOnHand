//! User-facing tag CRUD and per-request tag assignment.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::Error;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn tag_error(error: Error) -> Response {
    match error {
        Error::Invalid(message) if message.starts_with("__TAG:") => {
            let (status, text) = message[6..]
                .split_once(':')
                .unwrap_or(("400", "Choose a valid tag."));
            let status = StatusCode::from_u16(status.parse().unwrap_or(400))
                .unwrap_or(StatusCode::BAD_REQUEST);
            json_error(status, text)
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn wrap(message: String) -> Error {
    let status = if message == "Request not found." || message == "Tag not found." {
        "404"
    } else {
        "400"
    };
    Error::Invalid(format!("__TAG:{status}:{message}"))
}

async fn blocking(
    work: impl FnOnce() -> Result<Response, Response> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.unwrap_or_else(|response| response),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/tags` — tag list with request counts (any signed-in account).
pub async fn list_tags(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = principal(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::user_tags::list(&conn) {
            Ok(tags) => Ok(Json(json!({"tags": tags})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `GET /api/admin/tags`.
pub async fn admin_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        match soh_core::user_tags::list(&conn) {
            Ok(tags) => Ok(Json(json!({"tags": tags})).into_response()),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
}

/// `POST /api/admin/tags`.
pub async fn admin_create(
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
            soh_core::user_tags::create(conn, &body).map_err(wrap)
        });
        match outcome {
            Ok(tag) => Ok(Json(json!({"tag": tag, "message": "Tag saved."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `PUT /api/admin/tags/{identity}`.
pub async fn admin_update(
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
            soh_core::user_tags::update(conn, identity, &body).map_err(wrap)
        });
        match outcome {
            Ok(tag) => Ok(Json(json!({"tag": tag, "message": "Tag updated."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `DELETE /api/admin/tags/{identity}`.
pub async fn admin_delete(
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
            soh_core::user_tags::delete(conn, identity).map_err(wrap)
        });
        match outcome {
            Ok(()) => Ok(Json(json!({"ok": true, "message": "Tag removed from all requests."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `POST /api/requests/{identity}/tags` — replace a request's tags.
///
/// Body: `{"tags":["name", ...]}`. Administrators and the request owner may
/// set tags; other accounts get 403.
pub async fn set_request_tags(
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
            let owner: Option<i64> = conn
                .query_row("SELECT owner_id FROM request WHERE id=?", [identity], |row| row.get(0))
                .optional()?;
            let Some(owner) = owner else {
                return Err(Error::Invalid("__TAG:404:Request not found.".into()));
            };
            if owner != user.id && !user.is_admin {
                return Err(Error::Invalid(
                    "__TAG:403:This request belongs to another account.".into(),
                ));
            }
            let names: Vec<String> = match body.get("tags") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Array(items)) => {
                    let mut out = Vec::new();
                    for item in items {
                        let Some(text) = item.as_str() else {
                            return Err(Error::Invalid(
                                "__TAG:400:Choose tag names as text.".into(),
                            ));
                        };
                        out.push(text.to_string());
                    }
                    out
                }
                Some(_) => {
                    return Err(Error::Invalid(
                        "__TAG:400:Choose a list of tag names.".into(),
                    ))
                }
            };
            soh_core::user_tags::set_request_tags(conn, identity, &names).map_err(wrap)
        });
        match outcome {
            Ok(tags) => Ok(Json(json!({"tags": tags, "message": "Tags saved."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `GET /api/admin/tag-scopes` — tag-scoped release rules, download routes and
/// feed tag allow-list.
pub async fn admin_tag_scopes(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        Ok(Json(json!({
            "releaseProfiles": soh_core::tag_scopes::release_profiles(&conn),
            "downloadRoutes": soh_core::tag_scopes::download_routes(&conn),
            "feedTags": soh_core::tag_scopes::feed_tags(&conn),
            "releaseDelays": soh_core::release_timing::tag_delays(&conn),
        }))
        .into_response())
    })
    .await
}

/// `POST /api/admin/tag-scopes` — save one or more tag-scoped behaviour
/// collections.
pub async fn admin_tag_scopes_save(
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
        let outcome = db.write(|conn| soh_core::tag_scopes::save(conn, &body).map_err(wrap));
        match outcome {
            Ok(saved) => Ok(Json(json!({"scopes": saved, "message": "Tag-scoped behaviour saved."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `GET /api/admin/titles/{catalog_id}/monitor` — current monitor policy for a
/// catalog title and whether monitor-new is set.
pub async fn admin_monitor_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(catalog_id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        soh_core::monitor::ensure(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let policy = soh_core::monitor::get(&conn, catalog_id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let (policy, monitor_new) = policy
            .map(|(p, n)| (Some(p), Some(n)))
            .unwrap_or((None, None));
        Ok(Json(json!({"catalogId": catalog_id, "policy": policy, "monitorNew": monitor_new})).into_response())
    })
    .await
}

/// `POST /api/admin/titles/{catalog_id}/monitor` — set monitor policy and the
/// monitor-new rule for a catalog title.
pub async fn admin_monitor_set(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(catalog_id): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let policy = body.get("policy").and_then(Value::as_str).unwrap_or("");
        let monitor_new = body.get("monitorNew").and_then(Value::as_str).unwrap_or("none");
        let request_id = body.get("requestId").and_then(Value::as_i64);
        let outcome = db.write(|conn| {
            soh_core::monitor::set(conn, catalog_id, request_id, policy, monitor_new).map_err(wrap)
        });
        match outcome {
            Ok(()) => Ok(Json(json!({"catalogId": catalog_id, "policy": policy, "monitorNew": monitor_new, "message": "Monitor policy saved."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}

/// `POST /api/admin/monitor/refresh` — apply the monitor-new rule across all
/// monitored titles, scheduling newly discovered units.
pub async fn admin_monitor_refresh(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| {
            soh_core::monitor::apply_all_refreshes(conn).map_err(wrap)
        });
        match outcome {
            Ok(count) => Ok(Json(json!({"scheduled": count, "message": "Newly discovered units scheduled."})).into_response()),
            Err(error) => Err(tag_error(error)),
        }
    })
    .await
}
