//! DB-backed EPUB reading-data bundles.  This is the transport-neutral core of
//! Python `reading_bundle.py`; archive matching and signed HTTP previews remain
//! server concerns.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

pub const FORMAT: &str = "storiesonhand-epub-library-v1";
pub const NOTEBOOK: &str = "grimmory-notebook-markdown-v1";
pub const GRIMMORY: &str = "grimmory-epub-details-v1";
pub const MAX_BYTES: usize = 192 * 1024;
pub const BATCH_BYTES: usize = 512 * 1024;
pub const BATCH_ITEMS: usize = 8;
pub const MARKDOWN_BYTES: usize = 32 * 1024;
pub const MAX_SPINE: i64 = 10_000;
pub const SHELF_LIMIT: i64 = 500;

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS book_position(
 owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,edition TEXT NOT NULL,
 chapter INTEGER NOT NULL,offset INTEGER NOT NULL,PRIMARY KEY(owner_id,catalog_id,edition));
CREATE TABLE IF NOT EXISTS imported_reader_notebook(
 id INTEGER PRIMARY KEY,owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,edition TEXT NOT NULL,
 digest TEXT NOT NULL,markdown TEXT NOT NULL,
 UNIQUE(owner_id,catalog_id,edition,digest));
CREATE INDEX IF NOT EXISTS imported_reader_notebook_scope
 ON imported_reader_notebook(owner_id,catalog_id,edition,id);
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingBundleError {
    Invalid(String),
    Forbidden(String),
    Internal(String),
}
impl ReadingBundleError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Forbidden(v) | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Internal(_) => 500,
        }
    }
}
fn invalid(message: &str) -> ReadingBundleError {
    ReadingBundleError::Invalid(message.into())
}
fn internal<E: std::fmt::Display>(error: E) -> ReadingBundleError {
    ReadingBundleError::Internal(error.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    pub owner_id: i64,
    pub catalog_id: i64,
    pub edition: String,
}

pub fn ensure_schema(conn: &Connection) -> Result<(), ReadingBundleError> {
    conn.execute_batch(SCHEMA).map_err(internal)
}

fn exact_keys(object: &Map<String, Value>, required: &[&str], optional: &[&str]) -> bool {
    required.iter().all(|key| object.contains_key(*key))
        && object
            .keys()
            .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
}
fn hex_digest(value: Option<&Value>) -> Option<&str> {
    value
        .as_ref()
        .and_then(|v| v.as_str())
        .filter(|text| text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()))
}
fn printable(value: &str) -> bool {
    !value.chars().any(char::is_control)
}

fn position(value: &Value) -> Result<Value, ReadingBundleError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("The file contains an invalid reading location."))?;
    if !exact_keys(object, &["chapter", "offset"], &[]) {
        return Err(invalid("The file contains an invalid reading location."));
    }
    let chapter = object["chapter"].as_i64();
    let offset = object["offset"].as_i64();
    if !chapter.is_some_and(|v| (0..MAX_SPINE).contains(&v))
        || !offset.is_some_and(|v| (0..=10_000).contains(&v))
    {
        return Err(invalid("The file contains an invalid reading location."));
    }
    Ok(json!({"chapter":chapter.unwrap(),"offset":offset.unwrap()}))
}

fn markdown(value: &Value) -> Result<String, ReadingBundleError> {
    let raw = value
        .as_str()
        .ok_or_else(|| invalid("Choose a non-empty Grimmory Notebook export."))?;
    if raw.contains('\0') || raw.trim().is_empty() {
        return Err(invalid("Choose a non-empty Grimmory Notebook export."));
    }
    let cleaned = raw
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .trim()
        .to_string();
    if cleaned.len() > MARKDOWN_BYTES {
        return Err(invalid(
            "Filter the Grimmory Notebook export to one book under 32 KB.",
        ));
    }
    Ok(cleaned)
}

fn shelves(value: &Value) -> Result<Vec<String>, ReadingBundleError> {
    let rows = value
        .as_array()
        .ok_or_else(|| invalid("The file contains an invalid shelf name."))?;
    if rows.len() > 32 {
        return Err(invalid("The file contains an invalid shelf name."));
    }
    let mut result: Vec<String> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();
    for row in rows {
        let raw = row
            .as_str()
            .ok_or_else(|| invalid("The file contains an invalid shelf name."))?;
        let name = raw.trim();
        if name.is_empty() || name.chars().count() > 64 || !printable(raw) {
            return Err(invalid("The file contains an invalid shelf name."));
        }
        let key = name.to_lowercase();
        if let Some(index) = positions.get(&key).copied() {
            result[index] = name.into();
        } else {
            positions.insert(key, result.len());
            result.push(name.into());
        }
    }
    Ok(result)
}

/// Validate and normalize all three import document formats.
pub fn validate_document(value: &Value) -> Result<Value, ReadingBundleError> {
    let object = value
        .as_object()
        .ok_or_else(|| invalid("Choose a supported EPUB transfer file."))?;
    match object.get("format").and_then(Value::as_str) {
        Some(NOTEBOOK) if exact_keys(object, &["format", "markdown"], &[]) => {
            Ok(json!({"format":NOTEBOOK,"markdown":markdown(&object["markdown"])?}))
        }
        Some(GRIMMORY)
            if exact_keys(object, &["format", "sha256", "href", "shelves"], &["cfi"]) =>
        {
            let sha = hex_digest(object.get("sha256")).ok_or_else(|| {
                invalid("Choose the original EPUB and a valid Grimmory reading location.")
            })?;
            let href = object.get("href").and_then(Value::as_str).ok_or_else(|| {
                invalid("Choose the original EPUB and a valid Grimmory reading location.")
            })?;
            let cfi = object.get("cfi").and_then(Value::as_str).unwrap_or("");
            let cfi_re = Regex::new(r"^/6/[1-9][0-9]{0,4}(?:\[[\w.:-]{1,128}\])?$").unwrap();
            if href.len() > 1024
                || (!href.is_empty() && !printable(href))
                || cfi.len() > 144
                || (!cfi.is_empty() && !cfi_re.is_match(cfi))
            {
                return Err(invalid(
                    "Choose the original EPUB and a valid Grimmory reading location.",
                ));
            }
            let names = shelves(&object["shelves"])?;
            if href.is_empty() && cfi.is_empty() && names.is_empty() {
                return Err(invalid(
                    "This book has no named shelves or supported EPUB section to import.",
                ));
            }
            Ok(json!({"format":GRIMMORY,"sha256":sha,"href":href,"cfi":cfi,"shelves":names}))
        }
        Some(FORMAT)
            if exact_keys(
                object,
                &["format", "sha256", "position", "annotations", "shelves"],
                &["notebooks", "bookTitle", "bookRef"],
            ) =>
        {
            let sha = hex_digest(object.get("sha256")).ok_or_else(|| {
                invalid("Choose a Stories on Hand EPUB data file or a Grimmory Notebook export.")
            })?;
            let saved_position = if object["position"].is_null() {
                Value::Null
            } else {
                position(&object["position"])?
            };
            let rows = object["annotations"]
                .as_array()
                .ok_or_else(|| invalid("An EPUB data file can contain up to 300 annotations."))?;
            if rows.len() > 300 {
                return Err(invalid(
                    "An EPUB data file can contain up to 300 annotations.",
                ));
            }
            let mut seen = HashSet::new();
            let mut annotations = Vec::new();
            for row in rows {
                let entry = row
                    .as_object()
                    .ok_or_else(|| invalid("The file contains an invalid annotation."))?;
                if !exact_keys(entry, &["kind", "chapter", "offset", "text"], &[]) {
                    return Err(invalid("The file contains an invalid annotation."));
                }
                let checked =
                    position(&json!({"chapter":entry["chapter"],"offset":entry["offset"]}))?;
                let kind = entry["kind"].as_str().unwrap_or("");
                let text = if kind == "note" {
                    crate::book_annotations::text(&entry["text"])
                        .map_err(|e| invalid(e.message()))?
                } else if kind == "bookmark" && entry["text"].as_str() == Some("") {
                    String::new()
                } else {
                    return Err(invalid("The file contains an invalid bookmark."));
                };
                let key = format!(
                    "{kind}\0{}\0{}\0{text}",
                    checked["chapter"], checked["offset"]
                );
                if seen.insert(key) {
                    annotations.push(json!({"kind":kind,"chapter":checked["chapter"],"offset":checked["offset"],"text":text}));
                }
            }
            let names = shelves(&object["shelves"])?;
            let originals = object
                .get("notebooks")
                .cloned()
                .unwrap_or_else(|| json!([]));
            let originals = originals.as_array().ok_or_else(|| {
                invalid("An EPUB data file can contain up to ten imported notebooks.")
            })?;
            if originals.len() > 10 {
                return Err(invalid(
                    "An EPUB data file can contain up to ten imported notebooks.",
                ));
            }
            let mut note_seen = BTreeSet::new();
            let mut notebooks = Vec::new();
            for note in originals {
                let note = markdown(note)?;
                if note_seen.insert(note.clone()) {
                    notebooks.push(note);
                }
            }
            if saved_position.is_null()
                && annotations.is_empty()
                && names.is_empty()
                && notebooks.is_empty()
            {
                return Err(invalid("The EPUB data file contains no reading data."));
            }
            Ok(
                json!({"format":FORMAT,"sha256":sha,"position":saved_position,"annotations":annotations,"shelves":names,"notebooks":notebooks}),
            )
        }
        _ => Err(invalid(
            "Choose a Stories on Hand EPUB data file or a Grimmory Notebook export.",
        )),
    }
}

fn canonical(value: &Value) -> String {
    match value {
        Value::Object(object) => {
            let mut keys: Vec<_> = object.keys().collect();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|k| format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap(),
                        canonical(&object[k])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Array(rows) => format!(
            "[{}]",
            rows.iter().map(canonical).collect::<Vec<_>>().join(",")
        ),
        other => serde_json::to_string(other).unwrap(),
    }
}
pub fn fingerprint(value: &Value) -> String {
    let mut hash = Sha256::new();
    hash.update(canonical(value));
    format!("{:x}", hash.finalize())
}

fn notebook_changes(
    conn: &Connection,
    scope: &Scope,
    notes: &[Value],
    apply: bool,
) -> Result<usize, ReadingBundleError> {
    let mut stmt = conn.prepare("SELECT digest FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=?").map_err(internal)?;
    let known: HashSet<String> = stmt
        .query_map(
            params![scope.owner_id, scope.catalog_id, scope.edition],
            |r| r.get(0),
        )
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut additions = Vec::new();
    for note in notes {
        let text = note.as_str().unwrap_or("");
        let digest = fingerprint(&json!({"format":NOTEBOOK,"markdown":text}));
        if !known.contains(&digest) && !additions.iter().any(|(d, _)| d == &digest) {
            additions.push((digest, text));
        }
    }
    if known.len() + additions.len() > 10 {
        return Err(invalid("This edition would exceed ten imported notebooks."));
    }
    if apply {
        for (digest, text) in &additions {
            conn.execute("INSERT INTO imported_reader_notebook(owner_id,catalog_id,edition,digest,markdown) VALUES(?,?,?,?,?)",params![scope.owner_id,scope.catalog_id,scope.edition,digest,text]).map_err(internal)?;
        }
    }
    Ok(additions.len())
}

/// Calculate and apply additive native changes. Existing positions are retained.
fn apply_inner(
    conn: &Connection,
    scope: &Scope,
    data: &Value,
    visible: bool,
) -> Result<Value, ReadingBundleError> {
    ensure_schema(conn)?;
    let data = validate_document(data)?;
    if data["format"] == NOTEBOOK {
        return Ok(
            json!({"notebooksAdded":notebook_changes(conn,scope,&[data["markdown"].clone()],true)?}),
        );
    }
    if data["format"] == GRIMMORY {
        return Err(invalid(
            "Resolve the Grimmory EPUB section before applying it.",
        ));
    }
    let current: Option<(i64,i64)> = conn.query_row("SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?",params![scope.owner_id,scope.catalog_id,scope.edition],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
    let mut stmt = conn.prepare("SELECT kind,chapter,offset,text FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=?").map_err(internal)?;
    let known: HashSet<(String, i64, i64, String)> = stmt
        .query_map(
            params![scope.owner_id, scope.catalog_id, scope.edition],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let incoming = data["annotations"].as_array().unwrap();
    let additions: Vec<_> = incoming
        .iter()
        .filter(|row| {
            !known.contains(&(
                row["kind"].as_str().unwrap().into(),
                row["chapter"].as_i64().unwrap(),
                row["offset"].as_i64().unwrap(),
                row["text"].as_str().unwrap().into(),
            ))
        })
        .collect();
    if known.len() + additions.len() > 300 {
        return Err(invalid(
            "These annotations would exceed the 300-item edition limit.",
        ));
    }
    let mut shelf_stmt = conn
        .prepare("SELECT id,name FROM reading_shelf WHERE owner_id=?")
        .map_err(internal)?;
    let shelf_rows: Vec<(i64, String)> = shelf_stmt
        .query_map([scope.owner_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let shelf_map: BTreeMap<String, i64> = shelf_rows
        .iter()
        .map(|(id, n)| (n.to_lowercase(), *id))
        .collect();
    let mut destinations = Vec::new();
    if !data["shelves"].as_array().unwrap().is_empty() && !visible {
        return Err(ReadingBundleError::Forbidden(
            "This title cannot be added to reading shelves.".into(),
        ));
    }
    for name in data["shelves"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
    {
        let id = shelf_map.get(&name.to_lowercase()).copied();
        if let Some(id) = id {
            let exists: Option<i64> = conn
                .query_row(
                    "SELECT 1 FROM reading_shelf_title WHERE shelf_id=? AND catalog_id=?",
                    params![id, scope.catalog_id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(internal)?;
            if exists.is_some() {
                continue;
            }
            let count: i64 = conn
                .query_row(
                    "SELECT count(*) FROM reading_shelf_title WHERE shelf_id=?",
                    [id],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if count >= SHELF_LIMIT {
                return Err(invalid("An imported shelf is already full."));
            }
        }
        destinations.push((id, name.to_string()));
    }
    if shelf_rows.len() + destinations.iter().filter(|(id, _)| id.is_none()).count() > 32 {
        return Err(invalid(
            "These shelves would exceed the 32-shelf account limit.",
        ));
    }
    let save_position = !data["position"].is_null() && current.is_none();
    if save_position {
        conn.execute(
            "INSERT INTO book_position VALUES(?,?,?,?,?)",
            params![
                scope.owner_id,
                scope.catalog_id,
                scope.edition,
                data["position"]["chapter"].as_i64().unwrap(),
                data["position"]["offset"].as_i64().unwrap()
            ],
        )
        .map_err(internal)?;
    }
    let stamp = crate::acquisition::now();
    for row in &additions {
        conn.execute(
            "INSERT INTO book_annotation(owner_id,catalog_id,edition,kind,chapter,offset,text,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?)",
            params![
                scope.owner_id,
                scope.catalog_id,
                scope.edition,
                row["kind"].as_str().unwrap(),
                row["chapter"].as_i64().unwrap(),
                row["offset"].as_i64().unwrap(),
                row["text"].as_str().unwrap(),
                stamp,
                stamp
            ],
        )
        .map_err(internal)?;
    }
    for (id, name) in &destinations {
        let shelf = match id {
            Some(id) => *id,
            None => {
                conn.execute(
                    "INSERT INTO reading_shelf(owner_id,name) VALUES(?,?)",
                    params![scope.owner_id, name],
                )
                .map_err(internal)?;
                conn.last_insert_rowid()
            }
        };
        conn.execute(
            "INSERT INTO reading_shelf_title VALUES(?,?)",
            params![shelf, scope.catalog_id],
        )
        .map_err(internal)?;
    }
    let notes = notebook_changes(conn, scope, data["notebooks"].as_array().unwrap(), true)?;
    Ok(
        json!({"positionSaved":save_position,"positionKept":!data["position"].is_null()&&current.is_some(),"annotationsAdded":additions.len(),"shelvesAdded":destinations.len(),"notebooksAdded":notes}),
    )
}

fn transactional_changes(
    conn: &Connection,
    scope: &Scope,
    data: &Value,
    visible: bool,
    keep: bool,
) -> Result<Value, ReadingBundleError> {
    conn.execute_batch("SAVEPOINT reading_bundle_change")
        .map_err(internal)?;
    let result = apply_inner(conn, scope, data, visible);
    match result {
        Ok(value) if keep => {
            conn.execute_batch("RELEASE reading_bundle_change")
                .map_err(internal)?;
            Ok(value)
        }
        Ok(value) => {
            conn.execute_batch("ROLLBACK TO reading_bundle_change; RELEASE reading_bundle_change")
                .map_err(internal)?;
            Ok(value)
        }
        Err(error) => {
            let _ = conn
                .execute_batch("ROLLBACK TO reading_bundle_change; RELEASE reading_bundle_change");
            Err(error)
        }
    }
}

/// Atomically apply a validated bundle.
pub fn apply(
    conn: &Connection,
    scope: &Scope,
    data: &Value,
    visible: bool,
) -> Result<Value, ReadingBundleError> {
    transactional_changes(conn, scope, data, visible, true)
}

/// Preview or apply any supported document. Grimmory locations must already be
/// resolved by the EPUB layer to an optional zero-based spine section.
pub fn changes(
    conn: &Connection,
    scope: &Scope,
    data: &Value,
    apply_changes: bool,
    visible: bool,
    grimmory_section: Option<i64>,
) -> Result<Value, ReadingBundleError> {
    let checked = validate_document(data)?;
    if checked["format"] == GRIMMORY {
        if grimmory_section.is_none() && checked["shelves"].as_array().is_none_or(Vec::is_empty) {
            return Err(invalid(
                "The Grimmory location did not match one readable EPUB section.",
            ));
        }
        let position = grimmory_section.map(|chapter| json!({"chapter":chapter,"offset":0}));
        let native = json!({
            "format": FORMAT,
            "sha256": checked["sha256"],
            "position": position,
            "annotations": [],
            "shelves": checked["shelves"],
            "notebooks": []
        });
        let mut result = transactional_changes(conn, scope, &native, visible, apply_changes)?;
        result["position"] = position.unwrap_or(Value::Null);
        return Ok(result);
    }
    transactional_changes(conn, scope, &checked, visible, apply_changes)
}

pub fn export_bundle(
    conn: &Connection,
    scope: &Scope,
    sha256: &str,
    title: &str,
    book_ref: Option<&str>,
) -> Result<Value, ReadingBundleError> {
    ensure_schema(conn)?;
    if hex_digest(Some(&Value::String(sha256.into()))).is_none() {
        return Err(invalid("Choose a valid EPUB edition."));
    }
    let pos:Option<(i64,i64)>=conn.query_row("SELECT chapter,offset FROM book_position WHERE owner_id=? AND catalog_id=? AND edition=?",params![scope.owner_id,scope.catalog_id,scope.edition],|r|Ok((r.get(0)?,r.get(1)?))).optional().map_err(internal)?;
    let mut stmt=conn.prepare("SELECT kind,chapter,offset,text FROM book_annotation WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY chapter,offset,id").map_err(internal)?;
    let annotations:Vec<Value>=stmt.query_map(params![scope.owner_id,scope.catalog_id,scope.edition],|r|Ok(json!({"kind":r.get::<_,String>(0)?,"chapter":r.get::<_,i64>(1)?,"offset":r.get::<_,i64>(2)?,"text":r.get::<_,String>(3)?}))).map_err(internal)?.collect::<Result<_,_>>().map_err(internal)?;
    let mut stmt=conn.prepare("SELECT s.name FROM reading_shelf s JOIN reading_shelf_title t ON s.id=t.shelf_id WHERE s.owner_id=? AND t.catalog_id=? ORDER BY s.name").map_err(internal)?;
    let names: Vec<String> = stmt
        .query_map(params![scope.owner_id, scope.catalog_id], |r| r.get(0))
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut stmt=conn.prepare("SELECT markdown FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY id").map_err(internal)?;
    let notes: Vec<String> = stmt
        .query_map(
            params![scope.owner_id, scope.catalog_id, scope.edition],
            |r| r.get(0),
        )
        .map_err(internal)?
        .collect::<Result<_, _>>()
        .map_err(internal)?;
    let mut bundle = validate_document(
        &json!({"format":FORMAT,"sha256":sha256,"position":pos.map(|(chapter,offset)|json!({"chapter":chapter,"offset":offset})),"annotations":annotations,"shelves":names,"notebooks":notes}),
    )?;
    let object = bundle.as_object_mut().unwrap();
    object.insert(
        "bookTitle".into(),
        json!(title.chars().take(300).collect::<String>()),
    );
    if let Some(reference) = book_ref.filter(|r| r.split(':').count() == 3) {
        object.insert("bookRef".into(), json!(reference));
    }
    if serde_json::to_vec(&bundle).map_err(internal)?.len() > MAX_BYTES - 4096 {
        return Err(invalid("This bundle is too large to transfer as one file."));
    }
    Ok(bundle)
}

pub fn list_notebooks(conn: &Connection, scope: &Scope) -> Result<Vec<Value>, ReadingBundleError> {
    ensure_schema(conn)?;
    let mut stmt=conn.prepare("SELECT id,markdown FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=? ORDER BY id").map_err(internal)?;
    stmt.query_map(
        params![scope.owner_id, scope.catalog_id, scope.edition],
        |r| Ok(json!({"id":r.get::<_,i64>(0)?,"markdown":r.get::<_,String>(1)?})),
    )
    .map_err(internal)?
    .collect::<Result<_, _>>()
    .map_err(internal)
}
pub fn remove_notebook(
    conn: &Connection,
    scope: &Scope,
    id: i64,
) -> Result<bool, ReadingBundleError> {
    if id <= 0 {
        return Err(invalid("Choose an imported notebook."));
    }
    Ok(conn.execute("DELETE FROM imported_reader_notebook WHERE owner_id=? AND catalog_id=? AND edition=? AND id=?",params![scope.owner_id,scope.catalog_id,scope.edition,id]).map_err(internal)?==1)
}

pub fn metadata() -> Value {
    json!({"format":FORMAT,"notebookFormat":NOTEBOOK,"grimmoryFormat":GRIMMORY,"maxBytes":MAX_BYTES,"batchBytes":BATCH_BYTES,"batchItems":BATCH_ITEMS,"markdownBytes":MARKDOWN_BYTES,"maxAnnotations":300,"maxNotebooks":10,"maxShelves":32})
}
