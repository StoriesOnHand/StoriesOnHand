//! Read-only library setup/move/import previews and local job controls.
//!
//! Filesystem-changing and provider-I/O operations are deliberately exposed as
//! explicit `501 skipped` responses until a server orchestrator can provide the
//! same locks and revalidation used by the Python worker.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path as FsPath, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use soh_core::auth::User;
use soh_core::bulk_files::{ImportJob, TransferMode, classify_imports, plan_transfer};
use soh_core::library_setup::{LibrarySetup, LibrarySetupError};

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";
const CATEGORIES: &[(&str, &str)] = &[
    ("movie", "Movies"),
    ("tv", "TV Shows"),
    ("anime", "Anime"),
    ("book", "Books"),
    ("audiobook", "Audiobooks"),
    ("manga", "Manga"),
    ("manhwa", "Manhwa"),
    ("comic", "Comics"),
    ("webtoon", "Webtoons"),
];

async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))
}

fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn random_id() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn setup_error(error: LibrarySetupError) -> Response {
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

fn skipped(operation: &str) -> Response {
    (StatusCode::NOT_IMPLEMENTED, Json(json!({
        "ok": false, "skipped": true, "previewOnly": true,
        "operation": operation,
        "message": "This operation requires filesystem or provider execution and was not run by the Rust HTTP server."
    }))).into_response()
}

fn capability(conn: &rusqlite::Connection, user: &User, name: &str) -> Result<(), Response> {
    if user.is_admin {
        return Ok(());
    }
    let allowed = conn
        .query_row(
            "SELECT 1 FROM user_privilege WHERE user_id=? AND capability=?",
            params![user.id, name],
            |_| Ok(()),
        )
        .optional()
        .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
        .is_some();
    if allowed {
        Ok(())
    } else {
        Err(json_error(
            StatusCode::FORBIDDEN,
            "This permission is required.",
        ))
    }
}

fn safe_relative(value: &str) -> bool {
    value.len() <= 1000
        && !FsPath::new(value).is_absolute()
        && FsPath::new(value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn roots(config: &soh_core::Config) -> std::collections::BTreeMap<String, PathBuf> {
    soh_core::paths::manual_source_mounts(&config.raw)
}

/// `POST /api/admin/library/setup/preview`.
pub async fn setup_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move || {
        let object = match body.as_object() { Some(object) => object, None => return json_error(StatusCode::BAD_REQUEST, "Choose new or existing libraries.") };
        if object.keys().any(|key| !matches!(key.as_str(), "root" | "mode" | "kinds")) {
            return json_error(StatusCode::BAD_REQUEST, "Choose new or existing libraries.");
        }
        let mode = object.get("mode").and_then(Value::as_str).unwrap_or("");
        let root = object.get("root").and_then(Value::as_str).map(PathBuf::from);
        if !matches!(mode, "new" | "existing") || root.is_none() {
            return json_error(StatusCode::BAD_REQUEST, "Choose new or existing libraries.");
        }
        let root = root.unwrap();
        let setup = LibrarySetup::new(config);
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(error) = setup.admin(&conn, &user) { return setup_error(error); }
        if !setup.roots().contains(&root) || !root.is_dir() || std::fs::symlink_metadata(&root).is_ok_and(|m| m.file_type().is_symlink()) {
            return json_error(StatusCode::BAD_REQUEST, "Choose an available mounted parent folder.");
        }
        let items = if mode == "new" {
            let Some(kinds) = object.get("kinds").and_then(Value::as_array) else { return json_error(StatusCode::BAD_REQUEST, "Choose the categories to create.") };
            if kinds.is_empty() || kinds.len() > CATEGORIES.len() || kinds.iter().any(|kind| kind.as_str().is_none_or(|kind| !CATEGORIES.iter().any(|row| row.0 == kind))) {
                return json_error(StatusCode::BAD_REQUEST, "Choose the categories to create.");
            }
            kinds.iter().filter_map(Value::as_str).collect::<BTreeSet<_>>().into_iter().map(|kind| {
                let name = CATEGORIES.iter().find(|row| row.0 == kind).unwrap().1;
                let path = root.join(name);
                json!({"name":name,"kind":kind,"path":path,"exists":path.is_dir()})
            }).collect::<Vec<_>>()
        } else {
            let mut rows = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten().take(1000) {
                    let path = entry.path();
                    if !path.is_dir() || std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) { continue; }
                    let folded = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    if let Some((kind, _)) = CATEGORIES.iter().find(|(_, name)| name.to_ascii_lowercase() == folded) {
                        rows.push(json!({"name":entry.file_name().to_string_lossy(),"kind":kind,"path":path,"exists":true}));
                    }
                }
            }
            rows
        };
        Json(json!({"id":random_id(),"items":items,"limited":false,"previewOnly":true,
            "message":"Review these mappings. Existing files stay in place; apply is not enabled in this server."})).into_response()
    }).await
}

/// `POST /api/admin/library/setup/apply` (intentionally not executed).
pub async fn setup_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    if parse_body(&body).as_object().is_none() {
        return json_error(StatusCode::BAD_REQUEST, "Select the folders to add.");
    }
    skipped("library setup apply")
}

/// `PUT /api/admin/library/storage` (validated but not persisted into immutable runtime config).
pub async fn storage(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let valid = body.as_object().is_some_and(|object| {
        object
            .keys()
            .all(|key| matches!(key.as_str(), "mode" | "allowLibraryWrites"))
            && matches!(
                object.get("mode").and_then(Value::as_str),
                Some("isolated" | "shared-library")
            )
            && (object.get("mode") == Some(&json!("isolated"))
                || object.get("allowLibraryWrites") == Some(&Value::Bool(true)))
    });
    if !valid {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose test imports or shared libraries.",
        );
    }
    skipped("library storage update")
}

/// `POST /api/admin/library/move/preview`.
pub async fn move_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let source_id = body.get("sourceId").and_then(Value::as_i64);
    let destination_id = body.get("destinationId").and_then(Value::as_i64);
    let (Some(source_id), Some(destination_id)) = (source_id, destination_id) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose source and destination library folders.",
        );
    };
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let setup = LibrarySetup::new(config);
        if let Err(error) = setup.admin(&conn, &user) { return setup_error(error); }
        let folders: Option<(String, String)> = conn.query_row(
            "SELECT s.path,d.path FROM library_folder s JOIN library_folder d ON d.id=? WHERE s.id=?",
            params![destination_id, source_id], |row| Ok((row.get(0)?, row.get(1)?))
        ).optional().unwrap_or(None);
        let Some((source, destination)) = folders else { return json_error(StatusCode::BAD_REQUEST, "Choose source and destination library folders.") };
        match plan_transfer(&conn, FsPath::new(&source), FsPath::new(&destination), TransferMode::Move, &setup.approved(), now()) {
            Ok(plan) => Json(json!({
                "planId":plan.id,"files":plan.files.len(),"total":plan.files.len(),"bytes":plan.total_bytes,
                "conflicts":plan.conflicts,"unsupported":0,"entries":plan.files,"hasMore":false,
                "previewOnly":true,"writable":true,"message":plan.message
            })).into_response(),
            Err(error) => json_error(StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR), error.message()),
        }
    }).await
}

/// `POST /api/admin/library/move/execute` (intentionally not executed).
pub async fn move_execute(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    skipped("library move execute")
}

/// `GET /api/admin/library/move/{id}`.
pub async fn move_status(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<String>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let row: Option<(String, String, i64, i64, i64)> = conn.query_row(
            "SELECT state,message,total_files,total_bytes,conflict_count FROM bulk_file_plan WHERE id=?", [&identity],
            |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?,row.get(4)?))
        ).optional().unwrap_or(None);
        match row {
            Some((state,message,files,bytes,conflicts)) => Json(json!({"planId":identity,"state":state,"message":message,"files":files,"bytes":bytes,"conflicts":conflicts,"previewOnly":true})).into_response(),
            None => json_error(StatusCode::NOT_FOUND, "This move preview is unavailable."),
        }
    }).await
}

fn collect_files(root: &FsPath, relative: &FsPath, out: &mut Vec<String>) -> std::io::Result<()> {
    if out.len() >= 1000 {
        return Ok(());
    }
    let current = root.join(relative);
    for entry in std::fs::read_dir(current)? {
        let entry = entry?;
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        let next = relative.join(entry.file_name());
        if metadata.is_dir() {
            collect_files(root, &next, out)?;
        } else if metadata.is_file() {
            out.push(next.to_string_lossy().replace('\\', "/"));
        }
        if out.len() >= 1000 {
            break;
        }
    }
    Ok(())
}

fn import_jobs(conn: &rusqlite::Connection) -> Result<Vec<ImportJob>, rusqlite::Error> {
    let mut statement = conn.prepare("SELECT j.id,c.title,c.kind,j.unit_key,c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.detached=0 AND j.client_id IS NULL AND j.state IN ('waiting','failed','blocked','manual','paused')")?;
    statement
        .query_map([], |row| {
            let metadata: String = row.get(4)?;
            let metadata = serde_json::from_str::<Value>(&metadata).unwrap_or(Value::Null);
            let isbn = metadata
                .get("isbn")
                .map(soh_core::reading_identity::identifiers)
                .unwrap_or_default()
                .into_iter()
                .collect();
            Ok(ImportJob {
                id: row.get(0)?,
                title: row.get(1)?,
                kind: row.get(2)?,
                unit_key: row.get(3)?,
                isbn,
            })
        })?
        .collect()
}

fn initialize_bulk_import(conn: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS bulk_import_batch(
          id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,mount TEXT NOT NULL,relative_path TEXT NOT NULL,
          state TEXT NOT NULL,created_at REAL NOT NULL,expires_at REAL NOT NULL,match_count INTEGER NOT NULL,
          unmatched_count INTEGER NOT NULL,ambiguous_count INTEGER NOT NULL,imported_count INTEGER NOT NULL DEFAULT 0,
          message TEXT NOT NULL DEFAULT '');
         CREATE TABLE IF NOT EXISTS bulk_import_item(
          batch_id TEXT NOT NULL,ordinal INTEGER NOT NULL,relative_path TEXT NOT NULL,job_id INTEGER,
          catalog_title TEXT NOT NULL DEFAULT '',unit_key TEXT NOT NULL DEFAULT '',match_state TEXT NOT NULL,
          detail TEXT NOT NULL DEFAULT '',PRIMARY KEY(batch_id,ordinal));
         CREATE INDEX IF NOT EXISTS bulk_import_batch_state ON bulk_import_batch(state);",
    )
}

/// `POST /api/admin/library/bulk-import/preview`.
pub async fn bulk_import_preview(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let mount = body
        .get("mount")
        .and_then(Value::as_str)
        .unwrap_or("downloads")
        .to_string();
    let path = body
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if (!path.is_empty() && !safe_relative(&path))
        || !matches!(mount.as_str(), "downloads" | "staging")
    {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a folder inside an approved import mount.",
        );
    }
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move || {
        let mounts = roots(&config);
        let Some(root) = mounts.get(&mount) else { return json_error(StatusCode::BAD_REQUEST, "Choose an approved import mount.") };
        let selected = root.join(&path);
        if !selected.is_dir() || std::fs::symlink_metadata(&selected).is_ok_and(|m| m.file_type().is_symlink()) {
            return json_error(StatusCode::BAD_REQUEST, "Choose an existing import folder.");
        }
        let mut paths = Vec::new();
        if collect_files(&selected, FsPath::new(""), &mut paths).is_err() { return json_error(StatusCode::BAD_REQUEST, "The import folder could not be read."); }
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(error) = initialize_bulk_import(&conn) {
            eprintln!("bulk import schema initialization failed: {error}");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        }
        let jobs = match import_jobs(&conn) { Ok(jobs) => jobs, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let matches = classify_imports(&paths, &jobs);
        let batch = random_id();
        let matched = matches.iter().filter(|row| row.match_state == "matched").count();
        let unmatched = matches.iter().filter(|row| row.match_state == "unmatched").count();
        let ambiguous = matches.iter().filter(|row| row.match_state == "ambiguous").count();
        if let Err(error) = conn.execute("INSERT INTO bulk_import_batch(id,actor_id,mount,relative_path,state,created_at,expires_at,match_count,unmatched_count,ambiguous_count,message) VALUES(?,?,?,?, 'preview',?,?,?,?,?,?)",
            params![batch,user.id,mount,path,now(),now()+1800.0,matched as i64,unmatched as i64,ambiguous as i64,"Preview only. No files were changed."]) {
            eprintln!("bulk import preview batch insert failed: {error}");
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
        }
        for (ordinal, row) in matches.iter().enumerate() {
            if conn.execute("INSERT INTO bulk_import_item VALUES(?,?,?,?,?,?,?,?)", params![batch,ordinal as i64,row.relative_path,row.job_id,row.catalog_title,row.unit_key,row.match_state,row.detail]).is_err() {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
            }
        }
        let items: Vec<Value> = matches.iter().enumerate().map(|(ordinal,row)| json!({"ordinal":ordinal,"path":row.relative_path,"jobId":row.job_id,"title":row.catalog_title,"unitKey":row.unit_key,"state":row.match_state,"detail":row.detail})).collect();
        Json(json!({"batchId":batch,"items":items,"matchCount":matched,"unmatchedCount":unmatched,"ambiguousCount":ambiguous,"confirmText":"IMPORT","previewOnly":true,"message":"Preview only. No files were changed."})).into_response()
    }).await
}

pub async fn bulk_import_execute(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    skipped("bulk import execute")
}

/// `GET /api/admin/library/bulk-import/{batch}/{ord}/choices`.
pub async fn bulk_import_choices(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((batch, ordinal)): Path<(String, i64)>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let q = query
        .get("q")
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let path: Option<String> = conn.query_row("SELECT i.relative_path FROM bulk_import_item i JOIN bulk_import_batch b ON b.id=i.batch_id WHERE b.id=? AND b.actor_id=? AND b.state='preview' AND i.ordinal=?", params![batch,user.id,ordinal], |row| row.get(0)).optional().unwrap_or(None);
        let Some(path) = path else { return json_error(StatusCode::NOT_FOUND, "Choose a file from a current bulk import preview.") };
        let suffix = FsPath::new(&path).extension().and_then(|v| v.to_str()).unwrap_or("");
        let mut statement = match conn.prepare("SELECT j.id,j.state,j.client_id,j.detached,j.message,j.unit,c.kind,c.title FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.detached=0 ORDER BY lower(c.title),j.id LIMIT 200") { Ok(statement) => statement, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let rows = statement.query_map([], |row| Ok(json!({"id":row.get::<_,i64>(0)?,"state":row.get::<_,String>(1)?,"client_id":row.get::<_,Option<String>>(2)?,"detached":row.get::<_,bool>(3)?,"message":row.get::<_,String>(4)?,"unit":serde_json::from_str::<Value>(&row.get::<_,String>(5)?).unwrap_or(json!({})),"kind":row.get::<_,String>(6)?,"title":row.get::<_,String>(7)?}))).ok();
        let items: Vec<Value> = rows.into_iter().flatten().flatten().filter(|row| q.is_empty() || row["title"].as_str().is_some_and(|title| title.to_ascii_lowercase().contains(&q))).filter(|row| soh_core::onboarding_ext::manual_match_candidate(row, suffix).unwrap_or(false)).map(|row| json!({"jobId":row["id"],"title":row["title"],"kind":row["kind"]})).collect();
        Json(json!({"items":items,"previewOnly":true})).into_response()
    }).await
}

/// `POST /api/admin/library/bulk-import/{batch}/{ord}/match`.
pub async fn bulk_import_match(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((batch, ordinal)): Path<(String, i64)>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    if body.get("preview").is_some() {
        return skipped("reviewed bulk import match");
    }
    let Some(job_id) = body.get("jobId").and_then(Value::as_i64) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Preview a Wanted item, or confirm its reviewed import.",
        );
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let row: Option<(String,String,String)> = conn.query_row("SELECT i.relative_path,c.title,j.unit_key FROM bulk_import_item i JOIN bulk_import_batch b ON b.id=i.batch_id JOIN acquisition_job j ON j.id=? JOIN catalog c ON c.id=j.catalog_id WHERE b.id=? AND b.actor_id=? AND b.state='preview' AND i.ordinal=?", params![job_id,batch,user.id,ordinal], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional().unwrap_or(None);
        match row {
            Some((path,title,unit)) => Json(json!({"preview":random_id(),"batchId":batch,"ordinal":ordinal,"jobId":job_id,"files":[{"source":path,"destination":path}],"title":title,"unitKey":unit,"previewOnly":true,"message":"Review this match. No file was copied."})).into_response(),
            None => json_error(StatusCode::BAD_REQUEST, "Choose an available Wanted item."),
        }
    }).await
}

/// Dispatch all job-control routes without overlapping Axum path patterns.
pub async fn job_control(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, operation)): Path<(i64, String)>,
    body: Bytes,
) -> Response {
    match operation.as_str() {
        "search" => job_search(State(state), Extension(ctx), Path(identity)).await,
        "select" => job_select(State(state), Extension(ctx), Path(identity), body).await,
        "recover" => job_recover(State(state), Extension(ctx), Path(identity)).await,
        "retry" | "cancel" | "remove" => {
            crate::operations_routes::job_operation(
                State(state),
                Extension(ctx),
                Path((identity, operation)),
            )
            .await
        }
        _ => json_error(StatusCode::BAD_REQUEST, "Choose a supported job operation."),
    }
}

/// Provider search is intentionally skipped; it requires external I/O.
pub async fn job_search(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let conn = match state.db.read() {
        Ok(conn) => conn,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    if let Err(response) = capability(&conn, &user, "requests.manage") {
        return response;
    }
    if conn
        .query_row(
            "SELECT 1 FROM acquisition_job WHERE id=? AND detached=0",
            [identity],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_none()
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose an active request job.");
    }
    skipped("job release search")
}

/// `POST /api/admin/jobs/{id}/select` stores a reviewed local release choice.
pub async fn job_select(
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
    let Some(release) = body.get("releaseId").and_then(Value::as_i64) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a release from these search results.",
        );
    };
    let replace = match body.get("replace") {
        None => false,
        Some(Value::Bool(value)) => *value,
        _ => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Confirm whether to replace the active download.",
            );
        }
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(response) = capability(&conn, &user, "requests.manage") { return response; }
        let valid = conn.query_row("SELECT 1 FROM acquisition_release r JOIN acquisition_job j ON j.id=r.job_id WHERE r.id=? AND r.job_id=? AND j.detached=0", params![release,identity], |_| Ok(())).optional().ok().flatten().is_some();
        if !valid { return json_error(StatusCode::BAD_REQUEST, "Choose a release from these search results."); }
        if conn.execute("INSERT INTO release_selection(job_id,release_id,replace_active) VALUES(?,?,?) ON CONFLICT(job_id) DO UPDATE SET release_id=excluded.release_id,replace_active=excluded.replace_active", params![identity,release,replace as i64]).is_err() { return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC); }
        Json(json!({"ok":true,"message":"Release selection saved. Check the request for its download status."})).into_response()
    }).await
}

/// Client recovery is intentionally skipped; it requires reliable provider I/O.
pub async fn job_recover(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let conn = match state.db.read() {
        Ok(conn) => conn,
        Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
    };
    if let Err(response) = capability(&conn, &user, "requests.manage") {
        return response;
    }
    if conn
        .query_row(
            "SELECT 1 FROM acquisition_job WHERE id=? AND detached=0",
            [identity],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_none()
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose an active request job.");
    }
    skipped("job submission recovery")
}

/// `POST /api/admin/collection-requests/{id}/decision`.
pub async fn collection_decision(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let decision = parse_body(&body)
        .get("decision")
        .and_then(Value::as_str)
        .map(str::to_string);
    if !matches!(decision.as_deref(), Some("approved" | "declined")) {
        return json_error(StatusCode::BAD_REQUEST, "Choose approve or decline.");
    }
    let decision = decision.unwrap();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(response) = capability(&conn, &user, "requests.approve") { return response; }
        let exists = conn.query_row("SELECT 1 FROM collection_request WHERE id=?", [identity], |_| Ok(())).optional().ok().flatten().is_some();
        if !exists { return json_error(StatusCode::BAD_REQUEST, "This collection no longer exists."); }
        let changed = match conn.execute("UPDATE request_approval SET state=?,decided_by=?,decided_at=? WHERE state='pending' AND request_id IN (SELECT request_id FROM collection_request_member WHERE group_id=?)", params![decision,user.id,now(),identity]) { Ok(changed) => changed, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        Json(json!({"ok":true,"message":format!("{changed} pending requests {decision}.")})).into_response()
    }).await
}

/// `GET /api/admin/manual-import` read-only approved-mount browser.
pub async fn manual_import(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let mount = query
        .get("mount")
        .cloned()
        .unwrap_or_else(|| "downloads".into());
    let path = query.get("path").cloned().unwrap_or_default();
    if !path.is_empty() && !safe_relative(&path) {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Choose a folder inside an approved import mount.",
        );
    }
    let mounts = roots(&state.config);
    let Some(root) = mounts.get(&mount) else {
        return json_error(StatusCode::BAD_REQUEST, "Choose an approved import mount.");
    };
    let selected = root.join(&path);
    if !selected.is_dir()
        || std::fs::symlink_metadata(&selected).is_ok_and(|m| m.file_type().is_symlink())
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose an existing import folder.");
    }
    let mut items = match std::fs::read_dir(&selected) {
        Ok(entries) => entries.flatten().filter_map(|entry| {
            let metadata = std::fs::symlink_metadata(entry.path()).ok()?;
            if metadata.file_type().is_symlink() { return None; }
            Some(json!({"name":entry.file_name().to_string_lossy(),"path":if path.is_empty(){entry.file_name().to_string_lossy().into_owned()}else{format!("{path}/{}",entry.file_name().to_string_lossy())},"directory":metadata.is_dir(),"bytes":if metadata.is_file(){metadata.len()}else{0}}))
        }).collect::<Vec<_>>(),
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "The import folder could not be read."),
    };
    items.sort_by_key(|item| item["name"].as_str().unwrap_or("").to_ascii_lowercase());
    Json(json!({"items":items,"path":path,"mount":mount,"mounts":mounts.keys().collect::<Vec<_>>(),"readOnly":true})).into_response()
}
