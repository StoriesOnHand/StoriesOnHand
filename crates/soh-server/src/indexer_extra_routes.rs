//! Admin routes for sync profiles, app sync, per-indexer usage limits,
//! privacy-safe analytics and the dedicated TVDB change feed, plus Newznab /
//! Torznab API endpoints served from the in-app indexers.

use std::collections::HashMap;
use std::sync::Arc;

use axum::{Extension, Json};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn error_response(error: soh_core::Error) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::BAD_REQUEST);
    json_error(status, &error.to_string())
}

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

pub async fn profiles_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.connections.lock().await;
    match settings.indexer_profiles() {
        Ok(items) => Json(json!({"items": items, "profiles": items})).into_response(),
        Err(error) => error_response(error),
    }
}

pub async fn profile_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let replaces = payload.get("replaces").and_then(Value::as_str).map(str::to_string);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let saved = working.save_indexer_profile(&payload, replaces.as_deref())?;
        Ok::<_, soh_core::Error>((working, saved))
    })
    .await;
    match result {
        Ok(Ok((updated, saved))) => {
            *settings = updated;
            let items = settings.indexer_profiles().unwrap_or_default();
            Json(json!({"item": saved, "items": items, "profiles": items, "message": "Sync profile saved."})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => internal(),
    }
}

pub async fn profile_remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(name): Path<String>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.delete_indexer_profile(&name)?;
        Ok::<_, soh_core::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            *settings = updated;
            let items = settings.indexer_profiles().unwrap_or_default();
            Json(json!({"ok": true, "items": items, "profiles": items, "message": "Sync profile removed."})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => internal(),
    }
}

pub async fn apps_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.connections.lock().await;
    match settings.indexer_apps() {
        Ok(items) => {
            let runs = state
                .db
                .read()
                .ok()
                .map(|conn| soh_core::indexer_ops::recent_runs(&conn, 20))
                .unwrap_or_default();
            Json(json!({"items": items, "kinds": ["sonarr", "radarr", "prowlarr"], "runs": runs})).into_response()
        }
        Err(error) => error_response(error),
    }
}

pub async fn app_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let id = payload.get("id").and_then(Value::as_i64);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let saved = working.save_indexer_app(&payload, id)?;
        Ok::<_, soh_core::Error>((working, saved))
    })
    .await;
    match result {
        Ok(Ok((updated, saved))) => {
            *settings = updated;
            let items = settings.indexer_apps().unwrap_or_default();
            Json(json!({"item": saved, "items": items, "message": "App saved."})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => internal(),
    }
}

pub async fn app_remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.delete_indexer_app(id)?;
        Ok::<_, soh_core::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            *settings = updated;
            let items = settings.indexer_apps().unwrap_or_default();
            Json(json!({"ok": true, "items": items, "message": "App removed."})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => internal(),
    }
}

pub async fn app_test(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let app = {
        let settings = state.connections.lock().await;
        settings
            .raw_indexer_app_rows()
            .into_iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(id))
    };
    let Some(app) = app else {
        return json_error(StatusCode::NOT_FOUND, "Choose an existing app.");
    };
    let result = tokio::task::spawn_blocking(move || soh_core::indexer_ops::test_app(&app)).await;
    match result {
        Ok(value) => {
            let status = if value.get("ok").and_then(Value::as_bool) == Some(true) {
                StatusCode::OK
            } else {
                StatusCode::BAD_REQUEST
            };
            (status, Json(value)).into_response()
        }
        Err(_) => internal(),
    }
}

pub async fn apps_sync(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let (indexers, apps) = {
        let settings = state.connections.lock().await;
        if let Err(error) = settings.indexer_apps() {
            return error_response(error);
        }
        (settings.raw_native_indexer_list(), settings.raw_indexer_app_rows())
    };
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let conn = db.read().map_err(|_| "The database is unavailable.".to_string())?;
        Ok(soh_core::indexer_ops::run_sync(&conn, &indexers, &apps))
    })
    .await;
    match result {
        Ok(Ok(sync)) => {
            let runs = state
                .db
                .read()
                .ok()
                .map(|conn| soh_core::indexer_ops::recent_runs(&conn, 20))
                .unwrap_or_default();
            Json(json!({"ok": true, "sync": sync, "runs": runs})).into_response()
        }
        Ok(Err(message)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &message),
        Err(_) => internal(),
    }
}

pub async fn usage(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let day = params
        .get("day")
        .filter(|day| day.len() == 10 && day.chars().all(|c| c.is_ascii_digit() || c == '-'))
        .cloned()
        .unwrap_or_else(soh_core::indexer_ops::today);
    let Some(conn) = state.db.read().ok() else {
        return internal();
    };
    let report = soh_core::indexer_ops::usage_for_day(&conn, &day);
    let runs = soh_core::indexer_ops::recent_runs(&conn, 20);
    Json(json!({"day": day, "usage": report["usage"], "runs": runs})).into_response()
}

pub async fn usage_reset(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let indexer_id = payload.get("indexerId").and_then(Value::as_i64);
    let day = payload
        .get("day")
        .and_then(Value::as_str)
        .filter(|day| day.len() == 10)
        .map(str::to_string)
        .unwrap_or_else(soh_core::indexer_ops::today);
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> usize {
        db.write(|conn| Ok(soh_core::indexer_ops::reset_usage(conn, indexer_id, &day)))
            .unwrap_or(0)
    })
    .await;
    match result {
        Ok(cleared) => {
            let day_for_read = payload.get("day").and_then(Value::as_str).map(str::to_string).unwrap_or_else(soh_core::indexer_ops::today);
            let report = state
                .db
                .read()
                .ok()
                .map(|conn| soh_core::indexer_ops::usage_for_day(&conn, &day_for_read))
                .unwrap_or_else(|| json!({"usage": []}));
            Json(json!({"ok": true, "cleared": cleared, "day": day_for_read, "usage": report["usage"]})).into_response()
        }
        Err(_) => internal(),
    }
}

pub async fn analytics_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let days = params.get("days").and_then(|value| value.parse::<i64>().ok()).unwrap_or(30);
    let Some(conn) = state.db.read().ok() else {
        return internal();
    };
    Json(soh_core::analytics::summary(&conn, days)).into_response()
}

pub async fn analytics_set(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let Some(enabled) = payload.get("enabled").and_then(Value::as_bool) else {
        return json_error(StatusCode::BAD_REQUEST, "Send enabled true or false.");
    };
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        db.write(|conn| {
            soh_core::analytics::set_enabled(conn, enabled).map_err(soh_core::Error::Invalid)?;
            Ok(soh_core::analytics::summary(conn, 30))
        })
        .map_err(|_| "The analytics preference could not be saved.".to_string())
    })
    .await;
    match result {
        Ok(Ok(report)) => Json(json!({"ok": true, "message": if enabled { "Local analytics turned on." } else { "Local analytics turned off." }, "analytics": report})).into_response(),
        Ok(Err(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => internal(),
    }
}

pub async fn analytics_reset(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> usize {
        db.write(|conn| Ok(soh_core::analytics::reset(conn))).unwrap_or(0)
    })
    .await;
    match result {
        Ok(cleared) => Json(json!({"ok": true, "cleared": cleared})).into_response(),
        Err(_) => internal(),
    }
}

fn tvdb_status(conn: &rusqlite::Connection, configured: bool) -> Value {
    let recent = soh_core::tvdb_feed::recent_changes(conn, 50);
    json!({
        "configured": configured,
        "feedUrl": "https://api4.thetvdb.com/v4/updates",
        "cursor": recent["cursor"],
        "lastRun": recent["lastRun"],
        "changes": recent["changes"]
    })
}

pub async fn tvdb_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let key = state.connections.lock().await.tvdb_key();
    let Some(conn) = state.db.read().ok() else {
        return internal();
    };
    Json(tvdb_status(&conn, key.is_some())).into_response()
}

pub async fn tvdb_set_key(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let key = payload.get("apiKey").and_then(Value::as_str).unwrap_or("");
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let key_owned = key.to_string();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.save_tvdb_key(&key_owned)?;
        Ok::<_, soh_core::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            *settings = updated;
            let configured = settings.tvdb_key().is_some();
            drop(settings);
            let body = state
                .db
                .read()
                .ok()
                .map(|conn| tvdb_status(&conn, configured))
                .unwrap_or_else(|| json!({"configured": configured}));
            Json(json!({"ok": true, "message": if configured { "TVDB API key saved." } else { "TVDB API key cleared." }, "tvdb": body})).into_response()
        }
        Ok(Err(error)) => error_response(error),
        Err(_) => internal(),
    }
}

pub async fn tvdb_sync(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let key = state.connections.lock().await.tvdb_key();
    let Some(key) = key else {
        return json_error(StatusCode::BAD_REQUEST, "Configure a TVDB API key to use the TVDB change feed.");
    };
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        db.write(|conn| soh_core::tvdb_feed::sync(conn, &key, now).map_err(soh_core::Error::Service))
            .map_err(|error| error.to_string())
    })
    .await;
    match result {
        Ok(Ok(report)) => {
            let changes = state
                .db
                .read()
                .ok()
                .map(|conn| soh_core::tvdb_feed::recent_changes(&conn, 50))
                .unwrap_or_else(|| json!({"changes": []}));
            let ok = report.get("ok").and_then(Value::as_bool).unwrap_or(false);
            let status = if ok { StatusCode::OK } else { StatusCode::BAD_GATEWAY };
            (status, Json(json!({"ok": ok, "report": report, "changes": changes["changes"], "cursor": changes["cursor"], "lastRun": changes["lastRun"]}))).into_response()
        }
        Ok(Err(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => internal(),
    }
}

// ---------------------------------------------------------------------------
// Newznab / Torznab protocol endpoints
// ---------------------------------------------------------------------------

fn provided_key(params: &HashMap<String, String>, headers: &HeaderMap) -> String {
    params
        .get("apikey")
        .cloned()
        .or_else(|| headers.get("x-api-key").and_then(|v| v.to_str().ok()).map(str::to_string))
        .unwrap_or_default()
}

fn newznab_error(code: u16, description: &str) -> Response {
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<error code=\"{code}\" description=\"{}\" />\n",
        soh_core::indexer_ops::xml_escape(description)
    );
    (
        StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST),
        [(axum::http::header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

fn xml_response(body: String) -> Response {
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        body,
    )
        .into_response()
}

/// `GET /indexers/{identity}/api?t=...&apikey=...` — Newznab/Torznab feed for one indexer.
pub async fn newznab_one(
    State(state): State<Arc<AppState>>,
    Path(identity): Path<i64>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let key = provided_key(&params, &headers);
    if key.trim().is_empty() {
        return newznab_error(100, "Incorrect user credentials");
    }
    let indexer = {
        let settings = state.connections.lock().await;
        settings
            .raw_native_indexer_list()
            .into_iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(identity))
    };
    let Some(indexer) = indexer else {
        return newznab_error(100, "Incorrect user credentials");
    };
    let stored = indexer.get("api_key").and_then(Value::as_str).unwrap_or("");
    if stored.is_empty() || stored != key {
        return newznab_error(100, "Incorrect user credentials");
    }
    if indexer.get("enabled").and_then(Value::as_bool) == Some(false) {
        return newznab_error(101, "Indexer disabled");
    }
    let profiles = state.connections.lock().await.indexer_profiles().unwrap_or_default();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = db.read().ok();
        let conn_ref: Option<&rusqlite::Connection> = conn.as_ref().map(|c| &**c);
        soh_core::indexer_ops::feed_response(conn_ref, Some(&indexer), &[], &profiles, &params)
    })
    .await;
    match result {
        Ok(Ok(body)) => {
            if let Ok(conn) = state.db.read() {
                soh_core::analytics::record(&conn, "feed_request");
            }
            xml_response(body)
        }
        Ok(Err(message)) => newznab_error(900, &message),
        Err(_) => newznab_error(900, "The feed is unavailable."),
    }
}

/// `GET /api/v1/indexers/aggregate/api?...` — one feed across all enabled indexers.
pub async fn newznab_all(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let key = provided_key(&params, &headers);
    if key.trim().is_empty() {
        return newznab_error(100, "Incorrect user credentials");
    }
    let (indexers, profiles, authorized) = {
        let settings = state.connections.lock().await;
        let rows = settings.raw_native_indexer_list();
        let authorized = rows
            .iter()
            .any(|row| row.get("enabled").and_then(Value::as_bool).unwrap_or(true) && row.get("api_key").and_then(Value::as_str) == Some(key.as_str()));
        (rows, settings.indexer_profiles().unwrap_or_default(), authorized)
    };
    if !authorized {
        return newznab_error(100, "Incorrect user credentials");
    }
    let enabled: Vec<Value> = indexers
        .into_iter()
        .filter(|row| row.get("enabled").and_then(Value::as_bool).unwrap_or(true))
        .collect();
    let db = state.db.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = db.read().ok();
        let conn_ref: Option<&rusqlite::Connection> = conn.as_ref().map(|c| &**c);
        soh_core::indexer_ops::feed_response(conn_ref, None, &enabled, &profiles, &params)
    })
    .await;
    match result {
        Ok(Ok(body)) => {
            if let Ok(conn) = state.db.read() {
                soh_core::analytics::record(&conn, "feed_request");
            }
            xml_response(body)
        }
        Ok(Err(message)) => newznab_error(900, &message),
        Err(_) => newznab_error(900, "The feed is unavailable."),
    }
}
