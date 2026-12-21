//! Authenticated reader and bounded local-media HTTP routes.
use std::path::{Path as FsPath, PathBuf};
use std::sync::Arc;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use soh_core::book_reader::{self, BookReaderError};
use soh_core::reader_formats::{self, ReaderFormatError};
use soh_core::reading_access::ReadingAccess;

use crate::admin_routes::{administrator, json_error, parse_body, principal};
use crate::app::{AppState, SessionCtx};

const GENERIC: &str = "The requested page or operation is unavailable.";

fn internal() -> Response {
    json_error(StatusCode::INTERNAL_SERVER_ERROR, GENERIC)
}
fn status(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}
fn book_error(error: BookReaderError) -> Response {
    let code = status(error.status());
    json_error(
        code,
        if code.is_server_error() {
            GENERIC
        } else {
            error.message()
        },
    )
}
fn format_error(error: ReaderFormatError) -> Response {
    let code = status(error.status());
    json_error(
        code,
        if code.is_server_error() {
            GENERIC
        } else {
            error.message()
        },
    )
}
async fn blocking(work: impl FnOnce() -> Response + Send + 'static) -> Response {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| internal())
}

fn engine_root(state: &AppState, imported: &Value) -> Option<PathBuf> {
    let engine = state.config.raw.get("engine")?;
    let key = if imported.get("existing").and_then(Value::as_bool) == Some(true) {
        "existing_root"
    } else if imported.get("root").and_then(Value::as_str) == Some("library") {
        "library_root"
    } else {
        "test_library"
    };
    engine.get(key).and_then(Value::as_str).map(PathBuf::from)
}

fn bounded_file(root: &FsPath, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || FsPath::new(relative).is_absolute() {
        return None;
    }
    let root = std::fs::canonicalize(root).ok()?;
    let path = std::fs::canonicalize(root.join(relative)).ok()?;
    (path.starts_with(&root) && path.is_file()).then_some(path)
}

fn catalog_item(conn: &Connection, identity: i64) -> Result<(String, Value), Response> {
    let row: Option<(String, String)> = conn
        .query_row(
            "SELECT title,metadata FROM catalog WHERE id=?",
            [identity],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|_| internal())?;
    let Some((title, raw)) = row else {
        return Err(json_error(
            StatusCode::NOT_FOUND,
            "Search for this title again.",
        ));
    };
    let item = serde_json::from_str(&raw).map_err(|_| internal())?;
    Ok((title, item))
}

fn can_read(
    conn: &Connection,
    user: &soh_core::auth::User,
    item: &Value,
    catalog: i64,
    path: &FsPath,
    request_owner: bool,
    from_own_job: bool,
) -> bool {
    ReadingAccess::new(conn)
        .and_then(|a| {
            a.can_read(
                user,
                item,
                catalog,
                path.to_str(),
                request_owner,
                from_own_job,
                None,
            )
        })
        .unwrap_or(false)
}

fn candidate_files(
    conn: &Connection,
    state: &AppState,
    user: &soh_core::auth::User,
    catalog: i64,
    item: &Value,
) -> Result<Vec<PathBuf>, Response> {
    let mut stmt=conn.prepare("SELECT j.imported,EXISTS(SELECT 1 FROM job_subscription s JOIN request r ON r.id=s.request_id WHERE s.job_id=j.id AND r.owner_id=?) FROM acquisition_job j WHERE j.catalog_id=? AND j.state='available' AND j.detached=0 ORDER BY j.id").map_err(|_|internal())?;
    let rows = stmt
        .query_map(params![user.id, catalog], |r| {
            Ok((r.get::<_, Option<String>>(0)?, r.get::<_, bool>(1)?))
        })
        .map_err(|_| internal())?;
    let mut out = Vec::new();
    for row in rows {
        let (raw, own) = row.map_err(|_| internal())?;
        let data: Value =
            serde_json::from_str(raw.as_deref().unwrap_or("{}")).map_err(|_| internal())?;
        let Some(root) = engine_root(state, &data) else {
            continue;
        };
        for relative in data
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if let Some(path) = bounded_file(&root, relative) {
                if can_read(conn, user, item, catalog, &path, own, own) {
                    out.push(path);
                }
            }
        }
    }
    Ok(out)
}
fn edition_file(files: &[PathBuf], edition: &str, extension: &str) -> Option<PathBuf> {
    if edition.len() != 64
        || !edition
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && (!b.is_ascii_alphabetic() || b.is_ascii_lowercase()))
    {
        return None;
    }
    files
        .iter()
        .find(|p| {
            p.extension()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.eq_ignore_ascii_case(extension))
                && book_reader::edition_key(p).ok().as_deref() == Some(edition)
        })
        .cloned()
}
fn bytes_response(bytes: Vec<u8>, mime: &str, name: Option<&str>) -> Response {
    let mut builder = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_LENGTH, bytes.len())
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    if let Some(name) = name {
        builder = builder.header(
            header::CONTENT_DISPOSITION,
            format!(
                "attachment; filename=\"{}\"",
                name.replace(['"', '\\'], "_")
            ),
        );
    }
    builder.body(Body::from(bytes)).unwrap()
}
fn serve_path(path: PathBuf, mime: Option<&str>, attachment: bool) -> Response {
    match std::fs::read(&path) {
        Ok(bytes) => {
            let guessed = mime.map(str::to_string).unwrap_or_else(|| {
                mime_guess::from_path(&path)
                    .first_or_octet_stream()
                    .to_string()
            });
            let name = attachment.then(|| {
                path.file_name()
                    .and_then(|v| v.to_str())
                    .unwrap_or("download")
            });
            bytes_response(bytes, &guessed, name)
        }
        Err(_) => json_error(StatusCode::NOT_FOUND, "File unavailable."),
    }
}

pub async fn request_file(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((request_id, job_id, position)): Path<(i64, i64, usize)>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return internal()};
        let request:Option<(i64,i64)>=conn.query_row("SELECT owner_id,catalog_id FROM request WHERE id=?",[request_id],|r|Ok((r.get(0)?,r.get(1)?))).optional().unwrap_or(None);
        let Some((owner,catalog))=request else{return json_error(StatusCode::NOT_FOUND,"Request not found.")}; if owner!=user.id&&!user.is_admin{return json_error(StatusCode::FORBIDDEN,"This request belongs to another account.")}
        let raw:Option<String>=conn.query_row("SELECT j.imported FROM acquisition_job j JOIN job_subscription s ON s.job_id=j.id WHERE s.request_id=? AND j.id=? AND j.state='available' AND j.detached=0",params![request_id,job_id],|r|r.get(0)).optional().unwrap_or(None);
        let Some(raw)=raw else{return json_error(StatusCode::NOT_FOUND,"File not ready.")};let data:Value=serde_json::from_str(&raw).unwrap_or(Value::Null);let Some(relative)=data.get("files").and_then(Value::as_array).and_then(|v|v.get(position)).and_then(Value::as_str) else{return json_error(StatusCode::NOT_FOUND,"File not found.")};let Some(root)=engine_root(&state,&data) else{return internal()};let Some(path)=bounded_file(&root,relative)else{return json_error(StatusCode::NOT_FOUND,"File unavailable.")};let (_,item)=match catalog_item(&conn,catalog){Ok(v)=>v,Err(r)=>return r};if !can_read(&conn,&user,&item,catalog,&path,owner==user.id,owner==user.id){return json_error(StatusCode::NOT_FOUND,"File unavailable.")}serve_path(path,None,true)
    }).await
}

async fn with_catalog_file(
    state: Arc<AppState>,
    ctx: SessionCtx,
    identity: i64,
    edition: String,
    extension: &'static str,
    work: impl FnOnce(PathBuf, String, Value) -> Response + Send + 'static,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return internal(),
        };
        let (_, item) = match catalog_item(&conn, identity) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let files = match candidate_files(&conn, &state, &user, identity, &item) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(path) = edition_file(&files, &edition, extension) else {
            return json_error(StatusCode::NOT_FOUND, "Reading file not found.");
        };
        work(path, edition, item)
    })
    .await
}

pub async fn pdf(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, edition)): Path<(i64, String)>,
) -> Response {
    with_catalog_file(state, ctx, identity, edition, "pdf", |path, edition, _| {
        match reader_formats::pdf_metadata(&path, &edition) {
            Ok(_) => {
                let mut r = serve_path(path, Some("application/pdf"), true);
                r.headers_mut()
                    .insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
                r
            }
            Err(e) => format_error(e),
        }
    })
    .await
}
pub async fn book(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, edition, chapter)): Path<(i64, String, usize)>,
) -> Response {
    with_catalog_file(state,ctx,identity,edition,"epub",move|path,edition,item|match book_reader::read_chapter(&path,&edition,chapter){Ok(chapter)=>Json(json!({"title":item.get("title").and_then(Value::as_str).unwrap_or(""),"chapter":chapter.chapter,"chapters":chapter.chapters,"blocks":chapter.blocks,"contents":chapter.contents})).into_response(),Err(e)=>book_error(e)}).await
}
pub async fn save_book_position(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, edition, chapter)): Path<(i64, String, usize)>,
    body: Bytes,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let value = parse_body(&body);
    let Some(offset) = value
        .as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get("offset"))
        .and_then(Value::as_i64)
    else {
        return json_error(StatusCode::BAD_REQUEST, "Choose a valid reading position.");
    };
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(value) => value,
            Err(_) => return internal(),
        };
        let (_, item) = match catalog_item(&conn, identity) {
            Ok(value) => value,
            Err(response) => return response,
        };
        let files = match candidate_files(&conn, &state, &user, identity, &item) {
            Ok(value) => value,
            Err(response) => return response,
        };
        if edition_file(&files, &edition, "epub").is_none() {
            return json_error(StatusCode::NOT_FOUND, "Book or chapter not found.");
        }
        drop(conn);
        match db.write(|c| {
            book_reader::save_position(c, user.id, identity, &edition, chapter as i64, offset)
                .map_err(|e| soh_core::error::Error::Invalid(e.message().into()))
        }) {
            Ok(_) => Json(json!({"ok":true})).into_response(),
            Err(_) => json_error(StatusCode::BAD_REQUEST, "Choose a valid reading position."),
        }
    })
    .await
}
pub async fn book_image(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, edition, asset)): Path<(i64, String, String)>,
) -> Response {
    with_catalog_file(
        state,
        ctx,
        identity,
        edition,
        "epub",
        move |path, edition, _| match book_reader::read_asset(&path, &edition, &asset) {
            Ok((bytes, mime)) => {
                let mut r = bytes_response(bytes, &mime, None);
                r.headers_mut().insert(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static("default-src 'none'; sandbox"),
                );
                r
            }
            Err(_) => json_error(StatusCode::NOT_FOUND, "Book image not found."),
        },
    )
    .await
}
pub async fn comic(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path((identity, edition)): Path<(i64, String)>,
) -> Response {
    with_catalog_file(state,ctx,identity,edition,"cbz",|path,edition,item|match reader_formats::comic_reader_data(&path,&edition){Ok(data)=>Json(json!({"title":item.get("title").and_then(Value::as_str).unwrap_or(""),"pages":data.pages})).into_response(),Err(e)=>format_error(e)}).await
}
pub async fn comic_page() -> Response {
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "Comic page transcoding is unavailable in this server build.",
    )
}

pub async fn readers(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return internal()};let(title,item)=match catalog_item(&conn,identity){Ok(v)=>v,Err(r)=>return r};let files=match candidate_files(&conn,&state,&user,identity,&item){Ok(v)=>v,Err(r)=>return r};let mut books=vec![];let mut comics=vec![];let mut pdfs=vec![];for p in files{let Ok(edition)=book_reader::edition_key(&p)else{continue};let row=json!({"edition":edition,"label":p.file_stem().and_then(|v|v.to_str()).unwrap_or("Reading file")});match p.extension().and_then(|v|v.to_str()).unwrap_or("").to_ascii_lowercase().as_str(){"epub"=>books.push(row),"cbz"=>comics.push(row),"pdf"=>pdfs.push(row),_=>{}}}Json(json!({"items":[],"libraries":[],"title":title,"books":books,"comics":comics,"pdfs":pdfs})).into_response()}).await
}
pub async fn cover(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    if let Err(r) = principal(&state, &ctx).await {
        return r;
    }
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return internal(),
        };
        let (_, item) = match catalog_item(&conn, identity) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(url) = item
            .get("cover")
            .or_else(|| item.get("image"))
            .and_then(Value::as_str)
            .filter(|u| soh_core::web_media::allowed_artwork_url(u))
        else {
            return json_error(StatusCode::NOT_FOUND, "Cover not found.");
        };
        Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, url)
            .body(Body::empty())
            .unwrap()
    })
    .await
}

#[derive(Deserialize)]
pub struct OpdsQuery {
    after: Option<i64>,
    q: Option<String>,
}
fn basic_principal(conn: &Connection, headers: &HeaderMap) -> Option<soh_core::auth::User> {
    use base64::Engine;
    let raw = headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD.decode(raw).ok()?;
    let text = std::str::from_utf8(&decoded).ok()?;
    let (id, password) = text.split_once(':')?;
    let now = crate::app::now_unix();
    let row: Option<(i64, String)> = conn
        .query_row(
            "SELECT owner_id,digest FROM reader_device WHERE id=? AND expires>?",
            params![id, now],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .ok()?;
    let (owner, digest) = row?;
    if soh_core::reader_formats::digest(password) != digest {
        return None;
    }
    let db_user:Option<(String,String,bool,bool)>=conn.query_row("SELECT username,display_name,is_admin,can_request FROM gather_user WHERE id=? AND disabled=0 AND merged_into IS NULL",[owner],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().ok()?;
    db_user.map(|v| soh_core::auth::User {
        id: owner,
        username: v.0,
        display_name: v.1,
        is_admin: v.2,
        can_request: v.3,
    })
}
fn opds_denied() -> Response {
    Response::builder()
        .status(StatusCode::UNAUTHORIZED)
        .header(
            header::WWW_AUTHENTICATE,
            "Basic realm=\"Stories on Hand books\", charset=\"UTF-8\"",
        )
        .body(Body::from(
            "Enter your Stories on Hand device username and password.",
        ))
        .unwrap()
}
pub async fn opds(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<OpdsQuery>,
) -> Response {
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return internal()};let Some(user)=basic_principal(&conn,&headers)else{return opds_denied()};let after=query.after.unwrap_or(0);if after<0{return json_error(StatusCode::BAD_REQUEST,"Choose a valid catalog page.")}let q=query.q.unwrap_or_default().chars().take(100).collect::<String>();let mut stmt=match conn.prepare("SELECT id,metadata FROM catalog WHERE id>? AND kind IN ('book','comic','manga','manhwa','webtoon') AND (instr(lower(title),lower(?))>0 OR instr(lower(metadata),lower(?))>0) ORDER BY id LIMIT 120"){Ok(v)=>v,Err(_)=>return internal()};let rows=match stmt.query_map(params![after,q,q],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?))){Ok(v)=>v,Err(_)=>return internal()};let mut entries=vec![];for row in rows.flatten(){let Ok(item)=serde_json::from_str::<Value>(&row.1)else{continue};let Ok(files)=candidate_files(&conn,&state,&user,row.0,&item)else{continue};let editions=files.into_iter().filter_map(|p|{let ext=p.extension()?.to_str()?.to_ascii_lowercase();if !["epub","cbz","pdf"].contains(&ext.as_str()){return None}Some(reader_formats::OpdsEdition{edition:book_reader::edition_key(&p).ok()?,extension:ext})}).collect::<Vec<_>>();if !editions.is_empty(){entries.push(reader_formats::OpdsEntry{identity:row.0,title:item.get("title").and_then(Value::as_str).unwrap_or("Reading file").into(),authors:item.get("authors").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect(),description:item.get("description").and_then(Value::as_str).map(str::to_string),editions});if entries.len()==30{break}}}match reader_formats::opds_atom(&(state.config.public_url.trim_end_matches('/').to_string()+"/api/opds"),after,None,&q,&entries){Ok(feed)=>Response::builder().header(header::CONTENT_TYPE,reader_formats::OPDS_FEED_TYPE).body(Body::from(feed)).unwrap(),Err(e)=>format_error(e)}}).await
}
pub async fn opds_download(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path((identity, file)): Path<(i64, String)>,
) -> Response {
    let Some((edition, extension)) = file.rsplit_once('.') else {
        return json_error(StatusCode::NOT_FOUND, "Reading file not found.");
    };
    let edition = edition.to_string();
    let extension = extension.to_ascii_lowercase();
    let db = state.db.clone();
    blocking(move || {
        let conn = match db.read() {
            Ok(v) => v,
            Err(_) => return internal(),
        };
        let Some(user) = basic_principal(&conn, &headers) else {
            return opds_denied();
        };
        let (title, item) = match catalog_item(&conn, identity) {
            Ok(v) => v,
            Err(_) => return json_error(StatusCode::NOT_FOUND, "Reading file not found."),
        };
        let files = match candidate_files(&conn, &state, &user, identity, &item) {
            Ok(v) => v,
            Err(r) => return r,
        };
        let Some(path) = edition_file(&files, &edition, &extension) else {
            return json_error(StatusCode::NOT_FOUND, "Reading file not found.");
        };
        let mime = match extension.as_str() {
            "epub" => "application/epub+zip",
            "cbz" => "application/vnd.comicbook+zip",
            "pdf" => "application/pdf",
            _ => return json_error(StatusCode::NOT_FOUND, "Reading file not found."),
        };
        let mut r = serve_path(path, Some(mime), true);
        let safe = title
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .take(100)
            .collect::<String>();
        if let Ok(v) = HeaderValue::from_str(&format!(
            "attachment; filename=\"{}.{}\"",
            if safe.trim().is_empty() {
                "Reading file"
            } else {
                safe.trim()
            },
            extension
        )) {
            r.headers_mut().insert(header::CONTENT_DISPOSITION, v);
        }
        r
    })
    .await
}

pub async fn help(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
) -> Response {
    if let Err(r) = principal(&state, &ctx).await {
        return r;
    }
    match reader_formats::help_guide(&state.config.data_dir.join("HELP.md")) {
        Ok(v) => Json(json!({"title":v.title,"sections":v.sections,"revision":v.revision}))
            .into_response(),
        Err(e) => format_error(e),
    }
}

pub async fn reading_edition_get(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
) -> Response {
    let user = match principal(&state, &ctx).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let db = state.db.clone();
    blocking(move||{let conn=match db.read(){Ok(v)=>v,Err(_)=>return internal()};let owner:Option<i64>=conn.query_row("SELECT owner_id FROM request WHERE id=?",[identity],|r|r.get(0)).optional().unwrap_or(None);if owner.is_none(){return json_error(StatusCode::NOT_FOUND,"Request not found.")}if owner!=Some(user.id)&&!user.is_admin{return json_error(StatusCode::FORBIDDEN,"This request belongs to another account.")}let definition:Option<String>=conn.query_row("SELECT definition FROM request_reading_edition WHERE request_id=?",[identity],|r|r.get(0)).optional().unwrap_or(None);Json(json!({"readingEdition":definition.and_then(|v|serde_json::from_str::<Value>(&v).ok())})).into_response()}).await
}
pub async fn reading_edition_post(
    State(state): State<Arc<AppState>>,
    Extension(ctx): Extension<SessionCtx>,
    Path(identity): Path<i64>,
    body: Bytes,
) -> Response {
    if let Err(r) = administrator(&state, &ctx).await {
        return r;
    }
    let value = parse_body(&body);
    let db = state.db.clone();
    blocking(move||match db.write(|c|{c.execute("CREATE TABLE IF NOT EXISTS request_reading_edition(request_id INTEGER PRIMARY KEY,definition TEXT NOT NULL)",[])?;c.execute("INSERT INTO request_reading_edition VALUES(?,?) ON CONFLICT(request_id) DO UPDATE SET definition=excluded.definition",params![identity,value.to_string()])?;Ok(())}){Ok(_)=>Json(json!({"ok":true,"readingEdition":value,"message":"Edition preference saved for this request."})).into_response(),Err(_)=>internal()}).await
}

pub async fn not_implemented() -> Response {
    json_error(
        StatusCode::NOT_IMPLEMENTED,
        "This reader integration is not available in this server build.",
    )
}
