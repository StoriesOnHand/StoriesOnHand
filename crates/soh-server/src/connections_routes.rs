//! `GET /api/admin/connections/configuration`, `POST /api/admin/connections/{key}/test`
//! and `POST /api/admin/connections/{key}` — mirrors `storiesonhand_web/connections.py`
//! and the corresponding routes in `storiesonhand_web/app.py`.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::auth::{self, User};
use soh_core::error::Error;

use crate::app::{AppState, SessionCtx};

const SIGN_IN_REQUIRED: &str = "Please sign in to Stories on Hand.";
const ADMIN_REQUIRED: &str = "Only administrators can do that.";
const GENERIC: &str = "The requested page or operation is unavailable.";

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

fn error_response(error: Error) -> Response {
    match error {
        Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        Error::Forbidden(_) => json_error(
            StatusCode::FORBIDDEN,
            "You do not have permission for this action.",
        ),
        Error::Service(message) => json_error(StatusCode::UNPROCESSABLE_ENTITY, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

async fn administrator(state: &Arc<AppState>, ctx: &SessionCtx) -> Result<User, Response> {
    let db = state.db.clone();
    let config = state.config.clone();
    let data = ctx.data.clone();
    let result = tokio::task::spawn_blocking(move || {
        auth::load_user_with_config(&db, &data, &config.raw, &config.session_secret)
    })
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let user = match result {
        Ok(Some(user)) => user,
        Ok(None) => return Err(json_error(StatusCode::UNAUTHORIZED, SIGN_IN_REQUIRED)),
        Err(error) => return Err(error_response(error)),
    };
    let db = state.db.clone();
    let id = user.id;
    let admin = tokio::task::spawn_blocking(move || soh_core::admin::is_active_admin(&db, id))
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    match admin {
        Ok(true) => Ok(user),
        Ok(false) => Err(json_error(StatusCode::FORBIDDEN, ADMIN_REQUIRED)),
        Err(error) => Err(error_response(error)),
    }
}

fn parse_body(bytes: &Bytes) -> Value {
    serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null)
}

/// `GET /api/admin/connections/configuration`.
pub async fn configuration(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.connections.lock().await;
    match settings.describe() {
        Ok(items) => Json(json!({"items": items})).into_response(),
        Err(error) => error_response(error),
    }
}

/// `POST /api/admin/connections/{key}/test`.
pub async fn test(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(key): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.connections.lock().await;
    let settings = settings.clone_for_blocking();
    let payload = parse_body(&body);
    match tokio::task::spawn_blocking(move || settings.test(&key, &payload))
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
        .and_then(|result| result.map_err(error_response))
    {
        Ok(()) => Json(json!({"ok": true, "message": "Connection verified. No settings changed."})).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/connections/{key}`.
pub async fn save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(key): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let payload = parse_body(&body);
    let key_for_work = key.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.save(&key_for_work, &payload)?;
        Ok::<_, Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            let items = updated.describe().unwrap_or_default();
            *settings = updated;
            Json(json!({
                "ok": true,
                "message": "Connection saved and verified.",
                "items": items,
            }))
            .into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
/// `GET /api/admin/connections` — cached connection health probes.
pub async fn health(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    {
        let cache = state.health_cache.lock().await;
        if let Some((at, items)) = cache.as_ref() {
            if at.elapsed() < std::time::Duration::from_secs(20) {
                return Json(json!({"items": items})).into_response();
            }
        }
    }
    let config = {
        let settings = state.connections.lock().await;
        settings.raw_config()
    };
    match tokio::task::spawn_blocking(move || soh_core::services::health(&config)).await {
        Ok(items) => {
            *state.health_cache.lock().await = Some((std::time::Instant::now(), items.clone()));
            Json(json!({"items": items})).into_response()
        }
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}


/// `GET /api/admin/connections/legacy-import` — dry-run report of the
/// credentials that already exist in the old *arr stack. Reads files only,
/// performs no probes and no writes, and never returns secret values.
pub async fn legacy_import_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let (config, settings) = {
        let settings = state.connections.lock().await;
        (state.config.raw.clone(), settings.clone_for_blocking())
    };
    let root = soh_core::legacy_import::legacy_root(&config).unwrap_or_else(|| {
        std::path::PathBuf::from(soh_core::legacy_import::DEFAULT_LEGACY_ROOT)
    });
    match tokio::task::spawn_blocking(move || {
        soh_core::legacy_import::preview(&config, &settings, &root)
    })
    .await
    {
        Ok(report) => Json(report).into_response(),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/connections/legacy-import` — import the legacy
/// credentials that Stories on Hand does not have yet. Each candidate is
/// verified through the normal connection save path; existing values are
/// kept, so the action is safe to repeat.
pub async fn legacy_import_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let config = state.config.raw.clone();
    let root = soh_core::legacy_import::legacy_root(&config).unwrap_or_else(|| {
        std::path::PathBuf::from(soh_core::legacy_import::DEFAULT_LEGACY_ROOT)
    });
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let report = soh_core::legacy_import::apply(&config, &mut working, &root);
        (report, working)
    })
    .await;
    match result {
        Ok((report, updated)) => {
            *settings = updated;
            // Health probes are cached; let the next view re-check everything.
            *state.health_cache.lock().await = None;
            Json(report).into_response()
        }
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
