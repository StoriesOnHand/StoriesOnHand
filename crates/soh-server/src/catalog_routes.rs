//! Search/discovery routes backed by the ported catalog adapters.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::catalog::Catalog;
use soh_core::content_policy::ContentPolicies;

use crate::admin_routes::{json_error, principal};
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
        let catalog = Catalog::new(tmdb_key);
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
