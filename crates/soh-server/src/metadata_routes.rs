//! Metadata change-feed status and Calibre write-back routes.

use base64::Engine as _;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::config::Config;
use soh_core::provider_integrations::{HttpCalibreWriteTransport, push_calibre_metadata};

use crate::admin_routes::{administrator, json_error, parse_body};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn approved_roots(config: &Config) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |value: Option<&str>| {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            let path = PathBuf::from(value);
            if !roots.contains(&path) {
                roots.push(path);
            }
        }
    };
    let engine = config.raw.get("engine");
    for key in ["library_root", "existing_root", "test_library", "library_write_roots"] {
        match engine.and_then(|engine| engine.get(key)) {
            Some(Value::String(value)) => push(Some(value)),
            Some(Value::Array(values)) => {
                for value in values.iter().filter_map(Value::as_str) {
                    push(Some(value));
                }
            }
            _ => {}
        }
    }
    for value in config
        .raw
        .pointer("/library_inventory/reading_roots")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        push(Some(value));
    }
    roots
        .into_iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .collect()
}

fn resolve_approved(config: &Config, raw: &str) -> Result<PathBuf, Response> {
    let raw = raw.trim();
    if raw.is_empty() || raw.contains('\0') {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a file inside an approved library folder.",
        ));
    }
    let path = FsPath::new(raw);
    if !path.is_absolute() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a file inside an approved library folder.",
        ));
    }
    let canonical = std::fs::canonicalize(path).map_err(|_| {
        json_error(
            StatusCode::NOT_FOUND,
            "The selected file is not available in an approved library folder.",
        )
    })?;
    if !canonical.is_file() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The selected path is not a file.",
        ));
    }
    if !approved_roots(config)
        .iter()
        .any(|root| canonical.starts_with(root))
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a file inside an approved library folder.",
        ));
    }
    Ok(canonical)
}

fn stored_item(conn: &rusqlite::Connection, catalog_id: i64) -> Result<Value, Response> {
    let row: Option<(String, String, String)> = conn
        .query_row(
            "SELECT kind,title,metadata FROM catalog WHERE id=?",
            [catalog_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .ok()
        .flatten();
    let Some((kind, title, raw)) = row else {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            "Choose a stored catalog item.",
        ));
    };
    let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    if let Some(object) = item.as_object_mut() {
        object.insert("kind".into(), json!(kind));
        object.insert("title".into(), json!(title));
    }
    Ok(item)
}

fn decode_image(body: &Value, field: &str) -> Result<Option<Vec<u8>>, Response> {
    let Some(raw) = body.get(field) else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let Some(raw) = raw.as_str() else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The supplied artwork is not valid base64.",
        ));
    };
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let encoded = raw
        .split_once("base64,")
        .map(|(_, value)| value)
        .unwrap_or(raw);
    if encoded.len() > 14_000_000 {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The supplied artwork is too large.",
        ));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| {
            json_error(
                StatusCode::BAD_REQUEST,
                "The supplied artwork is not valid base64.",
            )
        })?;
    if bytes.is_empty() {
        return Ok(None);
    }
    if bytes.len() > 10 * 1024 * 1024 {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The supplied artwork is too large.",
        ));
    }
    Ok(Some(bytes))
}

/// `POST /api/admin/ebooks/metadata` with
/// `{catalogId, path, coverBase64?, writeSidecar?}`. Backs up the EPUB before
/// rewriting its package metadata and optionally embeds a cover and writes an
/// external OPF sidecar.
pub async fn ebook_metadata_write(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let catalog_id = body.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
    let path = body
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if catalog_id < 1 || path.trim().is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a stored book and an EPUB path.",
        );
    }
    let cover = match decode_image(&body, "coverBase64") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let write_sidecar = body
        .get("writeSidecar")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let config = (*state.config).clone();
    let approved = match resolve_approved(&config, &path) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let Ok(conn) = db.read() else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let item = match stored_item(&conn, catalog_id) {
            Ok(item) => item,
            Err(response) => return response,
        };
        match soh_core::ebook_metadata::write_epub_metadata(
            &approved,
            &item,
            cover.as_deref(),
            write_sidecar,
        ) {
            Ok(result) => (StatusCode::OK, Json(result)).into_response(),
            Err(message) if message.contains("Refusing to overwrite") => {
                json_error(StatusCode::CONFLICT, &message)
            }
            Err(message) if message.contains("could not be read")
                || message.contains("missing")
                || message.contains("no central") =>
            {
                json_error(StatusCode::BAD_REQUEST, &message)
            }
            Err(message) => json_error(StatusCode::BAD_REQUEST, &message),
        }
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/media/sidecars` with
/// `{catalogId, path, posterBase64?, fanartBase64?, kinds?}`. Writes `.nfo`,
/// `.plexmatch` and artwork sidecars next to the media file.
pub async fn media_sidecars_write(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let catalog_id = body.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
    let path = body
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if catalog_id < 1 || path.trim().is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a stored catalog item and a media path.",
        );
    }
    let poster = match decode_image(&body, "posterBase64") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let fanart = match decode_image(&body, "fanartBase64") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let kinds: Vec<String> = match body.get("kinds") {
        Some(Value::Array(values)) => {
            let mut kinds = Vec::new();
            for value in values {
                let Some(name) = value.as_str() else {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "Choose nfo, plexmatch or artwork sidecars.",
                    );
                };
                if !["nfo", "plexmatch", "artwork"].contains(&name) || kinds.iter().any(|k| k == name) {
                    return json_error(
                        StatusCode::BAD_REQUEST,
                        "Choose nfo, plexmatch or artwork sidecars.",
                    );
                }
                kinds.push(name.to_string());
            }
            kinds
        }
        Some(Value::Null) | None => Vec::new(),
        _ => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose nfo, plexmatch or artwork sidecars.",
            );
        }
    };
    let config = (*state.config).clone();
    let approved = match resolve_approved(&config, &path) {
        Ok(path) => path,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let Ok(conn) = db.read() else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let item = match stored_item(&conn, catalog_id) {
            Ok(item) => item,
            Err(response) => return response,
        };
        match soh_core::sidecars::write_media_sidecars(
            &approved,
            &item,
            poster.as_deref(),
            fanart.as_deref(),
            &kinds,
        ) {
            Ok(result) => (StatusCode::OK, Json(result)).into_response(),
            Err(message) if message.contains("Refusing to overwrite") => {
                json_error(StatusCode::CONFLICT, &message)
            }
            Err(message) => json_error(StatusCode::BAD_REQUEST, &message),
        }
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `GET /api/admin/import-metadata`: automatic import-time metadata settings.
pub async fn import_metadata_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let Ok(conn) = db.read() else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        Json(json!({
            "settings": soh_core::import_metadata::described(&conn),
            "defaults": soh_core::import_metadata::defaults(),
            "players": soh_core::import_metadata::PLAYERS,
            "sidecarKinds": soh_core::import_metadata::SIDECAR_KINDS,
            "linkModes": soh_core::import_metadata::LINK_MODES
        }))
        .into_response()
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/import-metadata` with the automatic metadata settings.
pub async fn save_import_metadata_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let candidate = body.get("settings").unwrap_or(&body).clone();
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Result<Value, String> {
        let old = {
            let conn = db.read().map_err(|_| "storage".to_string())?;
            soh_core::import_metadata::load(&conn)
        };
        let settings = soh_core::import_metadata::prepare_save(&old, &candidate)?;
        db.write(|conn| {
            conn.execute(
                "INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                rusqlite::params![soh_core::import_metadata::SETTING_KEY, settings.to_string()],
            )?;
            Ok(())
        })
        .map_err(|_| "storage".to_string())?;
        Ok(settings)
    })
    .await
    {
        Ok(Ok(settings)) => Json(json!({
            "settings": described_from_saved(&settings),
            "message": "Automatic import metadata settings saved. Existing files are not changed."
        }))
        .into_response(),
        Ok(Err(message)) if message != "storage" => {
            json_error(StatusCode::BAD_REQUEST, &message)
        }
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

fn described_from_saved(settings: &Value) -> Value {
    let mut value = settings.clone();
    let configured = value
        .get("calibreToken")
        .and_then(Value::as_str)
        .is_some_and(|token| !token.is_empty());
    if let Some(object) = value.as_object_mut() {
        object.insert("calibreTokenConfigured".into(), json!(configured));
        object.insert("calibreToken".into(), json!(""));
    }
    value
}

/// `GET /api/admin/metadata-refresh`: recent upstream metadata changes.
pub async fn refresh_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let Ok(conn) = db.read() else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let Ok(changes) = soh_core::metadata_refresh::recent_changes(&conn, 50) else {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        };
        let status: Option<String> = conn
            .query_row(
                "SELECT value FROM engine_setting WHERE key='metadata-refresh-status'",
                [],
                |row| row.get(0),
            )
            .optional()
            .ok()
            .flatten();
        Json(json!({
            "changes": changes,
            "status": status
                .and_then(|text| serde_json::from_str::<Value>(&text).ok())
                .unwrap_or(Value::Null)
        }))
        .into_response()
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

/// `POST /api/admin/calibre/write-back` with
/// `{catalogId, calibreId, serverUrl, token}`.
pub async fn calibre_write_back(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let catalog_id = body.get("catalogId").and_then(Value::as_i64).unwrap_or(0);
    let calibre_id = body.get("calibreId").and_then(Value::as_i64).unwrap_or(0);
    let server_url = body
        .get("serverUrl")
        .or_else(|| body.get("url"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let token = body
        .get("token")
        .or_else(|| body.get("apiKey"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if catalog_id < 1 || calibre_id < 1 || server_url.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a reading item, a positive Calibre book id and the Calibre server URL.",
        );
    }
    let cover = match decode_image(&body, "coverBase64") {
        Ok(value) => value,
        Err(response) => return response,
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || -> Response {
        let item = {
            let Ok(conn) = db.read() else {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
            };
            let row: Option<(String, String, String)> = conn
                .query_row(
                    "SELECT kind,title,metadata FROM catalog WHERE id=?",
                    [catalog_id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((kind, title, raw)) = row else {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "Choose a stored reading item to write to Calibre.",
                );
            };
            let mut item: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
            if let Some(object) = item.as_object_mut() {
                object.insert("kind".into(), json!(kind));
                object.insert("title".into(), json!(title));
            }
            item
        };
        match push_calibre_metadata(
            &HttpCalibreWriteTransport,
            &server_url,
            &token,
            calibre_id,
            &item,
        ) {
            Ok(result) => {
                let mut response = result;
                if let Some(bytes) = cover.as_deref() {
                    match soh_core::provider_integrations::push_calibre_cover(
                        &HttpCalibreWriteTransport,
                        &server_url,
                        &token,
                        calibre_id,
                        bytes,
                    ) {
                        Ok(cover_result) => {
                            response["cover"] = cover_result;
                        }
                        Err(error) => {
                            let status = StatusCode::from_u16(error.status())
                                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                            return json_error(status, error.message());
                        }
                    }
                }
                (StatusCode::OK, Json(response)).into_response()
            }
            Err(error) => {
                let status = StatusCode::from_u16(error.status())
                    .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
                json_error(status, error.message())
            }
        }
    })
    .await
    {
        Ok(response) => response,
        Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}
