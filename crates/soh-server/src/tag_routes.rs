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
