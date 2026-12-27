//! Request history, creation, detail, and cancellation routes.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use soh_core::content_policy::ContentPolicies;
use soh_core::error::Error;
use soh_core::library::{Library, LibraryError, Principal};

use crate::admin_routes::{json_error, parse_body, principal};
use crate::library_routes::request_summary;
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn library_response(error: LibraryError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, error.message())
    }
}

fn write_response(error: Error) -> Response {
    match error {
        Error::Invalid(message) if message.starts_with("__LIB:") => {
            let (status, message) = message[6..].split_once(':').unwrap_or(("500", GENERIC));
            let status = StatusCode::from_u16(status.parse().unwrap_or(500))
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            json_error(
                status,
                if status.is_server_error() {
                    GENERIC
                } else {
                    message
                },
            )
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

async fn wait(work: impl FnOnce() -> Result<Response, Response> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(Ok(response)) | Ok(Err(response)) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn core_principal(user: &soh_core::auth::User) -> Result<Principal, Response> {
    Principal::new(user.id, user.can_request, user.is_admin).map_err(library_response)
}

fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    Ok(conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?",
            [name],
            |_| Ok(()),
        )
        .optional()?
        .is_some())
}

fn downloads_enabled(conn: &Connection) -> bool {
    soh_core::auth::jobs_enabled(conn).unwrap_or(false)
}

fn request_item(
    conn: &Connection,
    user: &soh_core::auth::User,
    request_id: i64,
) -> Result<Option<Value>, Response> {
    let row: Option<(i64, i64, String, String, String, String, String, String, String, String, Option<String>)> = conn
        .query_row(
            "SELECT r.owner_id,r.catalog_id,r.created_at,r.variant,r.edition,c.kind,c.title,c.provider,c.provider_id,c.metadata,u.display_name \
             FROM request r JOIN catalog c ON c.id=r.catalog_id LEFT JOIN gather_user u ON u.id=r.owner_id WHERE r.id=?",
            [request_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?, row.get(9)?, row.get(10)?)),
        )
        .optional()
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let Some((
        owner_id,
        catalog_id,
        created_at,
        variant,
        edition,
        kind,
        title,
        provider,
        provider_id,
        metadata,
        owner,
    )) = row
    else {
        return Ok(None);
    };
    let metadata: Value = serde_json::from_str(&metadata)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policies = ContentPolicies::new(conn)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let policy = policies
        .get(user.id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    if !policies.permits(&policy, &metadata).unwrap_or(false) {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "Content is unavailable for this account",
        ));
    }
    let approval = soh_core::request_policy::state(conn, request_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let stored_state = if has_table(conn, "request_state").unwrap_or(false) {
        conn.query_row(
            "SELECT state FROM request_state WHERE request_id=?",
            [request_id],
            |row| row.get::<_, String>(0),
        )
        .optional()
        .unwrap_or(None)
    } else {
        None
    };
    let state = if approval == "approved" {
        stored_state.unwrap_or_else(|| "saved".to_string())
    } else {
        approval.clone()
    };
    let summary = crate::library_routes::request_summary(conn, request_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let summary_state = summary
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("saved");
    // The request list must reflect the live acquisition state, not a generic
    // "Saved" label. Pending/declined approvals win; otherwise use the
    // aggregated job summary shared with the Library page.
    let state = if matches!(approval.as_str(), "pending" | "declined") {
        approval.clone()
    } else if summary_state == "saved" {
        state
    } else {
        summary_state.to_string()
    };
    let destination = metadata
        .get("destination")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(match kind.as_str() {
            "movie" => "Movies",
            "tv" => "TV Shows",
            "anime" => "Anime",
            "audiobook" => "Audiobooks",
            "book" => "Books",
            "manga" => "Manga",
            "manhwa" => "Manhwa",
            "webtoon" => "Webtoons",
            _ => "Library",
        });
    let retry_import: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
             WHERE s.request_id=? AND j.detached=0 AND j.state='blocked' \
             AND j.selected_release IS NOT NULL AND (j.client_id LIKE 'sabnzbd:%' \
             OR j.client_id LIKE 'qbittorrent:%' OR j.client_id LIKE 'qbittorrent-shared:%'))",
            [request_id],
            |row| row.get(0),
        )
        .unwrap_or(false);
    let own = owner_id == user.id;
    let caps = soh_core::auth::capabilities(conn, user)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let can_manage = user.is_admin
        || own
        || caps
            .get("requests.manage")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    let mut item = Map::new();
    item.insert("id".into(), json!(request_id));
    item.insert("catalogId".into(), json!(catalog_id));
    item.insert("created_at".into(), json!(created_at));
    item.insert("requested_at".into(), json!(created_at));
    item.insert("variant".into(), json!(variant));
    item.insert("edition".into(), json!(edition));
    item.insert("kind".into(), json!(kind));
    item.insert("title".into(), json!(title));
    item.insert("provider".into(), json!(provider));
    item.insert("provider_id".into(), json!(provider_id));
    item.insert("destination".into(), json!(destination));
    item.insert("approval".into(), json!(approval));
    item.insert("retryImport".into(), json!(retry_import));
    item.insert(
        "cover".into(),
        metadata.get("cover").cloned().unwrap_or(Value::Null),
    );
    item.insert(
        "authors".into(),
        metadata
            .get("authors")
            .cloned()
            .unwrap_or_else(|| json!([])),
    );
    item.insert("state".into(), json!(state));
    item.insert(
        "ready".into(),
        summary.get("ready").cloned().unwrap_or(json!(0)),
    );
    item.insert(
        "total".into(),
        summary.get("total").cloned().unwrap_or(json!(0)),
    );
    item.insert(
        "progress".into(),
        summary.get("progress").cloned().unwrap_or(json!(0)),
    );
    item.insert(
        "message".into(),
        summary
            .get("message")
            .cloned()
            .unwrap_or_else(|| json!("Saved to Stories on Hand.")),
    );
    if let Some(mut release) = soh_core::release_dates::row_release(
        conn,
        catalog_id,
        &kind,
        "title",
        &soh_core::calendar::today_utc(),
    ) {
        if kind == "movie" && release["released"] == true && has_table(conn,"job_subscription").unwrap_or(false) {
            let due: Option<f64> = conn.query_row(
                "SELECT MIN(json_extract(j.unit,'$._nextMovieSearch')) FROM acquisition_job j
                 JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.catalog_id=?
                 AND j.client_id IS NULL AND j.detached=0 AND j.state IN ('waiting','retrying','queued') AND json_valid(j.unit)",
                params![request_id, catalog_id], |r| r.get(0),
            ).unwrap_or(None);
            if let Some(when) = due { release["nextSearchAt"] = json!(when); }
        }
        item.insert("release".into(), release);
    }
    item.insert("canManage".into(), json!(can_manage));
    item.insert("canOpenFiles".into(), json!(user.is_admin || own));
    item.insert("canDelete".into(), json!(user.is_admin || own));
    if user.is_admin {
        item.insert("owner_id".into(), json!(owner_id));
        item.insert(
            "owner".into(),
            owner.map(Value::String).unwrap_or(Value::Null),
        );
    }
    let season_selection: Value = if has_table(conn, "request_tv_scope").unwrap_or(false) {
        conn.query_row("SELECT policy FROM request_tv_scope WHERE request_id=?", [request_id], |row| row.get::<_, String>(0))
            .optional().ok().flatten().and_then(|raw| serde_json::from_str(&raw).ok()).unwrap_or(Value::Null)
    } else { Value::Null };
    item.insert("seasonSelection".into(), season_selection);
    let chapter_ranges: Value = if has_table(conn, "request_chapter_scope").unwrap_or(false) {
        soh_core::chapter_scope::get(conn, request_id).ok().flatten()
            .and_then(|policy| policy.get("ranges").cloned()).unwrap_or_else(|| json!([]))
    } else { json!([]) };
    item.insert("chapterRanges".into(), chapter_ranges);
    item.insert(
        "tags".into(),
        json!(soh_core::user_tags::request_tags(conn, request_id)),
    );
    if let Some(add) = soh_core::request_add_options::get(conn, request_id) {
        for key in ["folderId", "qualityProfileId", "metadataProfileId"] {
            if let Some(value) = add.get(key).filter(|value| !value.is_null()) {
                item.insert(key.into(), value.clone());
            }
        }
        if let Some(value) = add.get("folderId").filter(|value| !value.is_null()) {
            item.insert("rootFolderId".into(), value.clone());
        }
        if let Some(value) = add.get("monitorPolicy").and_then(Value::as_str) {
            item.insert("monitorPolicy".into(), json!(value));
            if let Some(monitor_new) = add.get("monitorNew").and_then(Value::as_str) {
                item.insert("monitorNew".into(), json!(monitor_new));
            }
        }
    } else if let Ok(Some((policy, monitor_new))) =
        soh_core::monitor::get_for_request(conn, request_id)
    {
        item.insert("monitorPolicy".into(), json!(policy));
        item.insert("monitorNew".into(), json!(monitor_new));
    }
    Ok(Some(Value::Object(item)))
}

/// `POST /api/requests` for an already cataloged title.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let actor = match core_principal(&user) {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(catalog_id) = body.get("catalogId").and_then(Value::as_i64) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a title from the catalog.");
    };
    let manual = match body.get("manual") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose a request mode."),
    };
    if manual && !user.is_admin {
        return json_error(StatusCode::FORBIDDEN, "Only administrators can do that.");
    }
    let options = match body.get("options") {
        None | Some(Value::Null) => None,
        Some(value) if value.is_object() => Some(value.clone()),
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose valid request options."),
    };
    // Per-add options may also be sent at the top level; merge them so the
    // request dialog can use either shape.
    let mut options = options;
    for key in [
        "rootFolderId",
        "folderId",
        "qualityProfileId",
        "profileId",
        "monitorPolicy",
        "monitorNew",
        "tags",
        "metadataProfileId",
        "metadataProfile",
    ] {
        if let Some(value) = body.get(key) {
            let object = options.get_or_insert_with(|| json!({}));
            if let Some(map) = object.as_object_mut() {
                if !map.contains_key(key) {
                    map.insert(key.to_string(), value.clone());
                }
            }
        }
    }
    let season_selection = match body.get("seasonSelection") {
        None | Some(Value::Null) => None,
        Some(value) if value.is_object() => Some(value.clone()),
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose the seasons to request."),
    };
    let chapter_selection = match body.get("chapterSelection") {
        None | Some(Value::Null) => None,
        Some(value) if value.is_object() || value.as_str() == Some("all") => Some(value.clone()),
        Some(_) => return json_error(StatusCode::BAD_REQUEST, "Choose the first and last chapter to monitor."),
    };
    let variant = body
        .get("variant")
        .and_then(Value::as_str)
        .unwrap_or("standard")
        .to_string();
    let edition = options
        .as_ref()
        .and_then(|value| value.get("edition"))
        .and_then(Value::as_str)
        .or_else(|| body.get("edition").and_then(Value::as_str))
        .unwrap_or("any")
        .to_string();
    let tmdb_key = if season_selection.is_some() {
        crate::discover_routes::key(&state).await
    } else {
        String::new()
    };
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    wait(move || {
        let kind: String = {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let kind: Option<String> = conn.query_row("SELECT kind FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
                .optional().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let Some(kind) = kind else {
                return Err(json_error(StatusCode::NOT_FOUND, "Search for this title again."));
            };
            kind
        };
        if season_selection.is_some() && !matches!(kind.as_str(), "tv" | "anime") {
            return Err(json_error(StatusCode::BAD_REQUEST, "Season choices are only available for shows."));
        }
        if season_selection.is_some() && !tmdb_key.is_empty() {
            let missing = {
                let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
                let raw: Option<String> = conn.query_row("SELECT metadata FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
                    .optional().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
                raw.and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|item| item.get("seasonList").and_then(Value::as_array).map(|rows| rows.is_empty()))
                    .unwrap_or(true)
            };
            if missing {
                let catalog = soh_core::catalog::Catalog::new(tmdb_key.clone());
                let hydrated = db.write(|conn| Ok(soh_core::catalog_store::hydrate_video(conn, catalog_id, &catalog)));
                if let Ok(Err(_)) = hydrated {
                    return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "Season information is temporarily unavailable. Try again shortly."));
                }
            }
        }
        let validated_season = if let Some(selection) = &season_selection {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let raw: String = conn.query_row("SELECT metadata FROM catalog WHERE id=?", [catalog_id], |row| row.get(0))
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let item: Value = serde_json::from_str(&raw).map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let page_item = item.clone();
            let page_key = tmdb_key.clone();
            let cache_db = db.clone();
            let episode_page = move |season: i64, page: i64| -> Result<Value, String> {
                let mut numbers: Vec<i64> = page_item
                    .get("episodes")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter(|row| row.get("season").or_else(|| row.get("seasonNumber")).and_then(Value::as_i64) == Some(season))
                    .filter_map(|row| row.get("number").and_then(Value::as_i64))
                    .collect();
                if numbers.is_empty() && !page_key.is_empty() {
                    let provider_id = page_item.get("providerId").and_then(Value::as_str).and_then(|v| v.parse::<i64>().ok())
                        .ok_or_else(|| "Episode information is unavailable.".to_string())?;
                    let catalog = soh_core::catalog::Catalog::new(page_key.clone())
                        .with_cache(cache_db.clone());
                    let rows = catalog.season_episodes(provider_id, season)
                        .map_err(|_| "Episode information is unavailable.".to_string())?;
                    numbers = rows.iter().filter_map(|row| row.get("number").and_then(Value::as_i64)).collect();
                }
                numbers.sort_unstable();
                numbers.dedup();
                let per_page = 50usize;
                let start = ((page - 1).max(0) as usize).saturating_mul(per_page);
                let items: Vec<Value> = numbers.into_iter().skip(start).take(per_page).map(|number| json!({"number": number})).collect();
                if items.is_empty() {
                    return Err("Choose a listed episode page.".to_string());
                }
                Ok(json!({"season": season, "page": page, "items": items}))
            };
            let policy = soh_core::seasons::SeasonRequests::validate(selection, &item, Some(episode_page))
                .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?;
            Some(policy)
        } else {
            None
        };
        let (request_id, existing_request) = {
            // `Library::request` owns its transaction, so borrow the single
            // writer connection under its mutex instead of pooling a second writer.
            let conn = db
                .lock_writer()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let existing: Option<i64> = conn.query_row(
                "SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant=? AND edition=?",
                params![actor.id, catalog_id, variant, edition],
                |row| row.get(0),
            ).optional().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            if let Some(id) = existing {
                let decision = soh_core::request_policy::state(&conn, id)
                    .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
                if decision == "declined" {
                    return Err(json_error(StatusCode::CONFLICT, "A declined request for this title exists — remove it first."));
                }
            }
            // Serialize the default card action with creation. Deliberate season,
            // version and edition choices still use the scoped request path.
            if matches!(kind.as_str(), "movie" | "tv" | "anime")
                && variant == "standard" && edition == "any" && season_selection.is_none()
            {
                if (!user.can_request && !user.is_admin)
                    || soh_core::request_policy::check_actor_content(&conn, &user, &[catalog_id]).is_err()
                {
                    return Err(json_error(StatusCode::FORBIDDEN, "Request not permitted."));
                }
                let mut card = json!({"catalogId":catalog_id,"kind":kind});
                soh_core::search::annotate_with_config(&conn, std::slice::from_mut(&mut card), &config);
                if card["ownershipKnown"] == false {
                    return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, "Title status unavailable. Please refresh."));
                }
                if card["inLibrary"] == true || card["requestedGlobally"] == true {
                    return Err(json_error(StatusCode::CONFLICT, "This title is already in the library or requested."));
                }
            }
            let id = Library::new(&conn)
                .request_with_options(&actor, catalog_id, &variant, &edition, options.as_ref(), chapter_selection.as_ref())
                .map_err(library_response)?;
            (id, existing.is_some())
        };
        if let Some(policy) = validated_season {
            let storage = db
                .lock_writer()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let seasons = soh_core::seasons::SeasonRequests::new(&storage)
                .map_err(|message| json_error(StatusCode::INTERNAL_SERVER_ERROR, &message))?;
            let merged = seasons
                .merge(request_id, &policy, existing_request)
                .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?;
            seasons
                .store(request_id, &merged)
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        }
        db.write(|conn| {
            if has_table(conn, "request_state")? {
                conn.execute(
                    "INSERT INTO request_state VALUES(?,'saved','gather-test') ON CONFLICT DO NOTHING",
                    [request_id],
                )?;
            }
            Ok(())
        })
        .map_err(write_response)?;
        let (enabled, approval) = {
            let conn = db
                .read()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let approval = soh_core::request_policy::state(&conn, request_id)
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            (downloads_enabled(&conn), approval)
        };
        let (status, message) = if approval != "approved" {
            (approval.clone(), if approval == "pending" { "Waiting for administrator approval." } else { "This request was declined by an administrator." }.to_string())
        } else if enabled {
            // Schedule the search now so the confirmation describes what really
            // happened: a queued job (or a release-date hold) rather than a
            // saved request the user still has to start by hand.
            // enqueue opens its own BEGIN IMMEDIATE, so it must run on the
            // writer connection directly (not inside Db::write's transaction).
            let scheduled: Result<(), String> = (|| {
                let conn = db.lock_writer().map_err(|_| "writer unavailable".to_string())?;
                let metadata: String = conn
                    .query_row(
                        "SELECT metadata FROM catalog WHERE id=?",
                        [catalog_id],
                        |row| row.get(0),
                    )
                    .map_err(|error| error.to_string())?;
                let mut item: Value = serde_json::from_str(&metadata).unwrap_or_else(|_| json!({}));
                if let Some(object) = item.as_object_mut() {
                    object.insert("catalogId".into(), json!(catalog_id));
                }
                soh_core::engine::enqueue(
                    &conn,
                    request_id,
                    &item,
                    &soh_core::engine::EnqueueOptions::default(),
                )
                .map(|_| ())
            })();
            if scheduled.is_err() {
                return Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC));
            }
            let conn = db
                .read()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let summary = request_summary(&conn, request_id).unwrap_or(Value::Null);
            let state = summary.get("state").and_then(Value::as_str).unwrap_or("queued").to_string();
            let detail = summary.get("message").and_then(Value::as_str).unwrap_or("").trim().to_string();
            let message = if state == "queued" {
                "Request queued. Stories on Hand will search your providers and choose a matching copy.".to_string()
            } else if !detail.is_empty() {
                detail
            } else {
                "Request saved. Use Start request to begin.".to_string()
            };
            (state, message)
        } else {
            ("saved".to_string(), "Saved to Stories on Hand. Requests are currently paused.".to_string())
        };
        Ok((StatusCode::CREATED, Json(json!({
            "id": request_id, "status": status, "downloadsEnabled": enabled, "message": message
        }))).into_response())
    }).await
}

/// `GET /api/requests`.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let kind = query.get("kind").filter(|v| !v.is_empty()).cloned();
    if kind
        .as_deref()
        .is_some_and(|kind| !soh_core::library::KINDS.contains(&kind))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let owner = match query.get("owner") {
        None => None,
        Some(value) if user.is_admin => match value.parse::<i64>() {
            Ok(value) if value > 0 => Some(value),
            _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid request owner."),
        },
        Some(_) => {
            return json_error(
                StatusCode::FORBIDDEN,
                "Only administrators can filter other users.",
            );
        }
    };
    // Administrators default to every user's requests, matching the Requests
    // page; `scope=mine` narrows to their own list.
    let all = match query.get("scope").map(String::as_str) {
        Some("mine") => false,
        Some("all") => true,
        _ => owner.is_some() || user.is_admin,
    };
    let page = query
        .get("page")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(1);
    let per_page = query
        .get("per_page")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| (1..=100).contains(value))
        .unwrap_or(20);
    let db = state.db.clone();
    wait(move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let can_view_all = if all {
            soh_core::auth::capabilities(&conn, &user).ok()
                .and_then(|caps| caps.get("requests.view").and_then(Value::as_bool)).unwrap_or(false)
        } else { false };
        let owner_filter = if all && can_view_all { owner } else { Some(user.id) };
        let tag_filter = query
            .get("tag")
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        if tag_filter.is_some() {
            let _ = soh_core::user_tags::ensure(&conn);
        }
        let tag_clause = if tag_filter.is_some() {
            " AND EXISTS(SELECT 1 FROM request_tag rt JOIN user_tag t ON t.id=rt.tag_id \
             WHERE rt.request_id=r.id AND t.name=? COLLATE NOCASE)"
        } else {
            ""
        };
        let where_clause = "WHERE (? IS NULL OR r.owner_id=?) AND (? IS NULL OR c.kind=? OR EXISTS(SELECT 1 FROM json_each(c.metadata,'$.categories') WHERE value=?))";
        let mut filter_values: Vec<rusqlite::types::Value> = vec![
            owner_filter.map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Integer),
            owner_filter.map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Integer),
            kind.clone().map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Text),
            kind.clone().map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Text),
            kind.clone().map_or(rusqlite::types::Value::Null, rusqlite::types::Value::Text),
        ];
        if let Some(tag) = &tag_filter {
            filter_values.push(rusqlite::types::Value::Text(tag.clone()));
        }
        let total: i64 = conn
            .query_row(
                &format!("SELECT count(*) FROM request r JOIN catalog c ON c.id=r.catalog_id {where_clause}{tag_clause}"),
                rusqlite::params_from_iter(filter_values.iter()),
                |row| row.get(0),
            )
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let total_pages = if total > 0 { (total + per_page - 1) / per_page } else { 0 };
        let offset = (page - 1) * per_page;
        let mut page_values = filter_values.clone();
        page_values.push(rusqlite::types::Value::Integer(per_page));
        page_values.push(rusqlite::types::Value::Integer(offset));
        let mut stmt = conn.prepare(&format!(
            "SELECT r.id FROM request r JOIN catalog c ON c.id=r.catalog_id \
             {where_clause}{tag_clause} \
             ORDER BY r.created_at DESC,r.id DESC LIMIT ? OFFSET ?"
        )).map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let ids = stmt.query_map(rusqlite::params_from_iter(page_values.iter()), |row| row.get::<_, i64>(0))
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut items = Vec::new();
        for id in ids {
            if let Some(item) = request_item(&conn, &user, id.map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?)? {
                items.push(item);
            }
        }
        let mut response = json!({
            "items": items,
            "collections": [],
            "downloadsEnabled": downloads_enabled(&conn),
            "page": page,
            "perPage": per_page,
            "total": total,
            "totalPages": total_pages,
            "hasMore": page * per_page < total
        });
        if user.is_admin {
            let mut requesters = conn.prepare("SELECT DISTINCT u.id,u.display_name FROM gather_user u JOIN request r ON r.owner_id=u.id ORDER BY u.display_name COLLATE NOCASE")
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let rows = requesters.query_map([], |row| Ok(json!({"id": row.get::<_, i64>(0)?, "name": row.get::<_, String>(1)?})))
                .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            response["requesters"] = json!(rows);
        }
        Ok(Json(response).into_response())
    }).await
}

/// `GET /api/requests/{identity}`.
pub async fn detail(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    wait(move || {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let owner: Option<i64> = conn
            .query_row(
                "SELECT owner_id FROM request WHERE id=?",
                [identity],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let Some(owner) = owner else {
            return Err(json_error(StatusCode::NOT_FOUND, "Request not found."));
        };
        if owner != user.id && !user.is_admin {
            return Err(json_error(
                StatusCode::FORBIDDEN,
                "This request belongs to another account.",
            ));
        }
        let item = request_item(&conn, &user, identity)?
            .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Request not found."))?;
        Ok(
            Json(json!({"item": item, "downloadsEnabled": downloads_enabled(&conn)}))
                .into_response(),
        )
    })
    .await
}

/// `DELETE /api/requests/{identity}`.
pub async fn cancel(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    wait(move || {
        let outcome = db.write(|conn| {
            let owner: Option<i64> = conn.query_row("SELECT owner_id FROM request WHERE id=?", [identity], |row| row.get(0)).optional()?;
            let Some(owner) = owner else {
                return Err(Error::Invalid("__LIB:404:Request not found.".into()));
            };
            if owner != user.id && !user.is_admin {
                return Err(Error::Invalid("__LIB:403:This request belongs to another account.".into()));
            }
            request_item(conn, &user, identity)
                .map_err(|_| Error::Invalid("__LIB:403:Content is unavailable for this account".into()))?;
            if has_table(conn, "request_state")? {
                conn.execute("DELETE FROM request_state WHERE request_id=?", [identity])?;
            }
            conn.execute("DELETE FROM request WHERE id=?", [identity])?;
            Ok(())
        });
        outcome.map_err(write_response)?;
        Ok(Json(json!({
            "ok": true,
            "message": "Request removed from Stories on Hand. Library files and active downloads were kept."
        })).into_response())
    }).await
}
