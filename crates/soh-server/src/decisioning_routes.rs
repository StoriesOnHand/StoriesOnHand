//! Administrator CRUD for release profiles, editable quality definitions and
//! the pre-release grace period.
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

fn error_response(message: &str) -> Response {
    let lower = message.to_ascii_lowercase();
    if lower.contains("already exists") {
        json_error(StatusCode::CONFLICT, message)
    } else if lower.contains("not found") {
        json_error(StatusCode::NOT_FOUND, message)
    } else {
        json_error(StatusCode::BAD_REQUEST, message)
    }
}

pub async fn release_profiles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::release_profiles::list(&conn) {
            Ok(profiles) => Json(json!({"profiles": profiles})).into_response(),
            Err(message) => error_response(&message),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn release_profile_create(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.write(|conn| {
            soh_core::release_profiles::create(conn, &body)
                .map_err(soh_core::Error::Invalid)
        }) {
            Ok(profile) => Json(json!({
                "id": profile["id"],
                "profile": profile,
                "message": "Release profile saved."
            }))
            .into_response(),
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn release_profile_update(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(id): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.write(|conn| {
            soh_core::release_profiles::update(conn, id, &body)
                .map_err(soh_core::Error::Invalid)
        }) {
            Ok(profile) => Json(json!({
                "id": profile["id"],
                "profile": profile,
                "message": "Release profile saved."
            }))
            .into_response(),
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn release_profile_delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.write(|conn| {
            soh_core::release_profiles::delete(conn, id)
                .map_err(soh_core::Error::Invalid)
        }) {
            Ok(()) => Json(json!({"ok": true, "message": "Release profile deleted."}))
                .into_response(),
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn quality_definitions(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let definitions = soh_core::quality_policy::definitions(&conn);
        Json(json!({"definitions": definitions, "sizes": definitions})).into_response()
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn quality_definitions_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        let single = body
            .as_object()
            .is_some_and(|o| o.contains_key("quality") && !o.contains_key("definitions") && !o.contains_key("sizes"));
        match db.write(|conn| {
            if single {
                soh_core::quality_policy::upsert_definition(conn, &body)
                    .map_err(soh_core::Error::Invalid)?;
            } else {
                soh_core::quality_policy::save_definitions(conn, &body)
                    .map_err(soh_core::Error::Invalid)?;
            }
            Ok(soh_core::quality_policy::definitions(conn))
        }) {
            Ok(definitions) => {
                Json(json!({
                    "definitions": definitions,
                    "sizes": definitions,
                    "message": "Quality definitions saved."
                }))
                .into_response()
            }
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn quality_definition_delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(quality): Path<String>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.write(|conn| {
            soh_core::quality_policy::delete_definition(conn, &quality)
                .map_err(soh_core::Error::Invalid)
        }) {
            Ok(()) => Json(json!({"ok": true, "message": "Quality definition removed."}))
                .into_response(),
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn release_grace_hours(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.read() {
            Ok(conn) => Json(json!({
                "hours": soh_core::release_timing::read_grace_hours(&conn),
                "graceHours": soh_core::release_timing::read_grace_hours(&conn),
            }))
            .into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

pub async fn release_grace_hours_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    tokio::task::spawn_blocking(move || {
        match db.write(|conn| {
            soh_core::release_timing::save_grace_hours(conn, &body)
                .map_err(soh_core::Error::Invalid)
        }) {
            Ok(hours) => Json(json!({
                "hours": hours,
                "graceHours": hours,
                "message": "Pre-release grace period saved."
            }))
            .into_response(),
            Err(soh_core::Error::Invalid(message)) => error_response(&message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
    .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}
