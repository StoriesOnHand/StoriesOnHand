//! Administrator subtitle preferences and database-backed job controls.

use std::collections::HashMap;
use std::path::Path as FilePath;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use soh_core::error::Error;
use soh_core::subtitles::{self, Candidate, SubtitleError, SubtitleJob, SubtitlePreferences};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const PROVIDERS_UNAVAILABLE: &str =
    "Subtitle provider searches are unavailable in this server build.";
const STATES: &[&str] = &[
    "all",
    "queued",
    "searching",
    "downloading",
    "missing",
    "review",
    "preview",
    "available",
    "skipped",
    "failed",
    "blocked",
    "cancelled",
];

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn subtitle_error(error: SubtitleError) -> Response {
    match error {
        SubtitleError::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn write_error(error: Error) -> Response {
    match error {
        Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn map_subtitle(error: SubtitleError) -> Error {
    match error {
        SubtitleError::Invalid(message) => Error::Invalid(message),
        SubtitleError::Database(error) => Error::Database(error),
        SubtitleError::Json(error) => Error::Json(error),
    }
}

fn preference_value(preferences: SubtitlePreferences) -> Value {
    serde_json::to_value(preferences).unwrap_or_else(|_| json!({}))
}

fn title_row(
    conn: &rusqlite::Connection,
    identity: i64,
) -> Result<Option<(String, String)>, rusqlite::Error> {
    conn.query_row(
        "SELECT title,kind FROM catalog WHERE id=?",
        [identity],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .optional()
}

fn valid_video_kind(kind: &str) -> bool {
    matches!(kind, "movie" | "tv" | "anime")
}

fn folder_profiles(conn: &rusqlite::Connection) -> Result<Vec<Value>, SubtitleError> {
    if !subtitles::table_exists(conn, "library_folder")? {
        return Ok(Vec::new());
    }
    let mut statement = conn
        .prepare("SELECT id,name,path,kind FROM library_folder ORDER BY name COLLATE NOCASE,id")?;
    let rows = statement.query_map([], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;
    let mut profiles = Vec::new();
    for row in rows {
        let (id, name, path, kind) = row?;
        profiles.push(json!({
            "id": id,
            "name": name,
            "path": path,
            "kind": kind,
            "languages": subtitles::folder_languages(conn, id)?,
        }));
    }
    Ok(profiles)
}

/// `GET /api/admin/subtitles/settings`.
pub async fn settings(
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
        let preferences = match subtitles::settings(&conn, None) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let profiles = match folder_profiles(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let mut value = preference_value(preferences);
        if let Some(object) = value.as_object_mut() {
            object.insert("folderProfiles".into(), json!(profiles));
            object.insert("languagesAvailable".into(), json!({}));
            object.insert("languageCatalogSource".into(), Value::Null);
            object.insert("languageCatalogRefreshed".into(), json!(false));
            object.insert("providers".into(), json!([]));
            object.insert(
                "acquisitionPaused".into(),
                json!(!soh_core::engine::downloads_enabled(&conn).unwrap_or(false)),
            );
        }
        Json(value).into_response()
    })
    .await
}

/// `POST /api/admin/subtitles/settings`.
pub async fn save_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let preferences: SubtitlePreferences = match serde_json::from_value(parse_body(&body)) {
        Ok(value) => value,
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "Check the subtitle preferences."),
    };
    let db = state.db.clone();
    blocking(move || {
        let saved = preferences.clone();
        match db.write(|conn| {
            subtitles::save_preferences(conn, None, &preferences).map_err(map_subtitle)
        }) {
            Ok(()) => {
                let mut value = preference_value(saved);
                value["message"] = json!(
                    "Subtitle preferences saved. Existing video and subtitle files are kept."
                );
                Json(value).into_response()
            }
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `GET /api/admin/catalog/{identity}/subtitles/preferences`.
pub async fn title_preferences(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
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
        let (title, kind) = match title_row(&conn, identity) {
            Ok(Some(value)) => value,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Choose an existing title."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if !valid_video_kind(&kind) {
            return json_error(StatusCode::BAD_REQUEST, "Choose a movie or show.");
        }
        let overridden = conn
            .query_row(
                "SELECT 1 FROM subtitle_title_policy WHERE catalog_id=?",
                [identity],
                |_| Ok(()),
            )
            .optional()
            .unwrap_or(None)
            .is_some();
        match subtitles::settings(&conn, Some(identity)) {
            Ok(preferences) => {
                let mut value = preference_value(preferences);
                value["title"] = json!(title);
                value["overridden"] = json!(overridden);
                Json(value).into_response()
            }
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/catalog/{identity}/subtitles/preferences`.
pub async fn save_title_preferences(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let value = parse_body(&body);
    let inherit = value == json!({"inherit": true});
    let preferences = if inherit {
        None
    } else {
        match serde_json::from_value::<SubtitlePreferences>(value) {
            Ok(value) => Some(value),
            Err(_) => {
                return json_error(StatusCode::BAD_REQUEST, "Check the subtitle preferences.");
            }
        }
    };
    let db = state.db.clone();
    blocking(move || {
        let response_preferences = preferences.clone();
        let result = db.write(|conn| {
            let Some((_, kind)) = title_row(conn, identity)? else {
                return Err(Error::Invalid("Choose an existing title.".into()));
            };
            if !valid_video_kind(&kind) {
                return Err(Error::Invalid("Choose a movie or show.".into()));
            }
            if let Some(preferences) = &preferences {
                subtitles::save_preferences(conn, Some(identity), preferences)
                    .map_err(map_subtitle)?;
            } else {
                subtitles::inherit_preferences(conn, identity).map_err(map_subtitle)?;
            }
            Ok(())
        });
        match result {
            Ok(()) if inherit => {
                Json(json!({"message":"This title now follows server preferences."}))
                    .into_response()
            }
            Ok(()) => {
                let mut value = preference_value(response_preferences.unwrap());
                value["upgradeDays"] = json!(0);
                value["message"] = json!("Subtitle preferences saved for this title.");
                Json(value).into_response()
            }
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/folders/{folder_id}`.
pub async fn save_folder(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(folder_id): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object().filter(|value| value.len() == 1) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the folder subtitle preferences.",
        );
    };
    let Some(languages) = object.get("languages").and_then(Value::as_array) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the folder subtitle preferences.",
        );
    };
    let Some(languages) = languages
        .iter()
        .map(Value::as_str)
        .collect::<Option<Vec<_>>>()
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Check the folder subtitle preferences.",
        );
    };
    let languages = languages
        .into_iter()
        .map(str::to_string)
        .collect::<Vec<_>>();
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            let exists = conn
                .query_row(
                    "SELECT 1 FROM library_folder WHERE id=?",
                    [folder_id],
                    |_| Ok(()),
                )
                .optional()?;
            if exists.is_none() {
                return Err(Error::Invalid("Choose an existing library folder.".into()));
            }
            subtitles::save_folder_languages(conn, folder_id, &languages).map_err(map_subtitle)?;
            folder_profiles(conn).map_err(map_subtitle)
        });
        match result {
            Ok(profiles) => Json(
                json!({"folderProfiles":profiles,"message":"Folder subtitle languages saved."}),
            )
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

fn candidate_value(candidate: &Candidate) -> Value {
    let mut value = serde_json::to_value(candidate).unwrap_or_else(|_| json!({}));
    if value.get("id").is_none() {
        let id = candidate
            .file_id
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| candidate.file_id.to_string());
        value["id"] = json!(id);
    }
    value
}

fn candidate_key(candidate: &Candidate) -> String {
    candidate_value(candidate)
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| candidate.file_id.to_string())
}

fn public_job(
    conn: &rusqlite::Connection,
    job: SubtitleJob,
    title: String,
    excluded: i64,
    actor_id: i64,
) -> Result<Value, SubtitleError> {
    let timing_preview = if job.state == "preview" && job.actor_id == actor_id {
        subtitles::load_preview(conn, &job.id)?.filter(|preview| {
            preview.identity == job.identity.to_string() && preview.signature == job.signature
        }).map(|preview| json!({
            "before": serde_json::from_str::<Value>(&preview.before_sample).unwrap_or(Value::Null),
            "after": serde_json::from_str::<Value>(&preview.after_sample).unwrap_or(Value::Null),
            "expired": preview.expires < crate::app::now_unix() as f64,
        }))
    } else {
        None
    };
    let file = FilePath::new(&job.media)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(&job.media);
    Ok(json!({
        "id": job.id,
        "catalogId": job.catalog_id,
        "title": title,
        "file": file,
        "state": job.state,
        "message": job.message,
        "language": job.policy.language,
        "forced": job.policy.forced,
        "upgrade": job.policy.upgrade,
        "updated": job.updated,
        "attempts": job.attempts,
        "excludedCount": excluded,
        "timingPreview": timing_preview,
        "candidates": job.candidates.iter().map(candidate_value).collect::<Vec<_>>(),
    }))
}

/// `GET /api/admin/subtitles`.
pub async fn jobs(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let status = query.get("status").map(String::as_str).unwrap_or("all");
    if !STATES.contains(&status) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle status filter.");
    }
    let page = query
        .get("page")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, 100_000);
    let status = status.to_string();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let filter = (status != "all").then_some(status.as_str());
        let total: i64 = match conn.query_row(
            "SELECT count(*) FROM subtitle_job s JOIN catalog c ON c.id=s.catalog_id WHERE c.kind IN ('movie','tv','anime') AND (? IS NULL OR s.state=?)",
            params![filter, filter], |row| row.get(0),
        ) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let pages = ((total.max(1) as usize + 19) / 20).max(1);
        let page = page.min(pages);
        let mut statement = match conn.prepare(
            "SELECT s.id,c.title,(SELECT count(*) FROM subtitle_exclusion x WHERE x.job_id=s.id) FROM subtitle_job s JOIN catalog c ON c.id=s.catalog_id WHERE c.kind IN ('movie','tv','anime') AND (? IS NULL OR s.state=?) ORDER BY s.updated DESC,s.id LIMIT 20 OFFSET ?"
        ) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let rows = match statement.query_map(params![filter, filter, ((page - 1) * 20) as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?))
        }) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let mut items = Vec::new();
        for row in rows {
            let (id, title, excluded) = match row {
                Ok(value) => value,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let job = match subtitles::load_job(&conn, &id) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) => return subtitle_error(error),
            };
            match public_job(&conn, job, title, excluded, user.id) {
                Ok(value) => items.push(value),
                Err(error) => return subtitle_error(error),
            }
        }
        Json(json!({"items":items,"total":total,"page":page,"totalPages":pages,"perPage":20})).into_response()
    }).await
}

/// Provider-dependent title scan is explicit rather than silently doing nothing.
pub async fn scan(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    if body.as_object().is_none_or(|object| {
        object
            .keys()
            .any(|key| !matches!(key.as_str(), "offset" | "upgrade"))
            || object
                .get("upgrade")
                .is_some_and(|value| !value.is_boolean())
    }) {
        return json_error(StatusCode::BAD_REQUEST, "Check the subtitle scan page.");
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        match title_row(&conn, identity) {
            Ok(Some((_, kind))) if valid_video_kind(&kind) => {
                json_error(StatusCode::SERVICE_UNAVAILABLE, PROVIDERS_UNAVAILABLE)
            }
            Ok(Some(_)) => json_error(StatusCode::BAD_REQUEST, "Choose a movie or show."),
            Ok(None) => json_error(StatusCode::NOT_FOUND, "Choose an existing title."),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/{identity}/{action}` for DB-only controls.
pub async fn action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    if identity.len() != 32
        || !identity
            .bytes()
            .all(|value| value.is_ascii_hexdigit() && !value.is_ascii_uppercase())
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing subtitle job.");
    }
    if matches!(action.as_str(), "choose" | "preview" | "confirm") {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Subtitle provider downloads and file publishing are unavailable in this server build.",
        );
    }
    if !matches!(
        action.as_str(),
        "retry" | "cancel" | "exclude" | "restore-exclusions"
    ) {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing subtitle job.");
    }
    let body = parse_body(&body);
    let candidate = if action == "exclude" {
        let Some(object) = body.as_object().filter(|value| value.len() == 1) else {
            return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
        };
        match object.get("candidateId").and_then(Value::as_str) {
            Some(value) => Some(value.to_string()),
            None => return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action."),
        }
    } else {
        if body.as_object().is_none_or(|object| !object.is_empty()) {
            return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
        }
        None
    };
    let db = state.db.clone();
    blocking(move || {
        let now = crate::app::now_unix() as f64;
        let result = db.write(|conn| {
            let Some(job) = subtitles::load_job(conn, &identity).map_err(map_subtitle)? else {
                return Err(Error::Invalid("This subtitle job is unavailable.".into()));
            };
            if let Some(candidate_id) = candidate {
                let Some(choice) = job.candidates.iter().find(|value| candidate_key(value) == candidate_id) else {
                    return Err(Error::Invalid("These subtitle choices expired. Search again.".into()));
                };
                let file_id = choice.file_id.as_str().map(str::to_string).unwrap_or_else(|| choice.file_id.to_string());
                subtitles::add_exclusion(conn, &identity, &choice.provider, &file_id).map_err(map_subtitle)?;
                return Ok("exclude");
            }
            if action == "restore-exclusions" {
                subtitles::clear_exclusions(conn, &identity).map_err(map_subtitle)?;
            }
            let (state, message) = if action == "cancel" {
                ("cancelled", "Subtitle work cancelled.")
            } else {
                ("queued", "Subtitle check queued.")
            };
            conn.execute("DELETE FROM subtitle_preview WHERE job_id=?", [&identity])?;
            conn.execute(
                "UPDATE subtitle_job SET actor_id=?,state=?,message=?,selected=NULL,attempts=0,due=?,updated=? WHERE id=?",
                params![user.id, state, message, now, now, identity],
            )?;
            Ok(if action == "cancel" { "cancel" } else { "queued" })
        });
        match result {
            Ok("exclude") => Json(json!({"ok":true,"message":"Subtitle release skipped."})).into_response(),
            Ok("cancel") => Json(json!({"ok":true,"message":"Subtitle work cancelled."})).into_response(),
            Ok(_) => Json(json!({"ok":true,"message":"Subtitle check queued."})).into_response(),
            Err(error) => write_error(error),
        }
    }).await
}
