//! Account, onboarding, settings and account-administration HTTP routes.

use std::{collections::HashMap, sync::Arc};

use axum::{
    Json,
    body::Bytes,
    extract::{Extension, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use soh_core::{
    accounts::Accounts,
    auth,
    notification_settings::{NotificationSettings, Principal as NotificationPrincipal},
    onboarding_ext,
};

use crate::{
    admin_routes::{administrator, json_error, parse_body, principal},
    app::{AppState, SessionCtx},
};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}
fn core_error(code: u16, message: &str) -> Response {
    json_error(status(code), message)
}
fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

/// `GET /api/admin/settings`.
pub async fn settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let raw = state.config.raw.clone();
    let db = state.db.clone();
    let result=tokio::task::spawn_blocking(move || db.read().and_then(|conn| {
        let setting=|key:&str| -> soh_core::Result<Option<String>> { Ok(conn.query_row("SELECT value FROM engine_setting WHERE key=?",[key],|r|r.get(0)).optional()?) };
        let shared=raw.get("engine").and_then(|v|v.get("import_mode")).and_then(Value::as_str)==Some("shared-library");
        let configured=raw.get("engine").and_then(|v|v.get("configured")).is_some_and(|v|!v.is_null() && v!=false);
        let downloads=configured && setting("enabled")?.as_deref()==Some("true");
        let preference=setting("download-preference")?.filter(|v|matches!(v.as_str(),"usenet-first"|"torrent-first")).unwrap_or_else(||"usenet-first".into());
        let feed=setting("release-feed-enabled")?.as_deref()==Some("true");
        let feed_status=setting("release-feed-status")?.and_then(|v|serde_json::from_str(&v).ok()).unwrap_or_else(||json!({}));
        let movie_window=soh_core::movie_availability::policy(&conn).unwrap_or_else(|_|json!({"window":"announced","country":"US"}));
        let release_delays=soh_core::release_timing::read(&conn).unwrap_or_else(|_|json!({"usenet":0,"torrent":0}));
        Ok(json!({"testing":false,"sharedLibrary":shared,"downloadsEnabled":downloads,"engineConfigured":configured,"testDestination":if shared{"Connected libraries"}else{"Stories on Hand test library"},"maxDownloads":2,"existingMedia":if shared{"Preserved; new files only"}else{"Read-only"},"serviceLinks":[],"catalogs":{"movies":raw.get("tmdb_key").is_some_and(|v|v.as_str().is_some_and(|s|!s.is_empty())),"books":true,"illustrated":true},"searchConnector":{"name":"Prowlarr","configured":raw.get("indexer_connector").is_some_and(|v|!v.is_null())},"movieWindow":movie_window,"releaseDelays":release_delays,"downloadPreference":preference,"releaseFeedEnabled":feed,"releaseFeedStatus":feed_status,"profiles":raw.get("profile_preferences").cloned().unwrap_or_else(||json!({}))}))
    })).await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        _ => internal(),
    }
}

/// `GET /api/admin/settings/overview`.
pub async fn settings_overview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let raw = state.config.raw.clone();
    let services = state
        .connections
        .lock()
        .await
        .describe()
        .unwrap_or_default();
    let db = state.db.clone();
    let result=tokio::task::spawn_blocking(move || db.read().map(|conn| {
        let retention:Option<String>=conn.query_row("SELECT value FROM engine_setting WHERE key='recycle-retention'",[],|r|r.get(0)).optional().unwrap_or(None);
        let days=retention.and_then(|v|serde_json::from_str::<Value>(&v).ok()).and_then(|v|v.get("days").and_then(Value::as_i64)).unwrap_or(7);
        json!({"libraryImports":raw.get("engine").and_then(|v|v.get("import_mode")).and_then(Value::as_str)==Some("shared-library"),"configuredServices":services.iter().filter(|v|v["configured"]==true).count(),"retentionDays":days})
    })).await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        _ => internal(),
    }
}

/// `GET /api/admin/setup`.
pub async fn setup_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let db = state.db.clone();
    let raw = state.config.raw.clone();
    let connections = json!(
        state
            .connections
            .lock()
            .await
            .describe()
            .unwrap_or_default()
    );
    let result = tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|e| e.to_string())?;
        let kinds = auth::visible_media_kinds(&conn).map_err(|e| e.to_string())?;
        let initial = raw
            .get("initial_setup_required")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let downloads = auth::jobs_enabled(&conn).map_err(|e| e.to_string())?;
        let mode = raw
            .get("engine")
            .and_then(|v| v.get("import_mode"))
            .and_then(Value::as_str)
            .unwrap_or("isolated");
        onboarding_ext::onboarding_status(&conn, initial, &kinds, downloads, mode, &connections)
            .map_err(|e| e.message().to_string())
    })
    .await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        _ => internal(),
    }
}

/// `POST /api/admin/setup/progress`.
pub async fn setup_progress(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let body = parse_body(&body);
    if body.as_object().is_none_or(|m| m.len() != 1) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a setup step.");
    }
    let Some(step) = body.get("step").and_then(Value::as_i64) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a setup step.");
    };
    let db = state.db.clone();
    match tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            onboarding_ext::save_onboarding_progress(conn, step)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))
        })
    })
    .await
    {
        Ok(Ok(())) => Json(json!({"ok":true})).into_response(),
        Ok(Err(soh_core::Error::Invalid(m))) => json_error(StatusCode::BAD_REQUEST, &m),
        _ => internal(),
    }
}

/// `POST /api/admin/setup/finish`.
pub async fn setup_finish(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let body = parse_body(&body);
    let Some(map) = body.as_object() else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Review your setup before finishing.",
        );
    };
    if map
        .keys()
        .any(|k| !matches!(k.as_str(), "confirm" | "skipVideoCatalog"))
        || body["confirm"] != true
        || body
            .get("skipVideoCatalog")
            .is_some_and(|v| !v.is_boolean())
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Review your setup before finishing.",
        );
    }
    let skip = body
        .get("skipVideoCatalog")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let db = state.db.clone();
    let raw = state.config.raw.clone();
    let result = tokio::task::spawn_blocking(move || {
        let conn = db.read().map_err(|_| (500, GENERIC.to_string()))?;
        let kinds = auth::visible_media_kinds(&conn).map_err(|_| (500, GENERIC.to_string()))?;
        onboarding_ext::finish_onboarding(
            &conn,
            raw.get("initial_setup_required")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            raw.get("tmdb_key")
                .and_then(Value::as_str)
                .is_some_and(|v| !v.is_empty()),
            &kinds,
            skip,
        )
        .map_err(|e| (e.status(), e.message().to_string()))
    })
    .await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err((code, msg))) => core_error(code, &msg),
        _ => internal(),
    }
}

/// `GET /api/admin/request-members`.
pub async fn request_members(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let search = query
        .get("q")
        .map(|v| v.chars().take(100).collect::<String>())
        .unwrap_or_default();
    let db = state.db.clone();
    let result=tokio::task::spawn_blocking(move || db.read().and_then(|conn| {let mut stmt=conn.prepare("SELECT id,display_name FROM gather_user WHERE disabled=0 AND merged_into IS NULL AND (can_request=1 OR is_admin=1) AND id<>? AND instr(lower(display_name),lower(?))>0 ORDER BY display_name COLLATE NOCASE,id LIMIT 51")?; let rows=stmt.query_map(params![actor.id,search],|r|Ok(json!({"id":r.get::<_,i64>(0)?,"name":r.get::<_,String>(1)?})))?.collect::<Result<Vec<_>,_>>()?; Ok(rows)})).await;
    match result {
        Ok(Ok(mut rows)) => {
            let more = rows.len() > 50;
            rows.truncate(50);
            Json(json!({"items":rows,"more":more})).into_response()
        }
        _ => internal(),
    }
}

/// `POST /api/admin/download-preference`.
pub async fn download_preference(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let value = parse_body(&body)
        .get("preference")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !matches!(value.as_str(), "usenet-first" | "torrent-first") {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose Usenet first or torrents first.",
        );
    };
    let db = state.db.clone();
    let saved = value.clone();
    match tokio::task::spawn_blocking(move||db.write(|c|{c.execute("INSERT INTO engine_setting VALUES('download-preference',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[saved])?;Ok(())})).await{Ok(Ok(()))=>Json(json!({"ok":true,"downloadPreference":value,"message":"Download preference saved. Existing downloads keep running."})).into_response(),_=>internal()}
}

/// `POST /api/admin/users/merge`.
pub async fn merge_users(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    if body.get("confirmed") != Some(&Value::Bool(true)) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Review the accounts and confirm they are the same person.",
        );
    };
    let Some(target) = body.get("targetId").and_then(Value::as_i64) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose the accounts to link.");
    };
    let Some(sources) = body
        .get("sourceIds")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().map(Value::as_i64).collect::<Option<Vec<_>>>())
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose the accounts to link.");
    };
    let db = state.db.clone();
    let owner = json!({"username":state.config.owner.username});
    let result = tokio::task::spawn_blocking(move || {
        db.write(|conn| {
            Accounts::new(conn, &owner)
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))?
                .merge(&actor, target, &sources, "administrator-confirmed")
                .map_err(|e| soh_core::Error::Invalid(e.message().into()))
        })
    })
    .await;
    match result{Ok(Ok(user))=>Json(json!({"ok":true,"userId":user["id"],"message":"Accounts linked. Either service now opens the same Stories on Hand profile. The linked account may need to sign in again."})).into_response(),Ok(Err(soh_core::Error::Invalid(m)))=>json_error(StatusCode::BAD_REQUEST,&m),_=>internal()}
}

/// `GET /api/account/sign-ins`.
pub async fn account_signins(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    let result=tokio::task::spawn_blocking(move||db.read().and_then(|conn|{let mut stmt=conn.prepare("SELECT i.provider,coalesce(m.display_name,''),coalesce(m.active,1) FROM media_identity i LEFT JOIN media_membership m USING(provider,server_id,remote_id) WHERE i.user_id=? ORDER BY i.provider")?;Ok(stmt.query_map([user.id],|r|Ok(json!({"provider":r.get::<_,String>(0)?,"name":r.get::<_,String>(1)?,"active":r.get::<_,i64>(2)?})))?.collect::<Result<Vec<_>,_>>()?)})).await;
    match result {
        Ok(Ok(items)) => Json(json!({"items":items})).into_response(),
        _ => internal(),
    }
}

fn notification_error(
    error: soh_core::notification_settings::NotificationSettingsError,
) -> Response {
    core_error(error.status(), &error.to_string())
}
async fn notification_actor(
    state: &Arc<AppState>,
    ctx: &SessionCtx,
    admin: bool,
) -> Result<soh_core::auth::User, Response> {
    if admin {
        administrator(state, ctx).await
    } else {
        principal(state, ctx).await
    }
}
async fn notification_describe_inner(
    state: Arc<AppState>,
    ctx: SessionCtx,
    admin: bool,
) -> Response {
    let user = match notification_actor(&state, &ctx, admin).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    match tokio::task::spawn_blocking(move || {
        let settings = NotificationSettings::load(&dir, &secret)?;
        settings.describe(
            &NotificationPrincipal {
                id: user.id,
                is_admin: user.is_admin,
            },
            admin,
        )
    })
    .await
    {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => notification_error(e),
        _ => internal(),
    }
}
pub async fn notification_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    notification_describe_inner(state, ctx, false).await
}
pub async fn admin_notification_settings(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    notification_describe_inner(state, ctx, true).await
}
async fn notification_save_inner(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Value,
    admin: bool,
) -> Response {
    let user = match notification_actor(&state, &ctx, admin).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    match tokio::task::spawn_blocking(move || {
        let mut settings = NotificationSettings::load(&dir, &secret)?;
        settings.save_channel(
            &NotificationPrincipal {
                id: user.id,
                is_admin: user.is_admin,
            },
            &body,
            admin,
        )
    })
    .await
    {
        Ok(Ok(id)) => {
            Json(json!({"id":id,"message":"Notification channel saved."})).into_response()
        }
        Ok(Err(e)) => notification_error(e),
        _ => internal(),
    }
}
pub async fn notification_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    notification_save_inner(state, ctx, parse_body(&body), false).await
}
pub async fn admin_notification_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    notification_save_inner(state, ctx, parse_body(&body), true).await
}
async fn notification_delete_inner(
    state: Arc<AppState>,
    ctx: SessionCtx,
    identity: String,
    admin: bool,
) -> Response {
    let user = match notification_actor(&state, &ctx, admin).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let dir = state.config.data_dir.clone();
    let secret = state.config.session_secret.clone();
    match tokio::task::spawn_blocking(move || {
        let mut settings = NotificationSettings::load(&dir, &secret)?;
        settings.delete(
            &NotificationPrincipal {
                id: user.id,
                is_admin: user.is_admin,
            },
            &identity,
            admin,
        )
    })
    .await
    {
        Ok(Ok(())) => {
            Json(json!({"ok":true,"message":"Notification channel removed."})).into_response()
        }
        Ok(Err(e)) => notification_error(e),
        _ => internal(),
    }
}
pub async fn notification_delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    notification_delete_inner(state, ctx, identity, false).await
}
pub async fn admin_notification_delete(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    notification_delete_inner(state, ctx, identity, true).await
}
