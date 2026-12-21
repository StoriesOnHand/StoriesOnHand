//! Read-only library browsing and stored catalog detail routes.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use soh_core::content_policy::ContentPolicies;

use crate::admin_routes::{json_error, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

fn table_exists(conn: &Connection, table: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [table],
        |row| row.get(0),
    )
}

fn downloads_enabled(conn: &Connection) -> rusqlite::Result<bool> {
    if !table_exists(conn, "engine_setting")? {
        return Ok(false);
    }
    let value: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='enabled'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value.as_deref() == Some("true"))
}

fn request_summary(conn: &Connection, request_id: i64) -> rusqlite::Result<Value> {
    if table_exists(conn, "request_approval")? {
        let approval: Option<String> = conn
            .query_row(
                "SELECT state FROM request_approval WHERE request_id=?",
                [request_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(state @ ("pending" | "declined")) = approval.as_deref() {
            let message = if state == "pending" {
                "Waiting for administrator approval."
            } else {
                "This request was declined by an administrator."
            };
            return Ok(json!({"state":state,"progress":0,"message":message,"total":0,"ready":0}));
        }
    }
    if !table_exists(conn, "acquisition_job")? || !table_exists(conn, "job_subscription")? {
        return Ok(saved_summary());
    }
    let mut stmt = conn.prepare(
        "SELECT j.state,j.progress,j.message,j.unit_key FROM acquisition_job j
         JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0
         AND j.state<>'expanded' AND j.unit_key NOT LIKE 'season-pack:%' ORDER BY j.id",
    )?;
    let rows: Vec<(String, f64, String, String)> = stmt
        .query_map([request_id], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    if rows.is_empty() {
        return Ok(saved_summary());
    }
    let units: Vec<_> = {
        let without_title: Vec<_> = rows.iter().filter(|row| row.3 != "title").collect();
        if without_title.is_empty() {
            rows.iter().collect()
        } else {
            without_title
        }
    };
    let total = units.len();
    let ready = units.iter().filter(|row| row.0 == "available").count();
    let states: Vec<&str> = rows.iter().map(|row| row.0.as_str()).collect();
    let state = if ready == units.len() {
        "available"
    } else if ready > 0 {
        "partial"
    } else {
        [
            "downloading",
            "importing",
            "retrying",
            "queued",
            "searching",
            "expanding",
            "manual",
            "waiting",
            "blocked",
            "failed",
            "uncertain",
            "submitting",
            "monitoring",
            "paused",
            "removed",
        ]
        .into_iter()
        .find(|candidate| states.contains(candidate))
        .unwrap_or("waiting")
    };
    let progress = units.iter().map(|row| row.1).sum::<f64>() / total as f64;
    let message = if rows.len() == 1 {
        rows[0].2.clone()
    } else {
        let label = if units[0].3.starts_with("chapter:") {
            "chapters"
        } else {
            "episodes"
        };
        format!(
            "{ready} of {total} {label} ready{}",
            if states.contains(&"monitoring") {
                " · series is still monitored"
            } else {
                ""
            }
        )
    };
    Ok(json!({"state":state,"progress":progress,"message":message,"total":total,"ready":ready}))
}

fn saved_summary() -> Value {
    json!({"state":"saved","progress":0,"message":"Saved before downloads were enabled. Use Start request to begin.","total":0,"ready":0})
}

fn availability(summary: &Value) -> (&'static str, bool) {
    let ready = summary.get("ready").and_then(Value::as_i64).unwrap_or(0);
    let total = summary.get("total").and_then(Value::as_i64).unwrap_or(0);
    let current = ready > 0
        && (summary.get("state").and_then(Value::as_str) == Some("available")
            || (total > 0 && ready >= total));
    if current {
        ("available", true)
    } else if ready > 0 {
        ("partial", true)
    } else {
        ("missing", false)
    }
}

fn permitted(conn: &Connection, user_id: i64, item: &Value) -> Result<bool, ()> {
    let policies = ContentPolicies::new(conn).map_err(|_| ())?;
    let policy = policies.get(user_id).map_err(|_| ())?;
    policies.permits(&policy, item).map_err(|_| ())
}

fn library_item(
    conn: &Connection,
    user_id: i64,
    request_id: i64,
    catalog_id: i64,
    raw: &str,
) -> Result<Option<Value>, ()> {
    let mut item: Value = serde_json::from_str(raw).map_err(|_| ())?;
    if !permitted(conn, user_id, &item)? {
        return Ok(None);
    }
    let summary = request_summary(conn, request_id).map_err(|_| ())?;
    let (status, in_library) = availability(&summary);
    let object = item.as_object_mut().ok_or(())?;
    object.insert("catalogId".into(), json!(catalog_id));
    object.insert("requestId".into(), json!(request_id));
    for key in ["state", "ready", "total", "message"] {
        object.insert(key.into(), summary.get(key).cloned().unwrap_or(Value::Null));
    }
    object.entry("cover").or_insert(Value::Null);
    object.insert("inLibrary".into(), json!(in_library));
    object.insert("availability".into(), json!(status));
    object.insert("requestedGlobally".into(), json!(true));
    Ok(Some(item))
}

/// `GET /api/library`.
pub async fn browse(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let kind = query
        .get("kind")
        .filter(|value| !value.is_empty() && value.as_str() != "all")
        .cloned();
    if kind
        .as_deref()
        .is_some_and(|value| !soh_core::library::KINDS.contains(&value))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let tab = query.get("tab").cloned().unwrap_or_else(|| "all".into());
    if !matches!(
        tab.as_str(),
        "all" | "available" | "partial" | "missing" | "watchlist"
    ) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a library view.");
    }
    let page = match query
        .get("page")
        .map(String::as_str)
        .unwrap_or("1")
        .parse::<usize>()
    {
        Ok(value) if (1..=10_000).contains(&value) => value,
        _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid request page."),
    };
    let per_page = match query
        .get("per_page")
        .map(String::as_str)
        .unwrap_or("40")
        .parse::<usize>()
    {
        Ok(value) if (1..=100).contains(&value) => value,
        _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid request page."),
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, ()> {
        let conn = db.read().map_err(|_| ())?;
        let has_watchlist = table_exists(&conn, "watchlist").map_err(|_| ())?;
        let mut stmt = conn.prepare(
            "SELECT r.id,c.id,c.metadata FROM request r JOIN catalog c ON c.id=r.catalog_id
             WHERE r.owner_id=? AND (? IS NULL OR c.kind=? OR EXISTS(SELECT 1 FROM json_each(c.metadata,'$.categories') WHERE value=?))
             ORDER BY r.created_at DESC,r.id DESC",
        ).map_err(|_| ())?;
        let rows = stmt.query_map(params![user.id, kind, kind, kind], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?))
        }).map_err(|_| ())?;
        let mut items = Vec::new();
        for row in rows {
            let (request_id, catalog_id, raw) = row.map_err(|_| ())?;
            let Some(item) = library_item(&conn, user.id, request_id, catalog_id, &raw)? else { continue };
            let status = item.get("availability").and_then(Value::as_str).unwrap_or("missing");
            let selected = match tab.as_str() {
                "all" => true,
                "watchlist" if has_watchlist => conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM watchlist WHERE user_id=? AND catalog_id=?)",
                    params![user.id, catalog_id], |row| row.get::<_, bool>(0),
                ).map_err(|_| ())?,
                "watchlist" => false,
                other => status == other,
            };
            if selected { items.push(item); }
        }
        let total = items.len();
        let total_pages = std::cmp::max(1, total.div_ceil(per_page));
        let page = page.min(total_pages);
        let offset = (page - 1) * per_page;
        let page_items: Vec<Value> = items.into_iter().skip(offset).take(per_page).collect();
        Ok(json!({
            "items":page_items,"collections":[],"downloadsEnabled":downloads_enabled(&conn).map_err(|_| ())?,
            "page":page,"perPage":per_page,"hasMore":offset + per_page < total,"total":total,"totalPages":total_pages
        }))
    }).await {
        Ok(Ok(value)) => Json(value).into_response(),
        _ => internal(),
    }
}

/// `GET /api/catalog/{identity}` using stored metadata and SQLite state.
pub async fn detail(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let variant = query
        .get("variant")
        .cloned()
        .unwrap_or_else(|| "standard".into());
    if !matches!(variant.as_str(), "standard" | "4k") {
        return json_error(StatusCode::BAD_REQUEST, "Choose HD or 4K.");
    }
    let db = state.db.clone();
    let config = state.config.clone();
    let tmdb_key = crate::discover_routes::key(&state).await;
    match tokio::task::spawn_blocking(move || -> Result<Option<Value>, ()> {
        let mut conn = db.read().map_err(|_| ())?;
        let raw: Option<String> = conn.query_row("SELECT metadata FROM catalog WHERE id=?", [identity], |row| row.get(0)).optional().map_err(|_| ())?;
        let Some(raw) = raw else { return Ok(None) };
        let mut item: Value = serde_json::from_str(&raw).map_err(|_| ())?;
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("").to_string();
        let seasons_missing = matches!(kind.as_str(), "tv" | "anime")
            && item.get("seasonList").and_then(Value::as_array).is_none_or(|rows| rows.is_empty());
        let needs_details = item.get("detailsHydrated").and_then(Value::as_bool) != Some(true) || seasons_missing;
        if needs_details && !tmdb_key.is_empty() && matches!(kind.as_str(), "movie" | "tv" | "anime") {
            let catalog = soh_core::catalog::Catalog::new(tmdb_key);
            let hydrated = db.write(|c| Ok(soh_core::catalog_store::hydrate_video(c, identity, &catalog)));
            match hydrated {
                Ok(Ok(value)) => item = value,
                Ok(Err(error)) => eprintln!("catalog metadata hydration failed id={identity} reason={error:?}"),
                Err(_) => eprintln!("catalog metadata hydration write failed id={identity}"),
            }
            conn = db.read().map_err(|_| ())?;
        }
        if !permitted(&conn, user.id, &item)? { return Ok(Some(json!({"__forbidden":true}))); }
        let existing: Option<i64> = conn.query_row(
            "SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? ORDER BY (edition='any') DESC,id LIMIT 1",
            params![user.id, identity, variant], |row| row.get(0),
        ).optional().map_err(|_| ())?;
        let summary = existing.map(|id| request_summary(&conn, id)).transpose().map_err(|_| ())?;
        let (status, in_library) = summary.as_ref().map(availability).unwrap_or(("missing", false));
        let object = item.as_object_mut().ok_or(())?;
        object.insert("catalogId".into(), json!(identity));
        object.insert("inLibrary".into(), json!(in_library));
        object.insert("availability".into(), json!(status));
        object.insert("requestedGlobally".into(), json!(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM request WHERE catalog_id=?)", [identity], |row| row.get::<_, bool>(0),
        ).map_err(|_| ())?));
        let policies = ContentPolicies::new(&conn).map_err(|_| ())?;
        let audience = policies.rating_details(&item).map_err(|_| ())?;
        let watchlisted = table_exists(&conn, "watchlist").map_err(|_| ())? && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM watchlist WHERE user_id=? AND catalog_id=?)",
            params![user.id, identity], |row| row.get::<_, bool>(0),
        ).map_err(|_| ())?;
        let request_language = soh_core::admin::preferences_policy(&conn, user.id).map_err(|_| ())?;
        let language_names: Map<String, Value> = soh_core::languages::LANGUAGES.iter()
            .map(|(code, name)| ((*code).to_string(), json!(name))).collect();
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        let collection_available = kind == "movie" && item.get("movieCollection").is_some_and(|value| !value.is_null())
            || matches!(kind, "book" | "audiobook") && config.raw.get("hardcover_key").and_then(Value::as_str).is_some_and(|value| !value.is_empty());
        let season_selection: Value = existing.and_then(|rid| {
            conn.query_row("SELECT policy FROM request_tv_scope WHERE request_id=?", [rid], |row| row.get::<_, String>(0))
                .optional().ok().flatten().and_then(|raw| serde_json::from_str(&raw).ok())
        }).unwrap_or(Value::Null);
        Ok(Some(json!({
            "item":item,"audience":audience,"acquisitionPaused":false,"readers":[],"nativeBook":false,
            "metadataUnavailable":false,"watchlisted":watchlisted,"requested":existing.is_some(),"requestId":existing,
            "requestSummary":summary,"requestLanguage":request_language,"languageNames":language_names,
            "seasonSelection":season_selection,"collectionAvailable":collection_available
        })))
    }).await {
        Ok(Ok(Some(value))) if value.get("__forbidden") == Some(&Value::Bool(true)) => {
            json_error(StatusCode::FORBIDDEN, "Content is unavailable for this account")
        }
        Ok(Ok(Some(value))) => Json(value).into_response(),
        Ok(Ok(None)) => json_error(StatusCode::NOT_FOUND, "Search for this title again."),
        _ => internal(),
    }
}
