//! Local account invitation routes.
//!
//! Mirrors the `/api/admin/local-invitations*` and `/api/auth/local-invitation`
//! handlers in `storiesonhand_web/app.py`: administrators list, issue and revoke
//! invitations; invited members accept them with a password and receive a
//! signed session cookie on the same `local_session` table Python uses.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};
use soh_core::admin;
use soh_core::auth;
use soh_core::error::Error;
use soh_core::local_accounts::{invitation_body, LocalAccounts};

use crate::app::{AppState, SessionCtx};
use crate::auth_routes::ClientPeer;

const SIGN_IN_REQUIRED: &str = "Please sign in to Stories on Hand.";
const ADMIN_REQUIRED: &str = "Only administrators can do that.";
const GENERIC: &str = "The requested page or operation is unavailable.";
const TOO_MANY: &str = "Too many sign-in attempts. Please try again in 15 minutes.";
const SIGNED_IN: &str = "Sign out before accepting an invitation.";
/// Python `media_rate_limit(scope='local-invitation')`: one client key, limit 10.
const INVITATION_LIMIT: usize = 10;

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn parse_body(bytes: &Bytes) -> Value {
    serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null)
}

fn error_response(error: Error) -> Response {
    match error {
        Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        Error::Forbidden(message) => json_error(StatusCode::FORBIDDEN, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

async fn blocking<T, F>(work: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce() -> soh_core::Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .map_err(error_response)
}

async fn administrator(state: &Arc<AppState>, ctx: &SessionCtx) -> Result<i64, Response> {
    let db = state.db.clone();
    let config = state.config.clone();
    let data = ctx.data.clone();
    let user = tokio::task::spawn_blocking(move || {
        auth::load_user_with_config(&db, &data, &config.raw, &config.session_secret)
    })
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .map_err(error_response)?;
    let Some(user) = user else {
        return Err(json_error(StatusCode::UNAUTHORIZED, SIGN_IN_REQUIRED));
    };
    let db = state.db.clone();
    let id = user.id;
    let active = tokio::task::spawn_blocking(move || admin::is_active_admin(&db, id))
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .map_err(error_response)?;
    if !active {
        return Err(json_error(StatusCode::FORBIDDEN, ADMIN_REQUIRED));
    }
    Ok(user.id)
}

fn no_store(response: Response) -> Response {
    let mut response = response;
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, header::HeaderValue::from_static("no-store"));
    response
}

/// `GET /api/admin/local-invitations`
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let owner = state.config.owner.username.clone();
    let result = blocking(move || {
        let manager = LocalAccounts::new(&db, &owner);
        Ok(json!({
            "items": manager.pending(actor)?,
            "resetAccounts": manager.reset_accounts(actor)?,
        }))
    })
    .await;
    match result {
        Ok(body) => no_store((StatusCode::OK, Json(body)).into_response()),
        Err(response) => response,
    }
}

/// `POST /api/admin/local-invitations`
pub async fn invite(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let payload = parse_body(&body);
    let db = state.db.clone();
    let owner = state.config.owner.username.clone();
    let result = blocking(move || {
        let manager = LocalAccounts::new(&db, &owner);
        let value = manager.invite(actor, &payload)?;
        Ok(invitation_body(&value))
    })
    .await;
    match result {
        Ok(body) => no_store((StatusCode::CREATED, Json(body)).into_response()),
        Err(response) => response,
    }
}

/// `POST /api/admin/local-invitations/revoke`
pub async fn revoke(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(id) => id,
        Err(response) => return response,
    };
    let payload = parse_body(&body);
    let db = state.db.clone();
    let owner = state.config.owner.username.clone();
    blocking(move || {
        let manager = LocalAccounts::new(&db, &owner);
        manager.revoke(actor, &payload)
    })
    .await
    .map(|body| (StatusCode::OK, Json(body)).into_response())
    .unwrap_or_else(|response| response)
}

/// `POST /api/auth/local-invitation`
pub async fn accept(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Signed-in visitors must sign out before accepting an invitation.
    let db = state.db.clone();
    let config = state.config.clone();
    let data = ctx.data.clone();
    let signed_in = tokio::task::spawn_blocking(move || {
        auth::load_user_with_config(&db, &data, &config.raw, &config.session_secret)
    })
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
        .and_then(|result| result.map_err(error_response));
    match signed_in {
        Ok(Some(_)) => return json_error(StatusCode::CONFLICT, SIGNED_IN),
        Ok(None) => {}
        Err(response) => return response,
    }

    let address = crate::auth_routes::client_address(&state, &headers, peer);
    let key = format!("local-invitation:{address}");
    {
        let mut attempts = state.attempts.lock().await;
        if !attempts.allow(&[(&key, INVITATION_LIMIT)]) {
            return json_error(StatusCode::TOO_MANY_REQUESTS, TOO_MANY);
        }
    }

    let payload = parse_body(&body);
    let db = state.db.clone();
    let owner = state.config.owner.username.clone();
    let result = blocking(move || {
        let manager = LocalAccounts::new(&db, &owner);
        manager.accept(&payload)
    })
    .await;

    match result {
        Ok((user_id, token)) => {
            let csrf = auth::url_token(24);
            let mut session = Map::new();
            session.insert("user_id".into(), json!(user_id));
            session.insert("local_session".into(), json!(token));
            session.insert("csrf".into(), json!(csrf));
            let response =
                (StatusCode::OK, Json(json!({"ok": true, "csrf": csrf}))).into_response();
            crate::auth_routes::with_cookie(&state, response, &session)
        }
        Err(response) => response,
    }
}
