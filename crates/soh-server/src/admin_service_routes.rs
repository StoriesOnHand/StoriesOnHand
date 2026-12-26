//! Backup, import-list, delivery-test, and subtitle translation routes.

use std::collections::HashMap;
use std::io::Read;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aes_gcm::{Aes128Gcm, KeyInit, aead::Aead};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use lettre::{
    Message, SmtpTransport, Transport as MailTransport,
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
};
use p256::{
    PublicKey, SecretKey,
    ecdh::diffie_hellman,
    ecdsa::{SigningKey, signature::Signer},
};
use rand::{RngCore, rngs::OsRng};
use sha2::Sha256;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, State};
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
    (stamp.len() == 15 || stamp.len() == 25)
        && stamp.as_bytes()[8] == b'-'
        && (stamp.len() == 15 || stamp.as_bytes()[15] == b'-')
        && stamp
            .bytes()
            .enumerate()
            .all(|(index, byte)| index == 8 || index == 15 || byte.is_ascii_digit())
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
    let db = state.db.clone();
    let data_dir = state.config.data_dir.clone();
    blocking(move || {
        let keep = db
            .read()
            .ok()
            .and_then(|conn| backup_settings_value(&conn).ok())
            .and_then(|v| v["keep"].as_u64())
            .unwrap_or(7) as usize;
        match soh_core::backup::create(&data_dir, keep) {
            Ok(item) => (
                StatusCode::CREATED,
                Json(json!({"ok":true,"item":item,"message":"Backup created."})),
            )
                .into_response(),
            Err(_) => json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The backup could not be created.",
            ),
        }
    })
    .await
}

pub async fn restore_backup(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(name): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    if payload.get("confirm").and_then(Value::as_bool) != Some(true) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm that the current database should be replaced by this backup.",
        );
    }
    if !valid_backup_name(&name) {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing backup.");
    }
    let data_dir = state.config.data_dir.clone();
    blocking(move || match soh_core::backup::restore(&data_dir, &name) {
        Ok(result) => Json(json!({
            "ok": true,
            "message": "Backup restored. A safety backup was created first. Restart Stories on Hand to reload restored encrypted settings.",
            "result": result,
        }))
        .into_response(),
        Err(message)
            if message.contains("backup")
                || message.contains("database")
                || message.contains("restore")
                || message.contains("archive") =>
        {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The backup could not be restored.",
        ),
    })
    .await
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
    soh_core::import_lists::initialize(conn)
        .map_err(|message| rusqlite::Error::ToSqlConversionFailure(Box::new(std::io::Error::other(message))))?;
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

/// `GET /api/admin/lists/exclusions`.
pub async fn list_exclusions(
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
        match soh_core::import_lists::list_exclusions(&conn) {
            Ok(items) => Json(json!({"items": items})).into_response(),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

fn exclusion_body(body: &Value) -> Result<(String, String, String, String, String), Response> {
    let Some(object) = body.as_object() else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a list item to exclude.",
        ));
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "source" | "identifier" | "media" | "externalId" | "title"))
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a list item to exclude.",
        ));
    }
    let text = |key: &str| {
        object
            .get(key)
            .and_then(|value| match value {
                Value::String(text) => Some(text.trim().to_string()),
                Value::Number(number) => Some(number.to_string()),
                _ => None,
            })
            .unwrap_or_default()
    };
    let source = text("source");
    let identifier = text("identifier");
    let media = text("media");
    let external_id = text("externalId");
    let title = text("title");
    if source.is_empty() || identifier.is_empty() || media.is_empty() || external_id.is_empty() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a list source, identifier, media type and item ID.",
        ));
    }
    Ok((source, identifier, media, external_id, title))
}

/// `POST /api/admin/lists/exclusions` — add one exclusion rule for a list.
pub async fn add_list_exclusion(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let (source, identifier, media, external_id, title) = match exclusion_body(&body) {
        Ok(parts) => parts,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            initialize_lists(conn)?;
            soh_core::import_lists::add_exclusion(
                conn,
                &source,
                &identifier,
                &media,
                &external_id,
                &title,
            )
            .map_err(|message| soh_core::Error::Invalid(message))
        }) {
            Ok(rule) => Json(json!({"ok": true, "exclusion": rule, "message": "List item excluded. Future syncs will skip it."})).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `POST /api/admin/lists/{identity}/exclusions` — add an exclusion using the
/// list's source/identifier, accepting `{media, externalId, title?}`.
pub async fn add_scoped_list_exclusion(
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
        return json_error(StatusCode::BAD_REQUEST, "Choose a list item to exclude.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "media" | "externalId" | "title"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose a list item to exclude.");
    }
    let media = object
        .get("media")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let external_id = object
        .get("externalId")
        .and_then(|value| match value {
            Value::String(text) => Some(text.trim().to_string()),
            Value::Number(number) => Some(number.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let title = object
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if media.is_empty() || external_id.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a list item to exclude.",
        );
    }
    let db = state.db.clone();
    blocking(move || {
        match db.write(|conn| {
            initialize_lists(conn)?;
            let list = list_json(conn, Some(identity))?
                .pop()
                .ok_or_else(|| soh_core::Error::Invalid("Choose an import list.".into()))?;
            let source = list["source"].as_str().unwrap_or("").to_string();
            let identifier = list["identifier"].as_str().unwrap_or("").to_string();
            soh_core::import_lists::add_exclusion(
                conn,
                &source,
                &identifier,
                &media,
                &external_id,
                &title,
            )
            .map_err(|message| soh_core::Error::Invalid(message))
        }) {
            Ok(rule) => Json(json!({"ok": true, "exclusion": rule, "message": "List item excluded. Future syncs will skip it."})).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    })
    .await
}

/// `DELETE /api/admin/lists/exclusions/{identity}`.
pub async fn delete_list_exclusion(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let result = db.write(|conn| {
            initialize_lists(conn)?;
            let removed = soh_core::import_lists::remove_exclusion(conn, identity)
                .map_err(soh_core::Error::Invalid)?;
            if !removed {
                return Err(soh_core::Error::Invalid("Choose an existing list exclusion.".into()));
            }
            Ok(())
        });
        match result {
            Ok(()) => Json(json!({"ok": true, "message": "List exclusion removed."})).into_response(),
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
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

fn fetch_json(url: &str, headers: &[(&str, &str)]) -> Result<Value, String> {
    let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(22)))
        .map_err(|_| "The service could not be reached.".to_string())?;
    let mut request = agent.get(url).set("Accept", "application/json");
    for (key, value) in headers {
        request = request.set(key, value);
    }
    let response = request.call().map_err(|e| e.to_string())?;
    response
        .into_json()
        .map_err(|_| "The list service returned invalid JSON.".into())
}

pub(crate) fn run_list_sync(
    db: &soh_core::Db,
    identity: i64,
    tmdb_key: String,
    tmdb_base: String,
    trakt_base: String,
    imdb_base: String,
    hardcover_key: String,
    hardcover_base: String,
) {
    let result = (|| -> Result<(i64, i64, i64, i64), String> {
        let conn = db.read().map_err(|e| e.to_string())?;
        initialize_lists(&conn).map_err(|e| e.to_string())?;
        let row: (String, String, String, i64, bool) = conn
            .query_row(
                "SELECT source,identifier,kind,owner_id,enabled FROM import_list WHERE id=?",
                [identity],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(|_| "Choose an enabled import list.".to_string())?;
        if !row.4 {
            return Err("Choose an enabled import list.".into());
        }
        let providers = soh_core::import_lists::ImportListProviders::new(tmdb_key.clone())
            .with_bases(&tmdb_base, &imdb_base, &hardcover_base);
        let mut entries = Vec::<(String, i64)>::new();
        let mut reading_items = HashMap::<i64, Value>::new();
        match row.0.as_str() {
            "tmdb" => entries = providers.tmdb_list(&row.1)?,
            "trakt" => {
                let client: String=conn.query_row("SELECT value FROM engine_setting WHERE key='trakt-client-id'",[],|r|r.get(0)).map_err(|_|"Add a Trakt client ID under Import lists first.".to_string())?;
                let (user,slug)=row.1.split_once('/').ok_or("Choose a supported list source.")?;
                let path=if slug=="watchlist"{format!("users/{user}/watchlist")}else{format!("users/{user}/lists/{slug}/items")};
                let document=fetch_json(&format!("{}/{}",trakt_base.trim_end_matches('/'),path),&[("trakt-api-version","2"),("trakt-api-key",&client)])?;
                for entry in document.as_array().into_iter().flatten().take(500) { let media=match entry.get("type").and_then(Value::as_str){Some("movie")=>"movie",Some("show")=>"tv",_=>continue}; if let Some(id)=entry.get(media).or_else(||entry.get(if media=="tv"{"show"}else{"movie"})).and_then(|v|v.pointer("/ids/tmdb")).and_then(Value::as_i64){entries.push((media.into(),id));} }
            }
            "imdb" => entries = providers.imdb_list(&row.1)?,
            "hardcover" => {
                let list_id = row.1.parse::<i64>().map_err(|_| "Use the numeric Hardcover list ID.".to_string())?;
                for item in providers.hardcover_list(list_id, &hardcover_key)? {
                    let Some(id) = item.get("providerId").and_then(Value::as_str).and_then(|v| v.parse::<i64>().ok()) else { continue };
                    reading_items.insert(id, item);
                    entries.push(("book".into(), id));
                }
            }
            _ => return Err("Choose a supported list source.".into()),
        }
        let owner: (bool, bool) = conn
            .query_row(
                "SELECT can_request,is_admin FROM gather_user WHERE id=? AND disabled=0",
                [row.3],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|_| "The list owner is no longer active.".to_string())?;
        let principal = soh_core::library::Principal::new(row.3, owner.0, owner.1)
            .map_err(|e| format!("{e:?}"))?;
        let library = soh_core::library::Library::new(&conn);
        let mut added = 0;
        let mut existing = 0;
        let mut skipped = 0;
        let mut excluded = 0;
        for (media, id) in entries {
            if row.2 != "both" && row.2 != media {
                continue;
            }
            if soh_core::import_lists::is_excluded(&conn, &row.0, &row.1, &media, &id.to_string()) {
                excluded += 1;
                continue;
            }
            let item = if media == "book" {
                reading_items.remove(&id)
            } else {
                providers.video(&media, id).ok().flatten()
            };
            let Some(item) = item else {
                skipped += 1;
                continue;
            };
            let title = item.get("title").and_then(Value::as_str).unwrap_or("").to_string();
            if title.is_empty() {
                skipped += 1;
                continue;
            }
            let provider = if media == "book" { "hardcover" } else { "tmdb" };
            let Ok(catalog) = library.catalog(&media, provider, &id.to_string(), &title, Some(&item), true) else {
                skipped += 1;
                continue;
            };
            let already:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM request WHERE owner_id=? AND catalog_id=? AND variant='standard' AND edition='any')",params![row.3,catalog],|r|r.get(0)).unwrap_or(false);
            if already {
                existing += 1;
                continue;
            }
            match library.request(&principal, catalog, "standard", "any", None, None) {
                Ok(_) => added += 1,
                Err(_) => skipped += 1,
            }
        }
        Ok((added, existing, skipped, excluded))
    })();
    let outcome = match result {
        Ok((added, existing, skipped, excluded)) => {
            json!({"ok":true,"added":added,"existing":existing,"skipped":skipped,"excluded":excluded,"message":format!("{added} added, {existing} already requested, {skipped} skipped, {excluded} excluded")})
        }
        Err(message) => json!({"ok":false,"added":0,"existing":0,"skipped":0,"excluded":0,"message":message}),
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64();
    let _ = db.write(|conn| {
        conn.execute(
            "UPDATE import_list SET last_sync=?,last_result=? WHERE id=?",
            params![now, outcome.to_string(), identity],
        )?;
        Ok(())
    });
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
    let (tmdb_key, hardcover_key) = {
        let connections = state.connections.lock().await;
        let tmdb_key = connections
            .current("tmdb")
            .ok()
            .and_then(|v| v.get("api_key").and_then(Value::as_str).map(str::to_string))
            .or_else(|| state.config.raw.get("tmdb_key").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        let hardcover_key = connections
            .current("hardcover")
            .ok()
            .and_then(|v| v.get("api_key").and_then(Value::as_str).map(str::to_string))
            .or_else(|| state.config.raw.get("hardcover_key").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_default();
        (tmdb_key, hardcover_key)
    };
    let tmdb_base = state
        .config
        .raw
        .get("tmdb_base")
        .and_then(Value::as_str)
        .unwrap_or("https://api.themoviedb.org/3")
        .to_string();
    let trakt_base = state
        .config
        .raw
        .get("trakt_base")
        .and_then(Value::as_str)
        .unwrap_or("https://api.trakt.tv")
        .to_string();
    let imdb_base = state
        .config
        .raw
        .get("imdb_base")
        .and_then(Value::as_str)
        .unwrap_or("https://www.imdb.com")
        .to_string();
    let hardcover_base = state
        .config
        .raw
        .get("hardcover_base")
        .and_then(Value::as_str)
        .unwrap_or("https://api.hardcover.app/v1/graphql")
        .to_string();
    blocking(move || {
        match db.write(|conn| {
            initialize_lists(conn)?;
            let enabled = conn.query_row("SELECT enabled FROM import_list WHERE id=?", [identity], |row| row.get::<_, bool>(0)).optional()?.unwrap_or(false);
            if !enabled { return Err(soh_core::Error::Invalid("Choose an enabled import list.".into())); }
            let result = json!({"ok":true,"queued":true,"message":"List sync queued. Refresh the list to see its result."});
            conn.execute("UPDATE import_list SET last_result=? WHERE id=?", params![result.to_string(), identity])?;
            Ok(result)
        }) {
            Ok(result) => {
                let worker = db.clone();
                std::thread::spawn(move || run_list_sync(&worker, identity, tmdb_key, tmdb_base, trakt_base, imdb_base, hardcover_key, hardcover_base));
                (StatusCode::ACCEPTED, Json(result)).into_response()
            },
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    }).await
}

pub(crate) struct WebPushHttp;
impl soh_core::webpush::PushTransport for WebPushHttp {
    fn send(
        &self,
        subscription: &soh_core::webpush::PushSubscription,
        vapid_private_key: &str,
        payload: &Value,
    ) -> Result<u16, String> {
        let client_bytes = URL_SAFE_NO_PAD
            .decode(&subscription.keys.p256dh)
            .map_err(|_| "invalid browser public key")?;
        let client =
            PublicKey::from_sec1_bytes(&client_bytes).map_err(|_| "invalid browser public key")?;
        let auth = URL_SAFE_NO_PAD
            .decode(&subscription.keys.auth)
            .map_err(|_| "invalid browser auth secret")?;
        let vapid_bytes = URL_SAFE_NO_PAD
            .decode(vapid_private_key)
            .map_err(|_| "invalid VAPID key")?;
        let vapid = SecretKey::from_slice(&vapid_bytes).map_err(|_| "invalid VAPID key")?;
        let ephemeral = SecretKey::random(&mut OsRng);
        let ephemeral_public = ephemeral.public_key().to_sec1_bytes();
        let shared = diffie_hellman(ephemeral.to_nonzero_scalar(), client.as_affine());
        let mut info = b"WebPush: info\0".to_vec();
        info.extend_from_slice(&client_bytes);
        info.extend_from_slice(ephemeral_public.as_ref());
        let mut ikm = [0u8; 32];
        Hkdf::<Sha256>::new(Some(&auth), shared.raw_secret_bytes().as_ref())
            .expand(&info, &mut ikm)
            .map_err(|_| "Web Push key derivation failed")?;
        let mut salt = [0u8; 16];
        OsRng.fill_bytes(&mut salt);
        let hkdf = Hkdf::<Sha256>::new(Some(&salt), &ikm);
        let mut cek = [0u8; 16];
        let mut nonce = [0u8; 12];
        hkdf.expand(b"Content-Encoding: aes128gcm\0", &mut cek)
            .map_err(|_| "Web Push key derivation failed")?;
        hkdf.expand(b"Content-Encoding: nonce\0", &mut nonce)
            .map_err(|_| "Web Push key derivation failed")?;
        let mut plaintext = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        plaintext.push(2);
        let ciphertext = Aes128Gcm::new_from_slice(&cek)
            .map_err(|_| "Web Push cipher setup failed")?
            .encrypt((&nonce).into(), plaintext.as_ref())
            .map_err(|_| "Web Push encryption failed")?;
        let mut body = Vec::with_capacity(86 + ciphertext.len());
        body.extend_from_slice(&salt);
        body.extend_from_slice(&4096u32.to_be_bytes());
        body.push(65);
        body.extend_from_slice(ephemeral_public.as_ref());
        body.extend_from_slice(&ciphertext);

        let endpoint = url::Url::parse(&subscription.endpoint).map_err(|e| e.to_string())?;
        let audience = format!(
            "{}://{}",
            endpoint.scheme(),
            endpoint.host_str().ok_or("missing push host")?
        );
        let expiry = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            + 12 * 3600;
        let header = URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = URL_SAFE_NO_PAD.encode(
            serde_json::to_vec(
                &json!({"aud":audience,"exp":expiry,"sub":"https://localhost.invalid"}),
            )
            .map_err(|e| e.to_string())?,
        );
        let input = format!("{header}.{claims}");
        let signing = SigningKey::from(vapid);
        let signature: p256::ecdsa::Signature = signing.sign(input.as_bytes());
        let token = format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()));
        let public =
            URL_SAFE_NO_PAD.encode(signing.verifying_key().to_encoded_point(false).as_bytes());
        let agent = soh_core::outbound::agent(0, None)
            .map_err(|error| error.to_string())?;
        let response = agent
            .post(&subscription.endpoint)
            .set("TTL", "300")
            .set("Content-Encoding", "aes128gcm")
            .set("Content-Type", "application/octet-stream")
            .set("Authorization", &format!("vapid t={token}, k={public}"))
            .send_bytes(&body);
        match response {
            Ok(response) => Ok(response.status()),
            Err(ureq::Error::Status(code, _)) => Ok(code),
            Err(ureq::Error::Transport(error)) => Err(if error.kind() == ureq::ErrorKind::Io {
                "Push endpoint timed out or was unreachable.".into()
            } else {
                format!("Push endpoint was unreachable: {error}")
            }),
        }
    }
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
    let db = state.db.clone();
    blocking(move || {
        let push = match BrowserPush::load(&dir, &secret) { Ok(push) => push, Err(error) => return json_error(status(error.status()), &error.to_string()) };
        let owned = BrowserPush::load(&dir, &secret).and_then(|mut p| p.describe(user.id)).ok().and_then(|v| v["subscriptions"].as_array().cloned()).is_some_and(|rows| rows.iter().any(|row| row["id"] == identity));
        if !owned { return json_error(StatusCode::BAD_REQUEST, "Choose your own browser subscription."); }
        let rate = db.write(|conn| {
            soh_core::notifications::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
            let previous: Option<f64> = conn.query_row("SELECT last_test FROM notification_test_rate WHERE owner_id=?", [user.id], |row| row.get(0)).optional()?;
            if previous.is_some_and(|last| last > now - 60.0) { return Err(soh_core::Error::Invalid("Wait one minute between test messages.".into())); }
            conn.execute("INSERT INTO notification_test_rate VALUES(?,?) ON CONFLICT(owner_id) DO UPDATE SET last_test=excluded.last_test", params![user.id, now])?;
            Ok(())
        });
        if let Err(soh_core::Error::Invalid(message)) = rate { return json_error(StatusCode::BAD_REQUEST, &message); }
        if rate.is_err() { return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC); }
        match push.deliver(&identity, &WebPushHttp) {
            Ok(()) => Json(json!({"ok":true,"message":"Browser test notification sent."})).into_response(),
            Err(error) => json_error(status(error.status()), &error.to_string()),
        }
    })
    .await
}

struct NotificationHttp;
impl soh_core::notification_settings::Transport for NotificationHttp {
    fn send(
        &self,
        request: &soh_core::notification_settings::DeliveryRequest,
    ) -> Result<u16, String> {
        let agent = soh_core::outbound::agent(0, None)?;
        let mut call = agent.post(&request.url);
        for (key, value) in &request.headers {
            call = call.set(key, value);
        }
        let result = if let Some(json) = &request.json {
            call.send_json(json.clone())
        } else if let Some(form) = &request.form {
            let pairs = form
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<_>>();
            call.send_form(&pairs)
        } else {
            call.call()
        };
        match result {
            Ok(response) => Ok(response.status()),
            Err(ureq::Error::Status(code, _)) => Ok(code),
            Err(error) => Err(error.to_string()),
        }
    }
}

pub(crate) fn smtp_send(smtp: &Value, address: &str, subject: &str, text: &str) -> Result<(), String> {
    let host = smtp
        .get("host")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or("Email server is not configured.")?;
    let port = smtp
        .get("port")
        .and_then(Value::as_u64)
        .ok_or("Email server is not configured.")? as u16;
    let from = smtp
        .get("from_address")
        .and_then(Value::as_str)
        .ok_or("Email server is not configured.")?;
    let email = Message::builder()
        .from(
            from.parse()
                .map_err(|_| "The configured From address is invalid.")?,
        )
        .to(address
            .parse()
            .map_err(|_| "The email address is invalid.")?)
        .subject(subject)
        .body(text.to_string())
        .map_err(|e| e.to_string())?;
    let parameters = TlsParameters::new(host.to_string()).map_err(|e| e.to_string())?;
    let tls = if smtp.get("mode").and_then(Value::as_str) == Some("tls") {
        Tls::Wrapper(parameters)
    } else {
        Tls::Required(parameters)
    };
    let mut builder = SmtpTransport::builder_dangerous(host)
        .port(port)
        .tls(tls)
        .timeout(Some(Duration::from_secs(8)));
    if let Some(username) = smtp
        .get("username")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        builder = builder.credentials(Credentials::new(
            username.to_string(),
            smtp.get("password")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        ));
    }
    builder
        .build()
        .send(&email)
        .map_err(|e| format!("Email delivery failed: {e}"))?;
    Ok(())
}

fn email_proof(secret: &str, owner: i64, address: &str, code: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).expect("HMAC key");
    mac.update(format!("{owner}\0{address}\0{code}").as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|v| format!("{v:02x}"))
        .collect()
}

async fn channel_action(
    state: Arc<AppState>,
    ctx: SessionCtx,
    identity: String,
    action: String,
    admin: bool,
    body: Value,
) -> Response {
    let user = match if admin {
        administrator(&state, &ctx).await
    } else {
        principal(&state, &ctx).await
    } {
        Ok(user) => user,
        Err(response) => return response,
    };
    if !matches!(action.as_str(), "test" | "email-code" | "email-verify") {
        return json_error(StatusCode::BAD_REQUEST, "Unknown notification action.");
    }
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    let db = state.db.clone();
    let public_url = state.config.public_url.clone();
    blocking(move || {
        let owner = if admin { 0 } else { user.id };
        let mut settings = match NotificationSettings::load(&dir, &secret) { Ok(v) => v, Err(e) => return json_error(status(e.status()), &e.to_string()) };
        let channel = match settings.channel(&identity, owner) { Ok(v) => v, Err(e) => return json_error(status(e.status()), &e.to_string()) };
        if action == "test" {
            if channel["kind"] == "email" {
                let smtp = settings.smtp();
                if smtp.get("host").and_then(Value::as_str).unwrap_or("").is_empty() { return json_error(StatusCode::SERVICE_UNAVAILABLE, "The email server is not configured."); }
                return match smtp_send(&smtp, channel["address"].as_str().unwrap_or(""), "Stories on Hand · Notifications connected", "Your Stories on Hand test message.") { Ok(()) => Json(json!({"message":"Test message sent."})).into_response(), Err(_) => json_error(StatusCode::BAD_GATEWAY, "Delivery failed. Check this channel and its connection settings.") };
            }
            return match settings.test_delivery(&identity, &public_url, &NotificationHttp) { Ok(_) => Json(json!({"message":"Test message sent."})).into_response(), Err(e) => json_error(status(e.status()), "Delivery failed. Check this channel and its connection settings.") };
        }
        if channel["kind"] != "email" { return json_error(StatusCode::FORBIDDEN, "Choose your own email channel."); }
        let address = channel["address"].as_str().unwrap_or("").to_string();
        if action == "email-code" {
            let smtp = settings.smtp();
            if smtp.get("host").and_then(Value::as_str).unwrap_or("").is_empty() { return json_error(StatusCode::SERVICE_UNAVAILABLE, "The email server is not configured."); }
            let mut random = [0u8; 4]; OsRng.fill_bytes(&mut random); let code = format!("{:06}", u32::from_be_bytes(random) % 1_000_000);
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
            let proof = email_proof(&secret, user.id, &address, &code);
            let saved = db.write(|conn| { soh_core::notifications::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?; let old: Option<f64> = conn.query_row("SELECT created FROM notification_email_challenge WHERE owner_id=?", [user.id], |r|r.get(0)).optional()?; if old.is_some_and(|v| now-v<60.0) { return Err(soh_core::Error::Invalid("Wait one minute before requesting another email code.".into())); } conn.execute("INSERT INTO notification_email_challenge(owner_id,address,proof,expires,created,attempts) VALUES(?,?,?,?,?,0) ON CONFLICT(owner_id) DO UPDATE SET address=excluded.address,proof=excluded.proof,expires=excluded.expires,created=excluded.created,attempts=0",params![user.id,address,proof,now+600.0,now])?; Ok(()) });
            if let Err(soh_core::Error::Invalid(message)) = saved { return json_error(StatusCode::BAD_REQUEST, &message); }
            if saved.is_err() { return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC); }
            return match smtp_send(&smtp, &address, "Verify Stories on Hand notifications", &format!("Your verification code is {code}. It expires in ten minutes. Only enter it in your signed-in Stories on Hand settings.")) { Ok(()) => Json(json!({"message":"Verification email sent. Enter its six-digit code."})).into_response(), Err(_) => json_error(StatusCode::BAD_GATEWAY, "Email could not be delivered. Check the configured email server.") };
        }
        let code = body.get("code").and_then(Value::as_str).unwrap_or("");
        if code.len()!=6 || !code.bytes().all(|v|v.is_ascii_digit()) { return json_error(StatusCode::BAD_REQUEST, "Enter the six-digit email code."); }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64();
        let verified = db.write(|conn| { soh_core::notifications::initialize(conn).map_err(|e| soh_core::Error::Invalid(e.to_string()))?; let row: Option<(String,String,f64,i64)> = conn.query_row("SELECT address,proof,expires,attempts FROM notification_email_challenge WHERE owner_id=?",[user.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional()?; let Some((saved_address,proof,expires,attempts))=row else{return Err(soh_core::Error::Invalid("Request a new verification email.".into()))}; if expires<now || attempts>=5 || saved_address!=address {return Err(soh_core::Error::Invalid("Request a new verification email.".into()))} conn.execute("UPDATE notification_email_challenge SET attempts=attempts+1 WHERE owner_id=?",[user.id])?; if proof!=email_proof(&secret,user.id,&address,code){return Err(soh_core::Error::Invalid("The verification code did not match.".into()))} conn.execute("DELETE FROM notification_email_challenge WHERE owner_id=?",[user.id])?; Ok(()) });
        if let Err(soh_core::Error::Invalid(message))=verified{return json_error(StatusCode::BAD_REQUEST,&message)} if verified.is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
        match settings.verify_email_channel(&identity, owner, &address) { Ok(()) => Json(json!({"message":"Email address verified. You can now enable this channel."})).into_response(), Err(e) => json_error(status(e.status()),&e.to_string()) }
    }).await
}

pub async fn admin_channel_action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    channel_action(state, ctx, identity, action, true, parse_body(&body)).await
}
pub async fn user_channel_action(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, action)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    channel_action(state, ctx, identity, action, false, parse_body(&body)).await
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

struct TranslationHttp;

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys = map.keys().collect::<Vec<_>>();
            keys.sort();
            format!("{{{}}}", keys.into_iter().map(|key| format!("{}:{}", serde_json::to_string(key).unwrap(), canonical_json(&map[key]))).collect::<Vec<_>>().join(","))
        }
        Value::Array(values) => format!("[{}]", values.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        other => serde_json::to_string(other).unwrap(),
    }
}

fn translator_proof(secret: &str, principal: i64, settings: &Value) -> String {
    let payload = json!(["subtitle-provider-v1", "translation", principal, settings]);
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes()).expect("HMAC accepts any key");
    mac.update(canonical_json(&payload).as_bytes());
    mac.finalize().into_bytes().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn language_code(value: &str) -> bool {
    let parts = value.split('-').collect::<Vec<_>>();
    (parts[0].len() == 2 || parts[0].len() == 3)
        && parts[0].bytes().all(|c| c.is_ascii_lowercase())
        && parts.iter().skip(1).all(|part| (2..=8).contains(&part.len()) && part.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

fn static_translation_languages() -> Vec<Value> {
    [
        ("ar", "Arabic"),
        ("cs", "Czech"),
        ("da", "Danish"),
        ("de", "German"),
        ("el", "Greek"),
        ("en", "English"),
        ("es", "Spanish"),
        ("fi", "Finnish"),
        ("fr", "French"),
        ("he", "Hebrew"),
        ("hi", "Hindi"),
        ("id", "Indonesian"),
        ("it", "Italian"),
        ("ja", "Japanese"),
        ("ko", "Korean"),
        ("nl", "Dutch"),
        ("no", "Norwegian"),
        ("pl", "Polish"),
        ("pt", "Portuguese"),
        ("ru", "Russian"),
        ("sv", "Swedish"),
        ("th", "Thai"),
        ("tr", "Turkish"),
        ("uk", "Ukrainian"),
        ("vi", "Vietnamese"),
        ("zh", "Chinese"),
    ]
    .into_iter()
    .map(|(code, name)| json!({"code": code, "name": name, "targets": null}))
    .collect()
}

async fn translation_settings(state: &AppState, provider: &str) -> Option<Value> {
    let raw = state.connections.lock().await.raw_config();
    raw.pointer(&format!("/services/{provider}"))
        .cloned()
        .filter(|value| {
            value
                .get("url")
                .and_then(Value::as_str)
                .is_some_and(|url| !url.is_empty())
        })
}

/// `POST /api/admin/subtitles/translation/provider/{provider}` with
/// `{url, api_key?, model?, clear?}`. Saves LibreTranslate or an
/// OpenAI-compatible translation provider after verifying it.
pub async fn save_translation_provider(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(provider): Path<String>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let mut settings = state.connections.lock().await;
    let cloned = settings.clone_for_blocking();
    let key = provider.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut working = cloned;
        working.save_translation_provider(&key, &payload)?;
        Ok::<_, soh_core::error::Error>(working)
    })
    .await;
    match result {
        Ok(Ok(updated)) => {
            *settings = updated;
            Json(json!({"ok": true, "message": "Translation provider saved and verified."}))
                .into_response()
        }
        Ok(Err(soh_core::error::Error::Invalid(message))) => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        Ok(Err(soh_core::error::Error::Forbidden(_))) => {
            json_error(StatusCode::FORBIDDEN, "You do not have permission for this action.")
        }
        Ok(Err(soh_core::error::Error::Service(message))) => {
            json_error(StatusCode::UNPROCESSABLE_ENTITY, &message)
        }
        Ok(Err(_)) | Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub async fn translation_languages(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(value) => value,
        Err(response) => return response,
    };
    let requested = query.get("provider").map(String::as_str).unwrap_or("");
    if matches!(requested, "openai" | "gemini" | "google") {
        let Some(settings) = translation_settings(&state, requested).await else {
            return Json(json!({"configured":false,"connection":Value::Null,"languages":[]})).into_response();
        };
        let secret = state.config.session_secret.clone();
        return Json(json!({
            "configured": true,
            "provider": requested,
            "connection": translator_proof(&secret, actor.id, &settings),
            "languages": static_translation_languages()
        }))
        .into_response();
    }
    let Some(settings) = translation_settings(&state, "libretranslate").await else {
        if requested.is_empty() {
            for provider in ["openai", "gemini", "google"] {
                if let Some(settings) = translation_settings(&state, provider).await {
                    let secret = state.config.session_secret.clone();
                    return Json(json!({
                        "configured": true,
                        "provider": provider,
                        "connection": translator_proof(&secret, actor.id, &settings),
                        "languages": static_translation_languages()
                    }))
                    .into_response();
                }
            }
        }
        return Json(json!({"configured":false,"connection":Value::Null,"languages":[]})).into_response();
    };
    let base = settings.get("url").and_then(Value::as_str).unwrap().trim_end_matches('/').to_string();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        let agent = match soh_core::outbound::agent(0, Some(Duration::from_secs(22))) {
            Ok(agent) => agent,
            Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "The translator could not be reached before the timeout."),
        };
        let response = match agent.get(&format!("{base}/languages")).set("Accept", "application/json").call() {
            Ok(value) => value,
            Err(ureq::Error::Status(code, _)) => return json_error(StatusCode::BAD_GATEWAY, &format!("The translator returned HTTP {code}.")),
            Err(_) => return json_error(StatusCode::SERVICE_UNAVAILABLE, "The translator could not be reached before the timeout."),
        };
        let mut bytes = Vec::new();
        if response.into_reader().take(150001).read_to_end(&mut bytes).is_err() || bytes.len() > 150000 {
            return json_error(StatusCode::BAD_GATEWAY, "The translator language list is invalid.");
        }
        let rows: Vec<Value> = match serde_json::from_slice::<Vec<Value>>(&bytes) {
            Ok(value) if (1..=250).contains(&value.len()) => value,
            _ => return json_error(StatusCode::BAD_GATEWAY, "The translator language list is invalid."),
        };
        let mut languages = Vec::new();
        for row in rows {
            let (Some(code), Some(name)) = (row.get("code").and_then(Value::as_str), row.get("name").and_then(Value::as_str)) else { continue };
            if !language_code(code) || name.is_empty() || name.len() > 80 || name.chars().any(char::is_control) { continue; }
            let targets = row.get("targets").and_then(Value::as_array).filter(|v| v.len() <= 250).map(|values| values.iter().filter_map(Value::as_str).filter(|v| language_code(v)).collect::<Vec<_>>());
            languages.push(json!({"code":code,"name":name,"targets":targets}));
        }
        if languages.is_empty() { return json_error(StatusCode::BAD_GATEWAY, "No supported translation languages were returned."); }
        Json(json!({"configured":true,"provider":"libretranslate","connection":translator_proof(&secret,actor.id,&settings),"languages":languages})).into_response()
    }).await
}

impl soh_core::audio_subtitle_web::TranslationTransport for TranslationHttp {
    fn send(
        &self,
        request: &soh_core::audio_subtitle_web::TranslationRequest,
    ) -> Result<Value, soh_core::audio_subtitle_web::AudioSubtitleError> {
        let agent = soh_core::outbound::agent(0, Some(Duration::from_secs(22)))
            .map_err(soh_core::audio_subtitle_web::AudioSubtitleError::Unavailable)?;
        let mut call = agent.post(&request.url);
        for (key, value) in &request.headers {
            call = call.set(key, value);
        }
        let response = call
            .send_json(request.payload.clone())
            .map_err(|error| match error {
                ureq::Error::Status(code, _) => {
                    soh_core::audio_subtitle_web::AudioSubtitleError::Unavailable(format!(
                        "The translator returned HTTP {code}."
                    ))
                }
                ureq::Error::Transport(transport) => {
                    soh_core::audio_subtitle_web::AudioSubtitleError::Unavailable(
                        if transport.kind() == ureq::ErrorKind::Io {
                            "The translator could not be reached before the timeout.".into()
                        } else {
                            "The translator could not be reached.".into()
                        },
                    )
                }
            })?;
        response.into_json::<Value>().map_err(|_| {
            soh_core::audio_subtitle_web::AudioSubtitleError::Unprocessable(
                "The configured translator did not return valid JSON.".into(),
            )
        })
    }
}

pub async fn translate_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let requested = body
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let provider = if !requested.is_empty() {
        if !matches!(requested, "libretranslate" | "openai" | "gemini" | "google") {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose LibreTranslate, an OpenAI-compatible translator, Gemini or Google Translate.",
            );
        }
        requested.to_string()
    } else if translation_settings(&state, "libretranslate").await.is_some() {
        "libretranslate".to_string()
    } else if translation_settings(&state, "openai").await.is_some() {
        "openai".to_string()
    } else if translation_settings(&state, "gemini").await.is_some() {
        "gemini".to_string()
    } else if translation_settings(&state, "google").await.is_some() {
        "google".to_string()
    } else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Subtitle translation transport is not configured.",
        );
    };
    let Some(settings) = translation_settings(&state, &provider).await else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Subtitle translation transport is not configured.",
        );
    };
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
    let url = settings
        .get("url")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let key = settings
        .get("api_key")
        .and_then(Value::as_str)
        .map(str::to_string);
    let model = settings
        .get("model")
        .and_then(Value::as_str)
        .map(str::to_string);
    let expected = batch.cues.len();
    blocking(move || {
        let shaped = match provider.as_str() {
            "openai" => soh_core::audio_subtitle_web::shape_openai_translation_request(
                &url,
                key.as_deref(),
                model.as_deref(),
                &batch,
            ),
            "gemini" => soh_core::audio_subtitle_web::shape_gemini_translation_request(
                &url,
                key.as_deref(),
                model.as_deref(),
                &batch,
            ),
            "google" => soh_core::audio_subtitle_web::shape_google_translation_request(
                &url,
                key.as_deref(),
                &batch,
            ),
            _ => soh_core::audio_subtitle_web::shape_translation_request(
                &url,
                key.as_deref(),
                &batch,
            ),
        };
        let request = match shaped {
            Ok(request) => request,
            Err(error) => return json_error(status(error.status()), &error.to_string()),
        };
        match soh_core::audio_subtitle_web::translate_with(&TranslationHttp, request, expected) {
            Ok(cues) => Json(json!({"cues":cues})).into_response(),
            Err(error) => json_error(status(error.status()), &error.to_string()),
        }
    })
    .await
}
