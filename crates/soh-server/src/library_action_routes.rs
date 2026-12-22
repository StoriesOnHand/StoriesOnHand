//! Administrative library configuration and action HTTP adapters.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn typed_error(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, message)
    }
}

/// `POST /api/admin/library/inventory/refresh`.
pub async fn inventory_refresh(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    if state
        .config
        .raw
        .pointer("/library_inventory/enabled")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Library matching is not enabled in this deployment.",
        );
    }
    (
        StatusCode::ACCEPTED,
        Json(json!({"ok":true,"message":"Library matching refresh scheduled."})),
    )
        .into_response()
}

/// `GET /api/admin/library/mappings`.
pub async fn mappings_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let roots = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    blocking(move || {
        match db.write(|conn| {
            let value = soh_core::settings_ext::load_inventory_settings(conn, &roots)
                .map_err(|error| soh_core::Error::Invalid(error.message().into()))?;
            Ok(soh_core::settings_ext::describe_inventory_settings(
                value.as_ref(),
                &roots,
                false,
            ))
        }) {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/library/mappings`.
pub async fn mappings_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let roots = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::settings_ext::save_inventory_settings(
            &conn,
            &body,
            &roots,
            true,
            Some(actor.id),
        ) {
            Ok(mut value) => {
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "message".into(),
                        json!("Library mappings saved. Existing files are unchanged."),
                    );
                }
                Json(value).into_response()
            }
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

async fn folder_profiles(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Bytes,
    apply: bool,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let profiles = match soh_core::web_settings::FolderProfiles::new(&conn) {
            Ok(profiles) => profiles,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let result = if apply {
            profiles.apply(actor.id, &body)
        } else {
            profiles.preview(actor.id, &body)
        };
        match result {
            Ok(value) => Json(value).into_response(),
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

/// `POST /api/admin/folders/profiles/preview`.
pub async fn folder_profiles_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    folder_profiles(state, ctx, body, false).await
}

/// `POST /api/admin/folders/profiles/apply`.
pub async fn folder_profiles_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    folder_profiles(state, ctx, body, true).await
}
