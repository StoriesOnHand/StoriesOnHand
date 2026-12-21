//! Backup, import-list, delivery-test, and subtitle translation routes.

use std::sync::Arc;
use std::time::UNIX_EPOCH;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use soh_core::notification_settings::{NotificationSettings, Principal as NotificationPrincipal};
use soh_core::webpush::BrowserPush;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const LIST_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS import_list(id INTEGER PRIMARY KEY,source TEXT NOT NULL,identifier TEXT NOT NULL,name TEXT NOT NULL,kind TEXT NOT NULL DEFAULT 'both',owner_id INTEGER NOT NULL,enabled INTEGER NOT NULL DEFAULT 1,last_sync REAL,last_result TEXT,UNIQUE(source,identifier))";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn notification_principal(user: &soh_core::auth::User) -> NotificationPrincipal {
    NotificationPrincipal {
        id: user.id,
        is_admin: user.is_admin,
    }
}

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

fn valid_backup_name(name: &str) -> bool {
    let Some(stamp) = name
        .strip_prefix("storiesonhand-")
        .and_then(|v| v.strip_suffix(".tar.gz"))
    else {
        return false;
    };
    stamp.len() == 15
        && stamp.as_bytes()[8] == b'-'
        && stamp
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 8 || byte.is_ascii_digit())
}

fn backup_settings_value(conn: &rusqlite::Connection) -> Result<Value, rusqlite::Error> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='backup-settings'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let mut value = json!({"enabled":false,"intervalHours":24,"keep":7});
    if let Some(saved) = raw.and_then(|text| serde_json::from_str::<Value>(&text).ok()) {
        if let (Some(target), Some(source)) = (value.as_object_mut(), saved.as_object()) {
            target.extend(source.clone());
        }
    }
    Ok(value)
}

fn backup_items(data_dir: &std::path::Path) -> Vec<Value> {
    let folder = data_dir.join("backups");
    let Ok(entries) = std::fs::read_dir(folder) else {
        return vec![];
    };
    let mut items = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            if !valid_backup_name(&name) {
                return None;
            }
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() {
                return None;
            }
            let created = metadata
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_secs_f64();
            Some(json!({"name":name,"size":metadata.len(),"created":created}))
        })
        .collect::<Vec<_>>();
    items.sort_by(|a, b| b["name"].as_str().cmp(&a["name"].as_str()));
    items
}

pub async fn backups(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let data_dir = state.config.data_dir.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        match backup_settings_value(&conn) {
            Ok(settings) => Json(json!({"items":backup_items(&data_dir),"settings":settings,"folder":"backups (inside the data folder)"})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

pub async fn backup_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        match db
            .read()
            .and_then(|conn| backup_settings_value(&conn).map_err(Into::into))
        {
            Ok(value) => Json(value).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn save_backup_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object().cloned() else {
        return json_error(StatusCode::BAD_REQUEST, "Check the backup settings.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "enabled" | "intervalHours" | "keep"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Check the backup settings.");
    }
    let db = state.db.clone();
    blocking(move || match db.write(|conn| {
        let mut value = backup_settings_value(conn)?;
        if let Some(enabled) = object.get("enabled") {
            let Some(enabled) = enabled.as_bool() else { return Err(soh_core::Error::Invalid("Choose whether scheduled backups run.".into())) };
            value["enabled"] = json!(enabled);
        }
        for (key, low, high) in [("intervalHours", 1, 720), ("keep", 1, 60)] {
            if let Some(candidate) = object.get(key) {
                let Some(number) = candidate.as_i64().filter(|number| (low..=high).contains(number)) else {
                    return Err(soh_core::Error::Invalid(format!("{key} must be between {low} and {high}.")));
                };
                value[key] = json!(number);
            }
        }
        conn.execute("INSERT INTO engine_setting VALUES('backup-settings',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [value.to_string()])?;
        Ok(value)
    }) {
        Ok(settings) => Json(json!({"ok":true,"settings":settings,"message":"Backup schedule saved."})).into_response(),
        Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

pub async fn create_backup(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "Backup creation is not available in the Rust server; listing and schedule settings are available.",
    )
}

pub async fn download_backup(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(name): Path<String>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    if !valid_backup_name(&name) {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing backup.");
    }
    let path = state.config.data_dir.join("backups").join(&name);
    match tokio::fs::read(path).await {
        Ok(bytes) => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/gzip")
            .header(
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            )
            .body(Body::from(bytes))
            .unwrap(),
        Err(_) => json_error(StatusCode::BAD_REQUEST, "Choose an existing backup."),
    }
}

fn initialize_lists(conn: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute(LIST_SCHEMA, [])?;
    Ok(())
}

fn list_json(
    conn: &rusqlite::Connection,
    identity: Option<i64>,
) -> Result<Vec<Value>, rusqlite::Error> {
    initialize_lists(conn)?;
    let sql = if identity.is_some() {
        "SELECT id,source,identifier,name,kind,owner_id,enabled,last_sync,last_result FROM import_list WHERE id=? ORDER BY id"
    } else {
        "SELECT id,source,identifier,name,kind,owner_id,enabled,last_sync,last_result FROM import_list ORDER BY id"
    };
    let mut statement = conn.prepare(sql)?;
    let map = |row: &rusqlite::Row<'_>| -> Result<Value, rusqlite::Error> {
        let result: Option<String> = row.get(8)?;
        Ok(
            json!({"id":row.get::<_,i64>(0)?,"source":row.get::<_,String>(1)?,"identifier":row.get::<_,String>(2)?,"name":row.get::<_,String>(3)?,"kind":row.get::<_,String>(4)?,"owner_id":row.get::<_,i64>(5)?,"enabled":row.get::<_,bool>(6)?,"last_sync":row.get::<_,Option<f64>>(7)?,"last_result":result.and_then(|v|serde_json::from_str::<Value>(&v).ok())}),
        )
    };
    if let Some(id) = identity {
        statement.query_map([id], map)?.collect()
    } else {
        statement.query_map([], map)?.collect()
    }
}

pub async fn lists(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let hardcover = state.config.raw.get("hardcover_key").is_some();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        match list_json(&conn, None) {
            Ok(items) => {
                let trakt = conn.query_row("SELECT 1 FROM engine_setting WHERE key='trakt-client-id'", [], |_| Ok(())).optional().ok().flatten().is_some();
                Json(json!({"items":items,"traktConfigured":trakt,"hardcoverConfigured":hardcover,"importedExclusions":{"movies":0,"shows":0}})).into_response()
            }
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

fn valid_list(
    source: &str,
    identifier: &str,
    kind: &str,
    hardcover: bool,
) -> Result<(), &'static str> {
    let valid = match source {
        "tmdb" => {
            (1..=10).contains(&identifier.len()) && identifier.bytes().all(|c| c.is_ascii_digit())
        }
        "imdb" => {
            (identifier.starts_with("ls") || identifier.starts_with("ur"))
                && (8..=14).contains(&identifier.len())
                && identifier[2..].bytes().all(|c| c.is_ascii_digit())
        }
        "trakt" => identifier.split_once('/').is_some_and(|(user, slug)| {
            !user.is_empty()
                && user.len() <= 64
                && !slug.is_empty()
                && slug.len() <= 100
                && user
                    .bytes()
                    .chain(slug.bytes())
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
        }),
        "hardcover" => {
            hardcover
                && (1..=9).contains(&identifier.len())
                && !identifier.starts_with('0')
                && identifier.bytes().all(|c| c.is_ascii_digit())
        }
        _ => false,
    };
    if !valid {
        return Err(if source == "hardcover" && !hardcover {
            "Connect Hardcover before adding a book list."
        } else {
            "Choose a list source and valid identifier."
        });
    }
    if source == "hardcover" && kind != "book" {
        return Err("Choose Books for a Hardcover list.");
    }
    if source != "hardcover" && !matches!(kind, "both" | "movie" | "tv") {
        return Err("Choose movies, shows or both.");
    }
    Ok(())
}

pub async fn create_list(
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
        return json_error(StatusCode::BAD_REQUEST, "Check the list fields.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "source" | "identifier" | "name" | "kind"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Check the list fields.");
    }
    let source = object
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let identifier = object
        .get("identifier")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let kind = object
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("both")
        .to_string();
    if let Err(message) = valid_list(
        &source,
        &identifier,
        &kind,
        state.config.raw.get("hardcover_key").is_some(),
    ) {
        return json_error(StatusCode::BAD_REQUEST, message);
    }
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or("");
    let name = if name.is_empty() {
        format!("{} {identifier}", source.to_uppercase())
    } else {
        name.chars().take(80).collect()
    };
    let db = state.db.clone();
    blocking(move || match db.write(|conn| {
        initialize_lists(conn)?;
        conn.execute("INSERT INTO import_list(source,identifier,name,kind,owner_id) VALUES(?,?,?,?,?)", params![source,identifier,name,kind,user.id])?;
        Ok(conn.last_insert_rowid())
    }) {
        Ok(id) => (StatusCode::CREATED, Json(json!({"ok":true,"id":id,"message":"List added. Sync it now or wait for the next automatic sync."}))).into_response(),
        Err(soh_core::Error::Database(rusqlite::Error::SqliteFailure(error, _))) if error.code == rusqlite::ErrorCode::ConstraintViolation => json_error(StatusCode::BAD_REQUEST, "This list is already added."),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

pub async fn list_detail(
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
        match list_json(&conn, Some(identity))
            .ok()
            .and_then(|mut rows| rows.pop())
        {
            Some(item) => Json(item).into_response(),
            None => json_error(StatusCode::NOT_FOUND, "Choose an import list."),
        }
    })
    .await
}

pub async fn update_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(object) = body.as_object().cloned() else {
        return json_error(StatusCode::BAD_REQUEST, "Check the list fields.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "name" | "enabled" | "kind"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Check the list fields.");
    }
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            initialize_lists(conn)?;
            let current = list_json(conn, Some(identity))?
                .pop()
                .ok_or_else(|| soh_core::Error::Invalid("Choose an import list.".into()))?;
            let name = object
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(current["name"].as_str().unwrap_or(""))
                .trim();
            let enabled = object
                .get("enabled")
                .and_then(Value::as_bool)
                .unwrap_or(current["enabled"].as_bool().unwrap_or(true));
            let kind = object
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or(current["kind"].as_str().unwrap_or("both"));
            if name.is_empty() || name.chars().count() > 80 {
                return Err(soh_core::Error::Invalid("Check the list fields.".into()));
            }
            conn.execute(
                "UPDATE import_list SET name=?,enabled=?,kind=? WHERE id=?",
                params![name, enabled, kind, identity],
            )?;
            Ok(())
        }) {
            Ok(()) => Json(json!({"ok":true,"message":"List saved."})).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn delete_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            initialize_lists(conn)?;
            conn.execute("DELETE FROM import_list WHERE id=?", [identity])?;
            Ok(())
        }) {
            Ok(()) => Json(
                json!({"ok":true,"message":"List removed. Requests it already created are kept."}),
            )
            .into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

pub async fn list_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let configured = db
            .read()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT 1 FROM engine_setting WHERE key='trakt-client-id'",
                    [],
                    |_| Ok(()),
                )
                .optional()
                .ok()
                .flatten()
            })
            .is_some();
        Json(json!({"traktConfigured":configured})).into_response()
    })
    .await
}

pub async fn save_list_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(value) = body
        .as_object()
        .filter(|v| v.len() == 1)
        .and_then(|v| v.get("traktClientId"))
        .and_then(Value::as_str)
        .map(str::trim)
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter the Client ID from your Trakt API application.",
        );
    };
    if !(20..=128).contains(&value.len()) || !value.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Enter the Client ID from your Trakt API application.",
        );
    }
    let value = value.to_string();
    let db = state.db.clone();
    blocking(move || match db.write(|conn| { conn.execute("INSERT INTO engine_setting VALUES('trakt-client-id',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [value])?; Ok(()) }) {
        Ok(()) => Json(json!({"ok":true,"message":"Trakt client ID saved."})).into_response(),
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }).await
}

pub async fn sync_list(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let exists = db.read().ok().and_then(|conn| { initialize_lists(&conn).ok()?; conn.query_row("SELECT enabled FROM import_list WHERE id=?", [identity], |row| row.get::<_,bool>(0)).optional().ok().flatten() }).unwrap_or(false);
        if !exists { json_error(StatusCode::BAD_REQUEST, "Choose an enabled import list.") } else { json_error(StatusCode::NOT_IMPLEMENTED, "External list synchronization is not available in the Rust server; list settings and CRUD are available.") }
    }).await
}

pub async fn webpush_test(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let identity = parse_body(&body)
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match BrowserPush::load(&dir, &secret).and_then(|mut push| push.describe(user.id)) {
            Ok(value)
                if value["subscriptions"]
                    .as_array()
                    .is_some_and(|rows| rows.iter().any(|row| row["id"] == identity)) =>
            {
                json_error(
                    StatusCode::NOT_IMPLEMENTED,
                    "Web Push test transport is not configured in the Rust server.",
                )
            }
            Ok(_) => json_error(
                StatusCode::BAD_REQUEST,
                "Choose your own browser subscription.",
            ),
            Err(error) => json_error(status(error.status()), &error.to_string()),
        }
    })
    .await
}

async fn channel_action(
    state: Arc<AppState>,
    ctx: SessionCtx,
    identity: String,
    action: String,
    admin: bool,
) -> Response {
    let actor = if admin {
        administrator(&state, &ctx).await
    } else {
        principal(&state, &ctx).await
    };
    if let Err(response) = actor {
        return response;
    }
    if !matches!(action.as_str(), "test" | "email-code" | "email-verify") {
        return json_error(StatusCode::BAD_REQUEST, "Unknown notification action.");
    }
    let _ = identity;
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "Notification delivery transport is not configured in the Rust server.",
    )
}

pub async fn admin_channel_action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, action)): Path<(String, String)>,
) -> Response {
    channel_action(state, ctx, identity, action, true).await
}
pub async fn user_channel_action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, action)): Path<(String, String)>,
) -> Response {
    channel_action(state, ctx, identity, action, false).await
}

pub async fn save_smtp(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let value = parse_body(&body);
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match NotificationSettings::load(&dir, &secret)
            .and_then(|mut settings| settings.save_smtp(&notification_principal(&user), &value))
        {
            Ok(()) => Json(json!({"message":"Email server saved."})).into_response(),
            Err(error) => json_error(status(error.status()), &error.to_string()),
        }
    })
    .await
}

pub async fn delete_notification_server(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        match NotificationSettings::load(&dir, &secret).and_then(|mut settings| {
            settings.delete_server(&notification_principal(&user), &identity)
        }) {
            Ok(()) => Json(json!({"message":"Notification server removed."})).into_response(),
            Err(error) => json_error(status(error.status()), &error.to_string()),
        }
    })
    .await
}

pub async fn translate_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let settings = state.config.raw.pointer("/services/libretranslate");
    let Some(settings) = settings.filter(|value| {
        value
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|url| !url.is_empty())
    }) else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Subtitle translation transport is not configured.",
        );
    };
    let body = parse_body(&body);
    let batch = soh_core::audio_subtitle_web::TranslationBatch {
        source: body
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        target: body
            .get("target")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        cues: body
            .get("cues")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    };
    let url = settings.get("url").and_then(Value::as_str).unwrap_or("");
    let key = settings.get("api_key").and_then(Value::as_str);
    if let Err(error) = soh_core::audio_subtitle_web::shape_translation_request(url, key, &batch) {
        return json_error(status(error.status()), &error.to_string());
    }
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "Subtitle translation transport is not configured in the Rust server.",
    )
}
