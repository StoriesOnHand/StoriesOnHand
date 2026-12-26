//! Policy, window and free-shelf routes backed by the ported core modules.
use std::collections::HashMap;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use soh_core::content_policy::ContentPolicies;
use soh_core::error::Error;
use soh_core::request_policy::{self, RpError};

use crate::app::{AppState, SessionCtx};
use crate::admin_routes::{administrator, json_error, parse_body, principal};

fn rp_response(error: RpError) -> Response {
    match error {
        RpError::Invalid(m) => json_error(StatusCode::BAD_REQUEST, &m),
        RpError::Forbidden(m) => json_error(StatusCode::FORBIDDEN, &m),
        RpError::Internal(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The requested page or operation is unavailable.",
        ),
    }
}

fn blocking_response(result: Result<Response, Response>) -> Response {
    match result {
        Ok(r) | Err(r) => r,
    }
}

async fn wait(
    _state: &Arc<AppState>,
    work: impl FnOnce() -> Result<Response, Response> + Send + 'static,
) -> Response {
    match tokio::task::spawn_blocking(work).await {
        Ok(r) => blocking_response(r),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The requested page or operation is unavailable.",
        ),
    }
}

/// `GET /api/free-sources`.
pub async fn free_sources(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let text = query.get("q").cloned().unwrap_or_default();
    let kind = query.get("kind").cloned().unwrap_or_else(|| "all".to_string());
    let db = state.db.clone();
    let q = text.trim().to_string();
    wait(&state, move || {
        let rows = match soh_core::free_sources::catalog(&q, &kind) {
            Ok(rows) => rows,
            Err(message) => return Err(json_error(StatusCode::BAD_REQUEST, &message)),
        };
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let blocked = soh_core::community::Community::new(&conn)
            .blocks()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let policies = ContentPolicies::new(&conn)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let policy = policies
            .get(user.id)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let mut items = Vec::new();
        for row in rows {
            let reference = row.get("ref").and_then(Value::as_str).unwrap_or("");
            if blocked.contains(reference) {
                continue;
            }
            if policies.permits(&policy, &row).unwrap_or(false) {
                items.push(row);
            }
        }
        Ok(Json(soh_core::free_sources::response(items)).into_response())
    })
    .await
}

/// `GET /api/request-policy` — the signed-in user's own usage.
pub async fn own_request_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let db = state.db.clone();
    wait(&state, move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        match request_policy::usage(&conn, user.id) {
            Ok(value) => Ok(Json(value).into_response()),
            Err(e) => Err(rp_response(e)),
        }
    })
    .await
}

/// `GET /api/admin/request-policy?userId=`.
pub async fn admin_request_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let _ = admin;
    let identity: i64 = query
        .get("userId")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let db = state.db.clone();
    wait(&state, move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        if let Err(e) = request_policy::check_scope(&conn, identity) {
            return Err(rp_response(e));
        }
        let imported = soh_core::imported_video_policy::read(&conn, identity)
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let has_override: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM request_policy WHERE scope=?",
                rusqlite::params![identity],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let settings = request_policy::settings(&conn, identity).map_err(rp_response)?;
        let mut stmt = conn
            .prepare("SELECT id,display_name FROM gather_user WHERE disabled=0 AND merged_into IS NULL ORDER BY display_name")
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let users: Vec<Value> = stmt
            .query_map([], |r| Ok(json!({"id": r.get::<_, i64>(0)?, "name": r.get::<_, String>(1)?})))
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        Ok(Json(json!({
            "importedVideoPolicy": imported,
            "hasOverride": identity != 0 && has_override.is_some(),
            "settings": settings,
            "users": users
        }))
        .into_response())
    })
    .await
}

/// `POST /api/admin/request-policy`.
pub async fn save_request_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    wait(&state, move || {
        let Some(map) = body.as_object() else {
            return Err(json_error(StatusCode::BAD_REQUEST, "Choose a member policy or the server default."));
        };
        let identity = match map.get("userId") {
            None => 0,
            Some(Value::Number(n)) => n.as_i64().filter(|v| *v >= 0).ok_or_else(|| {
                json_error(StatusCode::BAD_REQUEST, "Choose a member policy or the server default.")
            })?,
            Some(_) => {
                return Err(json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose a member policy or the server default.",
                ))
            }
        };
        let keys: Vec<&str> = map.keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        let special_remove = sorted == ["removeImportedVideoPolicy", "userId"]
            && map.get("removeImportedVideoPolicy") == Some(&Value::Bool(true))
            && identity != 0;
        let special_default = sorted == ["useDefault", "userId"]
            && map.get("useDefault") == Some(&Value::Bool(true))
            && identity != 0;
        let settings_only = sorted == ["settings"];
        let user_settings = sorted == ["settings", "userId"];
        if !special_remove && !special_default && !settings_only && !user_settings {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Choose a member policy or the server default.",
            ));
        }
        let settings_value = map.get("settings").cloned().unwrap_or(Value::Null);
        let outcome: Result<Value, Response> = db
            .write(|conn| {
                let still_admin: Option<i64> = conn
                    .query_row(
                        "SELECT 1 FROM gather_user WHERE id=? AND is_admin=1 AND disabled=0 AND merged_into IS NULL",
                        rusqlite::params![admin.id],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(Error::Database)?;
                if still_admin.is_none() {
                    return Err(Error::Invalid(format!("__RP:403:Administrator access is required.")));
                }
                if let Err(e) = request_policy::check_scope(conn, identity) {
                    return Err(Error::Invalid(format!("__RP:{}:{}", e.status(), e.message())));
                }
                if special_remove {
                    conn.execute("DELETE FROM imported_video_policy WHERE owner_id=?", rusqlite::params![identity])
                        .map_err(Error::Database)?;
                    return Ok(json!({"message": "Imported video limits removed. Local request rules still apply."}));
                }
                if special_default {
                    conn.execute("DELETE FROM request_policy WHERE scope=?", rusqlite::params![identity])
                        .map_err(Error::Database)?;
                    let settings = request_policy::settings(conn, identity)
                        .map_err(|e| Error::Invalid(format!("__RP:{}:{}", e.status(), e.message())))?;
                    return Ok(json!({"settings": settings, "message": "This member now uses the default policy."}));
                }
                let saved = request_policy::save(conn, &admin, identity, &settings_value)
                    .map_err(|e| Error::Invalid(format!("__RP:{}:{}", e.status(), e.message())))?;
                Ok(json!({"settings": saved, "message": "Request policy saved."}))
            })
            .map_err(|e| match e {
                Error::Invalid(m) if m.starts_with("__RP:") => {
                    let rest = &m[5..];
                    let (status, message) = rest.split_once(':').unwrap_or(("400", "Invalid request."));
                    let code = status.parse().unwrap_or(400);
                    let status = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST);
                    json_error(status, message)
                }
                _ => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
            });
        match outcome {
            Ok(value) => Ok(Json(value).into_response()),
            Err(response) => Err(response),
        }
    })
    .await
}

/// `POST /api/admin/movie-window`.
pub async fn save_movie_window(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let body = parse_body(&body);
    let db = state.db.clone();
    wait(&state, move || {
        let settings = match soh_core::movie_availability::validate(&body) {
            Ok(s) => s,
            Err(message) => return Err(json_error(StatusCode::BAD_REQUEST, &message)),
        };
        let result = db.write(|conn| {
            let current = soh_core::movie_availability::policy(conn).map_err(Error::Invalid)?;
            if settings != current {
                conn.execute(
                    "INSERT INTO engine_setting VALUES('movie-window',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                    rusqlite::params![serde_json::to_string(&settings).unwrap()],
                )
                .map_err(Error::Database)?;
                let _ = soh_core::release_timing::wake_waiters(conn, Some("window"), None);
                // Apply the new minimum availability right away: titles that
                // are now eligible queue up, others park until their date.
                let _ = soh_core::release_dates::sync_all(conn);
                let _ = soh_core::release_dates::reclassify(conn, &soh_core::calendar::today_utc());
            }
            Ok(())
        });
        match result {
            Ok(()) => Ok(Json(json!({"message": "Movie release window saved."})).into_response()),
            Err(Error::Invalid(m)) => Err(json_error(StatusCode::BAD_REQUEST, &m)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/profiles/<identity>/video-policy`.
pub async fn save_video_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    wait(&state, move || {
        let outcome = db.write(|conn| {
            let policy = soh_core::quality_policy::save(conn, &admin, identity, &body)
                .map_err(|e| Error::Invalid(format!("__VF:{}:{}", e.status(), e.message())))?;
            Ok(policy)
        });
        match outcome {
            Ok(policy) => Ok(Json(json!({
                "policy": policy,
                "message": "Video policy saved. Existing copies are kept."
            }))
            .into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__VF:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid video policy."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/profiles/<identity>/delays`.
///
/// Sets or clears the waiting periods (minutes) that apply to releases assessed
/// with this profile. Sending `{"clear":true}` removes the override so the
/// global release waiting periods apply again.
pub async fn save_profile_delays(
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
    wait(&state, move || {
        let outcome = db.write(|conn| {
            let delays = if body.get("clear").and_then(Value::as_bool) == Some(true) {
                None
            } else {
                Some(
                    soh_core::release_timing::validate(&body)
                        .map_err(|m| Error::Invalid(format!("__PD:400:{m}")))?,
                )
            };
            let definition =
                soh_core::release_timing::set_profile_delays(conn, identity, delays.as_ref())
                    .map_err(|m| Error::Invalid(format!("__PD:400:{m}")))?;
            Ok(definition)
        });
        match outcome {
            Ok(definition) => Ok(Json(json!({
                "definition": definition,
                "releaseDelays": definition.get("releaseDelays").cloned().unwrap_or(Value::Null),
                "message": "Profile waiting periods saved."
            }))
            .into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__PD:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid waiting periods."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/requests/<identity>/decision`.
pub async fn decide_request(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let decision = body.get("decision").and_then(Value::as_str).unwrap_or("").to_string();
    let db = state.db.clone();
    wait(&state, move || {
        // Keep the decision transaction separate from engine::enqueue: enqueue
        // opens its own BEGIN IMMEDIATE, so nesting it inside Db::write failed
        // with "cannot start a transaction within a transaction" and the error
        // was discarded, leaving an approved request with no acquisition job.
        let outcome = db.write(|conn| {
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT catalog_id FROM request WHERE id=?",
                    rusqlite::params![identity],
                    |r| r.get(0),
                )
                .optional()
                .map_err(Error::Database)?;
            if exists.is_none() {
                return Err(Error::Invalid("__RQ:400:Choose an existing request.".to_string()));
            }
            if let Err(e) = request_policy::decide(conn, &user, identity, &decision) {
                return Err(Error::Invalid(format!("__RQ:{}:{}", e.status(), e.message())));
            }
            Ok(())
        });
        let scheduled: Result<(), String> = match &outcome {
            Ok(()) if decision == "approved" => (|| {
                let conn = db.lock_writer().map_err(|_| "writer unavailable".to_string())?;
                let row = conn
                    .query_row(
                        "SELECT r.catalog_id, c.metadata FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE r.id=?",
                        rusqlite::params![identity],
                        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
                    )
                    .optional()
                    .map_err(|e| e.to_string())?;
                let Some((catalog_id, metadata)) = row else { return Ok(()) };
                let mut item: Value = serde_json::from_str(&metadata).unwrap_or_else(|_| json!({}));
                if let Some(obj) = item.as_object_mut() {
                    obj.insert("catalogId".into(), json!(catalog_id));
                }
                soh_core::engine::enqueue(
                    &conn,
                    identity,
                    &item,
                    &soh_core::engine::EnqueueOptions::default(),
                )
                .map(|_| ())
            })(),
            _ => Ok(()),
        };
        if let Err(error) = scheduled {
            tracing::warn!(request = identity, %error, "approved request could not be scheduled");
            return Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The request was saved but could not be queued for download.",
            ));
        }
        match outcome {
            Ok(()) => Ok(Json(json!({"message": if decision == "approved" { "Request approved." } else if decision == "declined" { "Request declined." } else { "Request updated." }})).into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__RQ:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid request."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/folders`.
pub async fn create_folder(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    save_folder_inner(state, ctx, body, None, StatusCode::CREATED).await
}

/// `PUT /api/admin/folders/<identity>`.
pub async fn update_folder(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    save_folder_inner(state, ctx, body, Some(identity), StatusCode::OK).await
}

async fn save_folder_inner(
    state: Arc<AppState>,
    ctx: SessionCtx,
    body: Bytes,
    identity: Option<i64>,
    success: StatusCode,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    let config = (*state.config).clone();
    let outcome = tokio::task::spawn_blocking(move || {
        let setup = soh_core::library_setup::LibrarySetup::new(config);
        db.write(|conn| {
            setup
                .save_folder(conn, &admin, &body, identity)
                .map_err(|e| Error::Invalid(format!("__LF:{}:{}", e.status(), e.message())))
        })
    })
    .await;
    match outcome {
        Ok(Ok(value)) => (success, Json(value)).into_response(),
        Ok(Err(Error::Invalid(m))) if m.starts_with("__LF:") => {
            let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid library folder."));
            let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
            json_error(status, message)
        }
        Ok(Err(_)) | Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."),
    }
}

/// `GET /api/admin/activity`.
pub async fn admin_activity(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let status = query.get("status").cloned().unwrap_or_else(|| "current".into());
    let kind = query.get("kind").cloned().unwrap_or_default();
    if !kind.is_empty() && !soh_core::content_policy::KINDS.contains(&kind.as_str()) {
        return json_error(StatusCode::BAD_REQUEST, "Choose a media type.");
    }
    let search = query.get("q").cloned().unwrap_or_default();
    let page: i64 = query.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
    let db = state.db.clone();
    wait(&state, move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let mut groups = match soh_core::activity::activity_jobs(&conn, &status, &kind, &search, page) {
            Ok(v) => v,
            Err(m) => return Err(json_error(StatusCode::BAD_REQUEST, &m)),
        };
        let states = groups
            .as_object_mut()
            .and_then(|m| m.remove("stateCounts"))
            .unwrap_or(json!({}));
        let recent: Vec<Value> = if soh_core::auth::has_table(&conn, "account_audit").unwrap_or(false) {
            let mut stmt = conn
                .prepare("SELECT event,created_at FROM account_audit ORDER BY id DESC LIMIT 40")
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
            stmt.query_map([], |r| Ok(json!({"event": r.get::<_, String>(0)?, "created_at": r.get::<_, String>(1)?})))
                .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let downloads = soh_core::auth::jobs_enabled(&conn).unwrap_or(false);
        let cache_entries = soh_core::web_media::cached_entries(&conn).unwrap_or(0);
        Ok(Json(json!({
            "downloadsEnabled": downloads,
            "states": states,
            "jobGroups": groups,
            "cacheEntries": cache_entries,
            "recentActions": recent
        }))
        .into_response())
    })
    .await
}

/// `GET /api/admin/activity/<catalog_id>`.
pub async fn admin_activity_detail(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(catalog_id): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let page: i64 = query.get("page").and_then(|v| v.parse().ok()).unwrap_or(1);
    let db = state.db.clone();
    wait(&state, move || {
        let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        match soh_core::activity::activity_details(&conn, catalog_id, page) {
            Ok(v) => Ok(Json(v).into_response()),
            Err(m) => Err(json_error(StatusCode::BAD_REQUEST, &m)),
        }
    })
    .await
}

/// `GET /api/admin/naming`.
pub async fn admin_naming(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let db = state.db.clone();
    wait(&state, move || {
        let conn = db.lock_writer().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
        let naming = match soh_core::naming::Naming::new(&conn) {
            Ok(n) => n,
            Err(m) => return Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, &m)),
        };
        let settings = naming.get().map_err(|m| json_error(StatusCode::BAD_REQUEST, &m))?;
        let preview = soh_core::naming::preview(Some(&settings)).map_err(|m| json_error(StatusCode::BAD_REQUEST, &m))?;
        let tokens: serde_json::Map<String, Value> = soh_core::naming::TOKENS
            .iter()
            .map(|(k, v)| (k.to_string(), json!(v)))
            .collect();
        Ok(Json(json!({"settings": settings, "preview": preview, "tokens": tokens})).into_response())
    })
    .await
}

/// `POST /api/admin/naming/preview`.
pub async fn preview_naming(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let body = parse_body(&body);
    let body = if body.is_null() { json!({}) } else { body };
    wait(&state, move || match soh_core::naming::preview(Some(&body)) {
        Ok(preview) => Ok(Json(preview).into_response()),
        Err(m) => Err(json_error(StatusCode::BAD_REQUEST, &m)),
    })
    .await
}

/// `POST /api/admin/naming`.
pub async fn save_naming(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let body = if body.is_null() { json!({}) } else { body };
    let db = state.db.clone();
    wait(&state, move || {
        let outcome = db.write(|conn| {
            let naming = soh_core::naming::Naming::new(conn).map_err(Error::Invalid)?;
            let saved = naming.save(&admin, &body).map_err(Error::Invalid)?;
            let preview = soh_core::naming::preview(Some(&saved)).map_err(Error::Invalid)?;
            Ok((saved, preview))
        });
        match outcome {
            Ok((settings, preview)) => Ok(Json(json!({
                "settings": settings,
                "preview": preview,
                "message": "Naming saved for new imports. Existing files and seeding sources are kept."
            }))
            .into_response()),
            Err(Error::Invalid(m)) => {
                let status = if m.contains("Only administrators") { StatusCode::FORBIDDEN } else { StatusCode::BAD_REQUEST };
                Err(json_error(status, &m))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `GET /api/admin/profiles`.
pub async fn admin_profiles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let db = state.db.clone();
    wait(&state, move || {
        let outcome = db.write(|conn| {
            let profiles = soh_core::profiles::Profiles::new(conn)
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            let items = profiles
                .all()
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            let defaults = profiles
                .defaults()
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            let folders = profiles
                .folders()
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            let downloads = soh_core::auth::jobs_enabled(conn).unwrap_or(false);
            let reading = soh_core::reading_identity::ReadingProfiles::new(conn)
                .and_then(|profiles| profiles.all())
                .map_err(|e| Error::Invalid(format!("__PF:400:{e}")))?;
            Ok(json!({
                "profiles": items,
                "defaults": defaults,
                "folders": folders,
                "downloadsEnabled": downloads,
                "qualityTiers": ["UHD-2160p", "HD-1080p", "HD-720p", "SD-480p"],
                "reading": reading
            }))
        });
        match outcome {
            Ok(value) => Ok(Json(value).into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__PF:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid profile."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/profiles/<identity>` — full quality profile editor.
pub async fn save_profile_full(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    wait(&state, move || {
        let outcome = db.write(|conn| {
            let profiles = soh_core::profiles::Profiles::new(conn)
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            profiles
                .save_full(&admin, identity, &body)
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))
        });
        match outcome {
            Ok(profile) => Ok(Json(json!({
                "profile": profile,
                "message": "Quality profile saved. Existing files are kept."
            }))
            .into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__PF:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid profile."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/profiles/defaults`.
pub async fn save_profile_default(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let db = state.db.clone();
    wait(&state, move || {
        let kind = body.get("kind").and_then(Value::as_str).unwrap_or("");
        let profile_id = body.get("profileId").and_then(Value::as_i64);
        let outcome = db.write(|conn| {
            let profiles = soh_core::profiles::Profiles::new(conn)
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            profiles
                .set_default(&admin, kind, profile_id.unwrap_or(0))
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))?;
            profiles
                .defaults()
                .map_err(|e| Error::Invalid(format!("__PF:{}:{}", e.status(), e.message())))
        });
        match outcome {
            Ok(defaults) => Ok(Json(json!({
                "ok": true,
                "defaults": defaults,
                "message": "Default saved. New searches use this profile; existing files are kept."
            }))
            .into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__PF:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Invalid profile."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}

/// `POST /api/admin/users/<identity>/content-policy` with reader-library grants.
pub async fn save_content_policy(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let admin = match administrator(&state, &ctx).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let mut body = parse_body(&body);
    let grants = body.as_object_mut().and_then(|map| map.remove("readerLibraries"));
    let reader_transport = state.reader_transport.clone();
    let config_raw = crate::reader_routes::effective_config(&state).await;
    let db = state.db.clone();
    wait(&state, move || {
        let exists: Option<i64> = {
            let conn = db.read().map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?;
            conn.query_row("SELECT 1 FROM gather_user WHERE id=?", rusqlite::params![identity], |r| r.get(0))
                .optional()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable."))?
        };
        if exists.is_none() {
            return Err(json_error(StatusCode::NOT_FOUND, "User not found."));
        }
        let outcome = db.write(|conn| {
            let accounts = soh_core::reader_accounts::ReaderAccounts::new(&config_raw, conn, reader_transport.as_ref())
                .map_err(|e| Error::Invalid(format!("__RD:{}:{}", e.status(), e.message())))?;
            let actor = soh_core::reader_accounts::ReaderActor { id: admin.id, is_admin: admin.is_admin };
            let saved = accounts
                .update_policy(&actor, identity, &body, grants.as_ref())
                .map_err(|e| Error::Invalid(format!("__RD:{}:{}", e.status(), e.message())))?;
            soh_core::admin::audit(conn, admin.id, "content-policy-updated", json!({"userId": identity}))?;
            Ok(saved)
        });
        match outcome {
            Ok(policy) => Ok(Json(json!({
                "ok": true,
                "contentPolicy": policy,
                "message": "Content settings saved. They apply to discovery, requests and files."
            }))
            .into_response()),
            Err(Error::Invalid(m)) if m.starts_with("__RD:") => {
                let (status, message) = m[5..].split_once(':').unwrap_or(("400", "Content settings could not be saved."));
                let status = StatusCode::from_u16(status.parse().unwrap_or(400)).unwrap_or(StatusCode::BAD_REQUEST);
                Err(json_error(status, message))
            }
            Err(Error::Invalid(m)) => Err(json_error(StatusCode::BAD_REQUEST, &m)),
            Err(_) => Err(json_error(StatusCode::INTERNAL_SERVER_ERROR, "Forward unavailable.")),
        }
    })
    .await
}
