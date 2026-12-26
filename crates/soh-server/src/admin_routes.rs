//! M2 administration routes: preferences, media types, instance settings,
//! user directory, delegated privileges, engine pause/resume, version and
//! redacted diagnostics. Mirrors `storiesonhand_web/{app,administration}.py`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use soh_core::admin;
use soh_core::auth::{self, User};
use soh_core::error::Error;

use crate::app::{AppState, SessionCtx};

const SIGN_IN_REQUIRED: &str = "Please sign in to Stories on Hand.";
const ADMIN_REQUIRED: &str = "Only administrators can do that.";
const GENERIC: &str = "The requested page or operation is unavailable.";

pub(crate) fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"message": message}))).into_response()
}

pub(crate) fn parse_body(bytes: &Bytes) -> Value {
    serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null)
}

fn error_response(error: Error) -> Response {
    match error {
        Error::Invalid(message) => json_error(StatusCode::BAD_REQUEST, &message),
        _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    }
}

pub(crate) async fn principal(state: &Arc<AppState>, ctx: &SessionCtx) -> Result<User, Response> {
    if crate::app::demo_enabled(state) {
        return Ok(User {
            id: 1,
            username: "demo".into(),
            display_name: "Demo Visitor".into(),
            is_admin: false,
            can_request: false,
        });
    }
    let db = state.db.clone();
    let config = state.config.clone();
    let data = ctx.data.clone();
    let result = tokio::task::spawn_blocking(move || {
        auth::load_user_with_config(&db, &data, &config.raw, &config.session_secret)
    })
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    match result {
        Ok(Some(user)) => Ok(user),
        Ok(None) => Err(json_error(StatusCode::UNAUTHORIZED, SIGN_IN_REQUIRED)),
        Err(error) => Err(error_response(error)),
    }
}

pub(crate) async fn administrator(
    state: &Arc<AppState>,
    ctx: &SessionCtx,
) -> Result<User, Response> {
    if crate::app::demo_enabled(state) {
        return Err(json_error(StatusCode::FORBIDDEN, ADMIN_REQUIRED));
    }
    let user = principal(state, ctx).await?;
    let db = state.db.clone();
    let id = user.id;
    let admin = tokio::task::spawn_blocking(move || admin::is_active_admin(&db, id))
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    match admin {
        Ok(true) => Ok(user),
        Ok(false) => Err(json_error(StatusCode::FORBIDDEN, ADMIN_REQUIRED)),
        Err(error) => Err(error_response(error)),
    }
}

async fn blocking<T, F>(work: F) -> Result<T, Response>
where
    T: Send + 'static,
    F: FnOnce() -> soh_core::Result<T> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .map_err(error_response)
}

// --- preferences -----------------------------------------------------------

/// `GET /api/preferences`.
pub async fn get_preferences(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    headers: axum::http::HeaderMap,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    // `LanguagePreferences.detect`: store the browser language while the user
    // is on automatic.
    let header = headers
        .get("accept-language")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let db = state.db.clone();
    let id = user.id;
    let result = blocking(move || {
        if let Some(detected) = browser_language(&header) {
            let (should_update, settings) = {
                let conn = db.read()?;
                let settings = admin::preferences_settings(&conn, id)?;
                let automatic = settings
                    .get("preferredLanguage")
                    .and_then(Value::as_str)
                    .map(|p| p == "auto")
                    .unwrap_or(true);
                let stored = settings
                    .get("detectedLanguage")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                (automatic && stored.as_deref() != Some(detected.as_str()), settings)
            };
            if should_update {
                let mut map = settings.as_object().cloned().unwrap_or_default();
                map.insert("detectedLanguage".into(), Value::String(detected));
                admin::preferences_save(&db, id, &Value::Object(map))?;
            }
        }
        let conn = db.read()?;
        admin::preferences_settings(&conn, id)
    })
    .await;
    match result {
        Ok(settings) => {
            let mut map = settings.as_object().cloned().unwrap_or_default();
            let language = map
                .get("preferredLanguage")
                .and_then(admin::language_code)
                .or_else(|| map.get("detectedLanguage").and_then(admin::language_code))
                .unwrap_or_else(|| "en".to_string());
            map.insert("requestLanguage".into(), Value::String(language));
            map.insert("languages".into(), admin::languages_json());
            Json(Value::Object(map)).into_response()
        }
        Err(response) => response,
    }
}

/// A small Accept-Language parser matching `languages.browser_language`.
fn browser_language(header: &str) -> Option<String> {
    let mut candidates: Vec<(String, f32, usize)> = Vec::new();
    for (index, part) in header.split(',').enumerate() {
        let mut pieces = part.trim().split(';');
        let tag = pieces.next().unwrap_or("").trim();
        if tag.is_empty() || tag == "*" {
            continue;
        }
        let mut quality = 1.0f32;
        for piece in pieces {
            if let Some(value) = piece.trim().strip_prefix('q') {
                if let Some(value) = value.strip_prefix('=') {
                    quality = value.trim().parse::<f32>().unwrap_or(0.0);
                }
            }
        }
        if !(0.0..=1.0).contains(&quality) {
            continue;
        }
        if let Some(code) = admin::language_code(&json!(tag)) {
            candidates.push((code, quality, index));
        }
    }
    candidates.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.2.cmp(&b.2))
    });
    candidates
        .into_iter()
        .find(|(_, quality, _)| *quality > 0.0)
        .map(|(code, _, _)| code)
}

/// `POST /api/preferences`.
pub async fn save_preferences(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let id = user.id;
    match blocking(move || admin::update_preferences(&db, id, &body)).await {
        Ok(_) => Json(json!({"ok": true, "message": "Preferences saved."})).into_response(),
        Err(response) => response,
    }
}

/// `GET /api/media-types`.
pub async fn get_media_types(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = principal(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match blocking(move || {
        let conn = db.read()?;
        auth::visible_media_kinds(&conn)
    })
    .await
    {
        Ok(kinds) => Json(json!({
            "visibleKinds": kinds,
            "kinds": auth::KINDS,
            "mediaTypes": kinds,
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `PUT /api/admin/media-types`.
pub async fn save_media_types(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    match blocking(move || admin::save_media_types(&db, &user, &body)).await {
        Ok(kinds) => Json(json!({"visibleKinds": kinds, "message": "Media types saved."})).into_response(),
        Err(response) => response,
    }
}

// --- instance + version ----------------------------------------------------

fn release_info() -> Value {
    let raw = std::env::var("STORIESONHAND_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string());
    let version = if !raw.is_empty()
        && raw.len() <= 80
        && raw.chars().all(|c| c.is_ascii_alphanumeric() || ".+_-".contains(c))
    {
        raw
    } else {
        env!("CARGO_PKG_VERSION").to_string()
    };
    let valid_revision = |value: &str| {
        (7..=64).contains(&value.len()) && value.chars().all(|c| c.is_ascii_hexdigit())
    };
    let runtime_revision = std::env::var("STORIESONHAND_REVISION").unwrap_or_default();
    let compiled_revision = option_env!("SOH_BUILD_REVISION").unwrap_or("unknown");
    let revision = if valid_revision(&runtime_revision) {
        runtime_revision
    } else if valid_revision(compiled_revision) {
        compiled_revision.to_string()
    } else {
        "unknown".to_string()
    };
    let dirty = option_env!("SOH_BUILD_DIRTY") == Some("1")
        || std::env::var("STORIESONHAND_DIRTY")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
    json!({
        "version": version,
        "revision": revision,
        "dirty": dirty,
        "stage": "beta",
        "source": "/api/source",
        "license": "/license",
    })
}

/// `GET /api/version`.
pub async fn get_version(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = principal(&state, &ctx).await {
        return response;
    }
    Json(release_info()).into_response()
}

/// `GET /api/admin/instance`.
pub async fn get_instance(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let config = state.config.clone();
    match blocking(move || Ok(admin::instance_describe(&config))).await {
        Ok(settings) => Json(json!({"settings": settings, "release": release_info()})).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/instance`.
pub async fn save_instance(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let config = state.config.clone();
    let applied = config.clone();
    match blocking(move || admin::save_instance(&config, &user, &body)).await {
        Ok(settings) => {
            // Re-apply the transport/cache settings so the new timeouts, proxy
            // and cache lifetime govern requests from this point on.
            soh_core::outbound::install_from_instance(&soh_core::auth::instance_document(&applied));
            Json(json!({
                "settings": settings,
                "message": "Instance preferences saved. New catalog requests use these preferences.",
            }))
            .into_response()
        }
        Err(response) => response,
    }
}

/// `GET /api/admin/diagnostics`.
pub async fn get_diagnostics(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match blocking(move || admin::diagnostics(&db)).await {
        Ok(value) => Json(value).into_response(),
        Err(response) => response,
    }
}

/// `GET /api/admin/logs?level=warn&regex=timeout&limit=100` — filtered log viewer.
pub async fn logs(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let filter = soh_core::ops_log::LogFilter {
        level: query.get("level").cloned(),
        regex: query.get("regex").cloned(),
        limit: query
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(100),
    };
    let db = state.db.clone();
    match blocking(move || {
        let conn = db.read()?;
        soh_core::ops_log::query(&conn, &filter).map_err(|error| match error {
            soh_core::ops_log::LogError::Invalid(message) => Error::Invalid(message),
            soh_core::ops_log::LogError::Database(error) => Error::Database(error),
        })
    })
    .await
    {
        Ok(value) => Json(value).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/library/rename/preview` — preview a bulk rename batch.
pub async fn rename_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let items: Vec<soh_core::rename_tools::RenameItem> = match payload.get("items").cloned() {
        Some(value) => match serde_json::from_value(value) {
            Ok(items) => items,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "Check the rename list."),
        },
        None => return json_error(StatusCode::BAD_REQUEST, "Check the rename list."),
    };
    let options: soh_core::rename_tools::RenameOptions = payload
        .get("options")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    match soh_core::rename_tools::preview(&items, &options) {
        Ok(rows) => Json(json!({
            "ok": true,
            "preview": true,
            "items": rows,
            "message": "Preview only. No files were renamed.",
        }))
        .into_response(),
        Err(message) => json_error(StatusCode::BAD_REQUEST, &message),
    }
}

/// `POST /api/admin/library/rename/apply` — apply a bulk rename batch.
pub async fn rename_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let items: Vec<soh_core::rename_tools::RenameItem> = match payload.get("items").cloned() {
        Some(value) => match serde_json::from_value(value) {
            Ok(items) => items,
            Err(_) => return json_error(StatusCode::BAD_REQUEST, "Check the rename list."),
        },
        None => return json_error(StatusCode::BAD_REQUEST, "Check the rename list."),
    };
    let options: soh_core::rename_tools::RenameOptions = payload
        .get("options")
        .cloned()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let db = state.db.clone();
    match blocking(move || {
        // Record a log entry for the completed batch; failures stay inline.
        let rows = soh_core::rename_tools::apply(&items, &options)
            .map_err(Error::Invalid)?;
        let _ = db.write(|conn| {
            soh_core::rename_tools::record_renames(conn, &rows).map_err(Error::Invalid)?;
            let _ = soh_core::notifications::automation_event(
                conn,
                "rename",
                "Library files renamed",
                &format!("Bulk rename completed for {} file(s).", rows.len()),
                None,
                &format!("rename:{}", crate::app::now_unix()),
            );
            Ok(())
        });
        if let Ok(conn) = db.read() {
            let _ = soh_core::ops_log::write(
                &conn,
                "info",
                "library",
                &format!("Bulk rename completed for {} file(s).", rows.len()),
                json!({}),
                crate::app::now_unix() as f64,
            );
        }
        Ok(rows)
    })
    .await
    {
        Ok(rows) => Json(json!({
            "ok": true,
            "items": rows,
            "message": "Bulk rename finished.",
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `GET /api/admin/library/placement/repair` — preview a repair plan for files
/// placed wrongly by older imports (`.soh-4k`-style duplicate versions, extras
/// at an item or library root). Never modifies the filesystem.
pub async fn placement_repair_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let config = state.config.clone();
    match blocking(move || {
        let conn = db.read()?;
        let rows = soh_core::media_placement::repair_plan(&conn, &config.raw);
        Ok(json!(rows))
    })
    .await
    {
        Ok(rows) => Json(json!({
            "ok": true,
            "applied": false,
            "items": rows,
            "message": "Preview only. No files were renamed; apply requires approval.",
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/library/placement/repair` — apply the previewed repair
/// plan. Requires `{"apply": true, "approve": true}`; never deletes a file and
/// never overwrites an existing target.
pub async fn placement_repair_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let approved = payload.get("apply").and_then(Value::as_bool) == Some(true)
        && payload.get("approve").and_then(Value::as_bool) == Some(true);
    if !approved {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Nothing was renamed. Confirm the proposed changes with apply and approve set to true.",
        );
    }
    let db = state.db.clone();
    let config = state.config.clone();
    match blocking(move || {
        let rows = {
            let conn = db.read()?;
            soh_core::media_placement::repair_plan(&conn, &config.raw)
        };
        let applied = soh_core::media_placement::apply_repair(&rows);
        let done = applied.iter().filter(|row| row.state == "done").count();
        if let Ok(conn) = db.read() {
            let _ = soh_core::ops_log::write(
                &conn,
                "info",
                "library",
                &format!("Placement repair renamed or moved {done} file(s)."),
                json!({"done": done}),
                crate::app::now_unix() as f64,
            );
        }
        Ok(json!({"items": applied, "done": done}))
    })
    .await
    {
        Ok(value) => Json(json!({
            "ok": true,
            "applied": true,
            "items": value["items"],
            "done": value["done"],
            "message": "Placement repair finished. Nothing was deleted.",
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `GET /api/admin/library/unmapped` — files in library folders not tracked
/// by inventory, import jobs or a reviewed match.
pub async fn library_unmapped(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match blocking(move || {
        let conn = db.read()?;
        soh_core::rename_tools::unmapped_files(&conn, &[]).map_err(Error::Invalid)
    })
    .await
    {
        Ok(files) => Json(json!({"items": files, "total": files.len()})).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/library/unmapped/match` — bind an unmapped file to a title.
pub async fn library_unmapped_match(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let (Some(path), Some(catalog_id)) = (
        payload.get("path").and_then(Value::as_str),
        payload.get("catalogId").and_then(Value::as_i64),
    ) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a file and a title.");
    };
    let path = path.to_string();
    let db = state.db.clone();
    match blocking(move || {
        let now = crate::app::now_unix() as f64;
        db.write(|conn| {
            soh_core::rename_tools::match_unmapped(conn, &path, catalog_id, now)
                .map_err(Error::Invalid)
        })
    })
    .await
    {
        Ok(()) => Json(json!({"ok": true, "message": "File matched to the title."})).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/library/unmapped/delete` — delete an unmapped file.
pub async fn library_unmapped_delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let payload = parse_body(&body);
    let Some(path) = payload.get("path").and_then(Value::as_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a file to delete.");
    };
    let path = path.to_string();
    let db = state.db.clone();
    match blocking(move || {
        let conn = db.read()?;
        soh_core::rename_tools::delete_unmapped(&conn, &path).map_err(Error::Invalid)
    })
    .await
    {
        Ok(()) => Json(json!({"ok": true, "message": "Unmapped file deleted."})).into_response(),
        Err(response) => response,
    }
}

// --- user directory + access ----------------------------------------------

/// `GET /api/admin/users`.
pub async fn admin_users(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    let config = state.config.clone();
    match blocking(move || admin::admin_users(&db, &config)).await {
        Ok(value) => Json(value).into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/users/<identity>/access`.
pub async fn update_access(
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
    let db = state.db.clone();
    match blocking(move || admin::update_access(&db, &user, identity, &body)).await {
        Ok(()) => Json(json!({"message": "Access updated. Linked server accounts and their passwords are kept."}))
            .into_response(),
        Err(response) => response,
    }
}

/// `GET /api/admin/privileges`.
pub async fn privilege_directory(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    match blocking(move || admin::privilege_directory(&db)).await {
        Ok(users) => Json(json!({
            "users": users,
            "capabilities": admin::capability_map(),
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/users/<identity>/privileges`.
pub async fn delegated_access(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    match blocking(move || admin::save_privileges_one(&db, &actor, identity, &body)).await {
        Ok(capabilities) => Json(json!({
            "capabilities": capabilities,
            "message": "Delegated access saved. Requester names remain administrator-only.",
        }))
        .into_response(),
        Err(response) => response,
    }
}

/// `POST /api/admin/privileges/bulk`.
pub async fn bulk_delegated_access(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(map) = body.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose members and permission changes.");
    };
    if map.len() != 2 || !map.contains_key("userIds") || !map.contains_key("changes") {
        return json_error(StatusCode::BAD_REQUEST, "Choose members and permission changes.");
    }
    let users = map["userIds"].clone();
    let changes = map["changes"].clone();
    let db = state.db.clone();
    match blocking(move || admin::save_privileges(&db, &actor, &users, &changes)).await {
        Ok(updated) => {
            let count = updated.as_object().map(|m| m.len()).unwrap_or(0);
            let members: Vec<Value> = updated
                .as_object()
                .map(|m| {
                    m.iter()
                        .map(|(id, caps)| json!({"id": id, "capabilities": caps}))
                        .collect()
                })
                .unwrap_or_default();
            Json(json!({
                "members": members,
                "message": format!("Permissions updated for {count} members."),
            }))
            .into_response()
        }
        Err(response) => response,
    }
}

/// `POST /api/admin/engine`.
/// `GET /api/admin/engine` — report whether downloads are running.
pub async fn get_engine(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let configured = state
        .config
        .raw
        .get("engine")
        .and_then(|e| e.get("configured"))
        .map(|v| match v {
            Value::Bool(b) => *b,
            Value::Null => false,
            _ => true,
        })
        .unwrap_or(false);
    let enabled = {
        let conn = match state.db.read() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, "The requested page or operation is unavailable."),
        };
        soh_core::engine::downloads_enabled(&conn).unwrap_or(false)
    };
    Json(json!({
        "enabled": enabled,
        "downloadsEnabled": enabled,
        "configured": configured,
        "message": if enabled { "Downloads are running." } else { "Downloads are paused." }
    }))
    .into_response()
}

pub async fn set_engine(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(enabled) = body.get("enabled").and_then(Value::as_bool) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose whether downloads should run.");
    };
    let db = state.db.clone();
    let config = state.config.clone();
    match blocking(move || admin::set_engine_enabled(&db, &config, enabled)).await {
        Ok(()) => Json(json!({
            "enabled": enabled,
            "message": if enabled { "Downloads resumed." } else { "Downloads paused." },
        }))
        .into_response(),
        Err(response) => response,
    }
}
