//! Administrative catalog action HTTP adapters.
//!
//! Filesystem-changing handlers only call core operations with verified files and
//! the real recycle-bin executor. Routes whose core still requires unavailable
//! provider or media-execution callbacks return 501 rather than reporting fake
//! per-file success.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path as FsPath, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::admin_routes::{administrator, json_error, parse_body};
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

fn catalog_item(conn: &rusqlite::Connection, identity: i64) -> Result<Option<Value>, String> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT metadata FROM catalog WHERE id=?",
            [identity],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    raw.map(|value| serde_json::from_str(&value).map_err(|error| error.to_string()))
        .transpose()
}

/// Library root from the running configuration, when configured.
pub(crate) fn library_root_of(config: &soh_core::config::Config) -> Option<PathBuf> {
    config
        .raw
        .pointer("/engine/library_root")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

pub(crate) fn roots(state: &AppState) -> Result<(PathBuf, Vec<PathBuf>), Response> {
    let root = state
        .config
        .raw
        .pointer("/engine/library_root")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                "Configure the video library root first.",
            )
        })?;
    let approved = soh_core::library_setup::LibrarySetup::new((*state.config).clone()).approved();
    Ok((root, approved))
}

fn imported_library_paths(
    conn: &rusqlite::Connection,
    catalog_id: i64,
) -> Result<Vec<String>, String> {
    let mut statement = conn
        .prepare("SELECT imported FROM acquisition_job WHERE catalog_id=? AND detached=0 AND imported IS NOT NULL")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([catalog_id], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    let mut paths = BTreeSet::new();
    for raw in rows {
        let value: Value = serde_json::from_str(&raw.map_err(|error| error.to_string())?)
            .map_err(|error| error.to_string())?;
        if value.get("root").and_then(Value::as_str) != Some("library")
            || value.get("existing").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        for path in value
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(path) = path.as_str() {
                paths.insert(path.to_string());
            }
        }
    }
    Ok(paths.into_iter().collect())
}

pub(crate) fn verified_media_paths(
    conn: &rusqlite::Connection,
    catalog_id: i64,
    root: &FsPath,
) -> Result<Vec<(String, PathBuf)>, Response> {
    let canonical_root = std::fs::canonicalize(root).map_err(|_| {
        json_error(
            StatusCode::BAD_REQUEST,
            "Configure an available library root first.",
        )
    })?;
    let paths = imported_library_paths(conn, catalog_id)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
    let mut out = Vec::new();
    for relative in paths {
        if FsPath::new(&relative).is_absolute()
            || FsPath::new(&relative)
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            continue;
        }
        let path = root.join(&relative);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() {
            continue;
        }
        let Ok(canonical) = std::fs::canonicalize(&path) else {
            continue;
        };
        if canonical.starts_with(&canonical_root) {
            out.push((relative, canonical))
        }
    }
    Ok(out)
}
fn digest_file(path: &FsPath) -> Result<String, Response> {
    let mut file = File::open(path).map_err(|_| {
        json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "A library file could not be read.",
        )
    })?;
    let mut sha = Sha256::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = file.read(&mut buf).map_err(|_| {
            json_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "A library file changed during review.",
            )
        })?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
    }
    Ok(format!("{:x}", sha.finalize()))
}
fn action_error(error: soh_core::video_library_actions::ActionError) -> Response {
    typed_error(error.status(), error.message())
}
fn safe_title(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '\"' | '<' | '>' | '|')
            {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim_matches('.')
        .to_string()
}

pub async fn audience_nfo(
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
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Title not found."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
        if !soh_core::content_policy::VIDEO.contains(&kind)
            || item.get("provider").and_then(Value::as_str) != Some("tmdb")
        {
            return json_error(StatusCode::BAD_REQUEST, "Only a verified movie or show rating can be exported.");
        }
        let Some(certification) = soh_core::content_policy::video_certification(&item) else {
            return json_error(StatusCode::BAD_REQUEST, "Refresh this title to get a verified US certificate before exporting.");
        };
        let tmdb = item.get("providerId").and_then(Value::as_str).unwrap_or("");
        if item.get("usRatingChecked").and_then(Value::as_bool) != Some(true)
            || tmdb.is_empty()
            || tmdb.len() > 13
            || tmdb.starts_with('0')
            || !tmdb.bytes().all(|byte| byte.is_ascii_digit())
        {
            return json_error(StatusCode::BAD_REQUEST, "Refresh this title to get a verified US certificate before exporting.");
        }
        fn xml(value: &str) -> String {
            value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
                .replace('"', "&quot;").replace('\'', "&apos;")
                .chars().filter(|character| !character.is_control() || matches!(character, '\t' | '\n' | '\r')).collect()
        }
        let node = if kind == "movie" { "movie" } else { "tvshow" };
        let title = xml(item.get("title").and_then(Value::as_str).unwrap_or(""));
        let body = format!("<?xml version='1.0' encoding='utf-8'?>\n<{node}><title>{title}</title><tmdbid>{tmdb}</tmdbid><mpaa>{certification}</mpaa></{node}>");
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "application/xml")
            .header(header::CONTENT_DISPOSITION, "attachment; filename=\"audience-preview.nfo\"")
            .body(Body::from(body))
            .unwrap()
    }).await
}

/// `POST /api/admin/catalog/{identity}/removal-preview`.
pub async fn removal_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let (root, approved) = match roots(&state) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "This title is no longer in the catalog.",
                );
            }
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let recycle = match soh_core::recycle_bin::RecycleBin::new(&conn, &root, approved) {
            Ok(recycle) => recycle,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let retention = match recycle.policy() {
            Ok(policy) => policy.retention_days,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let paths = match imported_library_paths(&conn, identity) {
            Ok(paths) => paths,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let mut files = Vec::new();
        for relative in paths {
            let relative_path = match soh_core::recycle_bin::relative_path(&relative) {
                Ok(path) => path,
                Err(error) => return typed_error(error.status(), error.message()),
            };
            let fingerprint = match soh_core::recycle_bin::fingerprint(&root.join(relative_path)) {
                Ok(value) => value,
                Err(error) => return typed_error(error.status(), error.message()),
            };
            files.push(soh_core::library_ops_web::RemovalFile {
                path: relative,
                fingerprint,
            });
        }
        match soh_core::library_ops_web::preview_removal(
            &conn,
            &actor,
            identity,
            reference,
            title,
            files,
            retention,
            soh_core::auth::now_secs(),
        ) {
            Ok(value) => Json(serde_json::to_value(value).unwrap_or(Value::Null)).into_response(),
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

/// `POST /api/admin/catalog/{identity}/remove-library`.
pub async fn remove_library(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(actor) => actor,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let plan_id = body
        .get("planId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let confirmation = body
        .get("confirmation")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (Some(plan_id), Some(confirmation)) = (plan_id, confirmation) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm a current removal preview and its exact title.",
        );
    };
    let (root, approved) = match roots(&state) {
        Ok(value) => value,
        Err(response) => return response,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => {
                return json_error(
                    StatusCode::NOT_FOUND,
                    "This title is no longer in the catalog.",
                );
            }
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let recycle = match soh_core::recycle_bin::RecycleBin::new(&conn, &root, approved) {
            Ok(recycle) => recycle,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        let now = soh_core::auth::now_secs();
        match soh_core::library_ops_web::execute_removal(
            &conn,
            &actor,
            identity,
            reference,
            title,
            &plan_id,
            &confirmation,
            now,
            |files, _days| {
                let inputs = files
                    .iter()
                    .map(|file| soh_core::recycle_bin::RecycleInput {
                        path: file.path.clone(),
                    })
                    .collect::<Vec<_>>();
                recycle
                    .recycle(&actor, identity, title, &inputs, now)
                    .map(Some)
                    .map_err(|error| match error.status() {
                        403 => soh_core::library_ops_web::LibraryOpsError::Forbidden(
                            error.message().into(),
                        ),
                        400 => soh_core::library_ops_web::LibraryOpsError::Invalid(
                            error.message().into(),
                        ),
                        409 => soh_core::library_ops_web::LibraryOpsError::Conflict(
                            error.message().into(),
                        ),
                        _ => soh_core::library_ops_web::LibraryOpsError::Internal(
                            error.message().into(),
                        ),
                    })
            },
        ) {
            Ok(value) => {
                let _ = soh_core::notifications::automation_event(
                    &conn,
                    "delete",
                    title,
                    "A title was removed from the library.",
                    Some(identity),
                    &format!("delete:{identity}:{}", crate::app::now_unix()),
                );
                Json(serde_json::to_value(value).unwrap_or(Value::Null)).into_response()
            }
            Err(error) => typed_error(error.status(), error.message()),
        }
    })
    .await
}

pub async fn organize_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    if !parse_body(&body).as_object().is_some_and(|o| o.is_empty()) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a configured destination folder.",
        );
    }
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(v)) => v,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Choose an existing title."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let title = item.get("title").and_then(Value::as_str).unwrap_or("");
        let paths = match verified_media_paths(&conn, identity, &root) {
            Ok(v) => v,
            Err(r) => return r,
        };
        if paths.is_empty() {
            return json_error(
                StatusCode::BAD_REQUEST,
                "No verified library media was found for this title.",
            );
        }
        let mut entries = Vec::new();
        for (relative, path) in paths {
            let parent = FsPath::new(&relative).parent().unwrap_or(FsPath::new(""));
            let ext = path.extension().and_then(|v| v.to_str()).unwrap_or("");
            let target = parent
                .join(format!("{}.{}", safe_title(title), ext))
                .to_string_lossy()
                .replace('\\', "/");
            if target == relative {
                continue;
            }
            let fp = match soh_core::recycle_bin::fingerprint(&path) {
                Ok(v) => v,
                Err(e) => return typed_error(e.status(), e.message()),
            };
            let sha = match digest_file(&path) {
                Ok(v) => v,
                Err(r) => return r,
            };
            entries.push(soh_core::video_library_actions::PlanEntry::new(
                relative,
                Some(target),
                fp,
                sha,
            ));
        }
        if entries.is_empty() {
            return Json(json!({"ok":true,"alreadyOrganized":true,"entries":[]})).into_response();
        }
        match soh_core::video_library_actions::create_plan(
            &conn,
            &actor,
            identity,
            title,
            soh_core::video_library_actions::Operation::Rename,
            entries,
            soh_core::auth::now_secs(),
        ) {
            Ok(p) => Json(
                json!({"planId":p.id,"entries":p.entries,"confirmation":title,"expires":p.expires}),
            )
            .into_response(),
            Err(e) => action_error(e),
        }
    })
    .await
}
pub async fn organize_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let (Some(plan), Some(confirm)) = (
        body.get("planId")
            .and_then(Value::as_str)
            .map(str::to_string),
        body.get("confirmation")
            .and_then(Value::as_str)
            .map(str::to_string),
    ) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Confirm a current filename preview and its exact title.",
        );
    };
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let title: Option<String> = conn
            .query_row("SELECT title FROM catalog WHERE id=?", [identity], |r| {
                r.get(0)
            })
            .optional()
            .unwrap_or(None);
        let Some(title) = title else {
            return json_error(StatusCode::NOT_FOUND, "Choose an existing title.");
        };
        let outcome = soh_core::video_library_actions::apply_plan(
            &conn,
            &actor,
            identity,
            &title,
            &plan,
            &confirm,
            soh_core::auth::now_secs(),
            &root.to_string_lossy(),
            |entries| {
                let mut moved = Vec::new();
                for entry in entries {
                    let target = entry.target.as_ref().ok_or_else(|| {
                        soh_core::video_library_actions::ActionError::Invalid(
                            "A destination is missing.".into(),
                        )
                    })?;
                    match soh_core::recycle_bin::execute_move(
                        &root,
                        FsPath::new(&entry.source),
                        FsPath::new(target),
                        entry.fingerprint,
                    ) {
                        Ok(_) => moved.push((entry.source.clone(), Some(target.clone()))),
                        Err(e) => {
                            for (old, new) in moved.iter().rev() {
                                if let Some(new) = new {
                                    let _ = soh_core::recycle_bin::execute_move(
                                        &root,
                                        FsPath::new(new),
                                        FsPath::new(old),
                                        soh_core::recycle_bin::fingerprint(&root.join(new))
                                            .unwrap_or([0; 6]),
                                    );
                                }
                            }
                            return Err(soh_core::video_library_actions::ActionError::Conflict(
                                e.message().into(),
                            ));
                        }
                    }
                }
                Ok(moved)
            },
        );
        match outcome {
            Ok(v) => {
                let _ = soh_core::notifications::automation_event(
                    &conn,
                    "rename",
                    &title,
                    "Library files were renamed or organised.",
                    Some(identity),
                    &format!("rename:{identity}:{}", crate::app::now_unix()),
                );
                Json(serde_json::to_value(v).unwrap()).into_response()
            }
            Err(e) => action_error(e),
        }
    })
    .await
}

pub async fn adoption_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let Some(request_id) = body
        .get("requestId")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
    else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose an approved request for these existing files.",
        );
    };
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};if conn.query_row("SELECT 1 FROM request WHERE id=? AND catalog_id=?",rusqlite::params![request_id,identity],|_|Ok(())).optional().ok().flatten().is_none(){return json_error(StatusCode::BAD_REQUEST,"Choose an approved request for these existing files.")}let item=match catalog_item(&conn,identity){Ok(Some(v))=>v,_=>return json_error(StatusCode::NOT_FOUND,"Choose an existing title.")};let title=item["title"].as_str().unwrap_or("");let paths=match verified_media_paths(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let mut entries=Vec::new();for(relative,path)in paths{let fp=match soh_core::recycle_bin::fingerprint(&path){Ok(v)=>v,Err(e)=>return typed_error(e.status(),&e.to_string())};let sha=match digest_file(&path){Ok(v)=>v,Err(r)=>return r};entries.push(soh_core::video_library_actions::PlanEntry::new(relative,None::<String>,fp,sha));}match soh_core::video_library_actions::create_plan(&conn,&actor,identity,title,soh_core::video_library_actions::Operation::Adopt,entries,soh_core::auth::now_secs()){Ok(p)=>Json(json!({"planId":p.id,"requestId":request_id,"files":p.entries,"confirmation":title,"message":"Review each file quality before adoption."})).into_response(),Err(e)=>action_error(e)}}).await
}
pub async fn adoption_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    _body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let _ = identity;
    json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "ffprobe is required to verify measured video resolution before adopting a baseline.",
    )
}

fn stable_path_id(relative: &str) -> String {
    let mut sha = Sha256::new();
    sha.update(relative.as_bytes());
    format!("{:x}", sha.finalize())
}

fn run_with_timeout(
    mut child: std::process::Child,
    seconds: u64,
    unavailable: &str,
    failed: &str,
) -> Result<(), Response> {
    let deadline = Instant::now() + Duration::from_secs(seconds);
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(json_error(StatusCode::UNPROCESSABLE_ENTITY, failed)),
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(25)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, unavailable));
            }
            Err(_) => return Err(json_error(StatusCode::SERVICE_UNAVAILABLE, unavailable)),
        }
    }
}

fn local_sidecars(
    conn: &rusqlite::Connection,
    identity: i64,
    root: &FsPath,
) -> Result<Vec<(String, String, String, PathBuf)>, Response> {
    let media = verified_media_paths(conn, identity, root)?;
    let mut items = Vec::new();
    for (relative, video) in media {
        let Some(parent) = video.parent() else {
            continue;
        };
        let Some(video_name) = video.file_name().and_then(|v| v.to_str()) else {
            continue;
        };
        let Ok(entries) = std::fs::read_dir(parent) else {
            continue;
        };
        for entry in entries.flatten().take(4096) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if soh_core::subtitles::parse_sidecar_name(video_name, &name).is_none()
                || !entry.file_type().is_ok_and(|v| v.is_file())
            {
                continue;
            }
            let side_relative = FsPath::new(&relative)
                .parent()
                .unwrap_or(FsPath::new(""))
                .join(&name)
                .to_string_lossy()
                .replace('\\', "/");
            items.push((
                stable_path_id(&side_relative),
                name,
                video_name.to_string(),
                entry.path(),
            ));
        }
    }
    items.sort_by(|a, b| a.1.cmp(&b.1));
    Ok(items)
}

pub async fn local_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let sidecars=match local_sidecars(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let items=sidecars.into_iter().filter_map(|(id,name,video,_)|{let parsed=soh_core::subtitles::parse_sidecar_name(&video,&name)?;Some(json!({"id":id,"name":name,"video":video,"language":parsed.language,"forced":parsed.forced,"hearingImpaired":parsed.hearing_impaired}))}).collect::<Vec<_>>();Json(json!({"items":items,"hasMore":false,"offset":0})).into_response()}).await
}
pub async fn local_subtitles_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let valid = body.as_object().is_some_and(|o| {
        o.keys()
            .all(|k| matches!(k.as_str(), "id" | "offset" | "timing" | "previewId"))
            && body
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            && body
                .get("offset")
                .and_then(Value::as_i64)
                .is_some_and(|v| (0..=100000).contains(&v))
            && body.get("timing").is_some()
    });
    if !valid {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a local subtitle and adjustment.",
        );
    }
    let wanted = body["id"].as_str().unwrap().to_string();
    let timing = body["timing"].clone();
    let preview = body
        .get("previewId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let choices=match local_sidecars(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let Some((_,name,_,path))=choices.into_iter().find(|v|v.0==wanted)else{return json_error(StatusCode::BAD_REQUEST,"The subtitle is no longer available. Refresh the file list.")};let metadata=match std::fs::metadata(&path){Ok(v) if v.len()>0&&v.len()<=4*1024*1024=>v,_=>return json_error(StatusCode::BAD_REQUEST,"Choose a readable SRT under 4 MB.")};let original=match std::fs::read(&path){Ok(v)=>v,Err(_)=>return json_error(StatusCode::BAD_REQUEST,"Choose a readable SRT under 4 MB.")};let corrected=match soh_core::audio_subtitle_web::adjust_subtitle_timing(&original,&timing){Ok(v)=>v,Err(e)=>return typed_error(e.status(),&e.to_string())};let mut hash=Sha256::new();hash.update(actor.id.to_le_bytes());hash.update(identity.to_le_bytes());hash.update(path.to_string_lossy().as_bytes());hash.update(metadata.len().to_le_bytes());hash.update(&original);hash.update(&corrected);let proof=format!("{:x}",hash.finalize());if preview.is_none(){let samples=match soh_core::audio_subtitle_web::review_samples(&original,&corrected){Ok(v)=>v,Err(e)=>return typed_error(e.status(),&e.to_string())};return Json(json!({"previewId":proof,"before":samples.before,"after":samples.after})).into_response()}if preview.as_deref()!=Some(&proof){return json_error(StatusCode::BAD_REQUEST,"The subtitle or adjustment changed. Preview again.")}let stem=FsPath::new(&name).file_stem().and_then(|v|v.to_str()).unwrap_or("subtitle");Json(json!({"filename":format!("{stem}.corrected.srt"),"content":String::from_utf8_lossy(&corrected)})).into_response()}).await
}
fn run_ffprobe(path: &FsPath) -> Result<Vec<u8>, Response> {
    let mut child=std::process::Command::new("ffprobe").args(["-v","error","-max_alloc","33554432","-protocol_whitelist","file","-format_whitelist","mov,matroska,webm,avi","-probesize","2000000","-analyzeduration","2000000","-select_streams","s","-show_entries","stream=index,codec_name:stream_tags=language:stream_disposition=forced,hearing_impaired","-of","json"]).arg(path).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().map_err(|_|json_error(StatusCode::SERVICE_UNAVAILABLE,"ffprobe is required for embedded subtitle discovery."))?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return Err(json_error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "ffprobe could not inspect this verified media file.",
                    ));
                }
                let mut out = Vec::new();
                if let Some(stdout) = child.stdout.take() {
                    stdout.take(192001).read_to_end(&mut out).ok();
                }
                if out.len() > 192000 {
                    return Err(json_error(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "The embedded subtitle list is too large.",
                    ));
                }
                return Ok(out);
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ffprobe timed out while inspecting embedded subtitles.",
                ));
            }
            Err(_) => {
                return Err(json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "ffprobe could not be executed.",
                ));
            }
        }
    }
}
fn embedded_choices(
    conn: &rusqlite::Connection,
    identity: i64,
    root: &FsPath,
) -> Result<Vec<(String, String, PathBuf)>, Response> {
    Ok(verified_media_paths(conn, identity, root)?
        .into_iter()
        .map(|(relative, path)| {
            let name = path
                .file_name()
                .and_then(|v| v.to_str())
                .unwrap_or("")
                .to_string();
            (stable_path_id(&relative), name, path)
        })
        .collect())
}

pub async fn embedded_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let choices = match embedded_choices(&conn, identity, &root) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let items = choices
            .into_iter()
            .map(|(id, name, _)| json!({"id":id,"name":name}))
            .collect::<Vec<_>>();
        Json(json!({"items":items,"offset":0,"hasMore":false})).into_response()
    })
    .await
}
fn extract_embedded(path: &FsPath, track: u16) -> Result<Value, Response> {
    let raw = run_ffprobe(path)?;
    let tracks = soh_core::audio_subtitle_web::parse_embedded_tracks(&raw)
        .map_err(|e| typed_error(e.status(), &e.to_string()))?;
    let Some(selected) = tracks.iter().find(|v| v.index == track) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Only embedded text tracks can be exported directly.",
        ));
    };
    if !selected.exportable {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Only embedded text tracks can be exported directly.",
        ));
    }
    let parent = path.parent().ok_or_else(|| {
        json_error(
            StatusCode::BAD_REQUEST,
            "The video changed. Refresh the file list.",
        )
    })?;
    let filename = format!("subtitle-track-{track}.srt");
    let target = parent.join(&filename);
    if target.exists() {
        return Err(json_error(
            StatusCode::CONFLICT,
            "That extracted subtitle already exists beside the video.",
        ));
    }
    let temporary = parent.join(format!(".{filename}.{}.tmp", std::process::id()));
    let child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-max_alloc",
            "33554432",
            "-protocol_whitelist",
            "file",
            "-format_whitelist",
            "mov,matroska,webm,avi",
            "-probesize",
            "2000000",
            "-analyzeduration",
            "2000000",
            "-i",
        ])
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
            "-y",
        ])
        .arg(&temporary)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "ffmpeg is required for embedded subtitle extraction.",
            )
        })?;
    if let Err(r) = run_with_timeout(
        child,
        25,
        "ffmpeg timed out while extracting embedded subtitles.",
        "The selected stream did not produce a valid SRT within the export limit.",
    ) {
        let _ = std::fs::remove_file(&temporary);
        return Err(r);
    }
    let content = std::fs::read(&temporary).map_err(|_| {
        json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The selected stream did not produce a valid SRT within the export limit.",
        )
    })?;
    if content.is_empty() || content.len() > 4 * 1024 * 1024 {
        let _ = std::fs::remove_file(&temporary);
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The selected stream did not produce a valid SRT within the export limit.",
        ));
    }
    std::fs::rename(&temporary, &target).map_err(|_| {
        json_error(
            StatusCode::CONFLICT,
            "The extracted subtitle could not be saved beside the video.",
        )
    })?;
    Ok(json!({"filename":filename,"content":String::from_utf8_lossy(&content)}))
}

pub async fn embedded_subtitles_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let body = parse_body(&body);
    let actions = if let Some(rows) = body.get("items").and_then(Value::as_array) {
        if rows.is_empty() || rows.len() > 20 {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Choose a verified video and embedded caption track.",
            );
        }
        rows.clone()
    } else {
        vec![body]
    };
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let choices = match embedded_choices(&conn, identity, &root) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let mut results = Vec::new();
        for action in &actions {
            let valid = action.as_object().is_some_and(|o| {
                o.keys()
                    .all(|k| matches!(k.as_str(), "video" | "offset" | "track"))
                    && action
                        .get("video")
                        .and_then(Value::as_str)
                        .is_some_and(|v| v.len() == 64)
                    && action
                        .get("offset")
                        .and_then(Value::as_i64)
                        .is_some_and(|v| (0..=100000).contains(&v))
            });
            if !valid {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose a verified video and embedded caption track.",
                );
            }
            let wanted = action["video"].as_str().unwrap();
            let Some((_, _, path)) = choices.iter().find(|v| v.0 == wanted) else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "The video changed. Refresh the file list.",
                );
            };
            if let Some(index) = action
                .get("track")
                .and_then(Value::as_u64)
                .filter(|v| *v < 1024)
            {
                match extract_embedded(path, index as u16) {
                    Ok(v) => results.push(v),
                    Err(r) => return r,
                }
            } else if action.get("track").is_none() && actions.len() == 1 {
                let raw = match run_ffprobe(path) {
                Ok(v) => v,
                Err(r) => return r,
            };
            let tracks = match soh_core::audio_subtitle_web::parse_embedded_tracks(&raw) {
                Ok(v) => v,
                Err(e) => return typed_error(e.status(), &e.to_string()),
            };
                return Json(json!({"tracks":tracks})).into_response();
            } else {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose a verified video and embedded caption track.",
                );
            }
        }
        if results.len() == 1 {
            Json(results.remove(0)).into_response()
        } else {
            Json(json!({"items":results})).into_response()
        }
    })
    .await
}
fn speech_proof(secret: &str, actor: i64, settings: &Value) -> String {
    let mut h = Sha256::new();
    h.update(secret);
    h.update(actor.to_le_bytes());
    h.update(settings.to_string());
    format!("{:x}", h.finalize())
}
fn audio_tracks(path: &FsPath) -> Result<Vec<Value>, Response> {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index:stream_tags=language:stream_disposition=comment",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .map_err(|_| {
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "ffprobe is required for speech subtitle discovery.",
            )
        })?;
    if !o.status.success() || o.stdout.len() > 96000 {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The video audio tracks could not be verified.",
        ));
    }
    let v: Value = serde_json::from_slice(&o.stdout).map_err(|_| {
        json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "The video audio tracks could not be verified.",
        )
    })?;
    let rows = v["streams"]
        .as_array()
        .filter(|v| v.len() <= 60)
        .ok_or_else(|| {
            json_error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "The video audio tracks could not be verified.",
            )
        })?;
    Ok(rows.iter().filter_map(|r|r["index"].as_u64().filter(|v|*v<1024).map(|index|json!({"index":index,"language":r["tags"]["language"].as_str().unwrap_or("").chars().take(8).collect::<String>(),"commentary":r["disposition"]["comment"]==1}))).collect())
}
fn speech_transcribe(
    path: &FsPath,
    track: u64,
    start: u64,
    seconds: u64,
    language: &str,
    settings: &Value,
) -> Result<String, Response> {
    let tmp = path
        .parent()
        .unwrap()
        .join(format!(".speech-{}.wav", std::process::id()));    let child = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-threads",
            "1",
            "-ss",
            &start.to_string(),
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            &format!("0:{track}"),
            "-vn",
            "-sn",
            "-dn",
            "-t",
            &seconds.to_string(),
            "-ac",
            "1",
            "-ar",
            "16000",
            "-af",
            "aresample=async=1:first_pts=0",
            "-map_metadata",
            "-1",
            "-c:a",
            "pcm_s16le",
            "-fs",
            "3840045",
            "-f",
            "wav",
            "-y",
        ])
        .arg(&tmp)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "ffmpeg is required for speech subtitle extraction.",
            )
        })?;
    if let Err(r) = run_with_timeout(
        child,
        22,
        "ffmpeg timed out while preparing the speech clip.",
        "No usable audio was available within that clip.",
    ) {
        let _ = std::fs::remove_file(&tmp);
        return Err(r);
    }
    let audio = std::fs::read(&tmp).map_err(|_| {
        json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "No usable audio was available within that clip.",
        )
    })?;
    if audio.len() < 300 || audio.len() > 3_840_100 {
        let _ = std::fs::remove_file(&tmp);
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "No usable audio was available within that clip.",
        ));
    }
    let url = settings["url"].as_str().unwrap_or("").trim_end_matches('/');
    let model = settings["model"].as_str().unwrap_or("whisper-1");
    if model.is_empty()
        || model.len() > 120
        || !model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.:/-".contains(&b))
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Enter a supported speech model ID.",
        ));
    }
    let command = settings["command"].as_str().unwrap_or("").trim();
    let raw = if url.is_empty() && !command.is_empty() {
        let output = path
            .parent()
            .unwrap()
            .join(format!(".speech-{}.srt", std::process::id()));
        let _ = std::fs::remove_file(&output);
        let child = Command::new("sh")
            .args([
                "-c",
                &format!("{{ {command}; }} > \"$SOH_SRT_OUTPUT\""),
            ])
            .env("SOH_AUDIO_PATH", &tmp)
            .env("SOH_SRT_OUTPUT", &output)
            .env("SOH_LANGUAGE", language)
            .env("SOH_MODEL", model)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| {
                let _ = std::fs::remove_file(&tmp);
                json_error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The configured Whisper command could not start.",
                )
            })?;
        if let Err(response) = run_with_timeout(
            child,
            50,
            "The Whisper command timed out while generating subtitles.",
            "The Whisper command did not produce a valid timed SRT.",
        ) {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::remove_file(&output);
            return Err(response);
        }
        let _ = std::fs::remove_file(&tmp);
        let raw = std::fs::read(&output).unwrap_or_default();
        let _ = std::fs::remove_file(&output);
        if raw.len() < 8 || raw.len() > 4_000_000 {
            return Err(json_error(
                StatusCode::BAD_GATEWAY,
                "The Whisper command did not produce a valid timed SRT.",
            ));
        }
        raw
    } else {
        let _ = std::fs::remove_file(&tmp);
        let boundary = format!("soh{}", std::process::id());
        let mut form = Vec::new();
        for (name, value) in [
            ("model", model),
            ("response_format", "srt"),
            ("language", language),
        ] {
            if !value.is_empty() {
                write!(
                    &mut form,
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .unwrap()
            }
        }
        write!(&mut form,"--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"speech-clip.wav\"\r\nContent-Type: audio/wav\r\n\r\n").unwrap();
        form.extend_from_slice(&audio);
        write!(&mut form, "\r\n--{boundary}--\r\n").unwrap();
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout(Duration::from_secs(55))
            .build();
        let mut req = agent.post(&format!("{url}/audio/transcriptions")).set(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        );
        if let Some(key) = settings["api_key"].as_str().filter(|v| !v.is_empty()) {
            req = req.set("Authorization", &format!("Bearer {key}"))
        }
        let response = req.send_bytes(&form).map_err(|_| {
            json_error(
                StatusCode::BAD_GATEWAY,
                "The speech server did not return a valid timed SRT.",
            )
        })?;
        let mut raw = Vec::new();
        response
            .into_reader()
            .take(4_194_305)
            .read_to_end(&mut raw)
            .map_err(|_| {
                json_error(
                    StatusCode::BAD_GATEWAY,
                    "The speech server did not return a valid timed SRT.",
                )
            })?;
        raw
    };
    let shifted = soh_core::audio_subtitle_web::adjust_subtitle_timing(
        &raw,
        &json!({"offsetMs":start*1000,"fromFps":"same","toFps":"same"}),
    )
    .map_err(|_| {
        json_error(
            StatusCode::BAD_GATEWAY,
            "The speech provider did not return a valid timed SRT.",
        )
    })?;
    String::from_utf8(shifted).map_err(|_| {
        json_error(
            StatusCode::BAD_GATEWAY,
            "The speech provider did not return a valid timed SRT.",
        )
    })
}

pub async fn speech_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let config = state.connections.lock().await.raw_config();
    let settings = config["services"]["speech"].clone();
    let speech_ready = settings
        .get("url")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.trim().is_empty())
        || settings
            .get("command")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.trim().is_empty());
    if !speech_ready {
        return json_error(
        StatusCode::SERVICE_UNAVAILABLE,
            "Connect an SRT-capable Whisper speech server or configure a Whisper command under Connections first.",
        );
    }
    let body = parse_body(&body);
    let valid = body.as_object().is_some_and(|o| {
        o.keys().all(|k| {
            matches!(
                k.as_str(),
                "video" | "offset" | "track" | "start" | "seconds" | "language" | "connection"
    )
        }) && body
            .get("video")
            .and_then(Value::as_str)
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            && body
                .get("offset")
                .and_then(Value::as_i64)
                .is_some_and(|v| (0..=100000).contains(&v))
    });
    if !valid {
        return json_error(StatusCode::BAD_REQUEST, "Choose a verified video file.");
    }
    let selected = body.get("track").is_some();
    if selected
        && !(body
            .get("track")
            .and_then(Value::as_u64)
            .is_some_and(|v| v < 1024)
            && body
                .get("start")
                .and_then(Value::as_u64)
                .is_some_and(|v| v <= 43199)
            && body
                .get("seconds")
                .and_then(Value::as_u64)
                .is_some_and(|v| (1..=120).contains(&v))
            && body
                .get("language")
                .and_then(Value::as_str)
                .is_some_and(|v| {
                    v.is_empty() || (v.len() == 2 && v.bytes().all(|b| b.is_ascii_lowercase()))
                })
            && body.get("connection").and_then(Value::as_str)
                == Some(&speech_proof(
                    &state.config.session_secret,
                    actor.id,
                    &settings,
                )))
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose an audio track, language, and clip up to 120 seconds.",
        );
    }
    let wanted = body["video"].as_str().unwrap().to_string();
    let db = state.db.clone();
    let (root, _) = match roots(&state) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let secret = state.config.session_secret.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let choices=match embedded_choices(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let Some((_,_,path))=choices.into_iter().find(|v|v.0==wanted)else{return json_error(StatusCode::BAD_REQUEST,"The video changed. Refresh the file list.")};let tracks=match audio_tracks(&path){Ok(v)=>v,Err(r)=>return r};if !selected{return Json(json!({"configured":true,"tracks":tracks,"connection":speech_proof(&secret,actor.id,&settings)})).into_response()}let track=body["track"].as_u64().unwrap();if !tracks.iter().any(|v|v["index"]==track){return json_error(StatusCode::BAD_REQUEST,"Choose an available audio track.")}let start=body["start"].as_u64().unwrap();match speech_transcribe(&path,track,start,body["seconds"].as_u64().unwrap(),body["language"].as_str().unwrap(),&settings){Ok(content)=>Json(json!({"filename":format!("speech-{start}.srt"),"content":content})).into_response(),Err(r)=>r}}).await
}
fn canonical_episodes(item: &Value, season: i64) -> BTreeMap<i64, (Value, String, Option<String>)> {
    let mut out = BTreeMap::new();
    for row in item
        .get("canonicalEpisodes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|r| r.get("season").and_then(Value::as_i64) == Some(season))
    {
        if let (Some(number), Some(id)) =
            (row.get("episode").and_then(Value::as_i64), row.get("id"))
        {
            out.insert(
                number,
                (
                    id.clone(),
                    row.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    row.get("airDate")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                ),
            );
        }
    }
    out
}
fn numbering_item(conn: &rusqlite::Connection, identity: i64) -> Result<Value, Response> {
    let item = catalog_item(conn, identity)
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Choose an existing title."))?;
    if item.get("provider").and_then(Value::as_str) != Some("tmdb")
        || !matches!(
            item.get("kind").and_then(Value::as_str),
            Some("tv" | "anime")
        )
    {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a catalog television series.",
        ));
    }
    Ok(item)
}
pub async fn numbering_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<BTreeMap<String, String>>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let season = query
        .get("season")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let db = state.db.clone();
    blocking(move||{let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let item=match numbering_item(&conn,identity){Ok(v)=>v,Err(r)=>return r};let canonical=canonical_episodes(&item,season);if canonical.is_empty(){return json_error(StatusCode::SERVICE_UNAVAILABLE,"Canonical TMDB episode metadata is not stored; configure a TMDB API key and refresh this title.")}if soh_core::episode_numbering::initialize(&conn).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}let mut stored=BTreeMap::new();if let Ok(mut stmt)=conn.prepare("SELECT episode,payload FROM episode_numbering WHERE catalog_id=? AND season=?"){if let Ok(rows)=stmt.query_map(rusqlite::params![identity,season],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))){for row in rows.flatten(){stored.insert(row.0,serde_json::from_str::<Value>(&row.1).unwrap_or(Value::Null));}}}let items=canonical.iter().map(|(number,(id,name,date))|json!({"number":number,"season":season,"name":name,"airDate":date,"mapping":stored.get(number).filter(|v|v.get("canonicalId")==Some(id)).cloned().unwrap_or(json!({})),"canMap":true})).collect::<Vec<_>>();Json(json!({"items":items,"page":1,"totalPages":1,"total":items.len(),"hasMore":false,"season":season,"revision":soh_core::episode_numbering::revision(&conn,identity).unwrap_or_else(|_|"default".into()),"title":item["title"],"canonicalProvider":"TMDB","seasons":item.get("seasonList").cloned().unwrap_or(json!([]))})).into_response()}).await
}
pub async fn numbering_save(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<BTreeMap<String, String>>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let season = query
        .get("season")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let body = parse_body(&body);
    let expected = body
        .get("revision")
        .and_then(Value::as_str)
        .map(str::to_string);
    let mappings = body.get("mappings").cloned();
    let (Some(expected), Some(mappings)) = (expected, mappings) else {
        return json_error(StatusCode::BAD_REQUEST, "Check the numbering preview.");
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let item=match numbering_item(&conn,identity){Ok(v)=>v,Err(r)=>return r};let rows=canonical_episodes(&item,season);let canonical=rows.iter().map(|(k,v)|(*k,v.0.clone())).collect();let dates=rows.iter().filter_map(|(k,v)|v.2.clone().map(|d|(*k,d))).collect();match soh_core::episode_numbering::save(&conn,identity,season,&mappings,&canonical,&expected,Some(&dates)){Ok(revision)=>Json(json!({"ok":true,"revision":revision,"message":"Episode numbering saved. Canonical files were kept."})).into_response(),Err(e)=>json_error(StatusCode::BAD_REQUEST,&e)}}).await
}
pub async fn numbering_groups(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match numbering_item(&conn, identity) {
            Ok(v) => v,
            Err(r) => return r,
        };
        Json(json!({"items":item.get("episodeGroups").cloned().unwrap_or(json!([]))}))
            .into_response()
    })
    .await
}
pub async fn numbering_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let _user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let requested = parse_body(&body);
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let item = match numbering_item(&conn, identity) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let groups = item.get("episodeGroups").and_then(Value::as_array).cloned().unwrap_or_default();
        let wanted = requested.get("groupId").or_else(|| requested.get("id")).and_then(Value::as_str).unwrap_or("");
        let Some(group) = groups.into_iter().find(|group| group.get("id").and_then(Value::as_str) == Some(wanted)) else {
            return json_error(StatusCode::NOT_FOUND, "Choose a stored canonical episode group. Refresh TMDB metadata when no group is available.");
        };
        Json(json!({"identity":identity,"groupId":wanted,"previewOnly":true,"group":group})).into_response()
    }).await
}

#[derive(Clone)]
struct CatalogAudienceProfile {
    provider: String,
    base: String,
    identity: String,
    token: String,
}
fn audience_profile(config: &Value, provider: &str) -> Result<CatalogAudienceProfile, Response> {
    if !matches!(provider, "plex" | "jellyfin" | "emby") {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Choose a supported audience server.",
        ));
    }
    let p = &config["media_providers"][provider];
    let identity = p
        .get("server_id")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Connect the media server and configure its administrator credential first.",
            )
        })?;
    let key = if provider == "plex" {
        "token"
    } else {
        "api_key"
    };
    let token = config["user_directory"][provider]
        .get(key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Connect the media server and configure its administrator credential first.",
            )
        })?;
    let base = if provider == "plex" {
        config["services"]["plex"]
            .get("url")
            .and_then(Value::as_str)
            .or_else(|| p.get("url").and_then(Value::as_str))
    } else {
        p.get("url").and_then(Value::as_str)
    }
    .filter(|v| v.starts_with("http://") || v.starts_with("https://"))
    .ok_or_else(|| {
        json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "The media-server address is not configured.",
        )
    })?;
    Ok(CatalogAudienceProfile {
        provider: provider.into(),
        base: base.trim_end_matches('/').into(),
        identity: identity.into(),
        token: token.into(),
    })
}
fn plex_xml(raw: &str) -> Option<Value> {
    fn attr(tag: &str, key: &str) -> Option<String> {
        let n = format!("{key}=\"");
        let s = tag.find(&n)? + n.len();
        let e = tag[s..].find('"')? + s;
        Some(tag[s..e].into())
    }
    let root = raw.split('>').next()?;
    let machine = attr(root, "machineIdentifier");
    let mut rows = Vec::new();
    for marker in ["<Video ", "<Directory "] {
        for tail in raw.split(marker).skip(1) {
            let tag = tail.split('>').next().unwrap_or("");
            let mut row = json!({"ratingKey":attr(tag,"ratingKey"),"type":attr(tag,"type"),"contentRating":attr(tag,"contentRating"),"Guid":[],"Field":[]});
            let close = if marker.contains("Video") {
                "</Video>"
            } else {
                "</Directory>"
            };
            let block = tail.split(close).next().unwrap_or("");
            for g in block.split("<Guid ").skip(1) {
                if let Some(id) = attr(g.split('>').next().unwrap_or(""), "id") {
                    row["Guid"].as_array_mut().unwrap().push(json!({"id":id}))
                }
            }
            for f in block.split("<Field ").skip(1) {
                let t = f.split('>').next().unwrap_or("");
                row["Field"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"name":attr(t,"name"),"locked":attr(t,"locked")}))
            }
            rows.push(row)
        }
    }
    Some(json!({"MediaContainer":{"machineIdentifier":machine,"Metadata":rows}}))
}
fn media_call(
    p: &CatalogAudienceProfile,
    method: &str,
    path: &str,
    query: &[(&str, String)],
    body: Option<&Value>,
    auth: bool,
) -> Result<Option<Value>, Response> {
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(12))
        .build();
    let mut req = agent
        .request(method, &format!("{}{}", p.base, path))
        .set("Accept", "application/json");
    if auth {
        if p.provider == "plex" {
            req = req
                .set("X-Plex-Token", &p.token)
                .set("X-Plex-Client-Identifier", "storiesonhand-ratings")
        } else {
            req=req.set("X-Emby-Token",&p.token).set("Authorization",&format!("MediaBrowser Client=\"Stories on Hand\", Device=\"Stories on Hand Web\", DeviceId=\"storiesonhand-ratings\", Version=\"0.1\", Token=\"{}\"",p.token))
        }
    }
    for (k, v) in query {
        req = req.query(k, v)
    }
    let result = if let Some(v) = body {
        req.send_json(v.clone())
    } else {
        req.call()
    };
    let response = match result {
        Ok(v) if matches!(v.status(), 200 | 204) => v,
        Err(ureq::Error::Transport(_)) => {
            return Err(json_error(
                StatusCode::BAD_GATEWAY,
                "The media server did not return a usable response.",
            ));
        }
        _ => {
            return Err(json_error(
                StatusCode::BAD_GATEWAY,
                "The media server rejected the operation. Check its connection and permissions.",
            ));
        }
    };
    if method != "GET" || response.status() == 204 {
        return Ok(None);
    }
    let mut raw = String::new();
    response
        .into_reader()
        .take(2_000_001)
        .read_to_string(&mut raw)
        .map_err(|_| {
            json_error(
                StatusCode::BAD_GATEWAY,
                "The media server did not return a usable response.",
            )
        })?;
    if raw.len() > 2_000_000 {
        return Err(json_error(
            StatusCode::BAD_GATEWAY,
            "The media server returned too much data.",
        ));
    }
    serde_json::from_str(&raw)
        .ok()
        .or_else(|| {
            if p.provider == "plex" {
                plex_xml(&raw)
            } else {
                None
            }
        })
        .map(Some)
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_GATEWAY,
                "The media server did not return a usable response.",
            )
        })
}
fn verify_media_server(p: &CatalogAudienceProfile) -> Result<(), Response> {
    let (path, value) = if p.provider == "plex" {
        ("/identity", "machineIdentifier")
    } else {
        ("/System/Info/Public", "Id")
    };
    let data = media_call(p, "GET", path, &[], None, false)?.unwrap();
    let observed = if p.provider == "plex" {
        data["MediaContainer"].get(value)
    } else {
        data.get(value)
    }
    .and_then(Value::as_str);
    if observed != Some(&p.identity) {
        return Err(json_error(
            StatusCode::BAD_GATEWAY,
            "The configured media server no longer matches its saved identity.",
        ));
    }
    Ok(())
}
fn external_ref(item: &Value) -> Option<(&'static str, String)> {
    if let Some(v) = item
        .get("tmdbId")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .map(|v| v.to_string())
        .or_else(|| {
            (item.get("provider").and_then(Value::as_str) == Some("tmdb"))
                .then(|| {
                    item.get("providerId")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .flatten()
        })
    {
        return Some(("tmdb", v));
    }
    if let Some(v) = item
        .get("imdbId")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    {
        return Some(("imdb", v.into()));
    }
    item.get("tvdbId")
        .and_then(Value::as_i64)
        .filter(|v| *v > 0)
        .map(|v| ("tvdb", v.to_string()))
}
fn plan_audience(
    p: &CatalogAudienceProfile,
    item: &Value,
) -> Result<(Value, String, String), Response> {
    verify_media_server(p)?;
    let target = item
        .get("usRating")
        .or_else(|| item.get("certification"))
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_REQUEST,
                "This title does not have a verified US video certificate.",
            )
        })?;
    let (source, id) = external_ref(item).ok_or_else(|| {
        json_error(
            StatusCode::BAD_REQUEST,
            "This title does not have a verified external identity.",
        )
    })?;
    if p.provider == "plex" {
        let guid = format!("{source}://{id}");
        let search = media_call(
            p,
            "GET",
            "/library/all",
            &[
                ("guid", guid.clone()),
                ("includeGuids", "1".into()),
                ("includeFields", "1".into()),
            ],
            None,
            true,
        )?
        .unwrap();
        let matches = search["MediaContainer"]["Metadata"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| {
                r["Guid"]
                    .as_array()
                    .is_some_and(|g| g.iter().any(|v| v["id"] == guid))
            })
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Exactly one Plex title must match. Refresh the Plex library inventory or resolve duplicate editions.",
            ));
        }
        let key = matches[0]["ratingKey"]
            .as_str()
            .filter(|v| v.bytes().all(|b| b.is_ascii_digit()))
            .ok_or_else(|| {
                json_error(
                    StatusCode::BAD_GATEWAY,
                    "Plex did not verify the exact title identity.",
                )
            })?
            .to_string();
        let endpoint = format!("/library/metadata/{key}");
        let detail = media_call(
            p,
            "GET",
            &endpoint,
            &[("includeGuids", "1".into()), ("includeFields", "1".into())],
            None,
            true,
        )?
        .unwrap();
        let row = detail["MediaContainer"]["Metadata"]
            .as_array()
            .and_then(|v| v.first())
            .ok_or_else(|| {
                json_error(
                    StatusCode::BAD_GATEWAY,
                    "Plex did not verify the exact title identity.",
                )
            })?;
        let existing = row["contentRating"]
            .as_str()
            .filter(|v| !v.is_empty())
            .map(str::to_string);
        if existing.as_deref().is_some_and(|v| v != target) {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Plex already has a different rating. Review it in Plex instead of overwriting it.",
            ));
        }
        let locked = row["Field"].as_array().is_some_and(|v| {
            v.iter().any(|f| {
                f["name"] == "contentRating" && matches!(f["locked"].as_str(), Some("1" | "true"))
            })
        });
        if locked && existing.as_deref() != Some(target) {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Plex has locked this title’s rating.",
            ));
        }
        return Ok((
            json!({"currentRating":existing,"rating":target,"alreadyApplied":existing.as_deref()==Some(target)}),
            endpoint,
            key,
        ));
    }
    let provider_name = if source == "tmdb" {
        "Tmdb"
    } else if source == "imdb" {
        "Imdb"
    } else {
        "Tvdb"
    };
    let data = media_call(
        p,
        "GET",
        "/Items",
        &[
            ("AnyProviderIdEquals", format!("{provider_name}.{id}")),
            ("Recursive", "true".into()),
            (
                "IncludeItemTypes",
                if item["kind"] == "movie" {
                    "Movie".into()
                } else {
                    "Series".into()
                },
            ),
            ("Fields", "ProviderIds,OfficialRating".into()),
        ],
        None,
        true,
    )?
    .unwrap();
    let rows = data["Items"].as_array().cloned().unwrap_or_default();
    if rows.len() != 1 {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Exactly one media-server title must match this external identity.",
        ));
    }
    let key = rows[0]["Id"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            json_error(
                StatusCode::BAD_GATEWAY,
                "The media server did not verify the exact title identity.",
            )
        })?
        .to_string();
    let existing = rows[0]["OfficialRating"]
        .as_str()
        .filter(|v| !v.is_empty())
        .map(str::to_string);
    if existing.as_deref().is_some_and(|v| v != target) {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "The media server already has a different rating. Review it there instead of overwriting it.",
        ));
    }
    Ok((
        json!({"currentRating":existing,"rating":target,"alreadyApplied":existing.as_deref()==Some(target)}),
        format!("/Items/{key}"),
        key,
    ))
}
fn audience_preview(
    secret: &str,
    actor: i64,
    identity: i64,
    provider: &str,
    key: &str,
    changes: &Value,
) -> String {
    let mut h = Sha256::new();
    h.update(secret.as_bytes());
    h.update(actor.to_le_bytes());
    h.update(identity.to_le_bytes());
    h.update(provider.as_bytes());
    h.update(key.as_bytes());
    h.update(changes.to_string());
    format!("{:x}", h.finalize())
}

pub async fn unavailable_sync_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let config = state.connections.lock().await.raw_config();
    let profile = match audience_profile(&config, &provider) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    let secret = state.config.session_secret.clone();
    blocking(move || {
        let conn = match db.read() {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(v)) => v,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Choose an existing title."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let (changes, _, key) = match plan_audience(&profile, &item) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let preview = audience_preview(&secret, actor.id, identity, &provider, &key, &changes);
        Json(json!({"provider":provider,"changes":changes,"preview":preview})).into_response()
    })
    .await
}
pub async fn unavailable_sync_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
    body: Bytes,
) -> Response {
    let actor = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    if body.as_object().is_none_or(|o| o.len() != 1)
        || body.get("preview").and_then(Value::as_str).is_none()
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Preview this audience change before confirming it.",
        );
    }
    let supplied = body["preview"].as_str().unwrap().to_string();
    let config = state.connections.lock().await.raw_config();
    let profile = match audience_profile(&config, &provider) {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    let secret = state.config.session_secret.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let item=match catalog_item(&conn,identity){Ok(Some(v))=>v,_=>return json_error(StatusCode::NOT_FOUND,"Choose an existing title.")};let (changes,endpoint,key)=match plan_audience(&profile,&item){Ok(v)=>v,Err(r)=>return r};if supplied!=audience_preview(&secret,actor.id,identity,&provider,&key,&changes){return json_error(StatusCode::BAD_REQUEST,"This preview has expired or the media-server title changed. Preview again.")}if !changes["alreadyApplied"].as_bool().unwrap_or(false){if provider=="plex"{if let Err(r)=media_call(&profile,"PUT",&endpoint,&[("contentRating",changes["rating"].as_str().unwrap().into())],None,true){return r}}else{let mut current=match media_call(&profile,"GET",&endpoint,&[],None,true){Ok(Some(v))=>v,Ok(None)=>json!({}),Err(r)=>return r};current["OfficialRating"]=changes["rating"].clone();if let Err(r)=media_call(&profile,"POST",&endpoint,&[],Some(&current),true){return r}}}let (confirmed,_,_)=match plan_audience(&profile,&item){Ok(v)=>v,Err(r)=>return r};if !confirmed["alreadyApplied"].as_bool().unwrap_or(false){return json_error(StatusCode::BAD_GATEWAY,"The media server has not confirmed the new rating. Check the title before retrying.")}Json(json!({"ok":true,"message":format!("{} confirmed the title rating. This did not change any user restrictions.",if provider=="plex"{"Plex"}else if provider=="jellyfin"{"Jellyfin"}else{"Emby"})})).into_response()}).await
}

/// `POST /api/admin/catalog/{identity}/request-for`.
pub async fn request_for(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(member_id) = body
        .as_object()
        .filter(|object| object.len() == 1)
        .and_then(|object| object.get("memberId"))
        .and_then(Value::as_i64)
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose one member.");
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let item = match catalog_item(&conn, identity) {
            Ok(Some(item)) => item,
            Ok(None) => return json_error(StatusCode::NOT_FOUND, "Search for this title again."),
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if item.get("provider").and_then(Value::as_str) == Some("free-source") {
            return json_error(StatusCode::BAD_REQUEST, "The member must confirm the publisher terms for this edition.");
        }
        let recipient: Option<(bool, bool)> = conn.query_row(
            "SELECT can_request,is_admin FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",
            [member_id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional().unwrap_or(None);
        let Some((can_request, is_admin)) = recipient else { return json_error(StatusCode::BAD_REQUEST, "Choose one member.") };
        let principal = match soh_core::library::Principal::new(member_id, can_request, is_admin) {
            Ok(value) => value,
            Err(error) => return typed_error(error.status(), error.message()),
        };
        match soh_core::library::Library::new(&conn).request(&principal, identity, "standard", "any", None, None) {
            Ok(request_id) => {
                let status = soh_core::request_policy::state(&conn, request_id).unwrap_or_else(|_| "pending".into());
                (StatusCode::CREATED, Json(json!({"id":request_id,"status":status,"message":if status == "approved" { "Request saved for this member." } else { "Request is pending." }}))).into_response()
            }
            Err(error) => typed_error(error.status(), error.message()),
        }
    }).await
}
