//! Administrator subtitle preferences, provider search, downloads and job controls.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path as FilePath;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};
use soh_core::error::Error;
use soh_core::provider_integrations::{
    TypedError, clean_srt, opensubtitles_request, parse_opensubtitles, parse_subdl,
    subdl_download_url, subdl_request,
};
use soh_core::subtitles::{
    self, Candidate, Hearing, SubtitleError, SubtitleJob, SubtitleOutputSettings, SubtitlePolicy,
    SubtitlePreferences, SubtitlePreview,
};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const NO_PROVIDERS: &str =
    "Connect OpenSubtitles or SubDL in Connections before searching for subtitles.";
const PROVIDER_UNREACHABLE: &str =
    "The subtitle provider could not be reached. Check its connection and try again.";
const INVALID_PROVIDER_RESPONSE: &str = "The subtitle provider returned an invalid response.";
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

fn typed_error(error: TypedError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, error.message())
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
        .prepare("SELECT id,name,path,kind FROM library_folder WHERE kind IN ('movie','movies','tv','anime') ORDER BY name COLLATE NOCASE,id")?;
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
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let provider_rows = {
        let settings = state.connections.lock().await;
        settings.subtitle_providers().unwrap_or_default()
    };
    let provider_accounts = {
        let settings = state.connections.lock().await;
        settings.subtitle_accounts().unwrap_or_default()
    };
    let opensubtitles = {
        let settings = state.connections.lock().await;
        settings.current("opensubtitles").ok()
    };
    let refresh_languages = query
        .get("refreshLanguages")
        .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"));
    let db = state.db.clone();
    blocking(move || {
        let cached_catalog = db
            .read()
            .ok()
            .and_then(|conn| cached_language_catalog(&conn));
        let has_cached = cached_catalog
            .as_ref()
            .and_then(|value| value.get("languages"))
            .and_then(Value::as_object)
            .is_some_and(|map| !map.is_empty());
        let mut fresh_catalog: Option<Value> = None;
        if refresh_languages || !has_cached {
            if let Some(value) = fetch_language_catalog(opensubtitles.as_ref()) {
                let stored = db.write(|conn| {
                    conn.execute(
                        "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                        rusqlite::params![LANGUAGE_CACHE_KEY, value.to_string()],
                    )?;
                    Ok(())
                });
                if stored.is_err() {
                    eprintln!("subtitle language catalog could not be persisted");
                }
                fresh_catalog = Some(value);
            }
        }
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
        let tag_profiles = match subtitles::tag_profiles(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let backoff = match subtitles::backoff_rows(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let hook = match subtitles::hook_settings(&conn) {
            Ok(value) => value.map(|(command, timeout)| json!({"command": command, "timeoutSeconds": timeout})),
            Err(error) => return subtitle_error(error),
        };
        let language_mappings = match subtitles::language_mappings(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let processing = match subtitles::output_settings(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let anti_captcha = match subtitles::anti_captcha_settings(&conn) {
            Ok(value) => value,
            Err(error) => return subtitle_error(error),
        };
        let mut value = preference_value(preferences);
        if let Some(object) = value.as_object_mut() {
            object.insert("folderProfiles".into(), json!(profiles));
            object.insert("tagProfiles".into(), json!(tag_profiles));
            object.insert("providerBackoff".into(), json!(backoff));
            object.insert("hook".into(), hook.unwrap_or(Value::Null));
            object.insert("languageMappings".into(), json!(language_mappings));
            object.insert("processing".into(), json!(processing));
            object.insert("antiCaptcha".into(), anti_captcha);
            let catalog = language_catalog(&conn, fresh_catalog.as_ref());
            object.insert("languagesAvailable".into(), catalog.get("languages").cloned().unwrap_or_else(|| json!({})));
            object.insert("languageCatalogSource".into(), catalog.get("source").cloned().unwrap_or(Value::Null));
            object.insert("languageCatalogRefreshed".into(), catalog.get("refreshed").cloned().unwrap_or(json!(false)));
            object.insert("languageCatalogRefreshedAt".into(), catalog.get("refreshedAt").cloned().unwrap_or(Value::Null));
            object.insert("providers".into(), json!(provider_rows));
            object.insert("providerAccounts".into(), json!(provider_accounts));
            object.insert(
                "acquisitionPaused".into(),
                json!(!soh_core::engine::downloads_enabled(&conn).unwrap_or(false)),
            );
        }
        Json(value).into_response()
    })
    .await
}

/// Built-in fallback so the language picker is usable before the first
/// provider refresh.
const FALLBACK_LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"), ("es", "Spanish"), ("fr", "French"), ("de", "German"),
    ("it", "Italian"), ("pt", "Portuguese"), ("pt-br", "Portuguese (Brazil)"),
    ("nl", "Dutch"), ("pl", "Polish"), ("ru", "Russian"), ("uk", "Ukrainian"),
    ("tr", "Turkish"), ("ar", "Arabic"), ("he", "Hebrew"), ("fa", "Persian"),
    ("hi", "Hindi"), ("bn", "Bengali"), ("ta", "Tamil"), ("te", "Telugu"),
    ("ja", "Japanese"), ("ko", "Korean"), ("zh", "Chinese (simplified)"),
    ("zh-hant", "Chinese (traditional)"), ("vi", "Vietnamese"), ("th", "Thai"),
    ("id", "Indonesian"), ("ms", "Malay"), ("sv", "Swedish"), ("no", "Norwegian"),
    ("da", "Danish"), ("fi", "Finnish"), ("cs", "Czech"), ("sk", "Slovak"),
    ("hu", "Hungarian"), ("ro", "Romanian"), ("bg", "Bulgarian"), ("el", "Greek"),
    ("sr", "Serbian"), ("hr", "Croatian"), ("sl", "Slovenian"), ("et", "Estonian"),
    ("lv", "Latvian"), ("lt", "Lithuanian"), ("is", "Icelandic"), ("ca", "Catalan"),
    ("eu", "Basque"), ("gl", "Galician"), ("af", "Afrikaans"), ("sw", "Swahili"),
];

const LANGUAGE_CACHE_KEY: &str = "subtitle-language-catalog";

fn fallback_catalog() -> Value {
    let mut map = Map::new();
    for (code, name) in FALLBACK_LANGUAGES {
        map.insert((*code).to_string(), json!(name));
    }
    Value::Object(map)
}

/// OpenSubtitles REST base path for its supported-language list.
fn language_endpoint(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/api/v1") {
        format!("{base}/infos/languages")
    } else {
        format!("{base}/api/v1/infos/languages")
    }
}

/// Load OpenSubtitles' language catalogue (`GET /api/v1/infos/languages`).
/// Returns the persisted shape `{languages, source, refreshedAt}` or `None`
/// when no provider key is saved or the provider call fails.
fn fetch_language_catalog(opensubtitles: Option<&Map<String, Value>>) -> Option<Value> {
    let api_key = opensubtitles
        .and_then(|row| row.get("api_key"))
        .and_then(Value::as_str)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())?;
    let base = opensubtitles
        .and_then(|row| row.get("url"))
        .and_then(Value::as_str)
        .map(|value| value.trim().trim_end_matches('/').to_string())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "https://api.opensubtitles.com".to_string());
    let endpoint = language_endpoint(&base);
    let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(15))).ok()?;
    let response = agent
        .get(&endpoint)
        .set("Api-Key", &api_key)
        .set("User-Agent", "StoriesOnHand/1.0")
        .set("Accept", "application/json")
        .call()
        .ok()?;
    let body = response.into_json::<Value>().ok()?;
    let mut map = Map::new();
    if let Some(items) = body.get("data").and_then(Value::as_array) {
        for item in items {
            if let (Some(code), Some(name)) = (
                item.get("language_code").and_then(Value::as_str),
                item.get("language_name").and_then(Value::as_str),
            ) {
                let code = code.trim();
                if !code.is_empty() {
                    map.insert(code.to_lowercase(), json!(name));
                }
            }
        }
    }
    if map.is_empty() {
        return None;
    }
    Some(json!({
        "languages": Value::Object(map),
        "source": "OpenSubtitles",
        "refreshedAt": soh_core::auth::now_secs() as i64,
    }))
}

fn cached_language_catalog(conn: &rusqlite::Connection) -> Option<Value> {
    conn.query_row(
        "SELECT value FROM engine_setting WHERE key=?",
        [LANGUAGE_CACHE_KEY],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .and_then(|text| serde_json::from_str::<Value>(&text).ok())
}

/// Return the subtitle language catalog: a freshly fetched provider catalogue,
/// then the persisted OpenSubtitles catalogue, then the built-in fallback.
fn language_catalog(conn: &rusqlite::Connection, fresh: Option<&Value>) -> Value {
    if let Some(value) = fresh {
        return json!({
            "languages": value.get("languages").cloned().unwrap_or_else(|| json!({})),
            "source": value.get("source").cloned().unwrap_or_else(|| json!("OpenSubtitles")),
            "refreshed": true,
            "refreshedAt": value.get("refreshedAt").cloned().unwrap_or(Value::Null),
        });
    }
    let cached = cached_language_catalog(conn);
    let cached_languages = cached
        .as_ref()
        .and_then(|value| value.get("languages"))
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty());
    if let Some(languages) = cached_languages {
        let source = cached
            .as_ref()
            .and_then(|value| value.get("source"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| "OpenSubtitles".into());
        let refreshed_at = cached
            .as_ref()
            .and_then(|value| value.get("refreshedAt"))
            .cloned()
            .unwrap_or(Value::Null);
        return json!({
            "languages": Value::Object(languages.clone()),
            "source": source,
            "refreshed": refreshed_at.is_null() == false,
            "refreshedAt": refreshed_at,
        });
    }
    json!({
        "languages": Value::Object(fallback_catalog().as_object().cloned().unwrap_or_default()),
        "source": "built-in",
        "refreshed": false,
        "refreshedAt": Value::Null,
    })
}

/// `POST /api/admin/subtitles/providers/{key}` — save an OpenSubtitles or
/// SubDL key in the encrypted connection store without adding a Connections
/// card. The response never echoes the credential.
pub async fn save_provider(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(key): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working
            .save_subtitle_provider(&key, &payload)
            .map(|_| working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            let providers = updated.subtitle_providers().unwrap_or_default();
            *settings = updated;
            Json(json!({
                "ok": true,
                "message": "Subtitle provider saved.",
                "providers": providers,
            }))
            .into_response()
        }
        Ok(Err(soh_core::error::Error::Invalid(message))) => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Ok(Err(soh_core::error::Error::Service(message))) => {
            json_error(StatusCode::UNPROCESSABLE_ENTITY, &message)
        }
        Ok(Err(_)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/subtitles/provider-accounts` — create another named
/// provider account (several accounts per provider are allowed). The response
/// never echoes the credential.
pub async fn save_provider_account(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let id = working.save_subtitle_account("new", &payload)?;
        Ok::<_, soh_core::error::Error>((working, id))
    })
    .await;
    match result {
        Ok(Ok((updated, id))) => {
            let accounts = updated.subtitle_accounts().unwrap_or_default();
            *settings = updated;
            Json(json!({
                "ok": true,
                "message": "Subtitle provider account saved.",
                "id": id,
                "accounts": accounts,
            }))
            .into_response()
        }
        Ok(Err(soh_core::error::Error::Invalid(message))) => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Ok(Err(_)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/subtitles/provider-accounts/{account_id}` — update or
/// disable one saved account.
pub async fn update_provider_account(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(account_id): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        let id = working.save_subtitle_account(&account_id, &payload)?;
        Ok::<_, soh_core::error::Error>((working, id))
    })
    .await;
    match result {
        Ok(Ok((updated, id))) => {
            let accounts = updated.subtitle_accounts().unwrap_or_default();
            *settings = updated;
            Json(json!({
                "ok": true,
                "message": "Subtitle provider account saved.",
                "id": id,
                "accounts": accounts,
            }))
            .into_response()
        }
        Ok(Err(soh_core::error::Error::Invalid(message))) => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Ok(Err(_)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `DELETE /api/admin/subtitles/provider-accounts/{account_id}`.
pub async fn delete_provider_account(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(account_id): Path<String>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.delete_subtitle_account(&account_id)?;
        Ok::<_, soh_core::error::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            let accounts = updated.subtitle_accounts().unwrap_or_default();
            *settings = updated;
            Json(json!({
                "ok": true,
                "message": "Subtitle provider account removed.",
                "accounts": accounts,
            }))
            .into_response()
        }
        Ok(Err(soh_core::error::Error::Invalid(message))) => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Ok(Err(_)) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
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

/// `GET /api/admin/subtitles/language-mappings`.
pub async fn language_mappings_get(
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
        match subtitles::language_mappings(&conn) {
            Ok(rows) => Json(json!({"languageMappings": rows})).into_response(),
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/language-mappings` — replace provider code aliases.
pub async fn language_mappings_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut payload = parse_body(&body);
    if let Some(object) = payload.as_object_mut() {
        if object.len() == 1 && object.contains_key("languageMappings") {
            payload = object["languageMappings"].clone();
        }
    }
    if !payload.is_object() {
        return json_error(StatusCode::BAD_REQUEST, "Choose provider language mappings.");
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            subtitles::save_language_mappings(conn, &payload).map_err(map_subtitle)
        });
        match result {
            Ok(rows) => Json(json!({
                "languageMappings": rows,
                "message": "Language mappings saved."
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `GET /api/admin/subtitles/processing` — file layout and subtitle cleanup settings.
pub async fn processing_get(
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
        match subtitles::output_settings(&conn) {
            Ok(processing) => Json(json!({"processing": processing})).into_response(),
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/processing`.
pub async fn processing_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let raw = payload
        .as_object()
        .and_then(|object| {
            if object.len() == 1 && object.contains_key("processing") {
                object.get("processing").cloned()
            } else {
                Some(payload.clone())
            }
        })
        .unwrap_or(Value::Null);
    let settings: SubtitleOutputSettings = match serde_json::from_value(raw) {
        Ok(settings) => settings,
        Err(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Check the subtitle processing settings.",
            );
        }
    };
    let db = state.db.clone();
    blocking(move || {
        let saved = settings.clone();
        let result = db.write(|conn| {
            subtitles::save_output_settings(conn, &settings).map_err(map_subtitle)
        });
        match result {
            Ok(()) => Json(json!({
                "processing": saved,
                "message": "Subtitle file layout and processing settings saved. Existing subtitles are kept."
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `GET /api/admin/subtitles/anti-captcha`.
pub async fn anti_captcha_get(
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
        match subtitles::anti_captcha_settings(&conn) {
            Ok(value) => Json(json!({"antiCaptcha": value})).into_response(),
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/anti-captcha` — validates provider passthrough
/// configuration and keeps the API key in the named environment variable.
pub async fn anti_captcha_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mut payload = parse_body(&body);
    if let Some(object) = payload.as_object_mut() {
        if object.len() == 1 && object.contains_key("antiCaptcha") {
            payload = object["antiCaptcha"].clone();
        }
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            subtitles::save_anti_captcha_settings(conn, &payload).map_err(map_subtitle)
        });
        match result {
            Ok(value) => Json(json!({
                "antiCaptcha": value,
                "message": "Anti-captcha configuration saved."
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `GET /api/admin/subtitles/wanted` — subtitle jobs still awaiting a file.
pub async fn wanted(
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
        if let Err(error) = subtitles::initialize(&conn) {
            return subtitle_error(error);
        }
        let mut statement = match conn.prepare(
            "SELECT j.id,COALESCE(c.title,''),j.media,j.state,j.message,j.policy,j.updated
             FROM subtitle_job j LEFT JOIN catalog c ON c.id=j.catalog_id
             WHERE j.state NOT IN ('available','skipped','cancelled')
             ORDER BY j.updated DESC,j.id LIMIT 500",
        ) {
            Ok(statement) => statement,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let rows = match statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, f64>(6)?,
            ))
        }) {
            Ok(rows) => rows,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let mut items = Vec::new();
        for row in rows.flatten() {
            let (id, title, media, state, message, policy, updated) = row;
            let policy: SubtitlePolicy = serde_json::from_str(&policy).unwrap_or(SubtitlePolicy {
                language: "en".into(),
                hearing: Hearing::Any,
                forced: false,
                upgrade: false,
                automatic_upgrade: false,
            });
            items.push(json!({
                "id": id,
                "title": title,
                "filename": FilePath::new(&media).file_name().and_then(|v| v.to_str()).unwrap_or(""),
                "state": state,
                "message": message,
                "language": policy.language,
                "hearing": serde_json::to_value(policy.hearing).unwrap_or(json!("any")),
                "forced": policy.forced,
                "updated": updated,
            }));
        }
        let total = items.len();
        Json(json!({"items": items, "total": total})).into_response()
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
                    "SELECT 1 FROM library_folder WHERE id=? AND kind IN ('movie','movies','tv','anime')",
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

/// `GET /api/admin/subtitles/tag-profiles`.
pub async fn tag_profiles_list(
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
        match subtitles::tag_profiles(&conn) {
            Ok(rows) => Json(json!({"tagProfiles": rows})).into_response(),
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/tag-profiles` — assign languages to a tag.
pub async fn save_tag_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let Some(tag_id) = payload.get("tagId").and_then(Value::as_i64) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing tag.");
    };
    let Some(languages) = payload
        .get("languages")
        .and_then(Value::as_array)
        .and_then(|rows| rows.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose between one and five subtitle languages.");
    };
    let languages: Vec<String> = languages.into_iter().map(str::to_string).collect();
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            subtitles::save_tag_profile(conn, tag_id, &languages).map_err(map_subtitle)?;
            subtitles::tag_profiles(conn).map_err(map_subtitle)
        });
        match result {
            Ok(rows) => Json(json!({
                "tagProfiles": rows,
                "message": "Tag subtitle profile saved.",
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `DELETE /api/admin/subtitles/tag-profiles/{tag_id}`.
pub async fn delete_tag_profile(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(tag_id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            subtitles::delete_tag_profile(conn, tag_id).map_err(map_subtitle)?;
            subtitles::tag_profiles(conn).map_err(map_subtitle)
        });
        match result {
            Ok(rows) => Json(json!({
                "tagProfiles": rows,
                "message": "Tag subtitle profile removed.",
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `GET /api/admin/subtitles/hook` — configured post-download hook and attempts.
pub async fn hook_settings_get(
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
        let hook = match subtitles::hook_settings(&conn) {
            Ok(Some((command, timeout))) => json!({"command": command, "timeoutSeconds": timeout}),
            Ok(None) => Value::Null,
            Err(error) => return subtitle_error(error),
        };
        let attempts = match subtitles::hook_attempts(&conn, 20) {
            Ok(rows) => rows,
            Err(error) => return subtitle_error(error),
        };
        Json(json!({"hook": hook, "attempts": attempts})).into_response()
    })
    .await
}

/// `POST /api/admin/subtitles/hook` — save or clear the post-download hook.
pub async fn save_hook_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let command = payload
        .get("command")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let timeout = payload.get("timeoutSeconds").and_then(Value::as_u64);
    let db = state.db.clone();
    blocking(move || {
        let saved = db.write(|conn| {
            subtitles::save_hook_settings(conn, &command, timeout).map_err(map_subtitle)
        });
        match saved {
            Ok(()) => Json(json!({
                "ok": true,
                "message": if command.trim().is_empty() {
                    "Subtitle hook cleared."
                } else {
                    "Subtitle hook saved."
                },
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

fn run_hook_after_save(db: &soh_core::Db, job_id: &str, media: &str, filename: &str, language: &str) {
    let target = FilePath::new(media)
        .parent()
        .map(|parent| parent.join(filename))
        .unwrap_or_else(|| FilePath::new(filename).to_path_buf());
    let now = crate::app::now_unix() as f64;
    let _ = db.write(|conn| {
        let _ = subtitles::run_post_download_hook(
            conn,
            job_id,
            &target.to_string_lossy(),
            language,
            now,
        );
        Ok(())
    });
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

fn candidate_file_id(candidate: &Candidate) -> String {
    candidate
        .file_id
        .as_str()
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

// --- Provider search and downloads -----------------------------------------

#[derive(Debug, Clone)]
struct ProviderService {
    api_key: String,
    base: String,
    download_base: Option<String>,
}

#[derive(Debug, Clone)]
struct ProviderAccount {
    /// Account id: the provider kind for the legacy single-key entry
    /// (`opensubtitles`, `subdl`) or a saved account id (`opensubtitles-2`).
    id: String,
    kind: String,
    service: ProviderService,
}

#[derive(Debug, Clone, Default)]
struct ProviderCredentials {
    accounts: Vec<ProviderAccount>,
    /// Embedded-subtitle extractor: read subtitle streams out of the video.
    embedded: bool,
    /// Optional anti-captcha solver used when a provider returns a challenge.
    captcha: Option<soh_core::anti_captcha::SolverConfig>,
}

impl ProviderCredentials {
    /// Load provider accounts from the connection config and resolve the
    /// anti-captcha solver from the saved Subtitles settings.
    fn load_raw_for(raw: &Value, db: &soh_core::Db) -> Self {
        let mut credentials = Self::load_raw(raw);
        credentials.captcha = db
            .read()
            .ok()
            .and_then(|conn| soh_core::anti_captcha::solver_config(&conn).ok().flatten());
        credentials
    }

    fn load_raw(raw: &Value) -> Self {
        fn service(raw: &Value, default_base: &str) -> Option<ProviderService> {
            let api_key = raw
                .get("api_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())?
                .to_string();
            // Never echo or log the credential; only keep it for provider headers.
            let base = raw
                .get("url")
                .or_else(|| raw.get("base"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(default_base)
                .to_string();
            let download_base = raw
                .get("download_url")
                .or_else(|| raw.get("download_base"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string);
            Some(ProviderService {
                api_key,
                base,
                download_base,
            })
        }
        let defaults = [
            ("opensubtitles", "https://api.opensubtitles.com/api/v1"),
            ("subdl", "https://api.subdl.com"),
        ];
        let mut accounts: Vec<ProviderAccount> = Vec::new();
        // Saved multi-accounts first, then the legacy single-key entries so an
        // account id never collides with the plain provider id.
        if let Some(saved) = raw.get("subtitle_accounts").and_then(Value::as_object) {
            let mut rows: Vec<(&String, &Value)> = saved.iter().collect();
            rows.sort_by(|a, b| a.0.cmp(b.0));
            for (id, entry) in rows {
                let Some(kind) = entry.get("kind").and_then(Value::as_str) else {
                    continue;
                };
                if !soh_core::connections::SUBTITLE_ACCOUNT_KINDS.contains(&kind) {
                    continue;
                }
                if entry.get("enabled").and_then(Value::as_bool) == Some(false) {
                    continue;
                }
                let default_base = defaults
                    .iter()
                    .find(|(name, _)| *name == kind)
                    .map(|(_, base)| *base)
                    .unwrap_or("https://api.subdl.com");
                if let Some(service) = service(entry, default_base) {
                    accounts.push(ProviderAccount {
                        id: id.clone(),
                        kind: kind.to_string(),
                        service,
                    });
                }
            }
        }
        for (kind, default_base) in defaults {
            let Some(entry) = raw.pointer(&format!("/services/{kind}")) else {
                continue;
            };
            if accounts.iter().any(|account| account.id == kind) {
                continue;
            }
            if let Some(service) = service(entry, default_base) {
                accounts.push(ProviderAccount {
                    id: kind.to_string(),
                    kind: kind.to_string(),
                    service,
                });
            }
        }
        let embedded = raw
            .pointer("/services/embedded/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Self {
            accounts,
            embedded,
            captcha: None,
        }
    }

    fn any(&self) -> bool {
        !self.accounts.is_empty() || self.embedded
    }

    fn has_kind(&self, kind: &str) -> bool {
        self.accounts.iter().any(|account| account.kind == kind)
    }

    /// Resolve the account that produced a candidate, falling back to any
    /// account of the same provider kind.
    fn account_for(&self, kind: &str, account_id: Option<&str>) -> Option<&ProviderAccount> {
        account_id
            .and_then(|id| self.accounts.iter().find(|account| account.id == id))
            .or_else(|| self.accounts.iter().find(|account| account.kind == kind))
    }
}

fn http_error_code(code: u16) -> String {
    match code {
        401 | 403 => {
            "The subtitle provider rejected its saved credential. Check Connections.".into()
        }
        429 => "The subtitle provider rate-limited this request. Try again later.".into(),
        code if code >= 500 => "The subtitle provider is temporarily unavailable.".into(),
        code => format!("The subtitle provider returned HTTP {code}."),
    }
}

fn http_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(code, _) => http_error_code(code),
        ureq::Error::Transport(_) => PROVIDER_UNREACHABLE.into(),
    }
}

/// Runs a subtitle provider HTTP request. When the provider answers 403/429/503
/// with a CAPTCHA challenge and an anti-captcha solver is configured, the
/// challenge is solved and the request replayed with the solver token in the
/// `X-Captcha-Token` header.
pub(crate) fn provider_call(
    captcha: Option<&soh_core::anti_captcha::SolverConfig>,
    mut send: impl FnMut(Option<&str>) -> Result<ureq::Response, ureq::Error>,
) -> Result<ureq::Response, String> {
    match send(None) {
        Ok(response) => Ok(response),
        Err(ureq::Error::Status(code, response)) if matches!(code, 403 | 429 | 503) => {
            let headers: Vec<(String, String)> = response
                .headers_names()
                .into_iter()
                .filter_map(|name| {
                    response
                        .header(&name)
                        .map(|value| (name.clone(), value.to_string()))
                })
                .collect();
            let mut body = Vec::new();
            let _ = response.into_reader().take(65_536).read_to_end(&mut body);
            if let Some(challenge) = soh_core::anti_captcha::detect_challenge(code, &headers, &body)
            {
                let Some(captcha) = captcha else {
                    return Err("The subtitle provider requested a CAPTCHA. Configure an anti-captcha service in Subtitles settings.".into());
                };
                let token = soh_core::anti_captcha::solve_challenge(captcha, &challenge).map_err(
                    |message| {
                        format!(
                            "The anti-captcha service could not solve the provider challenge: {message}"
                        )
                    },
                )?;
                return send(Some(&token)).map_err(http_error);
            }
            Err(http_error_code(code))
        }
        Err(error) => Err(http_error(error)),
    }
}

fn read_json(response: ureq::Response, limit: usize) -> Result<Value, String> {
    let mut raw = Vec::new();
    response
        .into_reader()
        .take((limit + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|_| INVALID_PROVIDER_RESPONSE.to_string())?;
    if raw.len() > limit {
        return Err("The subtitle provider returned too much data.".into());
    }
    serde_json::from_slice(&raw).map_err(|_| INVALID_PROVIDER_RESPONSE.to_string())
}

fn read_limited(response: ureq::Response, limit: usize) -> Result<Vec<u8>, (StatusCode, String)> {
    let mut content = Vec::new();
    response
        .into_reader()
        .take((limit + 1) as u64)
        .read_to_end(&mut content)
        .map_err(|_| {
            (
                StatusCode::BAD_GATEWAY,
                "The subtitle download could not be read.".to_string(),
            )
        })?;
    if content.len() > limit {
        return Err((
            StatusCode::BAD_GATEWAY,
            "The downloaded subtitle is too large.".to_string(),
        ));
    }
    Ok(content)
}

fn append_params<F>(mut req: ureq::Request, params: &Value, mut apply: F) -> ureq::Request
where
    F: FnMut(ureq::Request, &str, &str) -> ureq::Request,
{
    if let Some(object) = params.as_object() {
        for (key, value) in object {
            let text = match value {
                Value::String(v) => v.clone(),
                Value::Number(v) => v.to_string(),
                Value::Bool(v) => v.to_string(),
                _ => continue,
            };
            req = apply(req, key, &text);
        }
    }
    req
}

fn opensubtitles_search_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/subtitles") {
        base.to_string()
    } else if base == "https://api.opensubtitles.com" {
        format!("{base}/api/v1/subtitles")
    } else {
        format!("{base}/subtitles")
    }
}

fn opensubtitles_download_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/download") {
        base.to_string()
    } else if base == "https://api.opensubtitles.com" {
        format!("{base}/api/v1/download")
    } else {
        format!("{base}/download")
    }
}

fn subdl_search_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/subtitles/search") {
        base.to_string()
    } else if base.ends_with("/api/v2") {
        format!("{base}/subtitles/search")
    } else {
        format!("{base}/api/v2/subtitles/search")
    }
}

fn search_opensubtitles(
    service: &ProviderService,
    captcha: Option<&soh_core::anti_captcha::SolverConfig>,
    identity: &Value,
    language: &str,
    hearing: &str,
    forced: bool,
) -> Result<Vec<Value>, TypedError> {
    let request = opensubtitles_request(identity, language, hearing, forced)?;
    let url = opensubtitles_search_url(&service.base);
    let agent = soh_core::outbound::agent(3, Some(Duration::from_secs(15)))
        .map_err(|_| TypedError::Unavailable(PROVIDER_UNREACHABLE.into()))?;
    let response = provider_call(captcha, |token| {
        let req = agent
            .get(&url)
            .set("Api-Key", &service.api_key)
            .set("User-Agent", "StoriesOnHand/0.3")
            .set("Accept", "application/json");
        let req = append_params(req, &request.params, |r, key, value| r.query(key, value));
        match token {
            Some(token) => req.set("X-Captcha-Token", token).call(),
            None => req.call(),
        }
    })
    .map_err(TypedError::Unavailable)?;
    let data = read_json(response, 8_000_000).map_err(TypedError::Unavailable)?;
    parse_opensubtitles(identity, language, hearing, forced, &data)
}

fn search_subdl(
    service: &ProviderService,
    captcha: Option<&soh_core::anti_captcha::SolverConfig>,
    identity: &Value,
    language: &str,
    hearing: &str,
    forced: bool,
) -> Result<Vec<Value>, TypedError> {
    let request = subdl_request(identity, language, hearing, forced)?;
    let url = subdl_search_url(&service.base);
    let agent = soh_core::outbound::agent(3, Some(Duration::from_secs(15)))
        .map_err(|_| TypedError::Unavailable(PROVIDER_UNREACHABLE.into()))?;
    let response = provider_call(captcha, |token| {
        let req = agent
            .get(&url)
            .set("Authorization", &format!("Bearer {}", service.api_key))
            .set("X-API-Key", &service.api_key)
            .set("Accept", "application/json");
        let req = append_params(req, &request.params, |r, key, value| r.query(key, value));
        match token {
            Some(token) => req.set("X-Captcha-Token", token).call(),
            None => req.call(),
        }
    })
    .map_err(TypedError::Unavailable)?;
    let data = read_json(response, 8_000_000).map_err(TypedError::Unavailable)?;
    parse_subdl(identity, language, hearing, &data)
}

struct SearchOutcome {
    candidates: Vec<Candidate>,
    partial: bool,
    errors: Vec<String>,
    attempts: Vec<(String, String, bool)>,
}

fn hearing_value(hearing: Hearing) -> &'static str {
    if hearing == Hearing::Exclude {
        "exclude"
    } else {
        "any"
    }
}

/// Provider query codes for a canonical language: the canonical code itself
/// plus any saved alias mappings (`{ "provider-code": "canonical" }`) that
/// resolve onto it.
fn provider_language_codes(
    language: &str,
    mappings: &std::collections::BTreeMap<String, String>,
) -> Vec<String> {
    let mut codes = vec![language.to_string()];
    for (code, target) in mappings {
        if target == language && code != language {
            codes.push(code.clone());
        }
    }
    codes
}

fn normalize_provider_rows(rows: Vec<Value>, language: &str, account: &str) -> Vec<Value> {
    rows.into_iter()
        .map(|mut row| {
            if let Some(object) = row.as_object_mut() {
                object.insert("language".into(), json!(language));
                object.insert("account".into(), json!(account));
            }
            row
        })
        .collect()
}

fn search_providers(
    credentials: &ProviderCredentials,
    identity: &Value,
    languages: &[String],
    policy: &SubtitlePolicy,
    skip: &std::collections::HashSet<(String, String)>,
    mappings: &std::collections::BTreeMap<String, String>,
    language_mode: &str,
    cutoff: Option<&str>,
) -> Result<SearchOutcome, (StatusCode, String)> {
    if !credentials.any() {
        return Err((StatusCode::SERVICE_UNAVAILABLE, NO_PROVIDERS.into()));
    }
    let hearing = hearing_value(policy.hearing);
    let mut searched: Vec<String> = languages.to_vec();
    if let Some(cutoff) = cutoff {
        if let Some(position) = searched.iter().position(|language| language == cutoff) {
            searched.truncate(position + 1);
        }
    }
    let languages: &[String] = &searched;
    let mut rows: Vec<Value> = Vec::new();
    let mut responded = false;
    let mut errors: Vec<String> = Vec::new();
    let mut attempts: Vec<(String, String, bool)> = Vec::new();
    for language in languages {
        if subtitles::subtitle_language(language).as_deref() != Some(language.as_str()) {
            continue;
        }
        let codes = provider_language_codes(language, mappings);
        for account in &credentials.accounts {
            // Backoff is tracked per provider kind and language.
            if skip.contains(&(account.kind.clone(), language.clone())) {
                continue;
            }
            if account.kind == "subdl" && policy.forced {
                // SubDL does not identify forced-only releases; skip rather than failing the search.
                continue;
            }
            let mut found_any = false;
            for code in &codes {
                let found = if account.kind == "opensubtitles" {
                    search_opensubtitles(
                        &account.service,
                        credentials.captcha.as_ref(),
                        identity,
                        code,
                        hearing,
                        policy.forced,
                    )
                } else {
                    search_subdl(
                        &account.service,
                        credentials.captcha.as_ref(),
                        identity,
                        code,
                        hearing,
                        policy.forced,
                    )
                };
                match found {
                    Ok(found) => {
                        responded = true;
                        found_any |= !found.is_empty();
                        rows.extend(normalize_provider_rows(found, language, &account.id));
                    }
                    Err(error) => errors.push(error.message().to_string()),
                }
            }
            attempts.push((account.kind.clone(), language.clone(), found_any));
        }
    }
    if !responded {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            errors
                .into_iter()
                .next()
                .unwrap_or_else(|| PROVIDER_UNREACHABLE.to_string()),
        ));
    }
    let mut candidates = subtitles::candidates_from_rows(&rows);
    let ranking_policy = SubtitlePolicy {
        language: languages
            .first()
            .cloned()
            .unwrap_or_else(|| policy.language.clone()),
        ..policy.clone()
    };
    candidates = subtitles::rank_candidates(candidates, &ranking_policy).map_err(|error| {
        (
            StatusCode::BAD_REQUEST,
            match error {
                SubtitleError::Invalid(message) => message,
                _ => GENERIC.into(),
            },
        )
    })?;
    candidates = subtitles::apply_language_profile(candidates, languages, language_mode, None);
    let partial = !errors.is_empty();
    Ok(SearchOutcome {
        candidates,
        partial,
        errors,
        attempts,
    })
}
fn download_opensubtitles(
    service: &ProviderService,
    captcha: Option<&soh_core::anti_captcha::SolverConfig>,
    candidate: &Candidate,
) -> Result<Vec<u8>, (StatusCode, String)> {
    let file_id = candidate
        .file_id
        .as_i64()
        .or_else(|| candidate.file_id.as_str().and_then(|v| v.parse().ok()))
        .filter(|value| *value > 0)
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "Choose an existing subtitle candidate.".to_string(),
            )
        })?;
    let url = opensubtitles_download_url(&service.base);
    let agent = soh_core::outbound::agent(3, Some(Duration::from_secs(20)))
        .map_err(|_| (StatusCode::BAD_GATEWAY, PROVIDER_UNREACHABLE.to_string()))?;
    let response = provider_call(captcha, |token| {
        let mut req = agent
            .post(&url)
            .set("Api-Key", &service.api_key)
            .set("User-Agent", "StoriesOnHand/0.3")
            .set("Accept", "application/json");
        if let Some(token) = token {
            req = req.set("X-Captcha-Token", token);
        }
        req.send_json(json!({"file_id": file_id, "sub_format": "srt"}))
    })
    .map_err(|message| (StatusCode::SERVICE_UNAVAILABLE, message))?;
    let data = read_json(response, 1_000_000)
        .map_err(|message| (StatusCode::BAD_GATEWAY, message))?;
    let link = data
        .get("link")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                StatusCode::BAD_GATEWAY,
                "The subtitle provider omitted the download link.".to_string(),
            )
        })?;
    let parsed = url::Url::parse(link)
        .map_err(|_| (StatusCode::BAD_GATEWAY, "The subtitle download address is invalid.".to_string()))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err((
            StatusCode::BAD_GATEWAY,
            "The subtitle download address is invalid.".to_string(),
        ));
    }
    let agent = soh_core::outbound::agent(5, Some(Duration::from_secs(30)))
        .map_err(|_| (StatusCode::BAD_GATEWAY, PROVIDER_UNREACHABLE.to_string()))?;
    let response = provider_call(captcha, |token| {
        let req = agent.get(link).set("User-Agent", "StoriesOnHand/0.3");
        match token {
            Some(token) => req.set("X-Captcha-Token", token).call(),
            None => req.call(),
        }
    })
    .map_err(|message| (StatusCode::BAD_GATEWAY, message))?;
    read_limited(response, 4_000_000)
}

fn download_subdl(
    service: &ProviderService,
    captcha: Option<&soh_core::anti_captcha::SolverConfig>,
    candidate: &Candidate,
) -> Result<Vec<u8>, (StatusCode, String)> {
    let uri = candidate
        .extra
        .get("uri")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.".to_string(),
            )
        })?;
    let base = service
        .download_base
        .as_deref()
        .unwrap_or("https://dl.subdl.com");
    let link = subdl_download_url(base, uri)
        .map_err(|error| (StatusCode::from_u16(error.status()).unwrap_or(StatusCode::BAD_REQUEST), error.message().to_string()))?;
    let agent = soh_core::outbound::agent(5, Some(Duration::from_secs(30)))
        .map_err(|_| (StatusCode::BAD_GATEWAY, PROVIDER_UNREACHABLE.to_string()))?;
    let response = provider_call(captcha, |token| {
        let req = agent
            .get(&link)
            .set("Authorization", &format!("Bearer {}", service.api_key))
            .set("X-API-Key", &service.api_key)
            .set("User-Agent", "StoriesOnHand/0.3");
        match token {
            Some(token) => req.set("X-Captcha-Token", token).call(),
            None => req.call(),
        }
    })
    .map_err(|message| (StatusCode::BAD_GATEWAY, message))?;
    read_limited(response, 4_000_000)
}

fn download_candidate(
    credentials: &ProviderCredentials,
    candidate: &Candidate,
) -> Result<Vec<u8>, (StatusCode, String)> {
    let kind = candidate.provider.as_str();
    if !matches!(kind, "opensubtitles" | "subdl") {
        return Err((
            StatusCode::BAD_REQUEST,
            "This subtitle provider is not supported.".into(),
        ));
    }
    let account_id = candidate
        .extra
        .get("account")
        .and_then(Value::as_str)
        .map(str::to_string);
    let Some(account) = credentials.account_for(kind, account_id.as_deref()) else {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            if kind == "opensubtitles" {
                "Connect OpenSubtitles in Connections before downloading this subtitle.".into()
            } else {
                "Connect SubDL in Connections before downloading this subtitle.".into()
            },
        ));
    };
    if kind == "opensubtitles" {
        download_opensubtitles(&account.service, credentials.captcha.as_ref(), candidate)
    } else {
        download_subdl(&account.service, credentials.captcha.as_ref(), candidate)
    }
}

/// Embedded-subtitle extractor: list text subtitle streams inside a title's
/// verified video files as provider candidates (provider `embedded`).
fn embedded_provider_rows(
    conn: &rusqlite::Connection,
    catalog_id: i64,
    root: &std::path::Path,
    language: &str,
) -> Vec<Value> {
    let Ok(paths) =
        crate::catalog_actions_routes::verified_media_paths(conn, catalog_id, root)
    else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for (relative, path) in paths.into_iter().take(60) {
        let probe = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-select_streams",
                "s",
                "-show_entries",
                "stream=index,codec_name:stream_tags=language:stream_disposition=forced,hearing_impaired",
                "-of",
                "json",
            ])
            .arg(&path)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let Ok(probe) = probe else {
            continue;
        };
        if !probe.status.success() || probe.stdout.len() > 192_000 {
            continue;
        }
        let Ok(tracks) = soh_core::audio_subtitle_web::parse_embedded_tracks(&probe.stdout)
        else {
            continue;
        };
        let release = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("")
            .to_string();
        for track in tracks.into_iter().filter(|track| track.exportable) {
            rows.push(json!({
                "provider": "embedded",
                "fileId": format!("{relative}:{}", track.index),
                "release": release,
                "language": track
                    .language
                    .clone()
                    .unwrap_or_else(|| language.to_string()),
                "hearingImpaired": track.hearing_impaired,
                "forced": track.forced,
                "exact": true,
                "hashMatch": false,
                "downloads": 0,
                "account": "embedded",
                "media": path.to_string_lossy(),
                "track": track.index,
            }));
        }
    }
    rows
}

fn embedded_extract(candidate: &Candidate) -> Result<Vec<u8>, (StatusCode, String)> {
    let media = candidate
        .extra
        .get("media")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.".to_string(),
            )
        })?;
    let track = candidate
        .extra
        .get("track")
        .and_then(Value::as_u64)
        .or_else(|| {
            candidate_file_id(candidate)
                .rsplit(':')
                .next()
                .and_then(|value| value.parse::<u64>().ok())
        })
        .filter(|track| *track < 1024)
        .ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.".to_string(),
            )
        })?;
    let path = std::path::Path::new(media);
    if !path.is_file() {
        return Err((
            StatusCode::BAD_REQUEST,
            "The video file is no longer available.".to_string(),
        ));
    }
    let output = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-threads", "1", "-i"])
        .arg(path)
        .args([
            "-map",
            &format!("0:{track}"),
            "-vn",
            "-an",
            "-dn",
            "-map_metadata",
            "-1",
            "-c:s",
            "srt",
            "-fs",
            "4194305",
            "-f",
            "srt",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .map_err(|_| {
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "ffmpeg is required for embedded subtitle extraction.".to_string(),
            )
        })?;
    if !output.status.success()
        || output.stdout.is_empty()
        || output.stdout.len() > 4_194_305
        || !String::from_utf8_lossy(&output.stdout).contains("-->")
    {
        return Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "The embedded subtitle track could not be extracted.".to_string(),
        ));
    }
    Ok(output.stdout)
}

fn title_identity(metadata: &Value) -> Value {
    let mut identity = Map::new();
    let tmdb = metadata
        .get("tmdbId")
        .and_then(Value::as_i64)
        .filter(|value| *value > 0)
        .or_else(|| {
            metadata
                .get("tmdb_id")
                .and_then(Value::as_i64)
                .filter(|value| *value > 0)
        })
        .or_else(|| {
            metadata
                .get("ref")
                .and_then(Value::as_str)
                .and_then(|reference| {
                    let parts = reference.split(':').collect::<Vec<_>>();
                    if parts.first() == Some(&"tmdb") {
                        parts.last().and_then(|value| value.parse::<i64>().ok())
                    } else {
                        None
                    }
                })
                .filter(|value| *value > 0)
        });
    if let Some(value) = tmdb {
        identity.insert("tmdbId".into(), json!(value));
    }
    let imdb = metadata
        .get("imdbId")
        .or_else(|| metadata.get("imdb_id"))
        .and_then(Value::as_str)
        .filter(|value| {
            regex_imdb(value)
        })
        .or_else(|| {
            metadata
                .get("ref")
                .and_then(Value::as_str)
                .and_then(|reference| {
                    let parts = reference.split(':').collect::<Vec<_>>();
                    (parts.first() == Some(&"imdb"))
                        .then(|| parts.last().copied())
                        .flatten()
                })
                .filter(|value| regex_imdb(value))
        });
    if let Some(value) = imdb {
        identity.insert("imdbId".into(), json!(value));
    }
    if let Some(release) = metadata.get("release").and_then(Value::as_str) {
        identity.insert("release".into(), json!(release));
    }
    Value::Object(identity)
}

fn regex_imdb(value: &str) -> bool {
    value.len() >= 7
        && value.len() <= 14
        && value.starts_with("tt")
        && value[2..].bytes().all(|b| b.is_ascii_digit())
}

struct CatalogTitle {
    title: String,
    kind: String,
    identity: Value,
}

fn catalog_title(
    conn: &rusqlite::Connection,
    catalog_id: i64,
) -> Result<Option<CatalogTitle>, rusqlite::Error> {
    let row = conn
        .query_row(
            "SELECT title,kind,metadata FROM catalog WHERE id=?",
            [catalog_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row.map(|(title, kind, raw)| {
        let metadata: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
        CatalogTitle {
            title,
            kind,
            identity: title_identity(&metadata),
        }
    }))
}

fn policy_from_preferences(preferences: &SubtitlePreferences) -> SubtitlePolicy {
    SubtitlePolicy {
        language: preferences
            .languages
            .first()
            .cloned()
            .unwrap_or_else(|| "en".into()),
        hearing: preferences.hearing,
        forced: preferences.forced,
        upgrade: false,
        automatic_upgrade: false,
    }
}

fn backoff_skip(
    db: &soh_core::Db,
    credentials: &ProviderCredentials,
    languages: &[String],
    now: f64,
) -> std::collections::HashSet<(String, String)> {
    let mut skip = std::collections::HashSet::new();
    let Ok(conn) = db.read() else {
        return skip;
    };
    for language in languages {
        for (name, present) in [
            ("opensubtitles", credentials.has_kind("opensubtitles")),
            ("subdl", credentials.has_kind("subdl")),
        ] {
            if present
                && !subtitles::provider_ready(&conn, name, language, now).unwrap_or(true)
            {
                skip.insert((name.to_string(), language.clone()));
            }
        }
    }
    skip
}

fn record_attempts(db: &soh_core::Db, attempts: &[(String, String, bool)], now: f64) {
    if attempts.is_empty() {
        return;
    }
    let _ = db.write(|conn| {
        for (provider, language, found) in attempts {
            let _ = subtitles::record_provider_outcome(conn, provider, language, *found, now);
        }
        Ok(())
    });
}

fn search_response(
    outcome: SearchOutcome,
    title: Option<&str>,
    upgrade: bool,
    media: Option<&str>,
) -> Value {
    let total = outcome.candidates.len();
    let candidates = outcome
        .candidates
        .iter()
        .map(|candidate| {
            let mut value = candidate_value(candidate);
            if let Some(media) = media {
                value["score"] = json!(subtitles::score_candidate(media, candidate));
            }
            value
        })
        .collect::<Vec<_>>();
    let message = if total == 0 {
        "No matching subtitles were found.".to_string()
    } else if upgrade {
        format!("Found {total} alternate subtitle candidate(s). Review them under Subtitle activity.")
    } else {
        format!("Found {total} subtitle candidate(s).")
    };
    let mut value = json!({
        "ok": true,
        "message": message,
        "candidates": candidates,
        "items": candidates,
        "total": total,
        "hasMore": false,
        "nextOffset": 0,
        "partial": outcome.partial,
    });
    if let Some(title) = title {
        value["title"] = json!(title);
    }
    if outcome.partial {
        if let Some(first) = outcome.errors.first() {
            value["warning"] = json!(first);
        }
    }
    value
}

fn resolve_scan_languages(
    conn: &rusqlite::Connection,
    catalog_id: i64,
    override_language: Option<&str>,
) -> Result<(SubtitlePreferences, Vec<String>), Response> {
    let preferences = subtitles::settings(conn, Some(catalog_id)).map_err(subtitle_error)?;
    if let Some(language) = override_language {
        if subtitles::subtitle_language(language).as_deref() != Some(language) {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Choose a supported subtitle language.",
            ));
        }
        return Ok((preferences, vec![language.to_string()]));
    }
    let (preferences, languages) = subtitles::effective_languages(conn, catalog_id).map_err(subtitle_error)?;
    Ok((preferences, languages))
}

/// `POST /api/admin/catalog/{identity}/subtitles/scan`.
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
    let upgrade = body.get("upgrade").and_then(Value::as_bool).unwrap_or(false);
    let config = state.connections.lock().await.raw_config();
    let library_root = crate::catalog_actions_routes::roots(&state)
        .ok()
        .map(|(root, _)| root);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let Some(catalog) = (match catalog_title(&conn, identity) {
            Ok(value) => value,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }) else {
            return json_error(StatusCode::NOT_FOUND, "Choose an existing title.");
        };
        if !valid_video_kind(&catalog.kind) {
            return json_error(StatusCode::BAD_REQUEST, "Choose a movie or show.");
        }
        let (preferences, languages) = match resolve_scan_languages(&conn, identity, None) {
            Ok(value) => value,
            Err(response) => return response,
        };
        let mappings = subtitles::language_mappings(&conn).unwrap_or_default();
        let blacklisted = subtitles::blacklist(&conn).unwrap_or_default();
        let credentials = ProviderCredentials::load_raw_for(&config, &db);
        let embedded_rows = if credentials.embedded {
            library_root
                .as_deref()
                .map(|root| {
                    embedded_provider_rows(
                        &conn,
                        identity,
                        root,
                        languages.first().map(String::as_str).unwrap_or("en"),
                    )
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        drop(conn);
        let policy = policy_from_preferences(&preferences);
        let now = crate::app::now_unix() as f64;
        let skip = backoff_skip(&db, &credentials, &languages, now);
        let outcome = search_providers(
            &credentials,
            &catalog.identity,
            &languages,
            &policy,
            &skip,
            &mappings,
            &preferences.language_mode,
            preferences.cutoff.as_deref(),
        );
        match merge_embedded(
            outcome,
            embedded_rows,
            &languages,
            &policy,
            credentials.embedded,
        ) {
            Ok(mut outcome) => {
                record_attempts(&db, &outcome.attempts, now);
                if !blacklisted.is_empty() {
                    outcome.candidates.retain(|candidate| {
                        !blacklisted.contains(&(candidate.provider.clone(), candidate_file_id(candidate)))
                    });
                }
                Json(search_response(outcome, Some(&catalog.title), upgrade, None)).into_response()
            }
            Err((status, message)) => json_error(status, &message),
        }
    })
    .await
}

/// Folds embedded-subtitle extractor candidates into a provider search result.
fn merge_embedded(
    outcome: Result<SearchOutcome, (StatusCode, String)>,
    embedded_rows: Vec<Value>,
    languages: &[String],
    policy: &SubtitlePolicy,
    embedded: bool,
) -> Result<SearchOutcome, (StatusCode, String)> {
    let ranking_policy = SubtitlePolicy {
        language: languages
            .first()
            .cloned()
            .unwrap_or_else(|| policy.language.clone()),
        ..policy.clone()
    };
    match outcome {
        Ok(mut outcome) => {
            if !embedded_rows.is_empty() {
                let mut candidates = outcome.candidates;
                candidates.extend(subtitles::candidates_from_rows(&embedded_rows));
                outcome.candidates = subtitles::rank_candidates(candidates, &ranking_policy)
                    .map_err(|error| {
                        (
                            StatusCode::BAD_REQUEST,
                            match error {
                                SubtitleError::Invalid(message) => message,
                                _ => GENERIC.into(),
                            },
                        )
                    })?;
            }
            Ok(outcome)
        }
        Err(error) => {
            if embedded && !embedded_rows.is_empty() {
                let candidates = subtitles::rank_candidates(
                    subtitles::candidates_from_rows(&embedded_rows),
                    &ranking_policy,
                )
                .map_err(|_| (StatusCode::BAD_REQUEST, GENERIC.to_string()))?;
                Ok(SearchOutcome {
                    candidates,
                    partial: false,
                    errors: Vec::new(),
                    attempts: Vec::new(),
                })
            } else {
                Err(error)
            }
        }
    }
}

// --- Safe subtitle publishing ----------------------------------------------

fn write_subtitle_beside_video(
    media: &str,
    policy: &SubtitlePolicy,
    candidate: &Candidate,
    content: &[u8],
    settings: &SubtitleOutputSettings,
) -> Result<String, Response> {
    write_subtitle_with_hearing(
        media,
        policy,
        candidate.hearing_impaired,
        content,
        settings,
    )
}

fn write_subtitle_with_hearing(
    media: &str,
    policy: &SubtitlePolicy,
    hearing_impaired: bool,
    content: &[u8],
    settings: &SubtitleOutputSettings,
) -> Result<String, Response> {
    let video = FilePath::new(media);
    let metadata = std::fs::symlink_metadata(video).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "The video file is unavailable. Search again after restoring it.",
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The video file is unavailable. Search again after restoring it.",
        ));
    }
    let canonical = std::fs::canonicalize(video).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "The video file is unavailable. Search again after restoring it.",
        )
    })?;
    let parent = canonical.parent().ok_or_else(|| {
        json_error(
            StatusCode::BAD_REQUEST,
            "The video folder is unavailable.",
        )
    })?;
    let video_name = canonical
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "The video filename is invalid."))?;
    let name = subtitles::target_filename_with_suffix(
        video_name,
        policy,
        hearing_impaired,
        &settings.hearing_suffix,
    );
    if name.contains('/') || name.contains('\\') || name.contains('\0') || name.starts_with('.') {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The subtitle filename is invalid.",
        ));
    }
    let target = parent.join(&name);
    if target.parent() != Some(parent) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The subtitle filename is invalid.",
        ));
    }
    if target.exists() {
        return Err(json_error(
            StatusCode::CONFLICT,
            "A matching subtitle already exists. Existing subtitles are kept.",
        ));
    }
    let processed = subtitles::process_subtitle_bytes(content, settings).map_err(|error| {
        match error {
            SubtitleError::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
            _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })?;
    let pending = parent.join(format!(
        ".{}.{}.pending",
        name,
        rand::random::<u64>()
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&pending)?;
        file.write_all(&processed)?;
        file.sync_all()?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&pending);
        return Err(json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The subtitle could not be saved beside the video.",
        ));
    }
    let published = match std::fs::hard_link(&pending, &target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(json_error(
            StatusCode::CONFLICT,
            "A matching subtitle already exists. Existing subtitles are kept.",
        )),
        Err(_) => {
            if target.exists() {
                Err(json_error(
                    StatusCode::CONFLICT,
                    "A matching subtitle already exists. Existing subtitles are kept.",
                ))
            } else {
                std::fs::rename(&pending, &target).map_err(|_| {
                    json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "The subtitle could not be saved beside the video.",
                    )
                })
            }
        }
    };
    let _ = std::fs::remove_file(&pending);
    published?;
    if let Err(error) = subtitles::set_subtitle_permissions(&target, settings.chmod) {
        return Err(subtitle_error(error));
    }
    if settings.audio_sync {
        let _ = subtitles::run_audio_sync(&canonical, &target, settings);
    }
    Ok(name)
}

/// Identify a media server connection: (base url, token) when configured.
fn media_server_connection(config: &Value, key: &str) -> (Option<String>, String) {
    let Some(service) = config.pointer(&format!("/services/{key}")) else {
        return (None, String::new());
    };
    let Some(url) = service
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
    else {
        return (None, String::new());
    };
    let token = if key == "plex" {
        config
            .pointer("/user_directory/plex/token")
            .and_then(Value::as_str)
            .or_else(|| service.get("token").and_then(Value::as_str))
            .or_else(|| service.get("api_key").and_then(Value::as_str))
    } else {
        config
            .pointer(&format!("/user_directory/{key}/api_key"))
            .and_then(Value::as_str)
            .or_else(|| service.get("api_key").and_then(Value::as_str))
    }
    .unwrap_or("");
    (Some(url.trim_end_matches('/').to_string()), token.to_string())
}

fn library_request(request: ureq::Request, key: &str, token: &str) -> ureq::Request {
    if token.is_empty() {
        return request;
    }
    if key == "plex" {
        return request.set("X-Plex-Token", token);
    }
    soh_core::connections::media_auth_headers("storiesonhand-subtitles", Some(token))
        .into_iter()
        .fold(request, |req, (name, value)| req.set(&name, &value))
}

/// Refresh connected Plex/Jellyfin/Emby libraries after a subtitle is saved
/// when the administrator enabled media-server refresh. When library ids are
/// chosen only those libraries refresh; otherwise the whole server refreshes.
/// Failures are ignored so a media-server outage never rolls back an already
/// saved subtitle.
pub(crate) fn refresh_media_servers(config: &Value, libraries: &Map<String, Value>) {
    let agent = soh_core::outbound::agent_or_closed(0, Some(Duration::from_secs(5)));
    for key in ["plex", "jellyfin", "emby"] {
        let (Some(url), token) = media_server_connection(config, key) else {
            continue;
        };
        let chosen: Vec<String> = libraries
            .get(key)
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .filter(|id| {
                        !id.is_empty()
                            && id.len() <= 80
                            && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    })
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let endpoints: Vec<String> = if chosen.is_empty() {
            vec![if key == "plex" {
                format!("{url}/library/refresh")
            } else {
                format!("{url}/Library/Refresh")
            }]
        } else {
            chosen
                .iter()
                .map(|id| {
                    if key == "plex" {
                        format!("{url}/library/sections/{id}/refresh")
                    } else {
                        format!("{url}/Items/{id}/Refresh")
                    }
                })
                .collect()
        };
        for endpoint in endpoints {
            let request = library_request(agent.post(&endpoint), key, &token);
            let _ = request.send_string("");
        }
    }
}

fn maybe_refresh_media_servers(config: &Value, settings: &SubtitleOutputSettings) {
    if settings.refresh_media_server {
        refresh_media_servers(config, &settings.refresh_libraries);
    }
}

/// Attribute value inside a single XML tag.
fn xml_attribute(tag: &str, name: &str) -> Option<String> {
    let marker = format!("{name}=\"");
    let start = tag.find(&marker)? + marker.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// Libraries offered by one configured media server for the refresh picker.
fn media_server_libraries(config: &Value, key: &str) -> Value {
    let (Some(url), token) = media_server_connection(config, key) else {
        return json!({
            "kind": key,
            "configured": false,
            "online": false,
            "libraries": [],
            "message": "Connect this server under Connections first."
        });
    };
    let agent = soh_core::outbound::agent_or_closed(0, Some(Duration::from_secs(8)));
    let endpoint = if key == "plex" {
        format!("{url}/library/sections")
    } else {
        format!("{url}/Library/VirtualFolders")
    };
    let request = library_request(agent.get(&endpoint), key, &token);
    let response = match request.call() {
        Ok(response) => response,
        Err(_) => {
            return json!({
                "kind": key,
                "configured": true,
                "online": false,
                "libraries": [],
                "message": "The server did not answer. Check the URL and key under Connections."
            });
        }
    };
    if response.status() != 200 {
        return json!({
            "kind": key,
            "configured": true,
            "online": false,
            "libraries": [],
            "message": "The server refused the library list. Check its key under Connections."
        });
    }
    let body = response.into_string().unwrap_or_default();
    let libraries: Vec<Value> = if key == "plex" {
        body.split("<Directory")
            .skip(1)
            .filter_map(|chunk| {
                let tag = chunk.split('>').next().unwrap_or("");
                let id = xml_attribute(tag, "key")?;
                let name = xml_attribute(tag, "title").unwrap_or_else(|| id.clone());
                Some(json!({"id": id, "name": name}))
            })
            .collect()
    } else {
        serde_json::from_str::<Vec<Value>>(&body)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|item| {
                let id = item
                    .get("ItemId")
                    .or_else(|| item.get("Id"))
                    .and_then(Value::as_str)?;
                let name = item
                    .get("Name")
                    .and_then(Value::as_str)
                    .unwrap_or(id);
                Some(json!({"id": id, "name": name}))
            })
            .collect()
    };
    json!({
        "kind": key,
        "configured": true,
        "online": true,
        "libraries": libraries
    })
}

/// `GET /api/admin/media-servers/libraries` — libraries per configured media
/// server, used to choose which ones refresh after a subtitle is saved.
pub async fn media_server_libraries_route(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let config = state.connections.lock().await.raw_config();
    blocking(move || {
        let servers: Vec<Value> = ["plex", "jellyfin", "emby"]
            .into_iter()
            .map(|key| media_server_libraries(&config, key))
            .collect();
        Json(json!({"servers": servers})).into_response()
    })
    .await
}

fn cleaned_download(
    db: &soh_core::Db,
    credentials: &ProviderCredentials,
    candidate: &Candidate,
) -> Result<Vec<u8>, Response> {
    let raw = if candidate.provider == "embedded" {
        embedded_download(db, candidate)?
    } else {
        download_candidate(credentials, candidate)
            .map_err(|(status, message)| json_error(status, &message))?
    };
    clean_srt(&raw).map_err(typed_error)
}

/// Extracts an embedded track, refusing any path that is not inside a
/// configured library folder.
fn embedded_download(
    db: &soh_core::Db,
    candidate: &Candidate,
) -> Result<Vec<u8>, Response> {
    let media = candidate
        .extra
        .get("media")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.",
            )
        })?;
    let canonical = std::fs::canonicalize(media).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "The video file is no longer available.",
        )
    })?;
    let allowed = {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut statement = conn
            .prepare("SELECT path FROM library_folder WHERE kind IN ('movie','movies','tv','anime')")
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let mut roots = Vec::new();
        for row in rows.flatten() {
            if let Ok(root) = std::fs::canonicalize(row) {
                roots.push(root);
            }
        }
        roots
    };
    if !allowed.iter().any(|root| canonical.starts_with(root)) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The video file is no longer available.",
        ));
    }
    embedded_extract(candidate).map_err(|(status, message)| json_error(status, &message))
}

fn subtitle_timing_error(
    error: soh_core::audio_subtitle_web::AudioSubtitleError,
) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    if status == StatusCode::INTERNAL_SERVER_ERROR {
        json_error(status, GENERIC)
    } else {
        json_error(status, &error.to_string())
    }
}

// --- Job actions -----------------------------------------------------------

fn require_candidate<'a>(job: &'a SubtitleJob, candidate_id: &str) -> Result<&'a Candidate, Response> {
    job.candidates
        .iter()
        .find(|candidate| candidate_key(candidate) == candidate_id)
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.",
            )
        })
}

fn choose_subtitle(
    config: &Value,
    db: &soh_core::Db,
    identity: &str,
    candidate_id: &str,
) -> Result<Response, Response> {
    let (job, candidate, settings) = {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let Some(job) = subtitles::load_job(&conn, identity).map_err(subtitle_error)? else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "This subtitle job is unavailable.",
            ));
        };
        let candidate = require_candidate(&job, candidate_id)?.clone();
        let settings = subtitles::output_settings(&conn).map_err(subtitle_error)?;
        (job, candidate, settings)
    };
    let credentials = ProviderCredentials::load_raw_for(config, db);
    let content = cleaned_download(db, &credentials, &candidate)?;
    let filename =
        write_subtitle_beside_video(&job.media, &job.policy, &candidate, &content, &settings)?;
    let now = crate::app::now_unix() as f64;
    let file_id = candidate_file_id(&candidate);
    db.write(|conn| {
        conn.execute("DELETE FROM subtitle_preview WHERE job_id=?", [identity])?;
        conn.execute(
            "UPDATE subtitle_job SET state='available',message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?",
            params!["Subtitle saved.", file_id, now, now, identity],
        )?;
        Ok(())
    })
    .map_err(write_error)?;
    run_hook_after_save(db, identity, &job.media, &filename, &job.policy.language);
    maybe_refresh_media_servers(config, &settings);
    Ok(Json(json!({
        "ok": true,
        "message": "Subtitle saved.",
        "filename": filename,
        "provider": candidate.provider,
    }))
    .into_response())
}

fn preview_subtitle(
    state_config: &Value,
    db: &soh_core::Db,
    actor_id: i64,
    identity: &str,
    candidate_id: &str,
    timing: Option<&Value>,
) -> Result<Response, Response> {
    let (job, candidate) = {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let Some(job) = subtitles::load_job(&conn, identity).map_err(subtitle_error)? else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "This subtitle job is unavailable.",
            ));
        };
        let candidate = require_candidate(&job, candidate_id)?.clone();
        (job, candidate)
    };
    let credentials = ProviderCredentials::load_raw_for(state_config, db);
    let clean = cleaned_download(db, &credentials, &candidate)?;
    let adjusted = match timing.filter(|value| !value.is_null()) {
        Some(value) => soh_core::audio_subtitle_web::adjust_subtitle_timing(&clean, value)
            .map_err(subtitle_timing_error)?,
        None => clean.clone(),
    };
    let samples = soh_core::audio_subtitle_web::review_samples(&clean, &adjusted)
        .map_err(subtitle_timing_error)?;
    let now = crate::app::now_unix() as f64;
    let before = serde_json::to_string(&samples.before)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let after = serde_json::to_string(&samples.after)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let selected_key = candidate_key(&candidate);
    db.write(|conn| {
        subtitles::save_preview(
            conn,
            &SubtitlePreview {
                job_id: identity.to_string(),
                identity: job.identity.to_string(),
                signature: job.signature.clone(),
                content: adjusted.clone(),
                before_sample: before,
                after_sample: after,
                expires: now + 900.0,
            },
        )
        .map_err(map_subtitle)?;
        conn.execute(
            "UPDATE subtitle_job SET actor_id=?,state='preview',message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?",
            params![
                actor_id,
                "Review the subtitle timing before saving.",
                selected_key,
                now,
                now,
                identity
            ],
        )?;
        Ok(())
    })
    .map_err(write_error)?;
    Ok(Json(json!({
        "ok": true,
        "message": "Subtitle preview ready.",
        "timingPreview": {
            "before": samples.before,
            "after": samples.after,
            "expired": false,
        }
    }))
    .into_response())
}

fn confirm_subtitle(
    config: &Value,
    db: &soh_core::Db,
    identity: &str,
) -> Result<Response, Response> {
    let now = crate::app::now_unix() as f64;
    let (job, candidate, preview, settings) = {
        let conn = db
            .read()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
        let Some(job) = subtitles::load_job(&conn, identity).map_err(subtitle_error)? else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "This subtitle job is unavailable.",
            ));
        };
        if job.state != "preview" {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Preview the subtitle before saving it.",
            ));
        }
        let Some(preview) = subtitles::load_preview(&conn, identity).map_err(subtitle_error)? else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Preview the subtitle again before saving it.",
            ));
        };
        if preview.identity != job.identity.to_string()
            || preview.signature != job.signature
            || preview.expires < now
        {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "This subtitle preview expired. Preview it again.",
            ));
        }
        let selected = job.selected.clone().unwrap_or_default();
        let Some(candidate) = job
            .candidates
            .iter()
            .find(|candidate| candidate_key(candidate) == selected || candidate_file_id(candidate) == selected)
            .cloned()
        else {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "These subtitle choices expired. Search again.",
            ));
        };
        let settings = subtitles::output_settings(&conn).map_err(subtitle_error)?;
        (job, candidate, preview, settings)
    };
    let filename = write_subtitle_beside_video(
        &job.media,
        &job.policy,
        &candidate,
        &preview.content,
        &settings,
    )?;
    let file_id = candidate_file_id(&candidate);
    db.write(|conn| {
        conn.execute("DELETE FROM subtitle_preview WHERE job_id=?", [identity])?;
        conn.execute(
            "UPDATE subtitle_job SET state='available',message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?",
            params!["Subtitle saved.", file_id, now, now, identity],
        )?;
        Ok(())
    })
    .map_err(write_error)?;
    run_hook_after_save(db, identity, &job.media, &filename, &job.policy.language);
    maybe_refresh_media_servers(config, &settings);
    Ok(Json(json!({
        "ok": true,
        "message": "Subtitle saved.",
        "filename": filename,
    }))
    .into_response())
}

async fn upload_action(
    state: Arc<AppState>,
    user: soh_core::auth::User,
    identity: String,
    body: Bytes,
) -> Response {
    let payload = parse_body(&body);
    let Some(object) = payload.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle file to upload.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "content" | "contentBase64" | "filename"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle file to upload.");
    }
    let content = if let Some(raw) = object.get("content").and_then(Value::as_str) {
        raw.as_bytes().to_vec()
    } else if let Some(raw) = object.get("contentBase64").and_then(Value::as_str) {
        match base64::engine::general_purpose::STANDARD.decode(raw.trim()) {
            Ok(bytes) => bytes,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "The subtitle file is not valid base64."),
        }
    } else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle file to upload.");
    };
    if content.is_empty() || content.len() > 4_000_000 {
        return json_error(StatusCode::BAD_REQUEST, "The subtitle file is empty or too large.");
    }
    let normalized = match subtitles::normalize_subtitle_bytes(&content) {
        Ok(bytes) => bytes,
        Err(error) => return subtitle_error(error),
    };
    if !String::from_utf8_lossy(&normalized).contains("-->") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Upload an SRT subtitle with cue timings.",
        );
    }
    let mut hearing = false;
    if let Some(filename) = object.get("filename").and_then(Value::as_str) {
        let trimmed = filename.trim();
        if trimmed.is_empty()
            || trimmed.len() > 255
            || trimmed.starts_with('.')
            || trimmed.contains('/')
            || trimmed.contains('\\')
            || trimmed.chars().any(char::is_control)
        {
            return json_error(StatusCode::BAD_REQUEST, "Check the subtitle filename.");
        }
        let lower = trimmed.to_lowercase();
        hearing = lower.ends_with(".sdh.srt")
            || lower.ends_with(".hi.srt")
            || lower.ends_with(".cc.srt");
    }
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    let actor_id = user.id;
    blocking(move || {
        let (job, settings) = {
            let conn = match db.read() {
                Ok(conn) => conn,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let Some(job) = (match subtitles::load_job(&conn, &identity) {
                Ok(value) => value,
                Err(error) => return subtitle_error(error),
            }) else {
                return json_error(StatusCode::BAD_REQUEST, "This subtitle job is unavailable.");
            };
            let settings = match subtitles::output_settings(&conn) {
                Ok(value) => value,
                Err(error) => return subtitle_error(error),
            };
            (job, settings)
        };
        let filename = match write_subtitle_with_hearing(
            &job.media,
            &job.policy,
            hearing,
            &normalized,
            &settings,
        ) {
            Ok(name) => name,
            Err(response) => return response,
        };
        let now = crate::app::now_unix() as f64;
        let result = db.write(|conn| {
            conn.execute("DELETE FROM subtitle_preview WHERE job_id=?", [&identity])?;
            conn.execute(
                "UPDATE subtitle_job SET actor_id=?,state='available',message=?,selected=?,attempts=0,due=?,updated=? WHERE id=?",
                params![actor_id, "Subtitle uploaded.", "manual", now, now, identity],
            )?;
            Ok(())
        });
        if let Err(error) = result {
            return write_error(error);
        }
        run_hook_after_save(&db, &identity, &job.media, &filename, &job.policy.language);
        maybe_refresh_media_servers(&config, &settings);
        Json(json!({
            "ok": true,
            "message": "Subtitle uploaded.",
            "filename": filename,
        }))
        .into_response()
    })
    .await
}

/// `POST /api/admin/subtitles/{identity}/{action}`.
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
    if action == "search" {
        return search_action(state, user, identity, body).await;
    }
    if identity.len() != 32
        || !identity
            .bytes()
            .all(|value| value.is_ascii_hexdigit() && !value.is_ascii_uppercase())
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing subtitle job.");
    }
    if action == "upload" {
        return upload_action(state, user, identity, body).await;
    }
    if matches!(action.as_str(), "choose" | "preview" | "confirm") {
        let body = parse_body(&body);
        let (candidate_id, timing) = match action.as_str() {
            "choose" => {
                let Some(candidate_id) = body
                    .as_object()
                    .filter(|object| object.len() == 1)
                    .and_then(|object| object.get("candidateId"))
                    .and_then(Value::as_str)
                else {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
                };
                (candidate_id.to_string(), None)
            }
            "preview" => {
                let Some(object) = body.as_object() else {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
                };
                if object
                    .keys()
                    .any(|key| !matches!(key.as_str(), "candidateId" | "timing"))
                {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
                }
                let Some(candidate_id) = object.get("candidateId").and_then(Value::as_str) else {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
                };
                if object
                    .get("timing")
                    .is_some_and(|value| !value.is_object() && !value.is_null())
                {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle timing.");
                }
                (
                    candidate_id.to_string(),
                    object.get("timing").cloned(),
                )
            }
            _ => {
                if body.is_null() || body.as_object().is_some_and(|object| object.is_empty()) {
                    (String::new(), None)
                } else {
                    return json_error(StatusCode::BAD_REQUEST, "Check the subtitle action.");
                }
            }
        };
        let config = state.connections.lock().await.raw_config();
        let db = state.db.clone();
        let action_name = action.clone();
        let actor_id = user.id;
        return blocking(move || {
            let result = match action_name.as_str() {
                "choose" => choose_subtitle(&config, &db, &identity, &candidate_id),
                "preview" => preview_subtitle(
                    &config,
                    &db,
                    actor_id,
                    &identity,
                    &candidate_id,
                    timing.as_ref(),
                ),
                _ => confirm_subtitle(&config, &db, &identity),
            };
            result.unwrap_or_else(|response| response)
        })
        .await;
    }
    if !matches!(
        action.as_str(),
        "retry" | "cancel" | "exclude" | "blacklist" | "restore-exclusions"
    ) {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing subtitle job.");
    }
    let body = parse_body(&body);
    let candidate = if action == "exclude" || action == "blacklist" {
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
                if action == "blacklist" {
                    subtitles::add_blacklist(
                        conn,
                        &choice.provider,
                        &file_id,
                        &choice.language,
                        &choice.release,
                        Some(job.catalog_id),
                        Some(user.id),
                        now,
                    )
                    .map_err(map_subtitle)?;
                }
                subtitles::add_exclusion(conn, &identity, &choice.provider, &file_id).map_err(map_subtitle)?;
                return Ok(if action == "blacklist" { "blacklist" } else { "exclude" });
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
            Ok("blacklist") => Json(json!({"ok":true,"message":"Subtitle release blacklisted. It will never be offered again."})).into_response(),
            Ok("cancel") => Json(json!({"ok":true,"message":"Subtitle work cancelled."})).into_response(),
            Ok(_) => Json(json!({"ok":true,"message":"Subtitle check queued."})).into_response(),
            Err(error) => write_error(error),
        }
    }).await
}

async fn search_action(
    state: Arc<AppState>,
    user: soh_core::auth::User,
    identity: String,
    body: Bytes,
) -> Response {
    let body = parse_body(&body);
    let mut override_language: Option<String> = None;
    let mut override_languages: Option<Vec<String>> = None;
    let mut upgrade = false;
    if !body.is_null() {
        let Some(object) = body.as_object() else {
            return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
        };
        if object
            .keys()
            .any(|key| !matches!(key.as_str(), "language" | "languages" | "upgrade" | "offset"))
        {
            return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
        }
        if let Some(language) = object.get("language").and_then(Value::as_str) {
            if subtitles::subtitle_language(language).as_deref() != Some(language) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose a supported subtitle language.",
                );
            }
            override_language = Some(language.to_string());
        }
        if let Some(languages) = object.get("languages") {
            let Some(rows) = languages.as_array() else {
                return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
            };
            let Some(rows) = rows
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
            else {
                return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
            };
            if rows.is_empty()
                || rows.len() > 5
                || rows
                    .iter()
                    .any(|language| subtitles::subtitle_language(language).as_deref() != Some(*language))
            {
                return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
            }
            override_languages = Some(rows.into_iter().map(str::to_string).collect());
        }
        upgrade = object
            .get("upgrade")
            .and_then(Value::as_bool)
            .unwrap_or(false);
    }
    let is_job = identity.len() == 32
        && identity
            .bytes()
            .all(|value| value.is_ascii_hexdigit() && !value.is_ascii_uppercase());
    let catalog_id = if is_job {
        None
    } else {
        match identity.parse::<i64>() {
            Ok(value) if value > 0 => Some(value),
            _ => {
                return json_error(StatusCode::BAD_REQUEST, "Choose an existing title or job.");
            }
        }
    };
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    blocking(move || {
        let (
            title,
            identity_value,
            languages,
            policy,
            job_id,
            excluded,
            media,
            min_score,
            language_mode,
            cutoff,
        ) = if let Some(catalog_id) = catalog_id {
            let conn = match db.read() {
                Ok(conn) => conn,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let Some(catalog) = (match catalog_title(&conn, catalog_id) {
                Ok(value) => value,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            }) else {
                return json_error(StatusCode::NOT_FOUND, "Choose an existing title.");
            };
            if !valid_video_kind(&catalog.kind) {
                return json_error(StatusCode::BAD_REQUEST, "Choose a movie or show.");
            }
            let (mut preferences, mut languages) = match resolve_scan_languages(
                &conn,
                catalog_id,
                override_language.as_deref(),
            ) {
                Ok(value) => value,
                Err(response) => return response,
            };
            if let Some(rows) = override_languages {
                languages = rows;
            }
            if upgrade {
                preferences.enabled = true;
            }
            let mut policy = policy_from_preferences(&preferences);
            policy.language = languages
                .first()
                .cloned()
                .unwrap_or_else(|| "en".into());
            policy.upgrade = upgrade;
            (
                Some(catalog.title),
                catalog.identity,
                languages,
                policy,
                None,
                subtitles::blacklist(&conn).unwrap_or_default(),
                None,
                preferences.min_score,
                preferences.language_mode,
                preferences.cutoff,
            )
        } else {
            let conn = match db.read() {
                Ok(conn) => conn,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let Some(job) = (match subtitles::load_job(&conn, &identity) {
                Ok(value) => value,
                Err(error) => return subtitle_error(error),
            }) else {
                return json_error(StatusCode::BAD_REQUEST, "This subtitle job is unavailable.");
            };
            let mut excluded = match subtitles::exclusions(&conn, &identity) {
                Ok(value) => value,
                Err(error) => return subtitle_error(error),
            };
            if let Ok(blacklisted) = subtitles::blacklist(&conn) {
                excluded.extend(blacklisted);
            }
            let languages = if let Some(rows) = override_languages {
                rows
            } else if let Some(language) = override_language {
                vec![language]
            } else {
                vec![job.policy.language.clone()]
            };
            let mut policy = job.policy.clone();
            policy.language = languages
                .first()
                .cloned()
                .unwrap_or_else(|| policy.language.clone());
            policy.upgrade = upgrade || policy.upgrade;
            let title_preferences =
                subtitles::settings(&conn, Some(job.catalog_id)).unwrap_or_default();
            let min_score = title_preferences.min_score;
            (
                None,
                job.identity,
                languages,
                policy,
                Some(job.id),
                excluded,
                Some(job.media),
                min_score,
                title_preferences.language_mode,
                title_preferences.cutoff,
            )
        };
        let credentials = ProviderCredentials::load_raw_for(&config, &db);
        let now = crate::app::now_unix() as f64;
        let skip = backoff_skip(&db, &credentials, &languages, now);
        let mappings = db
            .read()
            .ok()
            .and_then(|conn| subtitles::language_mappings(&conn).ok())
            .unwrap_or_default();
        let mut outcome = match search_providers(&credentials, &identity_value, &languages, &policy, &skip, &mappings, &language_mode, cutoff.as_deref()) {
            Ok(value) => value,
            Err((status, message)) => return json_error(status, &message),
        };
        record_attempts(&db, &outcome.attempts, now);
        if let Some(media) = media.as_deref() {
            outcome.candidates = subtitles::rank_by_score(outcome.candidates, media);
            outcome.candidates = subtitles::filter_by_score(outcome.candidates, Some(media), min_score);
        }
        if !excluded.is_empty() {
            outcome.candidates.retain(|candidate| {
                !excluded.contains(&(candidate.provider.clone(), candidate_file_id(candidate)))
            });
        }
        if let Some(job_id) = job_id {
            let now = crate::app::now_unix() as f64;
            let state_name = if outcome.candidates.is_empty() {
                "missing"
            } else {
                "review"
            };
            let message = if outcome.candidates.is_empty() {
                "No matching subtitles were found."
            } else {
                "Choose a subtitle release."
            };
            let update = db.write(|conn| {
                subtitles::save_candidates(conn, &job_id, &outcome.candidates, now)
                    .map_err(map_subtitle)?;
                subtitles::update_job_state(conn, &job_id, state_name, message, now, now)
                    .map_err(map_subtitle)?;
                conn.execute(
                    "UPDATE subtitle_job SET actor_id=?,attempts=0,selected=NULL WHERE id=?",
                    params![user.id, job_id],
                )?;
                conn.execute("DELETE FROM subtitle_preview WHERE job_id=?", [&job_id])?;
                Ok(())
            });
            if let Err(error) = update {
                return write_error(error);
            }
        }
        Json(search_response(outcome, title.as_deref(), upgrade, media.as_deref())).into_response()
    })
    .await
}

/// `GET /api/admin/subtitles/blacklist` — releases that never get offered again.
pub async fn blacklist_get(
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
        match subtitles::list_blacklist(&conn) {
            Ok(rows) => Json(json!({"blacklist": rows})).into_response(),
            Err(error) => subtitle_error(error),
        }
    })
    .await
}

/// `POST /api/admin/subtitles/blacklist` — permanently skip a provider release.
pub async fn blacklist_add(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(object) = body.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle release to blacklist.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "provider" | "fileId" | "language" | "release" | "catalogId"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a subtitle release to blacklist.");
    }
    let provider = object.get("provider").and_then(Value::as_str).unwrap_or("").to_string();
    let file_id = object.get("fileId").and_then(Value::as_str).unwrap_or("").to_string();
    let language = object.get("language").and_then(Value::as_str).unwrap_or("").to_string();
    let release = object.get("release").and_then(Value::as_str).unwrap_or("").to_string();
    let catalog_id = object.get("catalogId").and_then(Value::as_i64);
    let now = crate::app::now_unix() as f64;
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            subtitles::add_blacklist(conn, &provider, &file_id, &language, &release, catalog_id, Some(user.id), now)
                .map_err(map_subtitle)?;
            subtitles::list_blacklist(conn).map_err(map_subtitle)
        });
        match result {
            Ok(rows) => Json(json!({
                "blacklist": rows,
                "message": "Subtitle release blacklisted. It will never be offered again."
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// `DELETE /api/admin/subtitles/blacklist/{id}` — allow a blacklisted release again.
pub async fn blacklist_remove(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(id): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            if !subtitles::remove_blacklist(conn, id).map_err(map_subtitle)? {
                return Err(Error::Invalid("Choose an existing blacklisted subtitle.".into()));
            }
            subtitles::list_blacklist(conn).map_err(map_subtitle)
        });
        match result {
            Ok(rows) => Json(json!({
                "blacklist": rows,
                "message": "Subtitle release removed from the blacklist."
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

/// Imported video files for a title, optionally limited to one season.
pub(crate) fn title_media(
    conn: &rusqlite::Connection,
    root: &std::path::Path,
    catalog_id: i64,
    season: Option<i64>,
) -> Result<Vec<(std::path::PathBuf, Option<(i64, i64)>)>, Response> {
    let mut statement = conn
        .prepare("SELECT unit,imported FROM acquisition_job WHERE catalog_id=? AND state='available' AND imported IS NOT NULL")
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let rows = statement
        .query_map([catalog_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let mut media: Vec<(std::path::PathBuf, Option<(i64, i64)>)> = Vec::new();
    for row in rows.flatten() {
        let (unit_raw, imported_raw) = row;
        let unit: Value = serde_json::from_str(&unit_raw).unwrap_or_else(|_| json!({}));
        let imported: Value = serde_json::from_str(&imported_raw).unwrap_or_else(|_| json!({}));
        let known = match (
            unit.get("season").and_then(Value::as_i64),
            unit.get("episode").and_then(Value::as_i64),
        ) {
            (Some(season), Some(episode)) => Some((season, episode)),
            _ => None,
        };
        for file in imported["files"].as_array().map(Vec::as_slice).unwrap_or(&[]) {
            let Some(relative) = file.as_str() else { continue };
            let path = root.join(relative);
            let episode = path
                .file_name()
                .and_then(|value| value.to_str())
                .and_then(subtitles::episode_from_name)
                .or(known);
            if let Some(wanted) = season {
                if episode.map(|(value, _)| value) != Some(wanted) {
                    continue;
                }
            }
            media.push((path, episode));
        }
    }
    Ok(media)
}

/// Queue subtitle searches from an inbound webhook payload that announces new
/// media. The catalog is taken from `catalogId` (payload or webhook) or found
/// from `tmdbId`, `tvdbId`, `imdbId` or the exact `title` in the payload.
pub(crate) fn webhook_subtitle_search(
    conn: &rusqlite::Connection,
    root: &std::path::Path,
    actor_id: i64,
    payload: &Value,
    webhook: &Value,
    now: f64,
) -> Result<Value, String> {
    let mut catalog_id = payload
        .get("catalogId")
        .and_then(Value::as_i64)
        .or_else(|| webhook.get("catalogId").and_then(Value::as_i64));
    if catalog_id.is_none() {
        let mut lookup_ids: Vec<(String, String)> = Vec::new();
        for (key, candidates) in [
            ("tmdbId", &["tmdbId", "tmdb_id", "themoviedb", "tmdb"][..]),
            ("tvdbId", &["tvdbId", "tvdb_id", "tvdb"][..]),
            ("imdbId", &["imdbId", "imdb_id", "imdb"][..]),
        ] {
            for name in candidates.iter() {
                if let Some(id) = payload.get(*name) {
                    if let Some(number) = id.as_i64() {
                        lookup_ids.push((key.to_string(), number.to_string()));
                    } else if let Some(text) = id.as_str().map(str::trim).filter(|v| !v.is_empty()) {
                        lookup_ids.push((key.to_string(), text.to_string()));
                    }
                    break;
                }
            }
        }
        for (key, value) in &lookup_ids {
            let pattern = format!("%\"{key}\":{value}%");
            let pattern_spaced = format!("%\"{key}\": {value}%");
            if let Ok(id) = conn.query_row(
                "SELECT id FROM catalog WHERE kind IN ('movie','tv','anime') AND (metadata LIKE ? OR metadata LIKE ?) LIMIT 1",
                params![pattern, pattern_spaced],
                |row| row.get::<_, i64>(0),
            ) {
                catalog_id = Some(id);
                break;
            }
        }
        if catalog_id.is_none() {
            let title = ["title", "Title"]
                .iter()
                .find_map(|key| payload.get(*key).and_then(Value::as_str))
                .map(str::trim)
                .filter(|value| !value.is_empty());
            if let Some(title) = title {
                let year = ["year", "Year"]
                    .iter()
                    .find_map(|key| payload.get(*key).and_then(Value::as_i64));
                let id: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM catalog WHERE kind IN ('movie','tv','anime') AND lower(title)=lower(?1) ORDER BY (metadata LIKE ?2) DESC LIMIT 1",
                        params![title, format!("%{title}%")],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(|_| "The catalog could not be searched.".to_string())?;
                let _ = year;
                catalog_id = id;
            }
        }
    }
    let Some(catalog_id) = catalog_id.filter(|id| *id > 0) else {
        return Err("Subtitle search skipped: include catalogId, tmdbId, tvdbId, imdbId or an exact title in the payload.".to_string());
    };
    let season = payload
        .get("season")
        .or_else(|| payload.get("SeasonNumber"))
        .and_then(Value::as_i64)
        .filter(|value| (0..=99).contains(value));
    let media = title_media(conn, root, catalog_id, season)
        .map_err(|_| "The imported videos could not be listed.".to_string())?;
    if media.is_empty() {
        return Err("Subtitle search skipped: this title has no imported videos yet.".to_string());
    }
    let queued = subtitles::queue_media_jobs(conn, catalog_id, actor_id, &media, now)
        .map_err(|_| "Subtitle search skipped: turn on automatic subtitle search in Subtitles settings first.".to_string())?;
    Ok(json!({"queued": queued.len(), "catalogId": catalog_id}))
}

/// `POST /api/admin/catalog/{identity}/subtitles/queue` — queue automatic
/// subtitle searches for the title's imported videos, optionally one season.
pub async fn queue_title_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let season = match &body {
        Value::Null => None,
        Value::Object(map) => {
            if map.keys().any(|key| key != "season") {
                return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search.");
            }
            match map.get("season") {
                None | Some(Value::Null) => None,
                Some(value) => match value.as_i64() {
                    Some(number) if number >= 0 && number <= 99 => Some(number),
                    _ => return json_error(StatusCode::BAD_REQUEST, "Choose a season number."),
                },
            }
        }
        _ => return json_error(StatusCode::BAD_REQUEST, "Check the subtitle search."),
    };
    let Some(root) = crate::catalog_actions_routes::roots(&state).ok().map(|(root, _)| root) else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Configure the library folder before searching for subtitles.",
        );
    };
    let db = state.db.clone();
    blocking(move || {
        let media = {
            let conn = match db.read() {
                Ok(conn) => conn,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let Some(catalog) = (match catalog_title(&conn, identity) {
                Ok(value) => value,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            }) else {
                return json_error(StatusCode::NOT_FOUND, "Choose an existing title.");
            };
            if !valid_video_kind(&catalog.kind) {
                return json_error(StatusCode::BAD_REQUEST, "Choose a movie or show.");
            }
            if let Err(error) = subtitles::initialize(&conn) {
                return subtitle_error(error);
            }
            let media = match title_media(&conn, &root, identity, season) {
                Ok(media) => media,
                Err(response) => return response,
            };
            media
        };
        if media.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                if season.is_some() {
                    "No imported videos were found for that season yet."
                } else {
                    "No imported videos were found for this title yet."
                },
            );
        }
        let now = crate::app::now_unix() as f64;
        let result = db.write(|conn| {
            subtitles::queue_media_jobs(conn, identity, user.id, &media, now).map_err(map_subtitle)
        });
        match result {
            Ok(ids) => Json(json!({
                "queued": ids.len(),
                "message": if ids.is_empty() {
                    "Every imported video already has a subtitle or a subtitle check.".to_string()
                } else {
                    format!("{} subtitle search{} queued.", ids.len(), if ids.len() == 1 { "" } else { "es" })
                }
            }))
            .into_response(),
            Err(error) => write_error(error),
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn jellyfin_picker_and_refresh_use_media_browser_auth() {
        use std::io::{BufRead, BufReader};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for route in ["GET /Library/VirtualFolders ", "POST /Items/42/Refresh "] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut request = String::new();
                while !request.ends_with("\r\n\r\n") {
                    assert!(reader.read_line(&mut request).unwrap() > 0);
                }
                assert!(request.starts_with(route));
                let authorized = request.to_lowercase().lines().any(|line| {
                    line.starts_with("authorization: mediabrowser ") && line.contains("token=\"fixture\"")
                });
                let status = if authorized { "200 OK" } else { "401 Unauthorized" };
                let body = r#"[{"ItemId":"42","Name":"Movies"}]"#;
                write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                assert!(authorized);
            }
        });
        let config = json!({"services":{"jellyfin":{"url":base}},"user_directory":{"jellyfin":{"api_key":"fixture"}}});
        let result = media_server_libraries(&config, "jellyfin");
        assert_eq!(result["libraries"], json!([{"id":"42","name":"Movies"}]));
        refresh_media_servers(&config, json!({"jellyfin":["42"]}).as_object().unwrap());
        server.join().unwrap();
    }

    #[test]
    fn opensubtitles_search_follows_canonical_redirect() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut stream = stream;
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let request = String::from_utf8_lossy(&buf);
                let path = request.split_whitespace().nth(1).unwrap_or("/");
                if path.starts_with("/subtitles") {
                    let location = format!("/api/v1/subtitles?{}", path.split_once('?').map(|(_, q)| q).unwrap_or(""));
                    let _ = stream.write_all(
                        format!("HTTP/1.1 301 Moved Permanently\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                    );
                } else {
                    let body = r#"{"data":[{"attributes":{"language":"en","foreign_parts_only":false,"feature_details":{"tmdb_id":10},"files":[{"file_id":9,"file_name":"Example.en.srt"}],"release":"Example","hearing_impaired":false,"download_count":1}}]}"#;
                    let _ = stream.write_all(
                        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes(),
                    );
                }
            }
        });
        let service = ProviderService {
            api_key: "fixture-key".into(),
            base,
            download_base: None,
        };
        let rows =
            search_opensubtitles(&service, None, &json!({"tmdbId": 10}), "en", "any", false)
                .unwrap();
        assert_eq!(rows.len(), 1, "search did not follow the provider redirect: {rows:?}");
        assert_eq!(rows[0]["fileId"], json!(9));
    }
}
