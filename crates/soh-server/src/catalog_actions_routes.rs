//! Administrative catalog action HTTP adapters.
//!
//! Filesystem-changing handlers only call core operations with verified files and
//! the real recycle-bin executor. Routes whose core still requires unavailable
//! provider or media-execution callbacks return 501 rather than reporting fake
//! per-file success.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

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

fn roots(state: &AppState) -> Result<(PathBuf, Vec<PathBuf>), Response> {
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

fn verified_media_paths(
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
        let conn = match db.read() {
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
        let conn = match db.read() {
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
            Ok(value) => Json(serde_json::to_value(value).unwrap_or(Value::Null)).into_response(),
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
        let conn = match db.read() {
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
        let conn = match db.read() {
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
            Ok(v) => Json(serde_json::to_value(v).unwrap()).into_response(),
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
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};if conn.query_row("SELECT 1 FROM request WHERE id=? AND catalog_id=?",rusqlite::params![request_id,identity],|_|Ok(())).optional().ok().flatten().is_none(){return json_error(StatusCode::BAD_REQUEST,"Choose an approved request for these existing files.")}let item=match catalog_item(&conn,identity){Ok(Some(v))=>v,_=>return json_error(StatusCode::NOT_FOUND,"Choose an existing title.")};let title=item["title"].as_str().unwrap_or("");let paths=match verified_media_paths(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let mut entries=Vec::new();for(relative,path)in paths{let fp=match soh_core::recycle_bin::fingerprint(&path){Ok(v)=>v,Err(e)=>return typed_error(e.status(),e.message())};let sha=match digest_file(&path){Ok(v)=>v,Err(r)=>return r};entries.push(soh_core::video_library_actions::PlanEntry::new(relative,None::<String>,fp,sha));}match soh_core::video_library_actions::create_plan(&conn,&actor,identity,title,soh_core::video_library_actions::Operation::Adopt,entries,soh_core::auth::now_secs()){Ok(p)=>Json(json!({"planId":p.id,"requestId":request_id,"files":p.entries,"confirmation":title,"message":"Review each file quality before adoption."})).into_response(),Err(e)=>action_error(e)}}).await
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
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let media=match verified_media_paths(&conn,identity,&root){Ok(v)=>v,Err(r)=>return r};let mut items=Vec::new();for(relative,video)in media{let Some(parent)=video.parent()else{continue};let Some(video_name)=video.file_name().and_then(|v|v.to_str())else{continue};let Ok(entries)=std::fs::read_dir(parent)else{continue};for entry in entries.flatten().take(4096){let name=entry.file_name().to_string_lossy().into_owned();let Some(parsed)=soh_core::subtitles::parse_sidecar_name(video_name,&name)else{continue};if entry.file_type().is_ok_and(|v|v.is_file()){items.push(json!({"id":format!("{}:{}",relative,name),"name":name,"video":video_name,"language":parsed.language,"forced":parsed.forced,"hearingImpaired":parsed.hearing_impaired}))}}}Json(json!({"items":items,"hasMore":false,"offset":0})).into_response()}).await
}
pub async fn local_subtitles_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_identity): Path<i64>,
    _body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "A local subtitle timing editor (ffmpeg) is not installed or configured.",
    )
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
        let media = match verified_media_paths(&conn, identity, &root) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let mut items = Vec::new();
        for (relative, path) in media {
            let raw = match run_ffprobe(&path) {
                Ok(v) => v,
                Err(r) => return r,
            };
            let tracks = match soh_core::audio_subtitle_web::parse_embedded_tracks(&raw) {
                Ok(v) => v,
                Err(e) => return typed_error(e.status(), &e.to_string()),
            };
            for track in tracks {
                items.push(json!({"video":relative,"track":track}))
            }
        }
        Json(json!({"items":items})).into_response()
    })
    .await
}
pub async fn embedded_subtitles_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_identity): Path<i64>,
    _body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "ffmpeg subtitle extraction is not configured for this server build.",
    )
}
pub async fn speech_subtitles(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(_identity): Path<i64>,
    _body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        "A local Whisper speech-to-text tool is not installed or configured.",
    )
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
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let item=match numbering_item(&conn,identity){Ok(v)=>v,Err(r)=>return r};let canonical=canonical_episodes(&item,season);if canonical.is_empty(){return json_error(StatusCode::SERVICE_UNAVAILABLE,"Canonical TMDB episode metadata is not stored; configure a TMDB API key and refresh this title.")}if soh_core::episode_numbering::initialize(&conn).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}let mut stored=BTreeMap::new();if let Ok(mut stmt)=conn.prepare("SELECT episode,payload FROM episode_numbering WHERE catalog_id=? AND season=?"){if let Ok(rows)=stmt.query_map(rusqlite::params![identity,season],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))){for row in rows.flatten(){stored.insert(row.0,serde_json::from_str::<Value>(&row.1).unwrap_or(Value::Null));}}}let items=canonical.iter().map(|(number,(id,name,date))|json!({"number":number,"season":season,"name":name,"airDate":date,"mapping":stored.get(number).filter(|v|v.get("canonicalId")==Some(id)).cloned().unwrap_or(json!({})),"canMap":true})).collect::<Vec<_>>();Json(json!({"items":items,"page":1,"totalPages":1,"total":items.len(),"hasMore":false,"season":season,"revision":soh_core::episode_numbering::revision(&conn,identity).unwrap_or_else(|_|"default".into()),"title":item["title"],"canonicalProvider":"TMDB","seasons":item.get("seasonList").cloned().unwrap_or(json!([]))})).into_response()}).await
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
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};let item=match numbering_item(&conn,identity){Ok(v)=>v,Err(r)=>return r};let rows=canonical_episodes(&item,season);let canonical=rows.iter().map(|(k,v)|(*k,v.0.clone())).collect();let dates=rows.iter().filter_map(|(k,v)|v.2.clone().map(|d|(*k,d))).collect();match soh_core::episode_numbering::save(&conn,identity,season,&mappings,&canonical,&expected,Some(&dates)){Ok(revision)=>Json(json!({"ok":true,"revision":revision,"message":"Episode numbering saved. Canonical files were kept."})).into_response(),Err(e)=>json_error(StatusCode::BAD_REQUEST,&e)}}).await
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

pub async fn unavailable_sync_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    if !matches!(provider.as_str(), "plex" | "jellyfin" | "emby") {
        return json_error(StatusCode::BAD_REQUEST, "Choose Plex, Jellyfin, or Emby.");
    }
    let conn = match state.db.read() {
        Ok(v) => v,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    if catalog_item(&conn, identity).ok().flatten().is_none() {
        return json_error(StatusCode::NOT_FOUND, "Choose an existing title.");
    }
    json_error(
        StatusCode::SERVICE_UNAVAILABLE,
        &format!(
            "The {provider} audience synchronization provider is not configured with a verified local connection."
        ),
    )
}
pub async fn unavailable_sync_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, provider)): Path<(i64, String)>,
    _body: Bytes,
) -> Response {
    unavailable_sync_get(State(state), Extension(ctx), Path((identity, provider))).await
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
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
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
