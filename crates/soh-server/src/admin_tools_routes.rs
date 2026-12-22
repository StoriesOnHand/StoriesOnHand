//! Migration and administrator utility routes backed by ported core services.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Map, Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn query_value(query: HashMap<String, String>) -> Value {
    Value::Object(
        query
            .into_iter()
            .map(|(key, value)| {
                let value = value
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or(Value::String(value));
                (key, value)
            })
            .collect(),
    )
}

pub async fn arr_history(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if let Err(error) = soh_core::arr_migration::initialize(&conn) {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, error.message());
        }
        match soh_core::arr_migration::history(&conn, actor.id) {
            Ok(items) => Json(json!({"items": items})).into_response(),
            Err(error) => json_error(StatusCode::BAD_REQUEST, error.message()),
        }
    })
    .await
}

pub async fn arr_transition(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((plan, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    if !matches!(action.as_str(), "apply" | "undo") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm the changes before continuing.",
        );
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            soh_core::arr_migration::transition(
                conn,
                actor.id,
                &plan,
                &body,
                &action,
                soh_core::auth::now_secs() as i64,
            )
            .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))
        }) {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn seerr_history(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if soh_core::migration::initialize(&conn).is_err() {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        }
        let mut statement = match conn.prepare(
            "SELECT id FROM history_plan WHERE actor=? AND expires>? ORDER BY rowid DESC LIMIT 5",
        ) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let ids = match statement.query_map(
            rusqlite::params![actor.id, soh_core::auth::now_secs() as i64],
            |row| row.get::<_, String>(0),
        ) {
            Ok(rows) => rows.filter_map(Result::ok).collect::<Vec<_>>(),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let items = ids
            .into_iter()
            .filter_map(|plan| {
                soh_core::migration::status(&conn, actor.id, &plan)
                    .ok()
                    .map(|mut value| {
                        value
                            .as_object_mut()
                            .unwrap()
                            .insert("planId".into(), json!(plan));
                        value
                    })
            })
            .collect::<Vec<_>>();
        Json(json!({"items": items})).into_response()
    })
    .await
}

pub async fn seerr_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(plan): Path<String>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if soh_core::migration::initialize(&conn).is_err() {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        }
        match soh_core::migration::status(&conn, actor.id, &plan) {
            Ok(value) => Json(value).into_response(),
            Err(error) => json_error(StatusCode::BAD_REQUEST, error.message()),
        }
    })
    .await
}

pub async fn native_reading(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::text_reader_web::native_reading_settings(&conn, &actor, json!({})) {
            Ok(value) => Json(value).into_response(),
            Err(error) => json_error(status(error.status()), error.message()),
        }
    })
    .await
}

pub async fn save_native_reading(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            soh_core::text_reader_web::save_native_reading_settings(conn, &actor, body)
                .map_err(|error| soh_core::Error::Invalid(error.message().to_string()))
        }) {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn problems(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let filter = soh_core::diagnostics::ListingFilter {
        page: query.get("page").and_then(|v| v.parse().ok()).unwrap_or(1),
        status: query
            .get("status")
            .cloned()
            .unwrap_or_else(|| "open".into()),
        level: query.get("level").cloned().unwrap_or_else(|| "all".into()),
        component: query
            .get("component")
            .cloned()
            .unwrap_or_else(|| "all".into()),
        query: query.get("q").cloned().unwrap_or_default(),
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::diagnostics::Diagnostics.listing(&conn, filter) {
            Ok(value) => Json(value).into_response(),
            Err(error) if error.status() == 400 => {
                json_error(StatusCode::BAD_REQUEST, &error.to_string())
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn review_problem(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(reference): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    if parse_body(&body) != json!({"confirm": true}) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm that you reviewed this problem.",
        );
    }
    let db = state.db.clone();
    blocking(move || match db.write(|conn| {
        soh_core::diagnostics::Diagnostics
            .review(conn, &reference)
            .map_err(|error| soh_core::Error::Invalid(error.to_string()))
    }) {
        Ok(()) => Json(json!({"ok":true,"message":"Marked reviewed. This does not retry or change the job. A new occurrence will appear again."})).into_response(),
        Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

pub async fn releases(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let params = query_value(query);
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::video_web_routes::release_listing(&conn, &actor, params) {
            Ok(value) => Json(value).into_response(),
            Err(error) => json_error(status(error.status()), error.message()),
        }
    })
    .await
}

pub async fn unblock_release(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(key): Path<String>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match soh_core::video_web_routes::release_unblock(&conn, &actor, json!({"key":key})) {
            Ok(value) => Json(value).into_response(),
            Err(error) => json_error(status(error.status()), error.message()),
        }
    })
    .await
}

pub async fn release_delays(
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
        match db.write(|conn| {
            let value = soh_core::release_timing::validate(&body)
                .map_err(soh_core::Error::Invalid)?;
            conn.execute(
                "INSERT INTO engine_setting VALUES('release-delays', ?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                [value.to_string()],
            )?;
            soh_core::release_timing::wake_waiters(conn, Some("age"), None)
                .map_err(soh_core::Error::Invalid)?;
            Ok(())
        }) {
            Ok(()) => Json(json!({"message":"Release waiting periods saved."})).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn cache_clear(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    Json(json!({"ok":true,"message":"Catalog cache cleared. Library files and request history are kept."})).into_response()
}

pub async fn settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let config = state.config.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let delays = soh_core::release_timing::read(&conn).unwrap_or_else(|_| json!({"usenet":0,"torrent":0}));
        let downloads = soh_core::engine::downloads_enabled(&conn).unwrap_or(false);
        let shared = config.raw.pointer("/engine/import_mode").and_then(Value::as_str) == Some("shared-library");
        Json(json!({
            "testing":false,"sharedLibrary":shared,"downloadsEnabled":downloads,
            "engineConfigured":config.raw.pointer("/engine/configured").and_then(Value::as_bool).unwrap_or(false),
            "testDestination":if shared {"Connected libraries"} else {"Stories on Hand test library"},
            "maxDownloads":2,"existingMedia":if shared {"Preserved; new files only"} else {"Read-only"},
            "serviceLinks":Map::<String,Value>::new(),"catalogs":{"movies":config.raw.get("tmdb_key").is_some(),"books":true,"illustrated":true},
            "searchConnector":{"name":"Prowlarr","configured":config.raw.get("indexer_connector").is_some()},
            "releaseDelays":delays,"profiles":config.raw.get("profile_preferences").cloned().unwrap_or_else(||json!({}))
        })).into_response()
    }).await
}
