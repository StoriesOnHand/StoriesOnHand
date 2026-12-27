//! Discovery, browsing, calendar, free-catalog and related member routes.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::catalog::{ALL_KINDS, Catalog};
use soh_core::content_policy::ContentPolicies;

use crate::admin_routes::{json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

pub(crate) fn tmdb_key(value: &soh_core::connections::ConnectionSettings) -> String {
    value
        .current("tmdb")
        .ok()
        .and_then(|v| v.get("api_key").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_default()
}

pub(crate) async fn key(state: &AppState) -> String {
    let connections = state.connections.lock().await;
    tmdb_key(&*connections)
}

fn catalog_error(error: soh_core::catalog::CatalogError) -> Response {
    let message = match error.reason() {
        Some("tmdb_missing") => {
            "Movies, TV and anime need a TMDB connection. An administrator can add a TMDB API key or API Read Access Token in Settings → Connections → TMDB."
        }
        Some("tmdb_rejected") => {
            "TMDB rejected its saved credential. An administrator should test or update the TMDB connection in Settings → Connections."
        }
        Some("tmdb_busy") => {
            "TMDB is limiting requests. Please wait a moment and try again; existing files are unchanged."
        }
        Some("tmdb_unreachable") => {
            "The server could not reach TMDB. Check the TMDB connection and outbound network access in Settings → Connections."
        }
        _ => "This catalog is temporarily unavailable. Please try again.",
    };
    json_error(StatusCode::SERVICE_UNAVAILABLE, message)
}

// Visible provider cards need local IDs before we can attach ownership and requests.
fn catalog_cards(db: &soh_core::db::Db, config: &Value, rows: Vec<Value>) -> Result<Vec<Value>, Response> {
    if rows.is_empty() {
        return Ok(rows);
    }
    let mut items = soh_core::catalog_store::store_items(db, rows)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    soh_core::search::annotate_with_config(&conn, &mut items, config);
    Ok(items)
}

// Keep the saved video catalog usable without a provider connection. Policy and
// block checks precede pagination; this read path must never re-store metadata.
fn saved_video_page(
    conn: &rusqlite::Connection,
    user_id: i64,
    kind: &str,
    page: usize,
    size: usize,
    config: &Value,
) -> Result<Value, Response> {
    let unavailable = |_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
    let mut statement = conn.prepare(
        "SELECT id,provider,provider_id,title,metadata FROM catalog WHERE kind=? ORDER BY id DESC LIMIT 1200",
    ).map_err(unavailable)?;
    let rows = statement.query_map([kind], |row| {
        let id: i64 = row.get(0)?;
        let provider: String = row.get(1)?;
        let key: String = row.get(2)?;
        let title: String = row.get(3)?;
        let raw: String = row.get(4)?;
        let mut item = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
        let Some(object) = item.as_object_mut() else { return Ok(None) };
        if object.get("kind").and_then(Value::as_str).is_some_and(|k| k != kind) {
            return Ok(None);
        }
        object.insert("catalogId".into(), json!(id));
        object.insert("kind".into(), json!(kind));
        object.insert("title".into(), json!(title));
        object.entry("provider").or_insert_with(|| json!(provider));
        object.entry("providerId").or_insert_with(|| json!(key));
        object.entry("ref").or_insert_with(|| json!(format!("{provider}:{kind}:{key}")));
        Ok(Some(item))
    }).map_err(unavailable)?.collect::<Result<Vec<_>, _>>().map_err(unavailable)?;
    let visible = visible_items(conn, user_id, rows.into_iter().flatten().collect())?;
    let total = visible.len().min(size * 20);
    let offset = (page - 1) * size;
    let mut items: Vec<_> = visible.into_iter().skip(offset).take(size).collect();
    soh_core::search::annotate_with_config(conn, &mut items, config);
    Ok(json!({
        "items":items,"source":"local","personalized":false,"matches":{},
        "page":page,"hasMore":offset+size<total,"total":total,"title":"Saved catalog",
    }))
}

fn visible_items(
    conn: &rusqlite::Connection,
    user_id: i64,
    rows: Vec<Value>,
) -> Result<Vec<Value>, Response> {
    let policies = ContentPolicies::new(conn)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policy = policies
        .get(user_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let blocked = soh_core::community::Community::new(conn)
        .blocks()
        .unwrap_or_default();
    Ok(rows
        .into_iter()
        .filter(|item| {
            let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
            !blocked.contains(reference) && policies.permits(&policy, item).unwrap_or(false)
        })
        .collect())
}

fn hidden(kind: &str, visible: &[String]) -> bool {
    !visible.iter().any(|v| v == kind)
}

/// GET /api/discover.
pub async fn discover(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let kind = query.get("kind").map(String::as_str).unwrap_or("movie");
    if !ALL_KINDS.contains(&kind) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let db = state.db.clone();
    let kind_owned = kind.to_string();
    let visibility = tokio::task::spawn_blocking(move || {
        db.read()
            .and_then(|c| soh_core::auth::visible_media_kinds(&c))
    })
    .await;
    let visible = match visibility {
        Ok(Ok(v)) => v,
        _ => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    let page = query
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    let size = query
        .get("per_page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(48);
    if query.contains_key("page") && (!(1..=20).contains(&page) || !(12..=60).contains(&size)) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a valid catalog page.");
    }
    if hidden(&kind_owned, &visible) {
        return Json(json!({"items":[],"personalized":false,"hidden":true,"hasMore":false,"total":0,"page":page,"message":"This media type is hidden by the administrator."})).into_response();
    }
    let api_key = key(&state).await;
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let paged = query.contains_key("page");
    let local = matches!(kind_owned.as_str(), "movie" | "tv" | "anime")
        && (query.get("source").is_some_and(|source| source == "local")
            || (paged && api_key.trim().is_empty()));
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        if local {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            return saved_video_page(&conn, user.id, &kind_owned, page, size, &config);
        }
        let illustrated = matches!(kind_owned.as_str(), "manga" | "manhwa" | "webtoon");
        let rows = if illustrated {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let items = soh_core::catalog_store::local_reading_items(&conn, &[kind_owned.as_str()], None, 1000)
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            visible_items(&conn, user.id, items)?
        } else {
            let catalog = Catalog::new(api_key).with_cache(db.clone());
            let rows = soh_core::discover::discover(&catalog, &kind_owned, false).map_err(catalog_error)?;
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            visible_items(&conn, user.id, rows)?
        };
        let rows = catalog_cards(&db, &config, rows)?;
        let labels = HashMap::from([("movie","movies"),("tv","shows"),("anime","anime"),("book","books"),("audiobook","audiobooks"),("manga","manga"),("manhwa","manhwa"),("comic","comics"),("webtoon","webtoons")]);
        let title = format!("Popular {}", labels.get(kind_owned.as_str()).unwrap_or(&"titles"));
        if paged {
            let total = rows.len(); let offset = (page - 1) * size;
            let items = rows.into_iter().skip(offset).take(size).collect::<Vec<_>>();
            Ok(json!({"items":items,"matches":{},"personalized":false,"page":page,"hasMore":offset+size<total,"total":total,"title":title}))
        } else { Ok(json!({"items":rows,"matches":{},"personalized":false,"title":title,"description":"Explore the catalog."})) }
    }).await {
        Ok(Ok(v)) => Json(v).into_response(), Ok(Err(v)) => v, Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
    }
}

/// GET /api/explore/options. The current core has no TMDB option-directory adapter,
/// so this returns the stable local option contract without inventing providers.
pub async fn explore_options(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(v) = principal(&state, &ctx).await {
        return v;
    }
    let kind = query.get("kind").map(String::as_str).unwrap_or("movie");
    if !matches!(kind, "movie" | "tv" | "anime") {
        return json_error(StatusCode::BAD_REQUEST, "Choose a video category.");
    }
    let region = query.get("region").cloned().unwrap_or_else(|| "US".into());
    if region.len() != 2 || !region.bytes().all(|v| v.is_ascii_uppercase()) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a two-letter country code.");
    }
    let movie_genres = json!([
        {"id":28,"name":"Action"},{"id":12,"name":"Adventure"},{"id":16,"name":"Animation"},
        {"id":35,"name":"Comedy"},{"id":80,"name":"Crime"},{"id":99,"name":"Documentary"},
        {"id":18,"name":"Drama"},{"id":10751,"name":"Family"},{"id":14,"name":"Fantasy"},
        {"id":36,"name":"History"},{"id":27,"name":"Horror"},{"id":10402,"name":"Music"},
        {"id":9648,"name":"Mystery"},{"id":10749,"name":"Romance"},{"id":878,"name":"Science Fiction"},
        {"id":10770,"name":"TV Movie"},{"id":53,"name":"Thriller"},{"id":10752,"name":"War"},
        {"id":37,"name":"Western"}
    ]);
    let tv_genres = json!([
        {"id":10759,"name":"Action & Adventure"},{"id":16,"name":"Animation"},{"id":35,"name":"Comedy"},
        {"id":80,"name":"Crime"},{"id":99,"name":"Documentary"},{"id":18,"name":"Drama"},
        {"id":10751,"name":"Family"},{"id":10762,"name":"Kids"},{"id":9648,"name":"Mystery"},
        {"id":10763,"name":"News"},{"id":10764,"name":"Reality"},{"id":10765,"name":"Sci-Fi & Fantasy"},
        {"id":10766,"name":"Soap"},{"id":10767,"name":"Talk"},{"id":10768,"name":"War & Politics"},
        {"id":37,"name":"Western"}
    ]);
    let genres = if kind == "movie" { movie_genres } else { tv_genres };
    // Common TMDB watch-provider IDs; availability still depends on the chosen
    // country and is verified by TMDB when the filter is sent.
    let providers = json!([
        {"id":8,"name":"Netflix"},{"id":9,"name":"Amazon Prime Video"},
        {"id":337,"name":"Disney Plus"},{"id":15,"name":"Hulu"},{"id":1899,"name":"Max"},
        {"id":350,"name":"Apple TV"},{"id":531,"name":"Paramount Plus"},
        {"id":386,"name":"Peacock"},{"id":283,"name":"Crunchyroll"},
        {"id":2,"name":"Apple TV Store"},{"id":3,"name":"Google Play Movies"},
        {"id":192,"name":"YouTube"}
    ]);
    Json(json!({"genres":genres,"providers":providers,"sorts":["popular","rating","newest","oldest"],"region":region})).into_response()
}

/// GET /api/explore. Uses the ported discovery provider and applies the filters
/// that can be represented without the missing raw TMDB discovery adapter.
pub async fn explore(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let args = Value::Object(
        query
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect(),
    );
    let plan = match soh_core::library_ops_web::video_discovery_plan(&args) {
        Ok(v) => v,
        Err(e) => return json_error(status(e.status()), e.message()),
    };
    let api_key = key(&state).await;
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value,Response> {
        let rows=soh_core::discover::discover_with_plan(&Catalog::new(api_key).with_cache(db.clone()),&plan.kind,&plan.endpoint,&plan.params).map_err(catalog_error)?;
        let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
        let mut rows=visible_items(&conn,user.id,rows)?;
        if let Some(language)=query.get("language").filter(|v|!v.is_empty()) { rows.retain(|r|r.get("language").and_then(Value::as_str)==Some(language)); }
        drop(conn);
        let total=rows.len(); let offset=((plan.page-1)*20) as usize;
        let items = catalog_cards(&db, &config, rows.into_iter().skip(offset).take(20).collect())?;
        Ok(json!({"items":items,"page":plan.page,"pages":std::cmp::max(1,(total+19)/20),"totalPages":std::cmp::max(1,(total+19)/20),"perPage":20,"total":total,"hasNext":offset+20<total,"hasMore":offset+20<total,"pending":false,"providers":[],"source":"Catalog discovery","region":plan.region}))
    }).await { Ok(Ok(v))=>Json(v).into_response(),Ok(Err(v))=>v,Err(_)=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC) }
}

pub async fn chart_regions(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(v) = principal(&state, &ctx).await {
        return v;
    }
    Json(json!({"items":soh_core::web_media::fallback_regions()})).into_response()
}

pub async fn charts(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let kind = query.get("kind").map(String::as_str).unwrap_or("movie");
    if !ALL_KINDS.contains(&kind) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let region = query.get("region").map(String::as_str).unwrap_or("world");
    if let Err(e) =
        soh_core::web_media::validate_region(region, &soh_core::web_media::fallback_regions())
    {
        return json_error(StatusCode::BAD_REQUEST, &e.to_string());
    }
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let kind = kind.to_string();
    let region = region.to_string();
    let api_key = key(&state).await;
    match tokio::task::spawn_blocking(move||->Result<Value,Response>{
        let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
        let enabled=soh_core::auth::visible_media_kinds(&conn).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
        if hidden(&kind,&enabled){return Ok(json!({"items":[],"hidden":true,"limit":50,"message":"This media type is hidden by the administrator."}));}
        drop(conn);
        let rows = if matches!(kind.as_str(), "manga" | "manhwa" | "webtoon") {
            let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
            let local=soh_core::catalog_store::local_reading_items(&conn,&[kind.as_str()],None,1000).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
            visible_items(&conn,user.id,local)?
        } else {
            let rows=soh_core::discover::discover(&Catalog::new(api_key).with_cache(db.clone()),&kind,false).map_err(catalog_error)?;
            let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;
            visible_items(&conn,user.id,rows)?
        };
        let mut items = catalog_cards(&db, &config, rows.into_iter().take(50).collect())?;
        for (i, item) in items.iter_mut().enumerate() {
            if let Some(object) = item.as_object_mut() {
                object.insert("chartRank".into(), json!(i + 1));
            }
        }
        Ok(json!({"items":items,"kind":kind,"region":region,"title":"Popular titles","limit":50}))
    }).await{Ok(Ok(v))=>Json(v).into_response(),Ok(Err(v))=>v,Err(_)=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
}

fn valid_date(value: &str) -> bool {
    let p = value.split('-').collect::<Vec<_>>();
    if p.len() != 3 {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        p[0].parse::<i32>(),
        p[1].parse::<u32>(),
        p[2].parse::<u32>(),
    ) else {
        return false;
    };
    if p[0].len() != 4 || p[1].len() != 2 || p[2].len() != 2 {
        return false;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let max = match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if leap {
                29
            } else {
                28
            }
        }
        _ => 0,
    };
    d >= 1 && d <= max
}

fn parse_kinds(query: &HashMap<String, String>) -> Result<Vec<String>, Response> {
    let raw = query
        .get("kind")
        .or_else(|| query.get("kinds"))
        .cloned()
        .unwrap_or_default();
    let mut kinds: Vec<String> = Vec::new();
    for part in raw.split(',') {
        let kind = part.trim();
        if kind.is_empty() {
            continue;
        }
        if !ALL_KINDS.contains(&kind) {
            return Err(json_error(StatusCode::BAD_REQUEST, "Choose a media type."));
        }
        if !kinds.iter().any(|k| k == kind) {
            kinds.push(kind.to_string());
        }
    }
    Ok(kinds)
}

/// Load catalog rows the signed-in user may see, including their tags/context
/// for the calendar schedule. `everyone` widens the scope to the whole catalog.
fn calendar_rows(
    conn: &rusqlite::Connection,
    user_id: i64,
    everyone: bool,
) -> Result<Vec<Value>, Response> {
    let policies = ContentPolicies::new(conn)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policy = policies
        .get(user_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let blocked = soh_core::community::Community::new(conn)
        .blocks()
        .unwrap_or_default();
    let (sql, params): (&str, Vec<i64>) = if everyone {
        (
            "SELECT c.id,c.kind,c.metadata,COALESCE(MAX(r.owner_id),0) FROM catalog c \
             LEFT JOIN request r ON r.catalog_id=c.id GROUP BY c.id ORDER BY c.id",
            Vec::new(),
        )
    } else {
        (
            "SELECT c.id,c.kind,c.metadata,0 FROM catalog c ORDER BY c.id",
            Vec::new(),
        )
    };
    let mut stmt = conn
        .prepare(sql)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let mapped = stmt
        .query_map(rusqlite::params_from_iter(params.iter()), |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let mut rows: Vec<Value> = Vec::new();
    let country = soh_core::release_dates::policy(conn).1;
    let mut changes = conn.prepare("SELECT previous FROM movie_postponement WHERE catalog_id=? AND country=? AND current_date_text=?").ok();
    for row in mapped {
        let (id, kind, raw, owner) =
            row.map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let Ok(mut metadata) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if let Some(object) = metadata.as_object_mut() {
            object
                .entry("kind".to_string())
                .or_insert_with(|| json!(kind));
            object
                .entry("title".to_string())
                .or_insert_with(|| json!(""));
        }
        let reference = metadata
            .get("ref")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if blocked.contains(&reference) || !policies.permits(&policy, &metadata).unwrap_or(false) {
            continue;
        }
        let title = metadata
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let mut entry = json!({
            "catalogId": id,
            "kind": kind,
            "title": title,
            "metadata": metadata,
        });
        if kind == "movie" {
            entry["releaseCountry"] = json!(country);
            if let (Some(stmt),Some((day,_))) = (changes.as_mut(),soh_core::release_dates::home_release(&metadata,&country)) {
                if let Ok(previous) = stmt.query_row(rusqlite::params![id,country,day], |r| r.get::<_,String>(0)) {
                    entry["postponedFrom"] = json!(previous);
                }
            }
        }
        if everyone {
            entry["ownerId"] = json!(owner);
        }
        rows.push(entry);
    }
    Ok(rows)
}

/// Which requested/monitored/available titles exist, used to filter the
/// calendar and label each event with its state.
struct CalendarSets {
    requested: HashSet<i64>,
    monitored: HashSet<i64>,
    available: HashSet<i64>,
}

fn calendar_sets(
    conn: &rusqlite::Connection,
    user_id: i64,
    everyone: bool,
) -> Result<CalendarSets, Response> {
    let fail = || json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
    let mut sets = CalendarSets {
        requested: HashSet::new(),
        monitored: HashSet::new(),
        available: HashSet::new(),
    };
    if let (Ok(mut stmt), true) = (
        conn.prepare("SELECT DISTINCT catalog_id FROM request"),
        everyone,
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
            sets.requested.extend(rows.flatten());
        }
    }
    if !everyone {
        if let Ok(mut stmt) = conn.prepare("SELECT DISTINCT catalog_id FROM request WHERE owner_id=?") {
            if let Ok(rows) = stmt.query_map([user_id], |r| r.get::<_, i64>(0)) {
                sets.requested.extend(rows.flatten());
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT DISTINCT catalog_id FROM title_monitor") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
            sets.monitored.extend(rows.flatten());
        }
    }
    if let Ok(mut stmt) =
        conn.prepare("SELECT DISTINCT catalog_id FROM acquisition_job WHERE detached=0 AND state='available'")
    {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, i64>(0)) {
            sets.available.extend(rows.flatten());
        }
    }
    let _ = fail;
    Ok(sets)
}

fn calendar_event_cover(metadata: &Value) -> Value {
    metadata
        .get("cover")
        .or_else(|| metadata.get("poster"))
        .or_else(|| metadata.get("posterUrl"))
        .cloned()
        .unwrap_or(Value::Null)
}

fn calendar_scope(
    conn: &rusqlite::Connection,
    user: &soh_core::auth::User,
    all: bool,
) -> (bool, i64) {
    let caps = soh_core::auth::capabilities(conn, user).unwrap_or_default();
    let everyone = all
        && (user.is_admin
            || caps
                .get("requests.view")
                .and_then(Value::as_bool)
                == Some(true));
    (everyone, user.id)
}

/// GET /api/calendar. Expands stored air/release metadata for the requested
/// date range and optional media-type filter.
pub async fn calendar(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let start = query
        .get("start")
        .filter(|value| !value.trim().is_empty())
        .cloned()
        .unwrap_or_else(soh_core::calendar::today_utc);
    if !valid_date(&start) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a valid start date.");
    }
    let days = if let Some(end) = query.get("end") {
        if !valid_date(end) {
            return json_error(StatusCode::BAD_REQUEST, "Choose a valid end date.");
        }
        let Some(span) = soh_core::calendar::diff_days(&start, end) else {
            return json_error(StatusCode::BAD_REQUEST, "Choose a valid end date.");
        };
        if !(0..=61).contains(&span) {
            return json_error(StatusCode::BAD_REQUEST, "Choose between 1 and 62 days.");
        }
        span + 1
    } else {
        query
            .get("days")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(14)
    };
    if !(1..=62).contains(&days) {
        return json_error(StatusCode::BAD_REQUEST, "Choose between 1 and 62 days.");
    }
    let kinds = match parse_kinds(&query) {
        Ok(kinds) => kinds,
        Err(response) => return response,
    };
    let all = query.get("scope").is_some_and(|v| v == "all");
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let (everyone, user_id) = calendar_scope(&conn, &user, all);
        let end = soh_core::calendar::add_days(&start, days - 1)
            .ok_or_else(|| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = calendar_rows(&conn, user_id, everyone)?;
        let sets = calendar_sets(&conn, user_id, everyone)?;
        // `filter`: tracked (requested or monitored), requested, monitored, or
        // all. Without it every visible title stays in range, matching the
        // API contract the iCal feed and older clients rely on.
        let raw_filter = query.get("filter").map(String::as_str).unwrap_or("");
        let filter = match raw_filter {
            "tracked" | "requested" | "monitored" | "all" => raw_filter.to_string(),
            _ => String::new(),
        };
        let keep = |id: i64| match filter.as_str() {
            "tracked" => sets.requested.contains(&id) || sets.monitored.contains(&id),
            "requested" => sets.requested.contains(&id),
            "monitored" => sets.monitored.contains(&id),
            _ => true,
        };
        let mut info: HashMap<i64, (String, Value)> = HashMap::new();
        let mut kept: Vec<Value> = Vec::new();
        for row in rows {
            let id = row.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
            if let Some(meta) = row.get("metadata").cloned() {
                let kind = row
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                info.insert(id, (kind, meta));
            }
            if keep(id) {
                kept.push(row);
            }
        }
        let today = soh_core::calendar::today_utc();
        let mut items = soh_core::calendar::schedule_at(&kept, &start, &end, &kinds, &today);
        let (window, country) = soh_core::release_dates::policy(&conn);
        let mut unknown = Vec::new();
        for row in &kept {
            let id = row["catalogId"].as_i64().unwrap_or_default();
            if row["kind"] == "movie" && (kinds.is_empty() || kinds.iter().any(|k| k == "movie"))
                && !sets.available.contains(&id) && (sets.requested.contains(&id) || sets.monitored.contains(&id))
                && soh_core::release_dates::home_release(&row["metadata"],&country).is_none() {
                unknown.push(json!({"catalogId":id,"title":row["title"],"kind":"movie","state":"unknown",
                    "country":country,"cover":calendar_event_cover(&row["metadata"])}));
            }
        }
        for event in items.iter_mut() {
            let Some(id) = event.get("catalogId").and_then(Value::as_i64) else {
                continue;
            };
            let Some((kind, metadata)) = info.get(&id) else {
                continue;
            };
            let season = event.get("season").and_then(Value::as_i64);
            let episode = event.get("episode").and_then(Value::as_i64);
            let ov = soh_core::release_dates::override_for(&conn, id);
            let status = soh_core::release_dates::evaluate(
                metadata,
                kind,
                season,
                episode,
                &window,
                &country,
                ov.as_ref().and_then(|o| o.window.as_deref()),
                ov.as_ref().and_then(|o| o.date.as_deref()),
                &today,
            );
            let date = event.get("date").and_then(Value::as_str).unwrap_or("");
            let future = date > today.as_str();
            let state = if sets.available.contains(&id) {
                "available"
            } else if sets.requested.contains(&id) {
                "requested"
            } else if sets.monitored.contains(&id) {
                "monitored"
            } else if future {
                "unreleased"
            } else {
                "released"
            };
            if let Some(object) = event.as_object_mut() {
                object.insert("state".into(), json!(state));
                object.insert("status".into(), status.to_json());
                object.insert("cover".into(), calendar_event_cover(metadata));
                object.insert("releaseSummary".into(), json!(status.summary()));
                object.insert("requested".into(), json!(sets.requested.contains(&id)));
                object.insert("monitored".into(), json!(sets.monitored.contains(&id)));
            }
        }
        Ok(json!({
            "start": start,
            "end": end,
            "days": days,
            "unknown": unknown,
            "today": today,
            "filter": filter,
            "items": items,
        }))
    })
    .await
    {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(v)) => v,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// GET /calendar.ics. API-key authenticated iCalendar feed covering the
/// previous 7 and next 28 days.
pub async fn calendar_ics(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if ctx.data.get("api_key_id").is_none() {
        return json_error(
            StatusCode::UNAUTHORIZED,
            "An API key is required for the calendar feed.",
        );
    }
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let kinds = match parse_kinds(&query) {
        Ok(kinds) => kinds,
        Err(response) => return response,
    };
    let db = state.db.clone();
    let feed = tokio::task::spawn_blocking(move || -> Result<String, Response> {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let (everyone, user_id) = calendar_scope(&conn, &user, true);
        let rows = calendar_rows(&conn, user_id, everyone)?;
        let today = soh_core::calendar::today_utc();
        Ok(soh_core::calendar::ical_feed(&rows, &today, &kinds))
    })
    .await;
    match feed {
        Ok(Ok(body)) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/calendar; charset=utf-8")
            .header(header::CACHE_CONTROL, "private, max-age=300")
            .header(
                header::CONTENT_DISPOSITION,
                "inline; filename=\"storiesonhand.ics\"",
            )
            .body(Body::from(body))
            .unwrap(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn feedback(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let body = parse_body(&body);
    let (Some(id), Some(value)) = (
        body.get("catalogId").and_then(Value::as_i64),
        body.get("value").and_then(Value::as_i64),
    ) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a title and a preference.");
    };
    if ![-1, 1].contains(&value) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a title and a preference.");
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move||db.write(|conn|{let raw:Option<String>=conn.query_row("SELECT metadata FROM catalog WHERE id=?",[id],|r|r.get(0)).optional()?;let Some(raw)=raw else{return Err(soh_core::error::Error::Invalid("not-found".into()))};let item:Value=serde_json::from_str(&raw)?;let policies=ContentPolicies::new(conn).map_err(soh_core::error::Error::Invalid)?;if !policies.permits(&policies.get(user.id).map_err(soh_core::error::Error::Invalid)?,&item).unwrap_or(false){return Err(soh_core::error::Error::Invalid("forbidden".into()))}conn.execute("INSERT INTO taste_feedback(user_id,catalog_id,value) VALUES(?,?,?) ON CONFLICT(user_id,catalog_id) DO UPDATE SET value=excluded.value",rusqlite::params![user.id,id,value])?;Ok(())})).await{
        Ok(Ok(()))=>Json(json!({"ok":true,"message":"Your recommendation preferences have been updated."})).into_response(),Ok(Err(soh_core::error::Error::Invalid(v)))if v=="not-found"=>json_error(StatusCode::NOT_FOUND,"Search for this title again."),Ok(Err(soh_core::error::Error::Invalid(v)))if v=="forbidden"=>json_error(StatusCode::FORBIDDEN,"Content is unavailable for this account"),_=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
}

pub async fn free_catalog(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let source = query
        .get("source")
        .cloned()
        .unwrap_or_else(|| "standard".into());
    let q = query
        .get("q")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_string();
    let page = query.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
    let language = query
        .get("language")
        .cloned()
        .unwrap_or_else(|| "en".into());
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let result = db.write(|conn| {
            let mut data = soh_core::free_catalog::FreeCatalog::new(conn)
                .and_then(|c| c.browse(&source, &q, page, &language))
                .map_err(|e| {
                    soh_core::error::Error::Invalid(format!("{}:{}", e.status(), e.message()))
                })?;
            let rows = data["items"].as_array().cloned().unwrap_or_default();
            data["items"] = json!(
                visible_items(conn, user.id, rows)
                    .map_err(|_| soh_core::error::Error::Invalid("500:".into()))?
            );
            // Covers are served same-origin through /api/free-cover because the
            // source sites reject hotlinked browser image requests.
            soh_core::free_catalog::proxy_covers(&mut data);
            Ok(data)
        });
        result.map_err(|e| match e {
            soh_core::error::Error::Invalid(value) => {
                let (code, message) = value.split_once(':').unwrap_or(("500", GENERIC));
                let code = code.parse().unwrap_or(500);
                json_error(status(code), if code == 500 { GENERIC } else { message })
            }
            _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        })
    })
    .await
    {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(v)) => v,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// GET /api/free-cover?u=<url>. Fetches an allowed free-catalog cover image
/// server-side and serves it same-origin so the browser's hotlink-protected
/// source requests (Standard Ebooks 403s cross-site images) succeed.
pub async fn free_cover(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(v) = principal(&state, &ctx).await {
        return v;
    }
    let Some(url) = query.get("u").cloned() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a cover.");
    };
    match tokio::task::spawn_blocking(move || soh_core::free_catalog::fetch_cover(&url)).await {
        Ok(Ok((mime, bytes))) => {
            let value = header::HeaderValue::from_str(&mime)
                .unwrap_or_else(|_| header::HeaderValue::from_static("image/jpeg"));
            let mut response = Response::new(Body::from(bytes));
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, value);
            headers.insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("private, max-age=86400"),
            );
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                header::HeaderValue::from_static("nosniff"),
            );
            response
        }
        Ok(Err(soh_core::free_catalog::FreeCatalogError::Invalid(_))) => {
            json_error(StatusCode::BAD_REQUEST, "Choose a cover.")
        }
        _ => {
            let mut response =
                json_error(StatusCode::NOT_FOUND, "Cover unavailable.").into_response();
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                header::HeaderValue::from_static("no-store"),
            );
            response
        }
    }
}

/// POST /api/free-catalog/request. Resolves and stores a verified free edition.
/// Acquisition remains saved rather than falsely reporting a queue operation when
/// the HTTP server has no worker-enqueue handle.
pub async fn free_catalog_request(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    if body.as_object().is_none_or(|object| {
        object
            .keys()
            .any(|key| key != "id" && key != "rightsConfirmed")
    }) || body.get("rightsConfirmed") != Some(&Value::Bool(true))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Review the source’s rights and confirm permission for your country before downloading.",
        );
    }
    let Some(source_id) = body.get("id").and_then(Value::as_str).map(str::to_string) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Review the source’s rights and confirm permission for your country before downloading.",
        );
    };
    let actor = match soh_core::library::Principal::new(user.id, user.can_request, user.is_admin) {
        Ok(value) => value,
        Err(error) => return json_error(status(error.status()), error.message()),
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let prepared = db.write(|conn| {
            let (mut item, _transfer) = soh_core::free_catalog::FreeCatalog::new(conn)
                .and_then(|catalog| catalog.resolve(&source_id))
                .map_err(|error| {
                    soh_core::error::Error::Invalid(format!(
                        "{}:{}",
                        error.status(),
                        error.message()
                    ))
                })?;
            let policies = ContentPolicies::new(conn).map_err(soh_core::error::Error::Invalid)?;
            if !policies
                .permits(
                    &policies
                        .get(user.id)
                        .map_err(soh_core::error::Error::Invalid)?,
                    &item,
                )
                .unwrap_or(false)
            {
                return Err(soh_core::error::Error::Invalid(
                    "403:This edition is unavailable under your content settings.".into(),
                ));
            }
            item["destination"] = json!(soh_core::catalog::destination(&item));
            soh_core::library::Library::initialize(conn).map_err(|error| {
                soh_core::error::Error::Invalid(format!(
                    "{}:{}",
                    error.status(),
                    error.message()
                ))
            })?;
            let catalog_id = soh_core::library::Library::new(conn)
                .catalog(
                    item["kind"].as_str().unwrap_or(""),
                    item["provider"].as_str().unwrap_or(""),
                    item["providerId"].as_str().unwrap_or(""),
                    item["title"].as_str().unwrap_or(""),
                    Some(&item),
                    true,
                )
                .map_err(|error| {
                    soh_core::error::Error::Invalid(format!(
                        "{}:{}",
                        error.status(),
                        error.message()
                    ))
                })?;
            Ok((
                catalog_id,
                item["providerId"].as_str().unwrap_or("").to_string(),
                item["rightsUrl"].as_str().unwrap_or("").to_string(),
            ))
        });
        let result = prepared.and_then(|(catalog_id, provider_id, rights_url)| {
            let request_id = {
                let conn = db.lock_writer()?;
                soh_core::library::Library::new(&conn)
                    .request(&actor, catalog_id, "standard", "any", None, None)
                    .map_err(|error| {
                        soh_core::error::Error::Invalid(format!(
                            "{}:{}",
                            error.status(),
                            error.message()
                        ))
                    })?
            };
            db.write(|conn| {
                conn.execute_batch("CREATE TABLE IF NOT EXISTS free_request_rights(request_id INTEGER PRIMARY KEY,source_id TEXT NOT NULL,rights_url TEXT NOT NULL,confirmed_at REAL NOT NULL); CREATE TABLE IF NOT EXISTS request_state(request_id INTEGER PRIMARY KEY,state TEXT NOT NULL,source TEXT NOT NULL);")?;
                conn.execute(
                    "INSERT INTO free_request_rights VALUES(?,?,?,?) ON CONFLICT(request_id) DO UPDATE SET source_id=excluded.source_id,rights_url=excluded.rights_url,confirmed_at=excluded.confirmed_at",
                    rusqlite::params![request_id,provider_id,rights_url,soh_core::auth::now_secs()],
                )?;
                conn.execute(
                    "INSERT INTO request_state VALUES(?,'saved','rust-http') ON CONFLICT(request_id) DO NOTHING",
                    [request_id],
                )?;
                Ok(request_id)
            })
        });
        match result {
            Ok(request_id) => Ok(json!({"id":request_id,"status":"saved","message":"Free edition saved. Acquisition is paused."})),
            Err(soh_core::error::Error::Invalid(value)) => {
                let (code, message) = value.split_once(':').unwrap_or(("500", GENERIC));
                let code = code.parse().unwrap_or(500);
                Err(json_error(status(code), if code == 500 { GENERIC } else { message }))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)),
        }
    })
    .await
    {
        Ok(Ok(value)) => (StatusCode::CREATED, Json(value)).into_response(),
        Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// GET person credits from TMDB through the catalog transport.
pub async fn people(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    if identity < 1 {
        return json_error(StatusCode::BAD_REQUEST, "Choose a person.");
    }
    let page = query
        .get("page")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(1);
    if !(1..=100).contains(&page) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a valid credits page.");
    }
    let api_key = key(&state).await;
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, Response> {
        let value = Catalog::new(api_key)
            .with_cache(db.clone())
            .person_credits(identity, page)
            .map_err(catalog_error)?;
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut out = value;
        let rows = out["items"].as_array().cloned().unwrap_or_default();
        let rows = visible_items(&conn, user.id, rows)?;
        drop(conn);
        out["items"] = json!(catalog_cards(&db, &config, rows)?);
        Ok(out)
    })
    .await
    {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(v)) => v,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn updates(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(v) = principal(&state, &ctx).await {
        return v;
    }
    let refresh = query
        .get("refresh")
        .map(|value| matches!(value.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if refresh {
        let config = (*state.config).clone();
        let db = state.db.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let _ = crate::update_routes::refresh_now(&config, &db);
        })
        .await;
    }
    let mut snapshot = None;
    if let Ok(conn) = state.db.read() {
        let saved: Option<String> = conn
            .query_row(
                "SELECT value FROM engine_setting WHERE key='update-state'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        if let Some(value) = saved.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
            snapshot = Some(value);
        }
    }
    let snapshot = snapshot.unwrap_or_else(|| {
        let installed = soh_core::updates::installed_version(&state.config.raw);
        soh_core::settings_ext::UpdateState::new(
            installed,
            json!({"channel":"latest","releases":[]}),
        )
        .snapshot()
    });
    Json(crate::update_routes::decorate(snapshot, &state.config)).into_response()
}

pub async fn configure_plex_watchlist(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let mode = body.get("mode").and_then(Value::as_str).unwrap_or("").to_string();
    if !matches!(mode.as_str(), "off" | "save" | "request") {
        return json_error(StatusCode::BAD_REQUEST, "Choose Off, Save titles or Request titles.");
    }
    if mode == "request" && !(user.can_request || user.is_admin) {
        return json_error(StatusCode::FORBIDDEN, "This account cannot request titles.");
    }
    let proof = ctx.str_value("media_session").map(str::to_string);
    let db = state.db.clone();
    let secret = state.config.session_secret.clone();
    match tokio::task::spawn_blocking(move || db.write(|conn| {
        conn.execute_batch("CREATE TABLE IF NOT EXISTS plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced')")?;
        let identity = match proof {
            Some(proof) => soh_core::accounts::AuthSessions::new(conn, &secret)
                .map_err(|error| soh_core::Error::Invalid(error.message().into()))?
                .get(&proof, user.id)
                .map_err(|error| soh_core::Error::Invalid(error.message().into()))?,
            None => None,
        };
        if mode != "off" && identity.as_ref().and_then(|value| value.get("provider")).and_then(Value::as_str) != Some("plex") {
            return Err(soh_core::Error::Invalid("Sign in through your own Plex account to connect its watchlist.".into()));
        }
        let payload = identity.filter(|_| mode != "off").map(|value| soh_core::crypto::StoreCipher::new(&secret, soh_core::crypto::Store::PlexWatchlist).encrypt_json(&value));
        conn.execute("INSERT INTO plex_watchlist_sync(owner_id,mode,payload,next_check,offset,message) VALUES(?,?,?,0,0,'Settings saved') ON CONFLICT(owner_id) DO UPDATE SET mode=excluded.mode,payload=excluded.payload,next_check=0,offset=0,message='Settings saved'", rusqlite::params![user.id,mode,payload])?;
        Ok(())
    })).await {
        Ok(Ok(())) => Json(json!({"message":"Plex watchlist settings saved. Sync checks twenty entries at a time every fifteen minutes. Existing files and requests are kept."})).into_response(),
        Ok(Err(soh_core::Error::Invalid(message))) => json_error(StatusCode::BAD_REQUEST, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn plex_watchlist(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move||db.write(|c|{c.execute_batch("CREATE TABLE IF NOT EXISTS plex_watchlist_sync(owner_id INTEGER PRIMARY KEY,mode TEXT NOT NULL,payload BLOB,next_check REAL NOT NULL DEFAULT 0,offset INTEGER NOT NULL DEFAULT 0,checked REAL,message TEXT NOT NULL DEFAULT 'Not synced')")?;let row:Option<(String,Option<f64>,String)>=c.query_row("SELECT mode,checked,message FROM plex_watchlist_sync WHERE owner_id=?",[user.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?))).optional()?;Ok(row)})).await{Ok(Ok(Some((mode,checked,message))))=>Json(json!({"mode":mode,"checked":checked,"message":message,"canConnect":false})).into_response(),Ok(Ok(None))=>Json(json!({"mode":"off","checked":null,"message":"Not connected","canConnect":false})).into_response(),_=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
}

pub async fn source(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(v) = principal(&state, &ctx).await {
        return v;
    }
    let path = state
        .config
        .data_dir
        .parent()
        .unwrap_or(&state.config.data_dir)
        .join("source-offer.tar.gz");
    match tokio::fs::read(path).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/gzip")
            .header(
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"storiesonhand-source.tar.gz\"",
            )
            .body(Body::from(bytes))
            .unwrap(),
        Err(_) => json_error(
            StatusCode::NOT_FOUND,
            "This development build has no packaged source. Ask its operator for the matching source.",
        ),
    }
}

pub async fn shared_requests(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(v) => return v,
    };
    let kind = query.get("kind").cloned();
    if kind.as_deref().is_some_and(|v| !ALL_KINDS.contains(&v)) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move||->Result<Value,Response>{let conn=db.read().map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let mut stmt=conn.prepare("SELECT c.id,c.metadata,max(r.created_at) FROM catalog c JOIN request r ON r.catalog_id=c.id GROUP BY c.id ORDER BY max(r.created_at) DESC,c.id DESC").map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let rows=stmt.query_map([],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))).map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let mut items=Vec::new();for row in rows{let(id,raw)=row.map_err(|_|json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC))?;let Ok(mut item)=serde_json::from_str::<Value>(&raw)else{continue};if kind.as_deref().is_some_and(|k|item.get("kind").and_then(Value::as_str)!=Some(k)){continue}if let Some(o)=item.as_object_mut(){o.insert("catalogId".into(),json!(id));}items.push(item)}let items=visible_items(&conn,user.id,items)?;Ok(json!({"items":items,"collections":[],"downloadsEnabled":soh_core::auth::jobs_enabled(&conn).unwrap_or(false)}))}).await{Ok(Ok(v))=>Json(v).into_response(),Ok(Err(v))=>v,Err(_)=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
}
