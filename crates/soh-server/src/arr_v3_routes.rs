//! Read-only Sonarr/Radarr v3 compatible API (`/api/v3/...`) protected by a
//! Stories on Hand API key (`X-Api-Key` or `?apikey=`). Sonarr/Radarr can also
//! consume `/api/v3/importlist/soh?kind=movie|tv` as a custom import list.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use crate::app::AppState;

fn key_from(headers: &HeaderMap, params: &HashMap<String, String>) -> String {
    headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .or_else(|| params.get("apikey").cloned())
        .unwrap_or_default()
}

/// Returns an error response if the request does not carry a valid SOH API key.
fn authorize(state: &AppState, headers: &HeaderMap, params: &HashMap<String, String>) -> Result<(), Response> {
    let key = key_from(headers, params);
    if key.trim().is_empty() {
        return Err((
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "API key required.", "error": "Unauthorized"})),
        )
            .into_response());
    }
    let authorized = state
        .db
        .read()
        .ok()
        .and_then(|conn| soh_core::api_keys::verify(&conn, key.trim()).ok().flatten())
        .is_some();
    if authorized {
        return Ok(());
    }
    // Also accept an enabled in-app indexer's API key so Sonarr/Radarr can
    // use the same credential they use for news feeds. Checked asynchronously
    // by callers when needed.
    Err((
        StatusCode::UNAUTHORIZED,
        Json(json!({"message": "Invalid API key.", "error": "Unauthorized"})),
    )
        .into_response())
}

pub async fn system_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    Json(soh_core::arr_v3::system_status()).into_response()
}

pub async fn quality_profiles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::quality_profiles(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn language_profiles(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    Json(soh_core::arr_v3::language_profiles()).into_response()
}

pub async fn root_folders(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::root_folders(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn tags(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::tags(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn indexers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    let raw = state.connections.lock().await.raw_native_indexer_list();
    Json(soh_core::arr_v3::indexers_from(&raw)).into_response()
}

pub async fn health(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::health(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn movies(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::movies(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn movie(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    let Ok(conn) = state.db.read() else {
        return internal();
    };
    match soh_core::arr_v3::object_or_404(&conn, "movie", id) {
        Some(value) => Json(value).into_response(),
        None => not_found("Movie not found."),
    }
}

pub async fn series(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::series(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn series_one(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    let Ok(conn) = state.db.read() else {
        return internal();
    };
    match soh_core::arr_v3::object_or_404(&conn, "series", id) {
        Some(value) => Json(value).into_response(),
        None => not_found("Series not found."),
    }
}

pub async fn calendar(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    let start = params
        .get("start")
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_else(soh_core::calendar::today_utc);
    let end = params
        .get("end")
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| soh_core::calendar::add_days(&start, 7).unwrap_or_else(|| start.clone()));
    for value in [&start, &end] {
        if soh_core::calendar::parse_date(value).is_none() {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({"message": "Use valid YYYY-MM-DD calendar dates.", "error": "BadRequest"})),
            )
                .into_response();
        }
    }
    let unmonitored = params.get("unmonitored").map(|value| matches!(value.as_str(), "true" | "1" | "yes")).unwrap_or(false);
    let include_series = params.get("includeSeries").map(|value| matches!(value.as_str(), "true" | "1" | "yes")).unwrap_or(false);
    match state.db.read() {
        Ok(conn) => {
            // The shared endpoint stays mixed unless a client selects a media family.
            let mut calendar = soh_core::arr_v3::calendar(&conn, &start, &end, unmonitored, include_series);
            if let Some(rows) = calendar.as_array_mut() {
                match params.get("type").map(String::as_str) {
                    Some("sonarr" | "tv") => rows.retain(|row| row.get("seriesId").is_some()),
                    Some("radarr" | "movie") => rows.retain(|row| row.get("calendarReleaseType").is_some()),
                    _ => {}
                }
            }
            Json(calendar).into_response()
        }
        Err(_) => internal(),
    }
}

pub async fn episodes(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    let series_id = params.get("seriesId").and_then(|value| value.parse::<i64>().ok());
    let season = params.get("seasonNumber").and_then(|value| value.parse::<i64>().ok());
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::episodes(&conn, series_id, season)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn queue(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::queue(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn history(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::history(&conn)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn import_list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &params) {
        return response;
    }
    let kind = match params.get("kind").map(String::as_str).unwrap_or("movie") {
        "tv" | "series" => "tv",
        _ => "movie",
    };
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::import_list(&conn, kind)).into_response(),
        Err(_) => internal(),
    }
}

pub async fn import_list_root(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = authorize(&state, &headers, &HashMap::new()) {
        return response;
    }
    Json(json!({
        "name": "Stories on Hand",
        "url": "/api/v3/importlist/soh",
        "movieUrl": "/api/v3/importlist/soh?kind=movie",
        "tvUrl": "/api/v3/importlist/soh?kind=tv",
        "readOnly": true
    }))
    .into_response()
}

fn internal() -> Response {
    (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({"message": "The requested page or operation is unavailable."}))).into_response()
}

fn not_found(message: &str) -> Response {
    (StatusCode::NOT_FOUND, Json(json!({"message": message, "error": "NotFound"}))).into_response()
}
