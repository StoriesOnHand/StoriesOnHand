//! Request file metadata, options, release choices, and restart routes.
use std::collections::HashMap;
use std::path::Path as FilePath;
use std::sync::Arc;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::admin_routes::{json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn web_error(error: soh_core::video_web_routes::VideoWebRouteError) -> Response {
    let status = StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(
        status,
        if status.is_server_error() {
            GENERIC
        } else {
            error.message()
        },
    )
}

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}

fn request_access(
    conn: &Connection,
    user: &soh_core::auth::User,
    identity: i64,
    manage: bool,
) -> Result<i64, Response> {
    let row: Option<(i64, i64)> = conn
        .query_row(
            "SELECT owner_id,catalog_id FROM request WHERE id=?",
            [identity],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|_| internal())?;
    let Some((owner, catalog_id)) = row else {
        return Err(json_error(StatusCode::NOT_FOUND, "Request not found."));
    };
    let delegated = manage
        && soh_core::auth::capabilities(conn, user)
            .ok()
            .and_then(|caps| caps.get("requests.manage").and_then(Value::as_bool))
            .unwrap_or(false);
    if owner != user.id && !user.is_admin && !delegated {
        return Err(json_error(
            StatusCode::FORBIDDEN,
            "This request belongs to another account.",
        ));
    }
    Ok(catalog_id)
}

/// `GET /api/request-options`.
pub async fn request_choices(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let Some(catalog_id) = query
        .get("catalogId")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value > 0)
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a video title.");
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return internal(),
        };
        match soh_core::video_web_routes::request_choices(
            &conn,
            &user,
            json!({"catalogId": catalog_id}),
        ) {
            Ok(value) => Json(value).into_response(),
            Err(error) => web_error(error),
        }
    })
    .await
}

/// `GET /api/requests/{identity}/options`.
pub async fn request_options(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(conn) => conn,
            Err(_) => return internal(),
        };
        match soh_core::video_web_routes::request_options(
            &conn,
            &user,
            json!({"requestId": identity}),
        ) {
            Ok(value) => Json(value).into_response(),
            Err(error) => web_error(error),
        }
    })
    .await
}

/// `POST /api/requests/{identity}/options`.
pub async fn save_request_options(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let options = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return internal(),
        };
        match soh_core::video_web_routes::save_request_options(
            &conn,
            &user,
            json!({"requestId": identity, "options": options}),
        ) {
            Ok(value) => Json(value).into_response(),
            Err(error) => web_error(error),
        }
    })
    .await
}

/// `GET /api/requests/{identity}/files` returns file metadata only.
pub async fn files(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return internal() };
        if let Err(response) = request_access(&conn, &user, identity, false) {
            return response;
        }
        let mut statement = match conn.prepare(
            "SELECT j.id,j.imported,j.unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id \
             WHERE s.request_id=? AND j.state='available' AND j.detached=0 ORDER BY j.id",
        ) { Ok(value) => value, Err(_) => return internal() };
        let rows = match statement.query_map([identity], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, Option<String>>(1)?, row.get::<_, String>(2)?))
        }) { Ok(value) => value, Err(_) => return internal() };
        let mut items = Vec::new();
        for row in rows {
            let Ok((job_id, imported, unit)) = row else { return internal() };
            let data: Value = match serde_json::from_str(imported.as_deref().unwrap_or("{}")) { Ok(v) => v, Err(_) => return internal() };
            let unit: Value = match serde_json::from_str(&unit) { Ok(v) => v, Err(_) => return internal() };
            let existing = data.get("existing").and_then(Value::as_bool).unwrap_or(false);
            for (position, path) in data.get("files").and_then(Value::as_array).into_iter().flatten().enumerate() {
                let Some(path) = path.as_str() else { return internal() };
                let chapter = unit.get("chapterId").is_some().then(|| unit.get("number")).flatten();
                let name = if let Some(number) = chapter.and_then(Value::as_f64) {
                    format!("Chapter {}", if number.fract() == 0.0 { format!("{number:.0}") } else { number.to_string() })
                } else {
                    FilePath::new(path).file_name().and_then(|v| v.to_str()).unwrap_or(path).to_string()
                };
                items.push(json!({
                    "name": name,
                    "existing": existing,
                    "url": format!("/api/requests/{identity}/files/{job_id}/{position}")
                }));
            }
        }
        Json(json!({"items": items})).into_response()
    })
    .await
}

/// `GET /api/requests/{identity}/releases`.
pub async fn releases(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let requested = query
        .get("jobId")
        .and_then(|value| value.parse::<i64>().ok());
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return internal() };
        let catalog_id = match request_access(&conn, &user, identity, true) { Ok(v) => v, Err(r) => return r };
        let kind: String = match conn.query_row("SELECT kind FROM catalog WHERE id=?", [catalog_id], |row| row.get(0)) { Ok(v) => v, Err(_) => return internal() };
        let mut statement = match conn.prepare(
            "SELECT j.id,j.unit_key,j.state,j.message,j.selected_release,j.unit FROM acquisition_job j \
             JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 \
             AND j.state NOT IN ('expanded','removed') ORDER BY j.id",
        ) { Ok(v) => v, Err(_) => return internal() };
        let mapped = match statement.query_map([identity], |row| {
            Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,String>(3)?,row.get::<_,Option<i64>>(4)?,row.get::<_,String>(5)?))
        }) { Ok(v) => v, Err(_) => return internal() };
        let mut jobs = Vec::new();
        for row in mapped {
            let Ok((id,key,state,message,selected_release,unit)) = row else { return internal() };
            if matches!(kind.as_str(), "tv" | "anime") && key == "title" { continue; }
            let unit: Value = serde_json::from_str(&unit).unwrap_or_else(|_| json!({}));
            let chapter = unit.get("number").map(|value| match value { Value::String(v) => v.clone(), Value::Number(v) => v.to_string(), _ => String::new() });
            jobs.push(json!({"id":id,"unit_key":key,"state":state,"message":message,"selected_release":selected_release,
                "label":soh_core::activity::unit_label(&key,chapter.as_deref())}));
        }
        let selected = requested.or_else(|| jobs.first().and_then(|job| job["id"].as_i64()));
        if selected.is_some_and(|id| !jobs.iter().any(|job| job["id"] == id)) {
            return json_error(StatusCode::NOT_FOUND, "Unknown episode or request.");
        }
        let mut items = Vec::new();
        if let Some(job_id) = selected {
            let mut releases = match conn.prepare("SELECT id,payload,rejected FROM acquisition_release WHERE job_id=?") { Ok(v) => v, Err(_) => return internal() };
            let rows = match releases.query_map([job_id], |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,i64>(2)?))) { Ok(v) => v, Err(_) => return internal() };
            for row in rows {
                let Ok((id,payload,rejected)) = row else { return internal() };
                let Ok(value) = serde_json::from_str::<Value>(&payload) else { return internal() };
                if value.get("baselineOnly").and_then(Value::as_bool) == Some(true) { continue; }
                let mut assessment = value.get("assessment").and_then(Value::as_object).cloned().unwrap_or_default();
                if rejected != 0 { assessment.insert("eligible".into(), json!(false)); assessment.insert("selectable".into(), json!(false)); }
                items.push(json!({"id":id,"title":value.get("title"),"provider":value.get("provider"),"protocol":value.get("protocol"),"size":value.get("size"),"seeders":value.get("seeders"),"assessment":assessment}));
            }
        }
        let preference: Option<String> = conn.query_row("SELECT value FROM engine_setting WHERE key='download-preference'", [], |row| row.get(0)).optional().unwrap_or(None);
        Json(json!({"jobs":jobs,"selectedJob":selected,"items":items,"preparing":jobs.is_empty() && matches!(kind.as_str(),"tv"|"anime"),
            "downloadPreference":preference.unwrap_or_else(|| "usenet-first".into()),"kind":kind,"readingEdition":Value::Null})).into_response()
    })
    .await
}

/// `POST /api/requests/{identity}/start`.
pub async fn start(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return internal() };
        let catalog_id = match request_access(&conn, &user, identity, true) { Ok(v) => v, Err(r) => return r };
        if !soh_core::engine::downloads_enabled(&conn).unwrap_or(false) {
            return json_error(StatusCode::BAD_REQUEST, "Requests are paused. Ask an administrator to resume them.");
        }
        let metadata: String = match conn.query_row("SELECT metadata FROM catalog WHERE id=?", [catalog_id], |row| row.get(0)) { Ok(v) => v, Err(_) => return internal() };
        let mut item: Value = match serde_json::from_str(&metadata) { Ok(v) => v, Err(_) => return internal() };
        item["catalogId"] = json!(catalog_id);
        if soh_core::engine::enqueue(&conn, identity, &item, &soh_core::engine::EnqueueOptions::default()).is_err() { return internal() }
        let mut statement = match conn.prepare("SELECT j.id,j.unit,j.state,j.client_id,j.selected_release FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.state IN ('waiting','blocked','failed','paused','manual','retrying') AND j.detached=0") { Ok(v) => v, Err(_) => return internal() };
        let rows = match statement.query_map([identity], |row| Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,String>(2)?,row.get::<_,Option<String>>(3)?,row.get::<_,Option<i64>>(4)?))) { Ok(v) => v, Err(_) => return internal() };
        for row in rows {
            let Ok((job_id, text, state, client_id, selected_release)) = row else { return internal() };
            let mut unit: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
            if let Some(object) = unit.as_object_mut() {
                object.remove("_pickedManually"); object.remove("_submissionReviewHold"); object.remove("_retryAfter"); object.remove("_retryCount"); object.insert("manual".into(), json!(false));
            }
            // A blocked import with a client the worker can still poll resumes
            // the existing download so files are not fetched twice. Legacy or
            // otherwise unsupported identities are cleared for a fresh search;
            // imported files stay recorded and no library file is touched.
            let resumable = state == "blocked"
                && selected_release.is_some()
                && client_id.as_deref().is_some_and(soh_core::engine::is_supported_transfer_client);
            let changed = if resumable {
                conn.execute("UPDATE acquisition_job SET state='importing',message='Import retry requested.',updated=? WHERE id=?", params![soh_core::acquisition::now(), job_id])
            } else {
                conn.execute("UPDATE acquisition_job SET state='queued',message='Request queued for a fresh search.',client_id=NULL,selected_release=NULL,progress=0,unit=?,updated=? WHERE id=?", params![unit.to_string(), soh_core::acquisition::now(), job_id])
            };
            if changed.is_err() { return internal() }
        }
        search_result(&conn, catalog_id, identity, json!({"ok":true,"message":"Request queued for a fresh search."}))
    })
    .await
}

fn search_result(conn: &rusqlite::Connection, catalog: i64, request: i64, mut result: Value) -> Response {
    if soh_core::release_dates::reclassify_catalog(conn, catalog, &soh_core::calendar::today_utc()).is_err() {
        return internal();
    }
    if let Ok(message) = conn.query_row("SELECT j.message FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id
        WHERE s.request_id=? AND j.detached=0 AND j.state='unreleased' AND NOT EXISTS
        (SELECT 1 FROM acquisition_job a JOIN job_subscription b ON b.job_id=a.id WHERE b.request_id=s.request_id AND a.detached=0 AND a.state='queued') LIMIT 1",
        [request], |r| r.get::<_,String>(0)) {
        result["message"] = json!(message);
        result["status"] = json!("unreleased");
        result["count"] = json!(0);
    }
    Json(result).into_response()
}

/// `POST /api/requests/{identity}/remediate` — retry, manual search or
/// remove-and-blocklist for a failing request row (Radarr/Sonarr parity).
pub async fn remediate(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(action) = body.get("action").and_then(Value::as_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose retry, search or remove and blocklist.");
    };
    if !matches!(action, "retry" | "search" | "remove-blocklist") {
        return json_error(StatusCode::BAD_REQUEST, "Choose retry, search or remove and blocklist.");
    }
    let action = action.to_string();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return internal() };
        let catalog_id = match request_access(&conn, &user, identity, true) { Ok(v) => v, Err(r) => return r };
        let enabled = soh_core::engine::downloads_enabled(&conn).unwrap_or(false);
        if matches!(action.as_str(), "retry" | "search") && !enabled {
            return json_error(StatusCode::BAD_REQUEST, "Requests are paused. Ask an administrator to resume them.");
        }
        let mut statement = match conn.prepare("SELECT j.id,j.state,j.unit FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.detached=0 ORDER BY j.id") {
            Ok(v) => v, Err(_) => return internal()
        };
        let jobs: Vec<(i64, String, String)> = match statement.query_map([identity], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))) {
            Ok(rows) => match rows.collect::<Result<Vec<_>, _>>() { Ok(v) => v, Err(_) => return internal() },
            Err(_) => return internal(),
        };
        let now = soh_core::acquisition::now();
        match action.as_str() {
            "retry" => {
                let mut changed = 0usize;
                for (job_id, state_name, unit_text) in &jobs {
                    if matches!(state_name.as_str(), "retrying" | "waiting" | "blocked" | "failed" | "paused" | "manual" | "queued") {
                        let mut unit: Value = serde_json::from_str(unit_text).unwrap_or_else(|_| json!({}));
                        if let Some(object) = unit.as_object_mut() {
                            object.remove("_pickedManually"); object.remove("_submissionReviewHold"); object.remove("_retryAfter"); object.remove("_retryCount"); object.insert("manual".into(), json!(false));
                        }
                        let result = conn.execute("UPDATE acquisition_job SET state='queued',message='Manual retry requested.',client_id=NULL,selected_release=NULL,progress=0,unit=?,updated=? WHERE id=?", params![unit.to_string(), now, job_id]);
                        if result.is_err() { return internal() }
                        changed += 1;
                    }
                }
                if jobs.is_empty() {
                    let metadata: String = match conn.query_row("SELECT metadata FROM catalog WHERE id=?", [catalog_id], |row| row.get(0)) { Ok(v) => v, Err(_) => return internal() };
                    let mut item: Value = match serde_json::from_str(&metadata) { Ok(v) => v, Err(_) => return internal() };
                    item["catalogId"] = json!(catalog_id);
                    if soh_core::engine::enqueue(&conn, identity, &item, &soh_core::engine::EnqueueOptions::default()).is_err() { return internal() }
                    changed = 1;
                }
                search_result(&conn, catalog_id, identity, json!({"ok":true,"count":changed,"message":"Request queued for another search."}))
            }
            "search" => {
                let mut changed = 0usize;
                for (job_id, state_name, _) in &jobs {
                    if matches!(state_name.as_str(), "retrying" | "waiting" | "blocked" | "failed" | "paused" | "manual" | "queued" | "searching") {
                        let result = conn.execute("UPDATE acquisition_job SET state='queued',message='Manual search requested.',client_id=NULL,selected_release=NULL,progress=0,updated=? WHERE id=?", params![now, job_id]);
                        if result.is_err() { return internal() }
                        changed += 1;
                    }
                }
                search_result(&conn, catalog_id, identity, json!({"ok":true,"count":changed,"message":format!("Manual search queued for {changed} job(s).")}))
            }
            _ => {
                let mut blocked = 0usize;
                for (job_id, _, _) in &jobs {
                    if let Ok(release_id) = conn.query_row("SELECT id FROM acquisition_release WHERE job_id=? ORDER BY id DESC LIMIT 1", [job_id], |row| row.get::<_, i64>(0)) {
                        if soh_core::release_management::auto_block(&conn, *job_id, release_id).unwrap_or(false) { blocked += 1; }
                    }
                    let _ = soh_core::engine::remove(&conn, *job_id);
                }
                let has_state = conn
                    .query_row("SELECT 1 FROM sqlite_master WHERE type='table' AND name='request_state'", [], |_| Ok(()))
                    .is_ok();
                if has_state {
                    let _ = conn.execute("DELETE FROM request_state WHERE request_id=?", [identity]);
                }
                if conn.execute("DELETE FROM request WHERE id=?", [identity]).is_err() { return internal() }
                Json(json!({"ok":true,"blocked":blocked,"message":if blocked > 0 { format!("Request removed and {blocked} release(s) blocklisted. Existing library files were kept.") } else { "Request removed. No release was available to blocklist.".to_string() }})).into_response()
            }
        }
    })
    .await
}
