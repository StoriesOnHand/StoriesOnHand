//! Search/discovery routes backed by the ported catalog adapters.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::catalog::Catalog;
use soh_core::content_policy::ContentPolicies;

use crate::admin_routes::{json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

fn bad_request(message: &str) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

/// `GET /api/search`: same contract as the Python route for the movie, TV,
/// anime and book providers.
pub async fn search(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let q = query.get("q").cloned().unwrap_or_default().trim().to_string();
    // Typed ID search alias: `/api/search?tmdbId=603` or `?isbn=...` uses the
    // same external-ID resolver as `/api/catalog/lookup`.
    if let Some((provider, id)) = lookup_params(&Value::Null, &query) {
        return typed_lookup(&state, user.id, &provider, &id).await;
    }
    let length = q.chars().count();
    if !(2..=150).contains(&length) {
        return bad_request("Enter at least two characters to search.");
    }
    let kind = query.get("kind").cloned().unwrap_or_else(|| "all".into());
    if kind != "all" && !soh_core::catalog::ALL_KINDS.contains(&kind.as_str()) {
        return bad_request("Choose a media type.");
    }
    let tmdb_key = {
        let connections = state.connections.lock().await;
        connections
            .current("tmdb")
            .ok()
            .and_then(|m| m.get("api_key").and_then(Value::as_str).map(String::from))
            .unwrap_or_default()
    };
    let db = state.db.clone();
    let kind_for_blocking = kind.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let visible = soh_core::auth::visible_media_kinds(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let enabled: Vec<&str> = visible.iter().map(String::as_str).collect();
        let catalog = Catalog::new(tmdb_key).with_cache(db.clone());
        let mut result = catalog
            .search(&q, &kind_for_blocking, false, Some(&enabled))
            .map_err(|error| {
                let message = match error.reason() {
                    Some("tmdb_missing") => "Movies, TV and anime need a TMDB connection. An administrator can add a TMDB API key or API Read Access Token in Settings → Connections → TMDB.",
                    Some("tmdb_rejected") => "TMDB rejected its saved credential. An administrator should test or update the TMDB connection in Settings → Connections.",
                    Some("tmdb_busy") => "TMDB is limiting requests. Please wait a moment and try again; existing files are unchanged.",
                    Some("tmdb_unreachable") => "The server could not reach TMDB. Check the TMDB connection and outbound network access in Settings → Connections.",
                    _ => "This catalog is temporarily unavailable. Please try again.",
                };
                json_error(StatusCode::SERVICE_UNAVAILABLE, message)
            })?;
        let local_kinds: Vec<&str> = if matches!(kind_for_blocking.as_str(), "manga" | "manhwa" | "webtoon") {
            vec![kind_for_blocking.as_str()]
        } else if kind_for_blocking == "all" {
            enabled
                .iter()
                .copied()
                .filter(|value| matches!(*value, "manga" | "manhwa" | "webtoon"))
                .collect()
        } else {
            Vec::new()
        };
        if !local_kinds.is_empty() {
            let local = soh_core::catalog_store::local_reading_items(&conn, &local_kinds, Some(&q), 200)
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
            if !local.is_empty() {
                result.items.extend(local);
                result.providers.push(soh_core::catalog::ProviderStatus {
                    name: "Illustrated reading".to_string(),
                    available: true,
                });
            }
        }
        let policies = ContentPolicies::new(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let policy = policies
            .get(user.id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let blocked = soh_core::community::Community::new(&conn)
            .blocks()
            .unwrap_or_default();
        let visible_set: HashSet<&str> = enabled.into_iter().collect();
        let items: Vec<Value> = result
            .items
            .into_iter()
            .filter(|item| {
                let item_kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
                if !visible_set.contains(item_kind) {
                    return false;
                }
                let reference = item
                    .get("ref")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| soh_core::catalog::catalog_ref(item));
                if blocked.contains(&reference) {
                    return false;
                }
                policies.permits(&policy, item).unwrap_or(false)
            })
            .collect();
        drop(conn);
        let items = soh_core::catalog_store::store_items(&db, items)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        Ok(json!({"items": items, "providers": result.providers}))
    })
    .await;
    match outcome {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
    }
}

/// Extract a provider + ID from explicit `type`/`provider` + `id` keys or from
/// any provider-named key such as `{"isbn": "..."}` / `?imdbId=...`.
pub(crate) fn lookup_params(body: &Value, query: &HashMap<String, String>) -> Option<(String, String)> {
    let body_get = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let query_get = |key: &str| {
        query
            .get(key)
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    let provider = body_get("type")
        .or_else(|| body_get("provider"))
        .or_else(|| query_get("type"))
        .or_else(|| query_get("provider"));
    let id = body_get("id")
        .or_else(|| body_get("externalId"))
        .or_else(|| body_get("value"))
        .or_else(|| query_get("id"))
        .or_else(|| query_get("externalId"))
        .or_else(|| query_get("value"))
        .or_else(|| query_get("q"));
    if let (Some(provider), Some(id)) = (provider, id) {
        return Some((provider, id));
    }
    // Provider-named keys, case/separator insensitive: imdb, imdbId, tmdb_id...
    for (key, value) in query {
        let Some(provider) = soh_core::external_ids::normalize_provider(key) else {
            continue;
        };
        let id = value.trim();
        if !id.is_empty() {
            return Some((provider.to_string(), id.to_string()));
        }
    }
    if let Some(object) = body.as_object() {
        for (key, value) in object {
            let Some(provider) = soh_core::external_ids::normalize_provider(key) else {
                continue;
            };
            let id = match value {
                Value::String(text) => text.trim().to_string(),
                Value::Number(number) => number.to_string(),
                _ => String::new(),
            };
            if !id.is_empty() {
                return Some((provider.to_string(), id));
            }
        }
    }
    None
}

pub(crate) async fn typed_lookup(
    state: &Arc<AppState>,
    user_id: i64,
    provider: &str,
    id: &str,
) -> Response {
    let db = state.db.clone();
    let provider = provider.to_string();
    let id = id.to_string();
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let rows = soh_core::external_ids::lookup(&conn, &provider, &id)
            .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?;
        let visible = soh_core::auth::visible_media_kinds(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let visible_set: HashSet<&str> = visible.iter().map(String::as_str).collect();
        let policies = ContentPolicies::new(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let policy = policies
            .get(user_id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let blocked = soh_core::community::Community::new(&conn)
            .blocks()
            .unwrap_or_default();
        let normalized_provider =
            soh_core::external_ids::normalize_provider(&provider).unwrap_or("");
        let normalized_id =
            soh_core::external_ids::normalize_id(normalized_provider, &id).unwrap_or_else(|_| id.clone());
        let items: Vec<Value> = rows
            .into_iter()
            .filter(|item| {
                let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
                if !visible_set.contains(kind) {
                    return false;
                }
                let reference = item
                    .get("ref")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| soh_core::catalog::catalog_ref(item));
                if blocked.contains(&reference) {
                    return false;
                }
                policies.permits(&policy, item).unwrap_or(false)
            })
            .collect();
        if items.is_empty() {
            return Err(json_error(
                StatusCode::NOT_FOUND,
                &format!("No local title matches this {normalized_provider} ID."),
            ));
        }
        Ok(json!({
            "provider": normalized_provider,
            "id": normalized_id,
            "items": items,
            "providers": [{"name": "External ID lookup", "available": true}],
        }))
    })
    .await;
    match outcome {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
    }
}

/// `GET|POST /api/search/id` — typed external-ID search alias. Accepts
/// `type`/`provider` + `id`, a provider-named key (`isbn`, `imdbId`, ...) or
/// path-style query `?tmdb=603`.
pub async fn typed_search(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some((provider, id)) = lookup_params(&body, &query) else {
        return bad_request(
            "Provide an external ID type (isbn, asin, goodreads, tmdb, imdb, tvdb, anilist or musicbrainz) and an ID.",
        );
    };
    typed_lookup(&state, user.id, &provider, &id).await
}

/// `GET|POST /api/catalog/lookup` — resolve an external ID to local catalog
/// rows. Accepts `type`/`provider` + `id` (or a provider-named key).
pub async fn lookup(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some((provider, id)) = lookup_params(&body, &query) else {
        return bad_request(
            "Provide an external ID type (isbn, asin, goodreads, tmdb, imdb, tvdb, anilist or musicbrainz) and an ID.",
        );
    };
    typed_lookup(&state, user.id, &provider, &id).await
}
