//! Administrator Profilarr-compatible database routes: regular expressions,
//! typed custom formats, quality profiles, TRaSH Guides import with guarded
//! deltas, regex validation, custom-format release tester and profile scoring.

use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::Error;
use soh_core::profilarr;

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn bad(message: String) -> Response {
    json_error(StatusCode::BAD_REQUEST, &message)
}

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn snapshot(state: &AppState) -> Result<profilarr::Snapshot, String> {
    let value = if let Some(value) = state.config.raw.get("guide_snapshot") {
        value.clone()
    } else {
        let installed = state.config.data_dir.join("guide-snapshot.json");
        let packaged = state.assets_dir.join("data").join("trash-guides.json");
        let path = if installed.is_file() { installed } else { packaged };
        let raw = std::fs::read(&path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&raw).map_err(|e| e.to_string())?
    };
    profilarr::Snapshot::from_value(&value)
}

fn query_param(query: &std::collections::HashMap<String, String>, key: &str) -> Option<String> {
    query.get(key).cloned().filter(|v| !v.is_empty())
}

fn query_limit(query: &std::collections::HashMap<String, String>) -> i64 {
    query
        .get("limit")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(100)
}

fn write_outcome(
    outcome: Result<Value, String>,
    message: &'static str,
    created: bool,
) -> Response {
    match outcome {
        Ok(mut value) => {
            if let Some(object) = value.as_object_mut() {
                object.insert("message".into(), json!(message));
            }
            if created {
                Response::builder()
                    .status(StatusCode::CREATED)
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(value.to_string()))
                    .unwrap()
            } else {
                Json(value).into_response()
            }
        }
        Err(message) => bad(message),
    }
}

/// `GET /api/admin/profilarr/status`.
pub async fn status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| profilarr::status(conn).map_err(Error::Invalid)) {
            Ok(value) => Json(value).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

async fn run_import(state: Arc<AppState>, ctx: SessionCtx, apply: bool) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let snapshot = match snapshot(&state) {
        Ok(value) => value,
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The installed TRaSH Guides snapshot is unavailable.",
            )
        }
    };
    blocking(move || {
        let outcome = db.write(|conn| profilarr::import(conn, &snapshot, apply).map_err(Error::Invalid));
        match outcome {
            Ok(value) => Json(value).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/import` — apply guarded deltas.
pub async fn import_now(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    run_import(state, ctx, true).await
}

/// `POST /api/admin/profilarr/import/preview` — diff only, writes nothing.
pub async fn import_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    run_import(state, ctx, false).await
}

/// `GET /api/admin/profilarr/regexes`.
pub async fn list_regexes(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let q = query_param(&query, "q");
    let limit = query_limit(&query);
    blocking(move || {
        match db
            .read()
            .map_err(|_| ())
            .and_then(|conn| profilarr::list_regexes(&conn, q.as_deref(), limit).map_err(|_| ()))
        {
            Ok(regexes) => Json(json!({"regexes": regexes})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/regexes`.
pub async fn create_regex(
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
        let outcome = db.write(|conn| profilarr::create_regex(conn, &body).map_err(Error::Invalid));
        match outcome {
            Ok(regex) => write_outcome(Ok(json!({"regex": regex})), "Regular expression saved.", true),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `PUT /api/admin/profilarr/regexes/{identity}`.
pub async fn update_regex(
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
        let outcome = db.write(|conn| profilarr::update_regex(conn, identity, &body).map_err(Error::Invalid));
        match outcome {
            Ok(regex) => write_outcome(Ok(json!({"regex": regex})), "Regular expression updated.", false),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `DELETE /api/admin/profilarr/regexes/{identity}`.
pub async fn delete_regex(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| profilarr::delete_regex(conn, identity).map_err(Error::Invalid));
        match outcome {
            Ok(()) => Json(json!({"ok": true, "message": "Regular expression deleted."})).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/validate-regex`.
pub async fn validate_regex(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let pattern = body.get("pattern").and_then(Value::as_str).unwrap_or("");
    Json(profilarr::validate_regex(pattern)).into_response()
}

/// `GET /api/admin/profilarr/formats`.
pub async fn list_formats(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let q = query_param(&query, "q");
    let source = query_param(&query, "source");
    let limit = query_limit(&query);
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| {
            profilarr::list_formats(&conn, q.as_deref(), source.as_deref(), limit).map_err(|_| ())
        }) {
            Ok(formats) => Json(json!({"formats": formats})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/profilarr/formats/{identity}`.
pub async fn get_format(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| profilarr::get_format(&conn, identity).map_err(|_| ())) {
            Ok(format) => Json(json!({"format": format})).into_response(),
            Err(_) => json_error(StatusCode::NOT_FOUND, "Custom format not found."),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/formats`.
pub async fn create_format(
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
        let outcome = db.write(|conn| profilarr::save_format(conn, None, &body).map_err(Error::Invalid));
        match outcome {
            Ok(format) => write_outcome(Ok(json!({"format": format})), "Custom format saved.", true),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `PUT /api/admin/profilarr/formats/{identity}`.
pub async fn update_format(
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
        let outcome = db.write(|conn| profilarr::save_format(conn, Some(identity), &body).map_err(Error::Invalid));
        match outcome {
            Ok(format) => write_outcome(Ok(json!({"format": format})), "Custom format updated. Profiles that score it were updated; an upstream pull will propose further changes.", false),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `DELETE /api/admin/profilarr/formats/{identity}`.
pub async fn delete_format(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| profilarr::delete_format(conn, identity).map_err(Error::Invalid));
        match outcome {
            Ok(()) => Json(json!({"ok": true, "message": "Custom format deleted."})).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/formats/test`.
pub async fn test_format(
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
        let format_id = body.get("formatId").and_then(Value::as_i64);
        let application = body.get("application").and_then(Value::as_str).map(str::to_string);
        let release = body.get("release").and_then(Value::as_str).unwrap_or("").to_string();
        let outcome = db.read().map_err(|_| ()).and_then(|conn| {
            profilarr::test_format_by_id(&conn, format_id, application.as_deref(), &release).map_err(|_| ())
        });
        match outcome {
            Ok(result) => Json(result).into_response(),
            Err(_) => bad("Choose a custom format and a release name to test.".into()),
        }
    })
    .await
}

/// `GET /api/admin/profilarr/profiles`.
pub async fn list_profiles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let application = query_param(&query, "application");
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| {
            profilarr::list_profiles(&conn, application.as_deref()).map_err(|_| ())
        }) {
            Ok(profiles) => Json(json!({"profiles": profiles})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/profiles`.
pub async fn create_profile(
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
        let outcome = db.write(|conn| profilarr::create_profile(conn, &body).map_err(Error::Invalid));
        match outcome {
            Ok(profile) => write_outcome(Ok(json!({"profile": profile})), "Profile created.", true),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/profilarr/profiles/{identity}`.
pub async fn get_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| profilarr::get_profile(&conn, identity).map_err(|_| ())) {
            Ok(profile) => Json(json!({"profile": profile})).into_response(),
            Err(_) => json_error(StatusCode::NOT_FOUND, "Quality profile not found."),
        }
    })
    .await
}

/// `PUT /api/admin/profilarr/profiles/{identity}`.
pub async fn update_profile(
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
        let outcome = db.write(|conn| profilarr::update_profile(conn, identity, &body).map_err(Error::Invalid));
        match outcome {
            Ok(profile) => write_outcome(Ok(json!({"profile": profile})), "Profile saved as a local edit. Upstream updates will propose changes instead of overwriting it.", false),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `DELETE /api/admin/profilarr/profiles/{identity}`.
pub async fn delete_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| profilarr::delete_profile(conn, identity).map_err(Error::Invalid));
        match outcome {
            Ok(()) => Json(json!({"ok": true, "message": "Profile deleted."})).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/profiles/{identity}/test`.
pub async fn test_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut body = parse_body(&body);
    if let Some(object) = body.as_object_mut() {
        object.insert("profileId".into(), json!(identity));
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.read().map_err(|_| ()).and_then(|conn| profilarr::simulate(&conn, &body).map_err(|_| ()));
        match outcome {
            Ok(result) => Json(result).into_response(),
            Err(_) => bad("Choose a profile and a release to simulate.".into()),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/simulate` — score an arbitrary release.
pub async fn simulate(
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
        match db.read().map_err(|_| ()).and_then(|conn| profilarr::simulate(&conn, &body).map_err(|_| ())) {
            Ok(result) => Json(result).into_response(),
            Err(_) => bad("Choose a profile and a release to simulate.".into()),
        }
    })
    .await
}

/// `GET /api/admin/profilarr/releases`.
pub async fn recent_releases(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let limit = query_limit(&query);
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| profilarr::recent_releases(&conn, limit).map_err(|_| ())) {
            Ok(releases) => Json(json!({"releases": releases})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/profilarr/changes`.
pub async fn list_changes(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let status = query_param(&query, "status");
    blocking(move || {
        match db.read().map_err(|_| ()).and_then(|conn| {
            profilarr::list_changes(&conn, status.as_deref()).map_err(|_| ())
        }) {
            Ok(changes) => Json(json!({"changes": changes})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

async fn run_decide(state: Arc<AppState>, ctx: SessionCtx, identity: i64, action: &'static str) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let outcome = db.write(|conn| profilarr::decide_change(conn, identity, action).map_err(Error::Invalid));
        match outcome {
            Ok(value) => Json(value).into_response(),
            Err(Error::Invalid(message)) => bad(message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/profilarr/changes/{identity}/apply`.
pub async fn apply_change(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    run_decide(state, ctx, identity, "apply").await
}

/// `POST /api/admin/profilarr/changes/{identity}/dismiss`.
pub async fn dismiss_change(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    run_decide(state, ctx, identity, "dismiss").await
}
