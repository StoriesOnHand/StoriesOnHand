//! Read-only library setup/move/import previews and local job controls.
//!
//! Interactive release search uses the bounded Prowlarr transport; other
//! filesystem-changing operations require an explicit reviewed preview.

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

fn initialize_setup_plans(conn: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute_batch("CREATE TABLE IF NOT EXISTS library_setup_plan(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,items TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);")?;
    // The Python implementation created this table as (id, actor_id, payload, expires). CREATE TABLE
    // IF NOT EXISTS leaves that legacy shape in place, and the INSERT below then fails on missing
    // columns (preview/apply return 500). Rebuild the table once, carrying any rows across.
    let (has_payload, has_items) = {
        let mut stmt = conn.prepare("PRAGMA table_info(library_setup_plan)")?;
        let names = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<Result<Vec<_>, _>>()?;
        (
            names.iter().any(|name| name == "payload"),
            names.iter().any(|name| name == "items"),
        )
    };
    if has_payload && !has_items {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE library_setup_plan RENAME TO library_setup_plan_legacy;
             CREATE TABLE library_setup_plan(id TEXT PRIMARY KEY,actor_id INTEGER NOT NULL,items TEXT NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);
             INSERT INTO library_setup_plan(id,actor_id,items,expires,state)
               SELECT id,actor_id,payload,expires,'preview' FROM library_setup_plan_legacy;
             DROP TABLE library_setup_plan_legacy;
             COMMIT;",
        )?;
    }
    Ok(())
}

fn bulk_error(error: soh_core::bulk_files::BulkFilesError) -> Response {
    json_error(
        StatusCode::from_u16(error.status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        error.message(),
    )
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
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
        let id = random_id();
        if initialize_setup_plans(&conn).is_err() || conn.execute(
            "INSERT INTO library_setup_plan VALUES(?,?,?,?, 'preview')",
            params![id,user.id,Value::Array(items.clone()).to_string(),now()+1800.0],
        ).is_err() { return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC); }
        Json(json!({"id":id,"items":items,"limited":false,"previewOnly":true,
            "message":"Review these mappings, then apply the selected folders."})).into_response()
    }).await
}

/// `POST /api/admin/library/setup/apply`.
pub async fn setup_apply(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let plan_id = body
        .get("planId")
        .and_then(Value::as_str)
        .map(str::to_string);
    let selected = body.get("selected").and_then(Value::as_array).cloned();
    let (Some(plan_id), Some(selected)) = (plan_id, selected) else {
        return json_error(StatusCode::BAD_REQUEST, "Select the folders to add.");
    };
    if selected.is_empty()
        || selected.len() > CATEGORIES.len()
        || selected.iter().any(|v| v.as_u64().is_none())
    {
        return json_error(StatusCode::BAD_REQUEST, "Select the folders to add.");
    }
    let db = state.db.clone();
    let config = (*state.config).clone();
    blocking(move || {
        let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};
        if initialize_setup_plans(&conn).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
        let raw:Option<String>=conn.query_row("SELECT items FROM library_setup_plan WHERE id=? AND actor_id=? AND state='preview' AND expires>=?",params![plan_id,user.id,now()],|r|r.get(0)).optional().unwrap_or(None);
        let Some(raw)=raw else{return json_error(StatusCode::CONFLICT,"This library setup preview expired or was already used.")};
        let items:Vec<Value>=match serde_json::from_str(&raw){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};
        let setup=LibrarySetup::new(config); if let Err(e)=setup.admin(&conn,&user){return setup_error(e)}
        let mut indexes=BTreeSet::new(); for value in selected { let i=value.as_u64().unwrap() as usize; if i>=items.len()||!indexes.insert(i){return json_error(StatusCode::BAD_REQUEST,"Select distinct folders from this preview.")} }
        let mut created=0usize; let mut folder_ids=Vec::new();
        for index in indexes {
            let item=&items[index]; let Some(path)=item.get("path").and_then(Value::as_str) else{return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};
            let path=PathBuf::from(path); if let Err(e)=setup.prepare(&path){return setup_error(e)}
            if !path.exists(){ if std::fs::create_dir(&path).is_err(){return json_error(StatusCode::UNPROCESSABLE_ENTITY,"A selected library folder could not be created.")} created+=1; }
            let value=json!({"name":item["name"],"path":path,"kind":item["kind"],"profileId":null});
            match setup.save_folder(&conn,&user,&value,None){Ok(v)=>folder_ids.push(v["id"].clone()),Err(e)=>return setup_error(e)}
        }
        if conn.execute("UPDATE library_setup_plan SET state='complete' WHERE id=? AND state='preview'",[&plan_id]).unwrap_or(0)!=1{return json_error(StatusCode::CONFLICT,"This library setup preview was already used.")}
        Json(json!({"ok":true,"created":created,"folderIds":folder_ids,"message":"Library folders created and configured."})).into_response()
    }).await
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
    let db = state.db.clone();
    blocking(move||{
        let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};
        if conn.execute_batch("CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);").is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
        for (key,value) in [("import-mode",body["mode"].to_string()),("allow-library-writes",body.get("allowLibraryWrites").cloned().unwrap_or(Value::Bool(false)).to_string())] {
            if conn.execute("INSERT INTO engine_setting(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
        }
        Json(json!({"ok":true,"mode":body["mode"],"allowLibraryWrites":body.get("allowLibraryWrites").cloned().unwrap_or(Value::Bool(false))})).into_response()
    }).await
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let setup = LibrarySetup::new(config);
        if let Err(error) = setup.admin(&conn, &user) { return setup_error(error); }
        let folders: Option<(String, String)> = conn.query_row(
            "SELECT s.path,d.path FROM library_folder s JOIN library_folder d ON d.id=? WHERE s.id=? AND s.kind IN ('movie','movies','tv','anime') AND d.kind IN ('movie','movies','tv','anime')",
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

/// `POST /api/admin/library/move/execute`.
pub async fn move_execute(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await {
        return response;
    }
    let body = parse_body(&body);
    let Some(plan_id) = body
        .get("planId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a current move preview.");
    };
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let setup = LibrarySetup::new(config);
        match soh_core::bulk_files::apply_transfer(
            &conn,
            &plan_id,
            &setup.approved(),
            Some(&setup.root()),
        ) {
            Ok(result) => Json(serde_json::to_value(result).unwrap_or(Value::Null)).into_response(),
            Err(e) => bulk_error(e),
        }
    })
    .await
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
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
         CREATE INDEX IF NOT EXISTS bulk_import_batch_state ON bulk_import_batch(state);
         CREATE TABLE IF NOT EXISTS bulk_import_review(id TEXT PRIMARY KEY,batch_id TEXT NOT NULL,ordinal INTEGER NOT NULL,actor_id INTEGER NOT NULL,job_id INTEGER NOT NULL,expires REAL NOT NULL,state TEXT NOT NULL);",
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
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
    body: Bytes,
) -> Response {
    let user = match administrator(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let body = parse_body(&body);
    let batch = body
        .get("batchId")
        .and_then(Value::as_str)
        .map(str::to_string);
    if body.get("confirmation").and_then(Value::as_str) != Some("IMPORT") || batch.is_none() {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Type IMPORT to confirm this current batch.",
        );
    }
    let batch = batch.unwrap();
    let config = (*state.config).clone();
    let db = state.db.clone();
    blocking(move||{
        let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}; if initialize_bulk_import(&conn).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}
        let row:Option<(String,String)>=conn.query_row("SELECT mount,relative_path FROM bulk_import_batch WHERE id=? AND actor_id=? AND state='preview' AND expires_at>=?",params![batch,user.id,now()],|r|Ok((r.get(0)?,r.get(1)?))).optional().unwrap_or(None); let Some((mount,path))=row else{return json_error(StatusCode::CONFLICT,"This bulk import preview expired or was already used.")};
        let mounts=roots(&config); let Some(base)=mounts.get(&mount) else{return json_error(StatusCode::BAD_REQUEST,"The import mount is no longer configured.")}; let source=base.join(path);
        let mut stmt=match conn.prepare("SELECT relative_path FROM bulk_import_item WHERE batch_id=? AND match_state='matched' ORDER BY ordinal"){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}; let paths:Vec<String>=match stmt.query_map([&batch],|r|r.get(0)).and_then(|rows|rows.collect()){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}; drop(stmt); if paths.is_empty(){return json_error(StatusCode::BAD_REQUEST,"This batch has no matched files to import.")}
        let setup=LibrarySetup::new(config); let destination=setup.root(); let mut approved=setup.approved(); approved.extend(mounts.into_values()); let refs=paths.iter().map(String::as_str).collect::<Vec<_>>();
        let plan=match soh_core::bulk_files::plan_import(&conn,&source,&destination,&refs,&approved,now()){Ok(v)=>v,Err(e)=>return bulk_error(e)};
        match soh_core::bulk_files::apply_transfer(&conn,&plan.id,&approved,Some(&destination)) { Ok(result)=>{let count=result.changed_files; let _=conn.execute("UPDATE bulk_import_batch SET state='complete',imported_count=?,message='Verified files imported.' WHERE id=? AND state='preview'",params![count as i64,batch]); Json(json!({"ok":true,"batchId":batch,"importedCount":count,"transferPlanId":plan.id})).into_response()},Err(e)=>bulk_error(e)}
    }).await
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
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
    if let Some(preview) = body
        .get("preview")
        .and_then(Value::as_str)
        .map(str::to_string)
    {
        let db = state.db.clone();
        return blocking(move||{let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};if initialize_bulk_import(&conn).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)}let job:Option<i64>=conn.query_row("SELECT job_id FROM bulk_import_review WHERE id=? AND batch_id=? AND ordinal=? AND actor_id=? AND state='preview' AND expires>=?",params![preview,batch,ordinal,user.id,now()],|r|r.get(0)).optional().unwrap_or(None);let Some(job)=job else{return json_error(StatusCode::CONFLICT,"The match preview expired. Preview the file again.")};if conn.execute("UPDATE bulk_import_item SET job_id=?,match_state='matched',detail='Administrator-reviewed match.' WHERE batch_id=? AND ordinal=? AND match_state IN ('unmatched','ambiguous')",params![job,batch,ordinal]).unwrap_or(0)!=1{return json_error(StatusCode::CONFLICT,"The staged file is no longer eligible.")}let _=conn.execute("UPDATE bulk_import_review SET state='complete' WHERE id=? AND state='preview'",[preview]);Json(json!({"ok":true,"batchId":batch,"ordinal":ordinal,"jobId":job,"message":"Reviewed match saved. Confirm the batch to import it."})).into_response()}).await;
    }
    let Some(job_id) = body.get("jobId").and_then(Value::as_i64) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Preview a Wanted item, or confirm its reviewed import.",
        );
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let row: Option<(String,String,String)> = conn.query_row("SELECT i.relative_path,c.title,j.unit_key FROM bulk_import_item i JOIN bulk_import_batch b ON b.id=i.batch_id JOIN acquisition_job j ON j.id=? JOIN catalog c ON c.id=j.catalog_id WHERE b.id=? AND b.actor_id=? AND b.state='preview' AND i.ordinal=?", params![job_id,batch,user.id,ordinal], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).optional().unwrap_or(None);
        match row {
            Some((path,title,unit)) => { let preview=random_id(); if initialize_bulk_import(&conn).is_err()||conn.execute("INSERT INTO bulk_import_review VALUES(?,?,?,?,?,?, 'preview')",params![preview,batch,ordinal,user.id,job_id,now()+600.0]).is_err(){return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)} Json(json!({"preview":preview,"batchId":batch,"ordinal":ordinal,"jobId":job_id,"files":[{"source":path,"destination":path}],"title":title,"unitKey":unit,"previewOnly":true,"message":"Review this match. No file was copied."})).into_response() },
            None => json_error(StatusCode::BAD_REQUEST, "Choose an available Wanted item."),
        }
    }).await
}

/// Dispatch all job-control routes without overlapping Axum path patterns.
pub async fn job_control(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, operation)): Path<(i64, String)>,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    match operation.as_str() {
        "search" => job_search(State(state), Extension(ctx), Path(identity), Query(query)).await,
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

fn search_options(
    query: &HashMap<String, String>,
) -> Result<soh_core::engine_clients::ProwlarrSearchOptions, Response> {
    let mut options = soh_core::engine_clients::ProwlarrSearchOptions::default();
    if let Some(raw) = query.get("categories") {
        options.categories = soh_core::engine_clients::parse_categories(raw)
            .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?;
    }
    if let Some(query_text) = query
        .get("query")
        .or_else(|| query.get("q"))
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
    {
        if query_text.chars().count() > 200 {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "Use a search query of up to 200 characters.",
            ));
        }
        options.query = Some(query_text.to_string());
    }
    let mut typed: Option<(String, String)> = None;
    if let Some(id_type) = query.get("idType").or_else(|| query.get("type")) {
        if let Some(id) = query.get("id").or_else(|| query.get("externalId")) {
            typed = Some((id_type.clone(), id.clone()));
        }
    }
    if typed.is_none() {
        for (key, value) in query {
            if matches!(key.as_str(), "categories" | "query" | "q" | "type" | "idType" | "id" | "externalId") {
                continue;
            }
            let Some(provider) = soh_core::external_ids::normalize_provider(key) else {
                continue;
            };
            if !value.trim().is_empty() {
                typed = Some((provider.to_string(), value.clone()));
                break;
            }
        }
    }
    if let Some((provider, id)) = typed {
        let param = soh_core::engine_clients::typed_query_param(&provider, &id)
            .map_err(|message| json_error(StatusCode::BAD_REQUEST, &message))?
            .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Choose a supported external ID type."))?;
        options.typed.push(param);
    }
    Ok(options)
}

/// Live Prowlarr release search for one request job, stored for review.
pub async fn job_search(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let options = match search_options(&query) {
        Ok(options) => options,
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
    let config = state.connections.lock().await.raw_config();
    let db = state.db.clone();
    drop(conn);
    blocking(move||{
        let (item, unit) = {
            let conn = match db.read() { Ok(v) => v, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
            let row: Option<(String, String)> = match conn.query_row(
                "SELECT j.unit, c.metadata FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=? AND j.detached=0",
                [identity], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional() {
                Ok(v) => v,
                Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
            };
            let Some((unit_raw, item_raw)) = row else {
                return json_error(StatusCode::BAD_REQUEST, "Choose an active request job.");
            };
            let item: Value = serde_json::from_str(&item_raw).unwrap_or_else(|_| json!({}));
            let unit: Value = serde_json::from_str(&unit_raw).unwrap_or_else(|_| json!({}));
            (item, unit)
        };
        let (releases, provider_search, warning) = match soh_core::engine_clients::prowlarr_search_with(&config, &item, &unit, &options) {
            Ok(rows) => (rows, true, None),
            Err(error) => (Vec::new(), false, Some(error.to_string())),
        };
        if provider_search {
            let outcome = db.write(|conn: &rusqlite::Connection| -> Result<(), soh_core::Error> {
                for release in &releases {
                    let fingerprint = soh_core::release_management::fingerprint(release);
                    conn.execute(
                        "INSERT INTO acquisition_release(job_id,fingerprint,payload) VALUES(?,?,?) ON CONFLICT(job_id,fingerprint) DO UPDATE SET payload=excluded.payload",
                        params![identity, fingerprint, release.to_string()],
                    )?;
                }
                Ok(())
            });
            if outcome.is_err() {
                return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
            }
        }
        let conn = match db.read() { Ok(v) => v, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let mut stmt = match conn.prepare("SELECT id,payload FROM acquisition_release WHERE job_id=? ORDER BY id DESC LIMIT 200") { Ok(v) => v, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        let items: Vec<Value> = match stmt.query_map([identity], |r| {
            let id: i64 = r.get(0)?;
            let raw: String = r.get(1)?;
            let mut value = serde_json::from_str::<Value>(&raw).unwrap_or(json!({}));
            value["id"] = json!(id);
            Ok(value)
        }).and_then(|rows| rows.collect()) {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        let message = match warning {
            Some(reason) => format!("Live provider search is unavailable ({reason}). Showing stored results."),
            None => "Live provider results loaded.".to_string(),
        };
        Json(json!({"items": items, "providerSearch": provider_search, "message": message})).into_response()
    }).await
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(response) = capability(&conn, &user, "requests.manage") { return response; }
        let valid = conn.query_row("SELECT 1 FROM acquisition_release r JOIN acquisition_job j ON j.id=r.job_id WHERE r.id=? AND r.job_id=? AND j.detached=0", params![release,identity], |_| Ok(())).optional().ok().flatten().is_some();
        if !valid { return json_error(StatusCode::BAD_REQUEST, "Choose a release from these search results."); }
        if conn.execute("INSERT INTO release_selection(job_id,release_id,replace_active) VALUES(?,?,?) ON CONFLICT(job_id) DO UPDATE SET release_id=excluded.release_id,replace_active=excluded.replace_active", params![identity,release,replace as i64]).is_err() { return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC); }
        Json(json!({"ok":true,"message":"Release selection saved. Check the request for its download status."})).into_response()
    }).await
}

/// `POST /api/admin/releases/bulk-grab` — save selections for several search
/// results in one action. Accepts `{selections:[{jobId,releaseId}],replace}`,
/// `{items:[...]}` or `{releaseIds:[...]}`.
pub async fn bulk_grab(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(user) => user,
        Err(response) => return response,
    };
    let body = parse_body(&body);
    let Some(object) = body.as_object() else {
        return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
    };
    if object
        .keys()
        .any(|key| !matches!(key.as_str(), "selections" | "items" | "releaseIds" | "replace"))
    {
        return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
    }
    let replace = match object.get("replace") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => {
            return json_error(
                StatusCode::BAD_REQUEST,
                "Confirm whether to replace active downloads.",
            )
        }
    };
    let mut pairs: Vec<(i64, i64)> = Vec::new();
    if let Some(rows) = object.get("selections").or_else(|| object.get("items")) {
        let Some(rows) = rows.as_array().filter(|rows| !rows.is_empty() && rows.len() <= 200) else {
            return json_error(StatusCode::BAD_REQUEST, "Choose 1 to 200 search results to grab.");
        };
        for row in rows {
            let Some(entry) = row.as_object() else {
                return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
            };
            if entry.keys().any(|key| !matches!(key.as_str(), "jobId" | "releaseId")) {
                return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
            }
            let (Some(job), Some(release)) = (
                entry.get("jobId").and_then(Value::as_i64).filter(|v| *v > 0),
                entry.get("releaseId").and_then(Value::as_i64).filter(|v| *v > 0),
            ) else {
                return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
            };
            if pairs.iter().any(|(existing, _)| *existing == job) {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "Choose at most one release for each item.",
                );
            }
            pairs.push((job, release));
        }
    } else if let Some(rows) = object.get("releaseIds") {
        let Some(ids) = rows.as_array().filter(|rows| !rows.is_empty() && rows.len() <= 200) else {
            return json_error(StatusCode::BAD_REQUEST, "Choose 1 to 200 search results to grab.");
        };
        let release_ids: Vec<i64> = ids
            .iter()
            .map(|value| value.as_i64().filter(|v| *v > 0))
            .collect::<Option<Vec<_>>>()
            .unwrap_or_else(|| {
                pairs.push((0, 0));
                Vec::new()
            });
        if pairs.first() == Some(&(0, 0)) {
            return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
        }
        if release_ids.iter().collect::<std::collections::HashSet<_>>().len() != release_ids.len() {
            return json_error(StatusCode::BAD_REQUEST, "Choose each release only once.");
        }
        let db = state.db.clone();
        let lookup = tokio::task::spawn_blocking(move || -> Result<Vec<(i64, i64)>, Response> {
            let conn = db
                .read()
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            let mut found = Vec::new();
            for id in release_ids {
                let row: Option<(i64, i64)> = conn
                    .query_row(
                        "SELECT r.id,r.job_id FROM acquisition_release r JOIN acquisition_job j ON j.id=r.job_id WHERE r.id=? AND j.detached=0",
                        [id],
                        |row| Ok((row.get(0)?, row.get(1)?)),
                    )
                    .optional()
                    .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
                let Some((release, job)) = row else {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        "Choose a release from these search results.",
                    ));
                };
                found.push((job, release));
            }
            Ok(found)
        })
        .await;
        match lookup {
            Ok(Ok(found)) => pairs = found,
            Ok(Err(response)) => return response,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
    } else {
        return json_error(StatusCode::BAD_REQUEST, "Choose search results to grab.");
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.lock_writer() {
            Ok(conn) => conn,
            Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        };
        if let Err(response) = capability(&conn, &user, "requests.manage") {
            return response;
        }
        if let Err(error) = conn.execute_batch("BEGIN IMMEDIATE") {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("{GENERIC} {error}"),
            );
        }
        let result = (|| -> Result<usize, Response> {
            for (job, release) in &pairs {
                let valid = conn
                    .query_row(
                        "SELECT 1 FROM acquisition_release r JOIN acquisition_job j ON j.id=r.job_id WHERE r.id=? AND r.job_id=? AND j.detached=0",
                        params![release, job],
                        |_| Ok(()),
                    )
                    .optional()
                    .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?
                    .is_some();
                if !valid {
                    return Err(json_error(
                        StatusCode::BAD_REQUEST,
                        "Choose a release from these search results.",
                    ));
                }
                conn.execute(
                    "INSERT INTO release_selection(job_id,release_id,replace_active) VALUES(?,?,?) ON CONFLICT(job_id) DO UPDATE SET release_id=excluded.release_id,replace_active=excluded.replace_active",
                    params![job, release, replace as i64],
                )
                .map_err(|_| json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC))?;
            }
            Ok(pairs.len())
        })();
        match result {
            Ok(count) => {
                if conn.execute_batch("COMMIT").is_err() {
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC);
                }
                Json(json!({
                    "ok": true,
                    "count": count,
                    "message": format!("{count} release(s) queued for download."),
                }))
                .into_response()
            }
            Err(response) => {
                let _ = conn.execute_batch("ROLLBACK");
                response
            }
        }
    })
    .await
}

/// Requeue an interrupted or uncertain job for a fresh provider search.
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
    drop(conn);
    let db = state.db.clone();
    blocking(move||{
        let conn=match db.lock_writer(){Ok(v)=>v,Err(_)=>return json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)};
        match conn.execute("UPDATE acquisition_job SET state='waiting',client_id=NULL,message='Submission recovery requested; waiting for a fresh search.',progress=0,updated=? WHERE id=? AND detached=0 AND state IN ('failed','blocked','uncertain','submitting','manual','paused','waiting')",params![now().to_string(),identity]) {
            Ok(1)=>Json(json!({"ok":true,"jobId":identity,"state":"waiting","message":"Job recovered and queued for a fresh search."})).into_response(),
            Ok(_)=>json_error(StatusCode::CONFLICT,"This job is not in a recoverable state."),Err(_)=>json_error(StatusCode::INTERNAL_SERVER_ERROR,GENERIC)
        }
    }).await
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
        let conn = match db.lock_writer() { Ok(conn) => conn, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        if let Err(response) = capability(&conn, &user, "requests.approve") { return response; }
        let exists = conn.query_row("SELECT 1 FROM collection_request WHERE id=?", [identity], |_| Ok(())).optional().ok().flatten().is_some();
        if !exists { return json_error(StatusCode::BAD_REQUEST, "This collection no longer exists."); }
        let changed = match conn.execute("UPDATE request_approval SET state=?,decided_by=?,decided_at=? WHERE state='pending' AND request_id IN (SELECT request_id FROM collection_request_member WHERE group_id=?)", params![decision,user.id,now(),identity]) { Ok(changed) => changed, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        Json(json!({"ok":true,"message":format!("{changed} pending requests {decision}.")})).into_response()
    }).await
}

/// `POST /api/admin/manual-import` imports into a verified Wanted destination.
pub async fn manual_import_run(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    body: Bytes,
) -> Response {
    if let Err(response) = administrator(&state, &ctx).await { return response; }
    let body = parse_body(&body);
    let valid = body.as_object().is_some_and(|object| {
        object.keys().all(|key| matches!(key.as_str(), "path" | "jobId" | "mount"))
            && object.get("path").and_then(Value::as_str).is_some()
            && object.get("jobId").and_then(Value::as_i64).is_some()
            && object.get("mount").is_none_or(|value| value.as_str().is_some())
    });
    if !valid { return json_error(StatusCode::BAD_REQUEST, "Choose a file and a Wanted item."); }
    let path = body["path"].as_str().unwrap().to_string();
    let job_id = body["jobId"].as_i64().unwrap();
    let mount = body.get("mount").and_then(Value::as_str).unwrap_or("downloads").to_string();
    if path.is_empty() || !safe_relative(&path) { return json_error(StatusCode::BAD_REQUEST, "Choose a file or folder in this import source."); }
    let config = (*state.config).clone();
    let db = state.db.clone();
    let library_events = state.library_events.clone();
    blocking(move || {
        let mounts = roots(&config);
        let Some(root) = mounts.get(&mount) else { return json_error(StatusCode::BAD_REQUEST, "Choose a mounted import source."); };
        let root = match std::fs::canonicalize(root) { Ok(value) => value, Err(_) => return json_error(StatusCode::BAD_REQUEST, "Choose an entry inside the mounted import source.") };
        let source = root.join(&path);
        let source = match std::fs::canonicalize(&source) { Ok(value) if value.starts_with(&root) => value, _ => return json_error(StatusCode::BAD_REQUEST, "Choose an entry inside the mounted import source.") };
        let conn = match db.lock_writer() { Ok(value) => value, Err(_) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC) };
        match soh_core::manual_import::run(&conn, &config, job_id, &source) {
            Ok(files) => {
                let count=files.len();
                if let Some(event) = soh_core::arr_v3::library_event_for_job(&conn, job_id, "updated") {
                    let _ = library_events.send(event);
                }
                Json(json!({"ok":true,"files":files,"message":format!("Imported {count} file(s). The source file was kept.")})).into_response()
            }
            Err(soh_core::Error::Invalid(message)) => json_error(StatusCode::BAD_REQUEST, &message),
            Err(_) => json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC),
        }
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
            let directory = metadata.is_dir();
            let bytes = if metadata.is_file() { metadata.len() } else { 0 };
            Some(json!({
                "name": entry.file_name().to_string_lossy(),
                "path": if path.is_empty() { entry.file_name().to_string_lossy().into_owned() } else { format!("{path}/{}", entry.file_name().to_string_lossy()) },
                "type": if directory { "folder" } else { "file" },
                "directory": directory,
                "size": bytes,
                "bytes": bytes
            }))
        }).collect::<Vec<_>>(),
        Err(_) => return json_error(StatusCode::BAD_REQUEST, "The import folder could not be read."),
    };
    items.sort_by_key(|item| item["name"].as_str().unwrap_or("").to_ascii_lowercase());
    let parent = if path.is_empty() { Value::Null } else { Value::String(path.rsplit_once('/').map(|(parent, _)| parent.to_string()).unwrap_or_default()) };
    Json(json!({"items":items,"path":path,"parent":parent,"mount":mount,"mounts":mounts.keys().collect::<Vec<_>>(),"readOnly":true})).into_response()
}
