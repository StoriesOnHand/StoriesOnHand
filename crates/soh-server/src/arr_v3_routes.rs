//! Read-only Sonarr/Radarr v3 compatible API (`/api/v3/...`) protected by a
//! Stories on Hand API key (`X-Api-Key` or `?apikey=`). Sonarr/Radarr can also
//! consume `/api/v3/importlist/soh?kind=movie|tv` as a custom import list.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, Query, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Json, Router};
use serde_json::json;

use crate::app::AppState;

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Movies,
    Episodes,
}

/// Calendar clients append `/api/v3/...` to a configurable server URL. Share
/// discovery and media handlers, not the rest of the application or its queue.
pub(crate) fn routes() -> Router<Arc<AppState>> {
    let common = Router::new()
        .route("/system/status", get(system_status))
        .route("/qualityprofile", get(quality_profiles))
        .route("/languageprofile", get(language_profiles))
        .route("/rootfolder", get(root_folders))
        .route("/tag", get(tags))
        .route("/health", get(health))
        .route("/calendar", get(calendar));
    let films = Router::new()
        .route("/movie", get(movies))
        .route("/movie/{identity}", get(movie));
    let shows = Router::new()
        .route("/series", get(series))
        .route("/series/{identity}", get(series_one))
        .route("/episode", get(episodes));
    let shared = common
        .clone()
        .merge(films.clone())
        .merge(shows.clone())
        .route("/indexer", get(indexers))
        .route("/queue", get(queue))
        .route("/history", get(history))
        .route("/importlist/soh", get(import_list))
        .route("/importlist", get(import_list_root))
        .route("/importlist/schema", get(import_list_root));
    Router::new()
        .nest("/api/v3", shared)
        .nest(
            "/radarr/api/v3",
            common.clone().merge(films).layer(Extension(Family::Movies)),
        )
        .nest(
            "/sonarr/api/v3",
            common.merge(shows).layer(Extension(Family::Episodes)),
        )
        .route_layer(middleware::from_fn(require_key))
}

/// Only the outer guard can supply a verified key. A signed-in browser, local
/// bypass or demo user is not a v3 client. Don't parse credentials or update
/// key usage a second time in individual routes.
async fn require_key(request: Request, next: Next) -> Response {
    if request
        .extensions()
        .get::<soh_core::api_keys::VerifiedKey>()
        .is_none()
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "API key required.", "error": "Unauthorized"})),
        )
            .into_response();
    }
    next.run(request).await
}

async fn system_status() -> Response {
    Json(soh_core::arr_v3::system_status()).into_response()
}

async fn quality_profiles(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::quality_profiles(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn language_profiles() -> Response {
    Json(soh_core::arr_v3::language_profiles()).into_response()
}

async fn root_folders(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::root_folders(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn tags(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::tags(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn indexers(State(state): State<Arc<AppState>>) -> Response {
    let raw = state.connections.lock().await.raw_native_indexer_list();
    Json(soh_core::arr_v3::indexers_from(&raw)).into_response()
}

async fn health(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::health(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn movies(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::movies(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn movie(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> Response {
    let Ok(conn) = state.db.read() else {
        return internal();
    };
    match soh_core::arr_v3::object_or_404(&conn, "movie", id) {
        Some(value) => Json(value).into_response(),
        None => not_found("Movie not found."),
    }
}

async fn series(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::series(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn series_one(State(state): State<Arc<AppState>>, Path(id): Path<i64>) -> Response {
    let Ok(conn) = state.db.read() else {
        return internal();
    };
    match soh_core::arr_v3::object_or_404(&conn, "series", id) {
        Some(value) => Json(value).into_response(),
        None => not_found("Series not found."),
    }
}

async fn calendar(
    State(state): State<Arc<AppState>>,
    client: Option<Extension<Family>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let selected = match params.get("type").map(String::as_str) {
        Some("sonarr" | "tv") => Some(Family::Episodes),
        Some("radarr" | "movie") => Some(Family::Movies),
        _ => None,
    };
    let family = client.map(|Extension(family)| family);
    if family.is_some() && params.contains_key("type") && selected != family {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"message": "Calendar type does not match the client URL.", "error": "BadRequest"})),
        )
            .into_response();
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
            let mut calendar = soh_core::arr_v3::calendar(&conn, &start, &end, unmonitored, include_series);
            if let Some(rows) = calendar.as_array_mut() {
                match family.or(selected) {
                    Some(Family::Episodes) => rows.retain(|row| row.get("seriesId").is_some()),
                    Some(Family::Movies) => {
                        rows.retain(|row| row.get("calendarReleaseType").is_some())
                    }
                    None => {}
                }
            }
            Json(calendar).into_response()
        }
        Err(_) => internal(),
    }
}

async fn episodes(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let series_id = params.get("seriesId").and_then(|value| value.parse::<i64>().ok());
    let season = params.get("seasonNumber").and_then(|value| value.parse::<i64>().ok());
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::episodes(&conn, series_id, season)).into_response(),
        Err(_) => internal(),
    }
}

async fn queue(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::queue(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn history(State(state): State<Arc<AppState>>) -> Response {
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::history(&conn)).into_response(),
        Err(_) => internal(),
    }
}

async fn import_list(
    State(state): State<Arc<AppState>>,
    Query(params): Query<HashMap<String, String>>,
) -> Response {
    let kind = match params.get("kind").map(String::as_str).unwrap_or("movie") {
        "tv" | "series" => "tv",
        _ => "movie",
    };
    match state.db.read() {
        Ok(conn) => Json(soh_core::arr_v3::import_list(&conn, kind)).into_response(),
        Err(_) => internal(),
    }
}

async fn import_list_root() -> Response {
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
