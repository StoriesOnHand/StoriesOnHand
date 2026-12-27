//! Administrative catalog and library-operation HTTP adapters.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use soh_core::content_policy::ContentPolicies;
use soh_core::video_web_routes::VideoWebRouteError;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn typed_error(status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, message)
    }
}

fn video_error(error: VideoWebRouteError) -> Response {
    typed_error(error.status(), error.message())
}

fn catalog_metadata(conn: &rusqlite::Connection, identity: i64) -> Result<Option<Value>, ()> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            [identity],
            |row| row.get(0),
        )
        .optional()
        .map_err(|_| ())?;
    raw.map(|raw| serde_json::from_str(&raw).map_err(|_| ()))
        .transpose()
}

/// `GET /api/admin/catalog/{identity}/audience`.
pub async fn audience_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let plex_connected = state
        .config
        .raw
        .pointer("/media_providers/plex/server_id")
        .and_then(Value::as_str)
        .is_some_and(|value| !value.is_empty())
        && state
            .config
            .raw
            .pointer("/user_directory/plex/token")
            .and_then(Value::as_str)
            .is_some_and(|value| !value.is_empty());
    blocking(move || {
        let result = db.write(|conn| {
            let Some(item) = catalog_metadata(conn, identity)
                .map_err(|_| soh_core::error::Error::Invalid(GENERIC.into()))?
            else {
                return Ok(None);
            };
            let policies = ContentPolicies::new(conn).map_err(soh_core::error::Error::Invalid)?;
            let mut value = policies
                .rating_details(&item)
                .map_err(soh_core::error::Error::Invalid)?;
            let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
            let title_age: Option<i64> = conn
                .query_row(
                    "SELECT min_age FROM title_audience WHERE ref=?",
                    [reference],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|error| soh_core::error::Error::Invalid(error.to_string()))?;
            let object = value.as_object_mut().unwrap();
            object.insert("titleMinimumAge".into(), json!(title_age));
            object.insert("comicInfoRatings".into(), json!([]));
            object.insert("plexConnected".into(), json!(plex_connected));
            Ok(Some(value))
        });
        match result {
            Ok(Some(value)) => Json(value).into_response(),
            Ok(None) => json_error(StatusCode::NOT_FOUND, "Title not found."),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/catalog/{identity}/audience`.
pub async fn audience_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a title or verified book series and a minimum age.",
        );
    };
    if !object.contains_key("minimumAge")
        || object
            .keys()
            .any(|key| !matches!(key.as_str(), "minimumAge" | "scope"))
        || !matches!(
            object
                .get("scope")
                .and_then(Value::as_str)
                .unwrap_or("title"),
            "title" | "series"
        )
        || !matches!(
            object.get("minimumAge"),
            Some(Value::Null) | Some(Value::Number(_))
        )
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a title or verified book series and a minimum age.",
        );
    }
    let minimum_age = object.get("minimumAge").and_then(Value::as_i64);
    let series = object.get("scope").and_then(Value::as_str) == Some("series");
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let Some(item) = catalog_metadata(conn, identity)
                .map_err(|_| soh_core::error::Error::Invalid(GENERIC.into()))?
            else {
                return Ok(false);
            };
            let reference = if series {
                if !matches!(
                    item.get("kind").and_then(Value::as_str),
                    Some("book" | "audiobook")
                ) {
                    return Err(soh_core::error::Error::Invalid(
                        "This title has no verified book series.".into(),
                    ));
                }
                item.get("seriesRef")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        soh_core::error::Error::Invalid(
                            "This title has no verified book series.".into(),
                        )
                    })?
            } else {
                item.get("ref")
                    .and_then(Value::as_str)
                    .filter(|value| !value.is_empty())
                    .ok_or_else(|| {
                        soh_core::error::Error::Invalid(
                            "Choose a title with a verified catalog identity.".into(),
                        )
                    })?
            };
            ContentPolicies::new(conn)
                .map_err(soh_core::error::Error::Invalid)?
                .audience(reference, minimum_age)
                .map_err(soh_core::error::Error::Invalid)?;
            Ok(true)
        });
        match result {
            Ok(true) => Json(
                json!({"ok":true,"message":"Audience review saved. Provider ratings were kept."}),
            )
            .into_response(),
            Ok(false) => json_error(StatusCode::NOT_FOUND, "Title not found."),
            Err(soh_core::error::Error::Invalid(message)) => {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn video_policy_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || match db.read() {
        Ok(conn) => match soh_core::video_web_routes::video_policy(&conn, &actor, json!({})) {
            Ok(value) => Json(value).into_response(),
            Err(error) => video_error(error),
        },
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    })
    .await
}

pub async fn video_policy_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || match db.write(|conn| {
        let object = body.as_object().filter(|value| !value.is_empty())
            .ok_or_else(|| soh_core::error::Error::Invalid("Choose explicit video import and replacement settings.".into()))?;
        let allowed = ["replaceUpgrades", "hardlinkImports", "writeNfo"];
        if object.iter().any(|(key, value)| !allowed.contains(&key.as_str()) || !value.is_boolean()) {
            return Err(soh_core::error::Error::Invalid("Choose explicit video import and replacement settings.".into()));
        }
        for (name, key) in [
            ("replaceUpgrades", "video-replace-upgrades"),
            ("hardlinkImports", "video-hardlink-imports"),
            ("writeNfo", "video-write-nfo"),
        ] {
            if let Some(value) = object.get(name) {
                conn.execute(
                    "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    rusqlite::params![key, if value == &Value::Bool(true) { "true" } else { "false" }],
                )?;
            }
        }
        let value = serde_json::to_value(soh_core::video_library_actions::policy(conn)
            .map_err(|error| soh_core::error::Error::Invalid(error.message().into()))?)
            .map_err(|error| soh_core::error::Error::Invalid(error.to_string()))?;
        let mut object = value.as_object().cloned().unwrap_or_default();
        object.insert("message".into(), json!("Video file policies saved. Existing files were not changed."));
        Ok(Value::Object(object))
    }) {
        Ok(value) => Json(value).into_response(),
        Err(soh_core::error::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

pub async fn managed_copy_requests(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || match db.read() {
        Ok(conn) => match soh_core::video_web_routes::managed_copy_requests(
            &conn,
            &actor,
            json!({"catalogId":identity}),
        ) {
            Ok(value) => Json(value).into_response(),
            Err(error) => video_error(error),
        },
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    })
    .await
}

pub async fn operation_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || match db.read() {
        Ok(conn) => match soh_core::video_web_routes::video_operation_status(
            &conn,
            &actor,
            json!({"identity":identity}),
        ) {
            Ok(value) => Json(value).into_response(),
            Err(error) => video_error(error),
        },
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    })
    .await
}

pub async fn resume_acquisition(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let confirmation = parse_body(&body)
        .get("confirmation")
        .and_then(Value::as_str)
        .map(str::to_string);
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            soh_core::library_ops_web::initialize(conn).map_err(|error| soh_core::error::Error::Invalid(error.message().into()))?;
            let raw: Option<String> = conn.query_row("SELECT metadata FROM catalog WHERE id=?", [identity], |row| row.get(0)).optional()?;
            let Some(raw) = raw else { return Ok(None) };
            let item: Value = serde_json::from_str(&raw).map_err(|error| soh_core::error::Error::Invalid(error.to_string()))?;
            let title = item.get("title").and_then(Value::as_str).unwrap_or("");
            if confirmation.as_deref() != Some(title) {
                return Err(soh_core::error::Error::Invalid("Confirm the title to resume automatic acquisition.".into()));
            }
            if let Some(reference) = item.get("ref").and_then(Value::as_str) {
                conn.execute("DELETE FROM media_retirement WHERE ref=?", [reference])?;
            }
            conn.execute("UPDATE acquisition_job SET state='queued',imported=NULL,message='Automatic acquisition resumed by an administrator.' WHERE catalog_id=? AND state='removed' AND detached=0", [identity])?;
            soh_core::release_dates::reclassify_catalog(conn,identity,&soh_core::calendar::today_utc()).map_err(soh_core::Error::Invalid)?;
            Ok(Some(()))
        });
        match result {
            Ok(Some(())) => Json(json!({"ok":true,"message":"Automatic acquisition resumed for this title."})).into_response(),
            Ok(None) => json_error(StatusCode::NOT_FOUND, "This title is no longer in the catalog."),
            Err(soh_core::error::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

pub async fn library_setup(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move || {
        let setup = soh_core::library_setup::LibrarySetup::new(config);
        match db.read().and_then(|conn| {
            let folders = setup.folders(&conn, &actor).map_err(|error| soh_core::error::Error::Invalid(error.message().into()))?;
            let move_folders: Vec<Value> = folders.iter().map(|folder| json!({
                "id":folder.get("id"), "name":folder.get("name"), "kind":folder.get("kind"), "path":folder.get("path")
            })).collect();
            Ok(json!({
                "libraryRoot":setup.root(), "approvedRoots":setup.approved(), "roots":setup.roots(),
                "folders":folders, "moveFolders":move_folders
            }))
        }) {
            Ok(value) => Json(value).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

pub async fn duplicates(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let limit = query
        .get("limit")
        .map(|value| value.parse::<usize>())
        .transpose();
    let offset = query
        .get("offset")
        .map(|value| value.parse::<usize>())
        .transpose();
    let (limit, offset) = match (limit, offset) {
        (Ok(limit), Ok(offset)) => (limit.unwrap_or(50), offset.unwrap_or(0)),
        _ => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose a page size between 1 and 200.",
            );
        }
    };
    if !(1..=200).contains(&limit) || offset > 1_000_000 {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a page size between 1 and 200.",
        );
    }
    let setup = soh_core::library_setup::LibrarySetup::new((*state.config).clone());
    let roots = setup.roots();
    let db = state.db.clone();
    blocking(move || match db.read() {
        Ok(conn) => {
            let folders = conn
                .prepare("SELECT kind,path FROM library_folder WHERE kind IN ('movie','movies','tv','anime')")
                .and_then(|mut stmt| {
                    stmt.query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            std::path::PathBuf::from(row.get::<_, String>(1)?),
                        ))
                    })?
                    .collect::<Result<Vec<_>, _>>()
                })
                .unwrap_or_default();
            let fingerprint: String = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM inventory_item) || ':' || (SELECT count(*) FROM catalog) || ':' || (SELECT count(*) FROM acquisition_job)",
                    [],
                    |row| row.get(0),
                )
                .unwrap_or_else(|_| "unknown".into());
            let cached = {
                let guard = DUPLICATES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                guard
                    .as_ref()
                    .filter(|entry| {
                        entry.fingerprint == fingerprint && entry.at.elapsed() < DUPLICATES_TTL
                    })
                    .map(|entry| Arc::clone(&entry.groups))
            };
            let groups = match cached {
                Some(groups) => groups,
                None => match soh_core::bulk_files::duplicate_groups(&conn, &roots, &folders) {
                    Ok(groups) => {
                        let groups = Arc::new(groups);
                        let mut guard =
                            DUPLICATES_CACHE.lock().unwrap_or_else(|e| e.into_inner());
                        *guard = Some(DuplicatesCache {
                            at: Instant::now(),
                            fingerprint,
                            groups: Arc::clone(&groups),
                        });
                        groups
                    }
                    Err(error) => return typed_error(error.status(), error.message()),
                },
            };
            let total = groups.len();
            let page: Vec<_> = groups.iter().skip(offset).take(limit).cloned().collect();
            Json(json!({
                "groups": page,
                "total": total,
                "limit": limit,
                "offset": offset,
                "hasMore": offset + limit < total,
                "readOnly": true,
                "deletedFiles": 0,
                "message": "This report only lists paths. It does not delete, merge or rename files.",
            }))
            .into_response()
        }
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    })
    .await
}

const DUPLICATES_TTL: Duration = Duration::from_secs(60);

struct DuplicatesCache {
    at: Instant,
    fingerprint: String,
    groups: Arc<Vec<soh_core::bulk_files::DuplicateGroup>>,
}

static DUPLICATES_CACHE: LazyLock<Mutex<Option<DuplicatesCache>>> =
    LazyLock::new(|| Mutex::new(None));

/// Metadata-only catalog seasons route; enriches missing TMDB seasons on demand.
pub async fn seasons(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let tmdb_key = crate::discover_routes::key(&state).await;
    let db = state.db.clone();
    blocking(move || {
        let mut conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let mut item = match catalog_metadata(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Search for this title again."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let tv = matches!(item.get("kind").and_then(Value::as_str), Some("tv" | "anime"));
        if !tv {
            return json_error(StatusCode::BAD_REQUEST, "Choose a TV show or anime.");
        }
        let missing = item.get("seasonList").and_then(Value::as_array).is_none_or(|rows| rows.is_empty());
        if missing && !tmdb_key.is_empty() {
            let catalog = soh_core::catalog::Catalog::new(tmdb_key);
            let hydrated = db.write(|c| Ok(soh_core::catalog_store::hydrate_video(c, identity, &catalog)));
            match hydrated {
                Ok(Ok(value)) => item = value,
                Ok(Err(error)) => eprintln!("catalog seasons hydration failed id={identity} reason={error:?}"),
                Err(_) => eprintln!("catalog seasons hydration write failed id={identity}"),
            }
            conn = match db.read() {
                Ok(conn) => conn,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
        }
        let raw = item.get("seasonList").and_then(Value::as_array).cloned().unwrap_or_default();
        let request_id: Option<i64> = conn
            .query_row(
                "SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' ORDER BY (edition='any') DESC,id DESC LIMIT 1",
                params![user.id, identity],
                |row| row.get(0),
            )
            .optional()
            .unwrap_or(None);
        let selection: Option<Value> = request_id.and_then(|rid| {
            conn.query_row("SELECT policy FROM request_tv_scope WHERE request_id=?", [rid], |row| row.get::<_, String>(0))
                .optional().ok().flatten().and_then(|text| serde_json::from_str(&text).ok())
        });
        let rows: Vec<Value> = raw
            .into_iter()
            .map(|mut row| {
                let number = row.get("number").and_then(Value::as_i64).unwrap_or(0);
                let requested = selection
                    .as_ref()
                    .is_some_and(|policy| soh_core::seasons::whole_season(Some(policy), number));
                if let Some(map) = row.as_object_mut() {
                    map.insert("requested".into(), json!(requested));
                    map.entry("availableEpisodes".to_string()).or_insert(json!(0));
                }
                row
            })
            .collect();
        Json(json!({
            "items": rows,
            "selection": selection,
            "requestId": request_id,
            "ongoing": !matches!(item.get("status").and_then(Value::as_str), Some("Ended" | "Canceled"))
        }))
        .into_response()
    })
    .await
}

/// Metadata-only illustrated-series chapter listing.
pub async fn chapters(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let page = match query
        .get("page")
        .map(|value| value.parse::<usize>())
        .transpose()
    {
        Ok(Some(page @ 1..=1000)) => page,
        Ok(None) => 1,
        _ => return json_error(StatusCode::BAD_REQUEST, "Choose a valid chapter page."),
    };
    let db = state.db.clone();
    blocking(move || match db.read() {
        Ok(conn) => match catalog_metadata(&conn, identity) {
            Ok(Some(item)) if matches!(item.get("kind").and_then(Value::as_str), Some("manga" | "manhwa" | "webtoon")) => {
                let all = item.get("chapters").and_then(Value::as_array).cloned().unwrap_or_default();
                let items: Vec<Value> = all.iter().skip((page - 1) * 50).take(50).map(|row| json!({
                    "number":row.get("chapterNumber").or_else(|| row.get("number")).cloned().unwrap_or(Value::Null),
                    "name":row.get("name").cloned().unwrap_or(Value::Null)
                })).collect();
                let request_id: Option<i64> = conn.query_row(
                    "SELECT id FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' ORDER BY (edition='any') DESC,id DESC LIMIT 1",
                    params![user.id, identity], |row| row.get(0),
                ).optional().unwrap_or(None);
                let scope = request_id.and_then(|rid| soh_core::chapter_scope::get(&conn, rid).ok().flatten());
                let native = item.get("nativeSource").is_some_and(Value::is_object);
                let ranges = scope.as_ref().and_then(|policy| policy.get("ranges")).cloned().unwrap_or_else(|| json!([]));
                let whole = request_id.is_some() && (!native || scope.is_none());
                let protected = item.pointer("/nativeMigration/after").cloned().unwrap_or(Value::Null);
                Json(json!({
                    "items":items,"total":all.len(),"page":page,"hasNext":page*50<all.len(),
                    "source":item.get("provider"),"completeCatalog":false,
                    "requestId":request_id,
                    "wholeSeries":whole,
                    "chapterRanges":if native { ranges } else { Value::Null },
                    "protectedThrough":protected,
                    "message":"All listed chapters are included when you add the series. New chapters stay monitored."
                })).into_response()
            }
            Ok(Some(_)) => json_error(StatusCode::BAD_REQUEST, "Choose an illustrated series."),
            Ok(None) => json_error(StatusCode::NOT_FOUND, "Search for this title again."),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        },
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

/// `POST /api/admin/catalog/{identity}/release-override`.
/// Per-title release timing override: an explicit date, or a different
/// minimum-availability window (`announced` | `cinema` | `home`). Sending
/// `{"clear": true}` removes the override.
pub async fn release_override(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            soh_core::release_dates::save_override(conn, identity, &body)
                .map_err(soh_core::error::Error::Invalid)
        });
        match result {
            Ok(value) => Json(value).into_response(),
            Err(soh_core::error::Error::Invalid(message)) => {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `GET /api/admin/releases/audit`. Reports how many `available` jobs belong
/// to titles that are actually unreleased, plus every job parked on a date.
pub async fn release_audit(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let today = soh_core::calendar::today_utc();
        let audit = soh_core::release_dates::audit(&conn, &today);
        let (window, country) = soh_core::release_dates::policy(&conn);
        Json(json!({"audit": audit, "minimumAvailability": window, "country": country})).into_response()
    })
    .await
}

/// `POST /api/admin/releases/sync`. Recomputes stored release fields for every
/// title and reclassifies queued/parked jobs against the current date.
pub async fn release_sync(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let today = soh_core::calendar::today_utc();
            let refreshed = soh_core::release_dates::sync_all(conn)
                .map_err(soh_core::error::Error::Invalid)?;
            let reclass = soh_core::release_dates::reclassify(conn, &today)
                .map_err(soh_core::error::Error::Invalid)?;
            Ok((refreshed, reclass))
        });
        match result {
            Ok((refreshed, reclass)) => Json(json!({
                "refreshed": refreshed,
                "parked": reclass.demoted.len(),
                "promoted": reclass.promoted.len(),
                "message": format!("Refreshed {refreshed} release dates; {} jobs parked, {} released.", reclass.demoted.len(), reclass.promoted.len()),
            }))
            .into_response(),
            Err(soh_core::error::Error::Invalid(message)) => {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}
