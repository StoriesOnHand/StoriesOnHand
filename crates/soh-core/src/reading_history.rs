//! Read-only Shelfmark extraction and append-only owner-mapped reading history.
//! Mirrors Python `reading_history.py`.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::acquisition::normalize;
use crate::history::timestamp;

pub const SCHEMA: &str = r#"CREATE TABLE IF NOT EXISTS request_state(request_id INTEGER PRIMARY KEY REFERENCES request(id),state TEXT NOT NULL,origin TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS reading_history_import(
 source TEXT NOT NULL,source_id TEXT NOT NULL,request_id INTEGER REFERENCES request(id) ON DELETE SET NULL,
 status TEXT NOT NULL,delivery_state TEXT NOT NULL,created_at TEXT NOT NULL,updated_at TEXT NOT NULL,
 details TEXT NOT NULL,PRIMARY KEY(source,source_id));
CREATE INDEX IF NOT EXISTS reading_history_request ON reading_history_import(request_id);"#;
pub const KINDS: [&str; 6] = ["book", "audiobook", "manga", "manhwa", "comic", "webtoon"];

#[derive(Debug, Clone, PartialEq)]
pub enum ReadingHistoryError {
    Invalid(String),
    Internal(String),
}
impl ReadingHistoryError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Internal(_) => 500,
        }
    }
}
fn internal<E: std::fmt::Display>(e: E) -> ReadingHistoryError {
    ReadingHistoryError::Internal(e.to_string())
}
fn invalid(message: &str) -> ReadingHistoryError {
    ReadingHistoryError::Invalid(message.into())
}

pub fn ensure_schema(conn: &Connection) -> Result<(), ReadingHistoryError> {
    conn.execute_batch(SCHEMA).map_err(internal)
}

pub fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(v)) => {
            let v = v.trim();
            if v.is_empty() { vec![] } else { vec![v.into()] }
        }
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .take(100)
            .map(str::to_string)
            .collect(),
        _ => vec![],
    }
}
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(Value::Number(v)) => v.as_f64() != Some(0.0),
        Some(Value::String(v)) => !v.is_empty(),
        Some(Value::Array(v)) => !v.is_empty(),
        Some(Value::Object(v)) => !v.is_empty(),
    }
}
fn py_string(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => {
            if *b {
                "True".into()
            } else {
                "False".into()
            }
        }
        Some(v) => v.to_string(),
    }
}
fn first_truthy<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Option<&'a Value> {
    values.into_iter().flatten().find(|v| truthy(Some(v)))
}
fn strip_volume(title: &str) -> String {
    let lower = title.to_lowercase();
    for marker in [
        " - vol ",
        " - vol. ",
        " – vol ",
        " – vol. ",
        " — vol ",
        " — vol. ",
    ] {
        if let Some(pos) = lower.rfind(marker) {
            let tail = &title[pos + marker.len()..];
            if !tail.is_empty()
                && tail
                    .chars()
                    .all(|c| c.is_ascii_digit() || c.is_whitespace())
            {
                return title[..pos].to_string();
            }
        }
    }
    title.to_string()
}
fn valid_cover(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && matches!(
            url.host_str(),
            Some(
                "covers.openlibrary.org"
                    | "cdn.hardcover.app"
                    | "images.hardcover.app"
                    | "assets.hardcover.app"
                    | "s4.anilist.co"
            )
        )
}
fn truncate(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

pub fn metadata(book: &Value, content_type: &str) -> Result<Value, ReadingHistoryError> {
    let object = book
        .as_object()
        .ok_or_else(|| invalid("Unsupported reading identity"))?;
    let empty = Map::new();
    let cached = object
        .get("catalog_metadata")
        .and_then(Value::as_object)
        .unwrap_or(&empty);
    let mut kind = object
        .get("reading_category")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or(if content_type == "audiobook" {
            "audiobook"
        } else {
            "book"
        })
        .to_string();
    if kind.is_empty() {
        kind = "book".into();
    }
    let provider = object.get("provider").and_then(Value::as_str).unwrap_or("");
    let mut identity = py_string(object.get("provider_id").filter(|v| truthy(Some(v))));
    let mut title = first_truthy([object.get("title"), cached.get("title")])
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if !KINDS.contains(&kind.as_str())
        || !matches!(
            provider,
            "openlibrary" | "hardcover" | "anilist" | "suwayomi" | "shelfmark"
        )
        || identity.is_empty()
        || title.is_empty()
    {
        return Err(invalid("Unsupported reading identity"));
    }
    if provider == "openlibrary" {
        identity = identity
            .strip_prefix("/works/")
            .or_else(|| identity.strip_prefix("/books/"))
            .unwrap_or(&identity)
            .to_string();
        let ok = identity.starts_with("OL")
            && matches!(identity.chars().last(), Some('W' | 'M'))
            && identity[2..identity.len() - 1]
                .chars()
                .all(|c| c.is_ascii_digit())
            && !identity[2..identity.len() - 1].is_empty();
        if !ok {
            return Err(invalid("Unsupported Open Library identity"));
        }
    } else if provider != "shelfmark" && !identity.chars().all(|c| c.is_ascii_digit()) {
        return Err(invalid("Unsupported reading identity"));
    }
    if matches!(kind.as_str(), "manga" | "manhwa" | "webtoon") && truthy(object.get("manga_volume"))
    {
        title = strip_volume(&title);
    }
    let authors = strings(first_truthy([
        object.get("authors"),
        cached.get("authors"),
        object.get("author"),
    ]));
    let subjects = strings(first_truthy([
        cached.get("genres"),
        cached.get("subjects"),
        object.get("genres"),
    ]));
    let cover = first_truthy([object.get("cover_url"), cached.get("cover_url")])
        .and_then(Value::as_str)
        .filter(|v| valid_cover(v))
        .map(str::to_string);
    let mut isbns = Vec::new();
    for value in [
        object.get("isbn_10"),
        object.get("isbn_13"),
        cached.get("isbn_10"),
        cached.get("isbn_13"),
    ]
    .into_iter()
    .flatten()
    .filter(|v| truthy(Some(v)))
    {
        let code = py_string(Some(value)).replace('-', "");
        if ((code.len() == 10
            && code
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, 'X' | 'x')))
            || (code.len() == 13 && code.chars().all(|c| c.is_ascii_digit())))
            && !isbns.contains(&code)
        {
            isbns.push(code)
        }
    }
    let description = py_string(first_truthy([
        object.get("description"),
        cached.get("description"),
    ]));
    let year = py_string(first_truthy([
        object.get("publish_year"),
        cached.get("publish_year"),
    ]));
    let language = first_truthy([object.get("language"), cached.get("language")])
        .cloned()
        .unwrap_or(json!(""));
    let destination = match kind.as_str() {
        "book" => "Books",
        "audiobook" => "Audiobooks",
        "manga" => "Manga",
        "manhwa" => "Manhwa",
        "comic" => "Comics",
        _ => "Webtoons",
    };
    Ok(
        json!({"provider":provider,"providerId":identity,"kind":kind,"ref":format!("{provider}:{kind}:{identity}"),"title":truncate(&title,500),"authors":authors,"subjects":subjects,"genreIds":[],"cover":cover,"description":truncate(&description,15000),"isbn":isbns,"year":year,"language":language,"categories":[kind],"rating":0,"destination":destination}),
    )
}

fn row_text(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<String> {
    row.get::<_, Option<String>>(index)
        .map(|v| v.unwrap_or_default())
}
pub fn extract(
    database: &Path,
    instance: &str,
    include_direct: bool,
) -> Result<Value, ReadingHistoryError> {
    let db = Connection::open_with_flags(
        database,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(internal)?;
    let mut hasher = Sha256::new();
    hasher.update(instance.as_bytes());
    let source = format!("shelfmark:{:x}", hasher.finalize());
    let mut rows = Vec::new();
    let mut stmt=db.prepare("SELECT id,user_id,status,delivery_state,content_type,book_data,created_at,reviewed_at,delivery_updated_at FROM download_requests ORDER BY created_at,id").map_err(internal)?;
    let raw = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                row_text(r, 2)?,
                row_text(r, 3)?,
                row_text(r, 4)?,
                row_text(r, 5)?,
                row_text(r, 6)?,
                r.get::<_, Option<String>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })
        .map_err(internal)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(internal)?;
    for (id, user, status, delivery, content, book_data, created, reviewed, delivery_updated) in raw
    {
        let book: Value = serde_json::from_str(&book_data).map_err(internal)?;
        let item = metadata(&book, &content)?;
        let mut details = Map::new();
        for key in [
            "manga_volume",
            "requested_volume",
            "manga_collection_parent",
            "series_position",
            "series_name",
        ] {
            if let Some(v) = book.get(key) {
                details.insert(key.into(), v.clone());
            }
        }
        rows.push(json!({"id":format!("request:{id}"),"userId":user,"status":status,"deliveryState":delivery,"createdAt":timestamp(&created).map_err(|e|invalid(&e))?,"updatedAt":timestamp(delivery_updated.as_deref().or(reviewed.as_deref()).unwrap_or(&created)).map_err(|e|invalid(&e))?,"item":item,"details":details}));
    }
    if include_direct {
        let mut stmt=db.prepare("SELECT id,user_id,request_id,title,author,content_type,final_status,queued_at,terminal_at FROM download_history WHERE request_id IS NULL ORDER BY queued_at,id").map_err(internal)?;
        let raw = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    row_text(r, 3)?,
                    row_text(r, 4)?,
                    row_text(r, 5)?,
                    row_text(r, 6)?,
                    row_text(r, 7)?,
                    r.get::<_, Option<String>>(8)?,
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        for (id, user, title, author, content, final_status, queued, terminal) in raw {
            let book = json!({"provider":"shelfmark","provider_id":format!("download-{id}"),"title":title,"author":author});
            rows.push(json!({"id":format!("download:{id}"),"userId":user,"status":"download-history","deliveryState":final_status,"createdAt":timestamp(&queued).map_err(|e|invalid(&e))?,"updatedAt":timestamp(terminal.as_deref().unwrap_or(&queued)).map_err(|e|invalid(&e))?,"item":metadata(&book,&content)?,"details":{}}));
        }
    }
    Ok(json!({"source":source,"rows":rows}))
}

pub fn import_record(
    conn: &Connection,
    source: &str,
    row: &Value,
    owner: i64,
) -> Result<Value, ReadingHistoryError> {
    ensure_schema(conn)?;
    let item = row
        .get("item")
        .ok_or_else(|| invalid("Invalid reading history"))?;
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let status = row.get("status").and_then(Value::as_str);
    if !source.starts_with("shelfmark:") || !KINDS.contains(&kind) || status.is_none() {
        return Err(invalid("Invalid reading history"));
    }
    let owner_ok: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM gather_user WHERE id=? AND merged_into IS NULL",
            params![owner],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if owner_ok.is_none() {
        return Err(invalid("Review the account mapping"));
    }
    let source_id = py_string(row.get("id"));
    let prior: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM reading_history_import WHERE source=? AND source_id=?",
            params![source, source_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if prior.is_some() {
        return Ok(json!({"imported":false,"newRequest":false}));
    }
    let provider = item.get("provider").and_then(Value::as_str).unwrap_or("");
    let provider_id = py_string(item.get("providerId"));
    let mut exact: Option<i64> = conn
        .query_row(
            "SELECT id FROM catalog WHERE kind=? AND provider=? AND provider_id=?",
            params![kind, provider, provider_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if exact.is_none() && matches!(provider, "shelfmark" | "openlibrary" | "hardcover") {
        let authors: BTreeSet<String> = item
            .get("authors")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(normalize)
            .filter(|v| !v.is_empty())
            .collect();
        let wanted_isbn: BTreeSet<String> = item
            .get("isbn")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_string)
            .collect();
        let mut candidates = Vec::new();
        let mut stmt = conn
            .prepare("SELECT id,title,metadata FROM catalog WHERE kind=?")
            .map_err(internal)?;
        let stored = stmt
            .query_map(params![kind], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(internal)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(internal)?;
        for (id, title, raw) in stored {
            let previous: Value = serde_json::from_str(&raw).map_err(internal)?;
            let old_isbn: BTreeSet<String> = previous
                .get("isbn")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect();
            let old_authors: BTreeSet<String> = previous
                .get("authors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(normalize)
                .collect();
            let same_isbn = !wanted_isbn.is_disjoint(&old_isbn);
            let same_work = normalize(&title)
                == normalize(item.get("title").and_then(Value::as_str).unwrap_or(""))
                && !authors.is_empty()
                && authors == old_authors;
            if same_isbn || same_work {
                candidates.push(id)
            }
        }
        if candidates.len() == 1 {
            exact = Some(candidates[0]);
        }
    }
    let identity = if let Some(id) = exact {
        id
    } else {
        conn.execute(
            "INSERT INTO catalog(kind,title,provider,provider_id,metadata) VALUES(?,?,?,?,?)",
            params![
                kind,
                item.get("title").and_then(Value::as_str).unwrap_or(""),
                provider,
                provider_id,
                item.to_string()
            ],
        )
        .map_err(internal)?;
        conn.last_insert_rowid()
    };
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM request WHERE owner_id=? AND catalog_id=?",
            params![owner, identity],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let created = timestamp(
        row.get("createdAt")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid timestamp"))?,
    )
    .map_err(|e| invalid(&e))?;
    let updated = timestamp(
        row.get("updatedAt")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid timestamp"))?,
    )
    .map_err(|e| invalid(&e))?;
    let request_id = if let Some(id) = existing {
        id
    } else {
        conn.execute(
            "INSERT INTO request(owner_id,catalog_id,created_at) VALUES(?,?,?)",
            params![owner, identity, created],
        )
        .map_err(internal)?;
        let id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO request_state VALUES(?,'imported','shelfmark-history')",
            params![id],
        )
        .map_err(internal)?;
        id
    };
    if existing.is_some() {
        let imported: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM request_state WHERE request_id=? AND origin='shelfmark-history'",
                params![request_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(internal)?;
        if imported.is_some() {
            conn.execute(
                "UPDATE request SET created_at=min(created_at,?) WHERE id=?",
                params![created, request_id],
            )
            .map_err(internal)?;
        }
    }
    let mut details = row
        .get("details")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    details.insert(
        "sourceRef".into(),
        item.get("ref").cloned().unwrap_or(Value::Null),
    );
    conn.execute(
        "INSERT INTO reading_history_import VALUES(?,?,?,?,?,?,?,?)",
        params![
            source,
            source_id,
            request_id,
            status.unwrap(),
            row.get("deliveryState")
                .and_then(Value::as_str)
                .unwrap_or(""),
            created,
            updated,
            Value::Object(details).to_string()
        ],
    )
    .map_err(internal)?;
    Ok(json!({"imported":true,"newRequest":existing.is_none()}))
}

pub type InventoryMatches = dyn Fn(&Value) -> Vec<String>;
pub fn summary(
    conn: &Connection,
    request_id: i64,
    item: &Value,
    inventory: Option<&InventoryMatches>,
) -> Result<Option<Value>, ReadingHistoryError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='reading_history_import'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if exists.is_none() {
        return Ok(None);
    }
    let count: i64 = conn
        .query_row(
            "SELECT count(*) FROM reading_history_import WHERE request_id=?",
            params![request_id],
            |r| r.get(0),
        )
        .map_err(internal)?;
    if count == 0 {
        return Ok(None);
    }
    let paths = inventory.map(|f| f(item)).unwrap_or_default();
    let illustrated = matches!(
        item.get("kind").and_then(Value::as_str),
        Some("manga" | "manhwa" | "webtoon")
    );
    let state = if !paths.is_empty() && illustrated {
        "partial"
    } else if !paths.is_empty() {
        "available"
    } else {
        "imported"
    };
    let message = match state {
        "partial" => "Partly in your library",
        "available" => "In your library",
        _ => "No new download started",
    };
    Ok(Some(
        json!({"state":state,"message":format!("{message} · imported from Shelfmark"),"ready":i64::from(!paths.is_empty()),"total":if illustrated{0}else{1},"progress":if state=="available"{100}else{0},"importedHistory":true}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,merged_into INTEGER);CREATE TABLE catalog(id INTEGER PRIMARY KEY,kind TEXT,title TEXT,provider TEXT,provider_id TEXT,metadata TEXT);CREATE TABLE request(id INTEGER PRIMARY KEY,owner_id INTEGER,catalog_id INTEGER,created_at TEXT);INSERT INTO gather_user VALUES(1,NULL);").unwrap();
        c
    }
    #[test]
    fn metadata_validates_and_cleans() {
        let value=metadata(&json!({"provider":"openlibrary","provider_id":"/works/OL123W","title":"Series — Vol. 2","reading_category":"manga","manga_volume":2,"authors":[" A ",3,""],"cover_url":"https://covers.openlibrary.org/b/id/1.jpg?x=1","isbn_10":"0-123-45678-X"}),"book").unwrap();
        assert_eq!(value["title"], "Series");
        assert_eq!(value["authors"], json!(["A"]));
        assert!(value["cover"].is_null());
        assert_eq!(value["isbn"], json!(["012345678X"]));
        assert_eq!(
            metadata(
                &json!({"provider":"openlibrary","provider_id":"bad","title":"x"}),
                "book"
            )
            .unwrap_err()
            .message(),
            "Unsupported Open Library identity"
        );
    }
    #[test]
    fn import_is_append_only_and_never_starts_job() {
        let c = db();
        let row = json!({"id":"request:1","status":"approved","deliveryState":"available","createdAt":"2024-01-02T03:04:05Z","updatedAt":"2024-01-03T03:04:05Z","item":{"provider":"openlibrary","providerId":"OL123W","kind":"book","ref":"openlibrary:book:OL123W","title":"Dune","authors":["Frank Herbert"],"isbn":[]},"details":{}});
        let first = import_record(&c, "shelfmark:abc", &row, 1).unwrap();
        assert_eq!(first, json!({"imported":true,"newRequest":true}));
        assert_eq!(
            import_record(&c, "shelfmark:abc", &row, 1).unwrap(),
            json!({"imported":false,"newRequest":false})
        );
        let request: i64 = c
            .query_row("SELECT request_id FROM reading_history_import", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(
            summary(&c, request, &row["item"], None).unwrap().unwrap()["state"],
            "imported"
        );
        assert!(!crate::auth::has_table(&c, "acquisition_job").unwrap());
    }
    #[test]
    fn summary_distinguishes_series_and_books() {
        let c = db();
        ensure_schema(&c).unwrap();
        c.execute_batch("INSERT INTO catalog VALUES(1,'book','x','p','1','{}');INSERT INTO request VALUES(7,1,1,'x');INSERT INTO reading_history_import VALUES('s','1',7,'x','x','a','a','{}');").unwrap();
        let paths = |_: &Value| vec!["p".into()];
        assert_eq!(
            summary(&c, 7, &json!({"kind":"manga"}), Some(&paths))
                .unwrap()
                .unwrap()["state"],
            "partial"
        );
        assert_eq!(
            summary(&c, 7, &json!({"kind":"book"}), Some(&paths))
                .unwrap()
                .unwrap()["progress"],
            100
        );
    }
}
