//! `GET /api/search`: local-catalog-first ranked search with progressive live
//! provider enrichment.
//!
//! First response for a `flow` returns local catalog hits immediately
//! (`pending: true`); provider results (TMDB / Open Library) are fetched in the
//! background and picked up by the next poll (`since=<revision>`). The classic
//! non-progressive call still runs everything synchronously for older clients
//! and tests.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::catalog::Catalog;
use soh_core::content_policy::ContentPolicies;
use soh_core::search as local;

use crate::admin_routes::{json_error, principal};
use crate::app::{AppState, SessionCtx};

const SESSION_TTL_SECS: u64 = 120;
const MAX_SESSIONS: usize = 48;
const LOCAL_LIMIT: usize = 160;

pub struct SearchSession {
    pub created: Instant,
    pub pending: bool,
    pub items: Vec<Value>,
    pub providers: Vec<Value>,
    pub revision: u64,
}

fn bad_request(message: &str) -> Response {
    json_error(StatusCode::BAD_REQUEST, message)
}

fn search_error(error: &soh_core::catalog::CatalogError) -> Response {
    let message = match error.reason() {
        Some("tmdb_missing") => "Movies, TV and anime need a TMDB connection. An administrator can add a TMDB API key or API Read Access Token in Settings → Connections → TMDB.",
        Some("tmdb_rejected") => "TMDB rejected its saved credential. An administrator should test or update the TMDB connection in Settings → Connections.",
        Some("tmdb_busy") => "TMDB is limiting requests. Please wait a moment and try again; existing files are unchanged.",
        Some("tmdb_unreachable") => "The server could not reach TMDB. Check the TMDB connection and outbound network access in Settings → Connections.",
        _ => "This catalog is temporarily unavailable. Please try again.",
    };
    json_error(StatusCode::SERVICE_UNAVAILABLE, message)
}

fn provider_names(enabled: &[String]) -> Vec<String> {
    let mut names = Vec::new();
    if enabled.iter().any(|kind| matches!(kind.as_str(), "movie" | "tv" | "anime")) {
        names.push("Movies and shows".to_string());
    }
    if enabled.iter().any(|kind| matches!(kind.as_str(), "book" | "audiobook" | "comic")) {
        names.push("Books".to_string());
    }
    names
}

fn permitted_items(
    conn: &rusqlite::Connection,
    user_id: i64,
    items: Vec<Value>,
    enabled: &HashSet<String>,
) -> Vec<Value> {
    let Ok(policies) = ContentPolicies::new(conn) else {
        return Vec::new();
    };
    let Ok(policy) = policies.get(user_id) else {
        return Vec::new();
    };
    let blocked = soh_core::community::Community::new(conn).blocks().unwrap_or_default();
    items
        .into_iter()
        .filter(|item| {
            let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
            if !enabled.contains(kind) {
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
        .collect()
}

fn local_items(
    conn: &rusqlite::Connection,
    user_id: i64,
    query: &str,
    kind: &str,
    enabled: &[String],
) -> Vec<Value> {
    let enabled_set: HashSet<String> = enabled.iter().cloned().collect();
    let kinds: Vec<&str> = if kind == "all" {
        enabled.iter().map(String::as_str).collect()
    } else {
        enabled
            .iter()
            .filter(|value| value.as_str() == kind)
            .map(String::as_str)
            .collect()
    };
    let hits = local::local_search(conn, query, &kinds, LOCAL_LIMIT).unwrap_or_default();
    permitted_items(conn, user_id, hits, &enabled_set)
}

fn visible_kinds(conn: &rusqlite::Connection) -> Vec<String> {
    soh_core::auth::visible_media_kinds(conn).unwrap_or_default()
}

async fn tmdb_key(state: &Arc<AppState>) -> String {
    let connections = state.connections.lock().await;
    connections
        .current("tmdb")
        .ok()
        .and_then(|m| m.get("api_key").and_then(Value::as_str).map(String::from))
        .unwrap_or_default()
}

fn local_providers(items: &[Value]) -> Vec<Value> {
    if items.is_empty() {
        Vec::new()
    } else {
        vec![json!({"name":"Your catalog","available":true})]
    }
}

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
    if let Some((provider, id)) = crate::catalog_routes::lookup_params(&Value::Null, &query) {
        return crate::catalog_routes::typed_lookup(&state, user.id, &provider, &id).await;
    }
    let length = q.chars().count();
    if !(2..=150).contains(&length) {
        return bad_request("Enter at least two characters to search.");
    }
    let kind = query.get("kind").cloned().unwrap_or_else(|| "all".into());
    if kind != "all" && !soh_core::catalog::ALL_KINDS.contains(&kind.as_str()) {
        return bad_request("Choose a media type.");
    }
    if crate::app::demo_enabled(&state) {
        return demo_search(state, user.id, q, kind).await;
    }
    let progressive = query.get("progressive").is_some_and(|value| value == "1" || value == "true");
    let flow = query.get("flow").cloned().unwrap_or_default();
    if progressive && !flow.is_empty() {
        let since = query.get("since").and_then(|value| value.parse::<u64>().ok());
        return progressive_search(state, user.id, q, kind, flow, since).await;
    }
    synchronous_search(state, user.id, q, kind).await
}

async fn demo_search(state: Arc<AppState>, user_id: i64, q: String, kind: String) -> Response {
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let enabled = visible_kinds(&conn);
        let mut items = local_items(&conn, user_id, &q, &kind, &enabled);
        local::annotate_with_config(&conn, &mut items, &config);
        let providers = local_providers(&items);
        Ok(json!({"items": items, "providers": providers, "pending": false}))
    })
    .await;
    match outcome {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
    }
}

async fn synchronous_search(
    state: Arc<AppState>,
    user_id: i64,
    q: String,
    kind: String,
) -> Response {
    let tmdb_key = tmdb_key(&state).await;
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let outcome = tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let enabled = visible_kinds(&conn);
        let enabled_set: HashSet<String> = enabled.iter().cloned().collect();
        let local_hits = local_items(&conn, user_id, &q, &kind, &enabled);
        let mut providers = local_providers(&local_hits);
        let enabled_refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
        let catalog = Catalog::new(tmdb_key).with_cache(db.clone());
        let mut merged = local_hits;
        match catalog.search(&q, &kind, false, Some(&enabled_refs)) {
            Ok(result) => {
                let live = permitted_items(&conn, user_id, result.items, &enabled_set);
                merged.extend(live);
                providers.extend(result.providers.into_iter().map(|p| json!({"name": p.name, "available": p.available})));
            }
            Err(error) => {
                if merged.is_empty() {
                    return Err(search_error(&error));
                }
                providers.push(json!({"name":"Movies and shows","available":false}));
            }
        }
        let merged = local::rank_items(&q, merged);
        drop(conn);
        let merged = soh_core::catalog_store::store_items(&db, merged)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let mut merged = merged;
        local::annotate_with_config(&conn, &mut merged, &config);
        Ok(json!({"items": merged, "providers": providers, "pending": false}))
    })
    .await;
    match outcome {
        Ok(Ok(value)) => Json(value).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
    }
}

async fn progressive_search(
    state: Arc<AppState>,
    user_id: i64,
    q: String,
    kind: String,
    flow: String,
    since: Option<u64>,
) -> Response {
    let now = Instant::now();
    {
        let mut sessions = state.search_sessions.lock().await;
        sessions.retain(|_, session| now.duration_since(session.created).as_secs() < SESSION_TTL_SECS);
        if sessions.len() > MAX_SESSIONS {
            let oldest = sessions
                .iter()
                .min_by_key(|(_, session)| session.created)
                .map(|(key, _)| key.clone());
            if let Some(key) = oldest {
                sessions.remove(&key);
            }
        }
        if let Some(session) = sessions.get(&flow) {
            if let Some(since) = since {
                if session.pending {
                    return Json(json!({
                        "items": [],
                        "providers": [],
                        "pending": true,
                        "pendingProviders": [],
                        "revision": session.revision,
                        "unchanged": true,
                        "retryAfterMs": 200,
                    }))
                    .into_response();
                }
                if since >= session.revision {
                    return Json(json!({
                        "items": [],
                        "providers": session.providers,
                        "pending": false,
                        "revision": session.revision,
                        "unchanged": true,
                    }))
                    .into_response();
                }
                return Json(json!({
                    "items": session.items,
                    "providers": session.providers,
                    "pending": false,
                    "revision": session.revision,
                    "unchanged": false,
                }))
                .into_response();
            }
        }
    }

    // First call for this flow: local catalog hits straight away.
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let q_local = q.clone();
    let kind_local = kind.clone();
    let local_outcome = tokio::task::spawn_blocking(move || -> Result<(Vec<Value>, Vec<String>), ()> {
        let conn = db.read().map_err(|_| ())?;
        let enabled = visible_kinds(&conn);
        let mut items = local_items(&conn, user_id, &q_local, &kind_local, &enabled);
        local::annotate_with_config(&conn, &mut items, &config);
        Ok((items, provider_names(&enabled)))
    })
    .await;
    let (items, pending_providers) = match local_outcome {
        Ok(Ok(value)) => value,
        _ => (Vec::new(), Vec::new()),
    };
    let providers = local_providers(&items);
    {
        let mut sessions = state.search_sessions.lock().await;
        sessions.insert(
            flow.clone(),
            SearchSession {
                created: Instant::now(),
                pending: true,
                items: Vec::new(),
                providers: Vec::new(),
                revision: 1,
            },
        );
    }
    let task_state = state.clone();
    let task_q = q.clone();
    let task_kind = kind.clone();
    let task_flow = flow.clone();
    tokio::spawn(async move {
        let key = tmdb_key(&task_state).await;
        let config = task_state.connections.lock().await.raw_config();
        let db = task_state.db.clone();
        let q_inner = task_q.clone();
        let kind_inner = task_kind.clone();
        let completed = tokio::task::spawn_blocking(move || -> Result<(Vec<Value>, Vec<Value>), ()> {
            let conn = db.read().map_err(|_| ())?;
            let enabled = visible_kinds(&conn);
            let enabled_set: HashSet<String> = enabled.iter().cloned().collect();
            let local_hits = local_items(&conn, user_id, &q_inner, &kind_inner, &enabled);
            let mut providers = local_providers(&local_hits);
            let enabled_refs: Vec<&str> = enabled.iter().map(String::as_str).collect();
            let catalog = Catalog::new(key).with_cache(db.clone());
            let mut merged = local_hits;
            match catalog.search(&q_inner, &kind_inner, false, Some(&enabled_refs)) {
                Ok(result) => {
                    let live = permitted_items(&conn, user_id, result.items, &enabled_set);
                    merged.extend(live);
                    providers.extend(result.providers.into_iter().map(|p| json!({"name": p.name, "available": p.available})));
                }
                Err(_) => {
                    providers.push(json!({"name":"Movies and shows","available":false}));
                }
            }
            let merged = local::rank_items(&q_inner, merged);
            drop(conn);
            let merged = soh_core::catalog_store::store_items(&db, merged).map_err(|_| ())?;
            let conn = db.read().map_err(|_| ())?;
            let mut merged = merged;
            local::annotate_with_config(&conn, &mut merged, &config);
            Ok((merged, providers))
        })
        .await;
        let mut sessions = task_state.search_sessions.lock().await;
        if let Some(session) = sessions.get_mut(&task_flow) {
            session.pending = false;
            session.revision = 2;
            if let Ok(Ok((items, providers))) = completed {
                session.items = items;
                session.providers = providers;
            }
        }
    });

    Json(json!({
        "items": items,
        "providers": providers,
        "pending": true,
        "pendingProviders": pending_providers,
        "revision": 1,
        "retryAfterMs": 200,
    }))
    .into_response()
}
