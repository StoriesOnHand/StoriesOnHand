//! Audiobookshelf catalog, progress and administration integration.
//!
//! The core never owns an Audiobookshelf administrator session.  All remote
//! operations cross [`AudiobookshelfTransport`], which keeps route tests fully
//! deterministic and lets the web adapter enforce its HTTP policy.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::auth::{User, now_secs};

pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS inventory_item(source TEXT NOT NULL,identity TEXT NOT NULL,payload TEXT NOT NULL,PRIMARY KEY(source,identity));
CREATE TABLE IF NOT EXISTS inventory_status(source TEXT PRIMARY KEY,ok INTEGER NOT NULL,checked_at TEXT NOT NULL,count INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS audiobook_progress_snapshot(user_id INTEGER NOT NULL,source_key TEXT NOT NULL,item_id TEXT NOT NULL,position REAL NOT NULL,duration REAL NOT NULL,finished INTEGER NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(user_id,source_key,item_id));
CREATE TABLE IF NOT EXISTS native_audio_position(owner_id INTEGER NOT NULL,catalog_id INTEGER NOT NULL,edition TEXT NOT NULL,position REAL NOT NULL,duration REAL NOT NULL,finished INTEGER NOT NULL,revision TEXT NOT NULL,updated INTEGER NOT NULL,PRIMARY KEY(owner_id,catalog_id,edition));
"#;

const POLICY_KEY: &str = "audiobookshelf-policy";
const SERVICE_KEY: &str = "audiobookshelf-service";
const AUDIO: [&str; 8] = ["m4b", "mp3", "m4a", "flac", "ogg", "opus", "aac", "wav"];
const EDITABLE: [(&str, usize); 6] = [
    ("title", 500),
    ("subtitle", 500),
    ("description", 8000),
    ("publisher", 500),
    ("publishedYear", 20),
    ("language", 80),
];
pub const MAX_TRANSFER_PARTS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AudiobookshelfError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Service(String),
    #[error("{0}")]
    Internal(String),
}
impl AudiobookshelfError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Conflict(_) => 409,
            Self::Service(_) => 502,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::Conflict(v)
            | Self::Service(v)
            | Self::Internal(v) => v,
        }
    }
}
fn invalid(s: impl Into<String>) -> AudiobookshelfError {
    AudiobookshelfError::Invalid(s.into())
}
fn forbidden(s: impl Into<String>) -> AudiobookshelfError {
    AudiobookshelfError::Forbidden(s.into())
}
fn service(s: impl Into<String>) -> AudiobookshelfError {
    AudiobookshelfError::Service(s.into())
}
fn internal(e: impl std::fmt::Display) -> AudiobookshelfError {
    AudiobookshelfError::Internal(e.to_string())
}

/// Remote boundary. The web crate may implement this with bounded HTTP;
/// fixtures return JSON without opening sockets.
pub trait AudiobookshelfTransport: Send + Sync {
    fn request(
        &self,
        method: &str,
        path: &str,
        params: &Value,
        body: &Value,
    ) -> Result<Value, AudiobookshelfError>;
}

pub fn initialize(conn: &Connection) -> Result<(), AudiobookshelfError> {
    conn.execute_batch(SCHEMA).map_err(internal)
}

pub fn identifier(value: &str) -> Result<String, AudiobookshelfError> {
    let valid = Regex::new(r"^[A-Za-z0-9_-]{1,100}$").unwrap();
    if valid.is_match(value) {
        Ok(value.to_string())
    } else {
        Err(invalid(
            "Choose an existing Audiobookshelf library or book.",
        ))
    }
}
fn setting(conn: &Connection, key: &str) -> Result<Option<Value>, AudiobookshelfError> {
    initialize(conn)?;
    let raw: Option<String> = conn
        .query_row("SELECT value FROM engine_setting WHERE key=?", [key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(internal)?;
    raw.map(|x| serde_json::from_str(&x).map_err(internal))
        .transpose()
}
fn save_setting(conn: &Connection, key: &str, value: &Value) -> Result<(), AudiobookshelfError> {
    conn.execute("INSERT INTO engine_setting VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value.to_string()]).map_err(internal)?;
    Ok(())
}
pub fn policy(conn: &Connection) -> Result<Value, AudiobookshelfError> {
    let mut out = json!({"enabled":false,"libraries":[],"notifyImports":false});
    if let Some(Value::Object(saved)) = setting(conn, POLICY_KEY)? {
        for (k, v) in saved {
            out[k] = v;
        }
    }
    Ok(out)
}
pub fn service_settings(conn: &Connection) -> Result<Value, AudiobookshelfError> {
    Ok(setting(conn, SERVICE_KEY)?.unwrap_or_else(|| json!({})))
}
pub fn signature(conn: &Connection) -> Result<String, AudiobookshelfError> {
    let value = json!([service_settings(conn)?, policy(conn)?]);
    let canonical = serde_json::to_string(&value).map_err(internal)?;
    Ok(Sha256::digest(canonical.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}
pub fn active(conn: &Connection) -> Result<bool, AudiobookshelfError> {
    let p = policy(conn)?;
    let s = service_settings(conn)?;
    Ok(p["enabled"] == true
        && p["libraries"].as_array().is_some_and(|x| !x.is_empty())
        && s["url"].as_str().is_some_and(|x| !x.is_empty())
        && s["api_key"].as_str().is_some_and(|x| !x.is_empty()))
}
fn admin(actor: &User) -> Result<(), AudiobookshelfError> {
    if actor.is_admin {
        Ok(())
    } else {
        Err(forbidden("Administrator access is required."))
    }
}
fn active_user(conn: &Connection, actor: &User) -> Result<(), AudiobookshelfError> {
    let row: Option<(i64, Option<i64>)> = conn
        .query_row(
            "SELECT disabled,merged_into FROM gather_user WHERE id=?",
            [actor.id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(internal)?;
    if row == Some((0, None)) {
        Ok(())
    } else {
        Err(forbidden("This account is not active."))
    }
}
fn validate_remote_path(path: &str) -> Result<(), AudiobookshelfError> {
    if path.starts_with("/api/") && !path.contains("..") && !path.contains('?') {
        Ok(())
    } else {
        Err(invalid("Choose a supported Audiobookshelf action."))
    }
}
fn request<T: AudiobookshelfTransport + ?Sized>(
    t: &T,
    method: &str,
    path: &str,
    query: Value,
    body: Value,
) -> Result<Value, AudiobookshelfError> {
    validate_remote_path(path)?;
    t.request(method, path, &query, &body)
}

pub fn libraries<T: AudiobookshelfTransport + ?Sized>(
    t: &T,
) -> Result<Vec<Value>, AudiobookshelfError> {
    let data = request(t, "GET", "/api/libraries", json!({}), Value::Null)?;
    let rows = data["libraries"]
        .as_array()
        .ok_or_else(|| service("Audiobookshelf returned an invalid library list."))?;
    if rows.len() > 200 {
        return Err(service("Audiobookshelf returned an invalid library list."));
    }
    let mut out = Vec::new();
    for row in rows {
        if row["mediaType"] == "book" {
            let id = identifier(row["id"].as_str().unwrap_or(""))?;
            let name: String = row["name"]
                .as_str()
                .unwrap_or("Audiobooks")
                .chars()
                .take(200)
                .collect();
            out.push(json!({"id":id,"name":name}));
        }
    }
    Ok(out)
}

fn strings(value: &Value, fallback: Option<&Value>) -> Vec<String> {
    let source = value
        .as_array()
        .cloned()
        .unwrap_or_else(|| fallback.into_iter().cloned().collect());
    source
        .into_iter()
        .filter_map(|v| {
            if let Some(s) = v.as_str() {
                Some(s.to_string())
            } else {
                v.get("name").and_then(Value::as_str).map(str::to_string)
            }
        })
        .filter(|s| !s.trim().is_empty())
        .take(20)
        .map(|s| s.chars().take(200).collect())
        .collect()
}
fn local_path(mappings: &Value, remote: &str) -> Option<String> {
    let map = mappings.as_object()?;
    let mut keys: Vec<&String> = map.keys().collect();
    keys.sort_by_key(|x| std::cmp::Reverse(x.len()));
    for from in keys {
        if remote == from
            || remote
                .strip_prefix(from)
                .is_some_and(|r| r.starts_with('/') || r.starts_with('\\'))
        {
            let suffix = &remote[from.len()..];
            return Some(format!("{}{}", map[from].as_str()?, suffix));
        }
    }
    None
}

/// Convert expanded Audiobookshelf metadata into the catalog inventory shape.
pub fn map_item(
    row: &Value,
    library_id: &str,
    mappings: &Value,
    source_key: &str,
) -> Result<Option<Value>, AudiobookshelfError> {
    let id = identifier(row["id"].as_str().unwrap_or(""))?;
    let media = &row["media"];
    let tracks = media["numAudioFiles"].as_i64();
    let playable = media["numTracks"].as_i64();
    if row["mediaType"] != "book"
        || row["isMissing"] == true
        || row["isInvalid"] == true
        || tracks.is_none_or(|n| n <= 0 || n > 500)
        || playable.is_none_or(|n| n <= 0 || n > tracks.unwrap())
    {
        return Ok(None);
    }
    let metadata = &media["metadata"];
    let Some(title) = metadata["title"].as_str().filter(|x| !x.trim().is_empty()) else {
        return Ok(None);
    };
    let files = media["audioFiles"].as_array();
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut mapped = files.is_some_and(|x| x.len() == tracks.unwrap() as usize);
    for audio in files.into_iter().flatten() {
        if audio["exclude"] == true {
            continue;
        }
        let fm = &audio["metadata"];
        let remote = fm["path"].as_str().unwrap_or("");
        let path = local_path(mappings, remote);
        let size = fm["size"].as_u64();
        let good = path.as_ref().is_some_and(|p| {
            Path::new(p)
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| AUDIO.contains(&x.to_ascii_lowercase().as_str()))
                && size.is_some_and(|n| n > 0)
                && std::fs::metadata(p)
                    .map(|m| m.len() == size.unwrap())
                    .unwrap_or(false)
                && seen.insert(p.clone())
        }) && audio["error"].is_null();
        if good {
            paths.push(path.unwrap())
        } else {
            mapped = false
        }
    }
    if !mapped || paths.len() != playable.unwrap() as usize {
        paths.clear()
    }
    let authors = strings(&metadata["authors"], metadata.get("authorName"));
    let narrators = strings(&metadata["narrators"], metadata.get("narratorName"));
    let isbn = crate::reading_identity::identifiers(&metadata["isbn"])
        .into_iter()
        .collect::<Vec<_>>();
    let duration = media["duration"]
        .as_f64()
        .filter(|x| *x > 0.0 && *x < 100_000_000.0);
    Ok(Some(
        json!({"kind":"audiobook","title":title.chars().take(500).collect::<String>(),"authors":authors,"isbn":isbn,"refs":[],"paths":paths,"narrators":narrators,"asin":metadata["asin"].as_str().unwrap_or("").chars().take(40).collect::<String>(),"duration":duration,"sourceKey":source_key,"reader":{"provider":"audiobookshelf","itemId":id,"libraryId":library_id,"title":title.chars().take(500).collect::<String>()},"source":"audiobookshelf","ref":format!("audiobookshelf:audiobook:{id}"),"isAdult":metadata["explicit"]==true,"audioTracks":tracks,"playableTracks":playable,"mapped":!paths.is_empty()}),
    ))
}

/// Synchronously fetch selected libraries and atomically replace their index.
pub fn sync<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    if !active(conn)? {
        return Err(invalid(
            "Enable an approved Audiobookshelf library selection first.",
        ));
    }
    let p = policy(conn)?;
    let chosen: Vec<String> = p["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let available: BTreeSet<String> = libraries(t)?
        .into_iter()
        .filter_map(|x| x["id"].as_str().map(str::to_string))
        .collect();
    if chosen.iter().any(|x| !available.contains(x)) {
        return Err(service(
            "An approved Audiobookshelf library is no longer accessible. Review its selection.",
        ));
    }
    let key = signature(conn)?;
    let mappings = body.get("pathMappings").unwrap_or(&Value::Null);
    let mut records = Vec::new();
    let mut seen = HashSet::new();
    for library in chosen {
        let mut page = 0;
        let mut count = 0u64;
        let mut expected = None;
        loop {
            let data = request(
                t,
                "GET",
                &format!("/api/libraries/{library}/items"),
                json!({"limit":100,"page":page,"minified":1,"sort":"media.metadata.title","desc":0}),
                Value::Null,
            )?;
            let rows = data["results"].as_array().ok_or_else(|| {
                service("Audiobookshelf returned invalid pagination. The previous index was kept.")
            })?;
            let total = data["total"].as_u64().ok_or_else(|| {
                service("Audiobookshelf returned invalid pagination. The previous index was kept.")
            })?;
            if rows.len() > 100
                || expected.is_some_and(|x| x != total)
                || rows.is_empty() && count < total
            {
                return Err(service(
                    "Audiobookshelf changed during pagination. Retry after its scan finishes.",
                ));
            }
            expected = Some(total);
            let mut ids = Vec::new();
            for row in rows {
                let id = identifier(row["id"].as_str().unwrap_or(""))?;
                if !seen.insert(id.clone()) {
                    return Err(service(
                        "Audiobookshelf changed during pagination. Retry after its scan finishes.",
                    ));
                }
                if seen.len() > 20000 {
                    return Err(service(
                        "The selected libraries exceed the 20,000-item scan budget. Select fewer libraries; the previous index was kept.",
                    ));
                }
                if row["mediaType"] == "book"
                    && row["isMissing"] != true
                    && row["isInvalid"] != true
                    && row["media"]["numTracks"].as_i64().is_some_and(|x| x > 0)
                {
                    ids.push(id)
                }
            }
            for chunk in ids.chunks(20) {
                let expanded = request(
                    t,
                    "POST",
                    "/api/items/batch/get",
                    json!({}),
                    json!({"libraryItemIds":chunk}),
                )?;
                let items=expanded["libraryItems"].as_array().ok_or_else(||service("Audiobookshelf returned incomplete book metadata. The previous index was kept."))?;
                if items.len() != chunk.len() {
                    return Err(service(
                        "Audiobookshelf returned incomplete book metadata. The previous index was kept.",
                    ));
                }
                for item in items {
                    let id = identifier(item["id"].as_str().unwrap_or(""))?;
                    if !chunk.contains(&id) || item["libraryId"] != library {
                        return Err(service(
                            "Audiobookshelf returned metadata for a different book or library. The previous index was kept.",
                        ));
                    }
                    if let Some(record) = map_item(item, &library, mappings, &key)? {
                        records.push((id, record))
                    }
                }
            }
            count += rows.len() as u64;
            page += 1;
            if count >= total {
                break;
            }
        }
    }
    if signature(conn)? != key {
        return Err(service(
            "The Audiobookshelf connection or selected libraries changed during sync. Retry.",
        ));
    }
    conn.execute_batch("BEGIN IMMEDIATE").map_err(internal)?;
    let result = (|| {
        conn.execute(
            "DELETE FROM inventory_item WHERE source='audiobookshelf'",
            [],
        )
        .map_err(internal)?;
        for (id, row) in &records {
            conn.execute(
                "INSERT INTO inventory_item VALUES('audiobookshelf',?,?)",
                params![id, row.to_string()],
            )
            .map_err(internal)?;
        }
        conn.execute("INSERT INTO inventory_status VALUES('audiobookshelf',1,?,?) ON CONFLICT(source) DO UPDATE SET ok=1,checked_at=excluded.checked_at,count=excluded.count", params![now_secs().to_string(), records.len()]).map_err(internal)?;
        conn.execute_batch("COMMIT").map_err(internal)
    })();
    if result.is_err() {
        let _ = conn.execute_batch("ROLLBACK");
        result?;
    }
    let mapped = records.iter().filter(|(_, x)| x["mapped"] == true).count();
    Ok(
        json!({"state":"complete","message":format!("Synced {} audiobooks; {} have verified local audio files.",records.len(),mapped),"count":records.len(),"mapped":mapped}),
    )
}

pub fn save_service(
    conn: &Connection,
    actor: &User,
    body: Value,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let o = body
        .as_object()
        .ok_or_else(|| invalid("Check the Audiobookshelf connection."))?;
    if o.keys()
        .any(|k| !matches!(k.as_str(), "url" | "api_key" | "public_url"))
    {
        return Err(invalid("Check the Audiobookshelf connection."));
    }
    let url = o.get("url").and_then(Value::as_str).unwrap_or("");
    if !url.is_empty() {
        let u =
            url::Url::parse(url).map_err(|_| invalid("Check the Audiobookshelf connection."))?;
        if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() {
            return Err(invalid("Check the Audiobookshelf connection."));
        }
    }
    save_setting(conn, SERVICE_KEY, &body)?;
    Ok(json!({"ok":true}))
}

pub fn save_settings<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let o = body
        .as_object()
        .ok_or_else(|| invalid("Check the audiobook library preferences."))?;
    if o.len() != 3
        || !o.contains_key("enabled")
        || !o.contains_key("libraries")
        || !o.contains_key("notifyImports")
        || !o["enabled"].is_boolean()
        || !o["notifyImports"].is_boolean()
    {
        return Err(invalid("Check the audiobook library preferences."));
    }
    let rows = o["libraries"]
        .as_array()
        .filter(|x| x.len() <= 20)
        .ok_or_else(|| invalid("Check the audiobook library preferences."))?;
    let mut ids = Vec::new();
    for x in rows {
        let id = identifier(x.as_str().unwrap_or(""))?;
        if !ids.contains(&id) {
            ids.push(id)
        }
    }
    if o["enabled"] == true {
        let actual: BTreeSet<String> = libraries(t)?
            .iter()
            .filter_map(|x| x["id"].as_str().map(str::to_string))
            .collect();
        if ids.is_empty() || ids.iter().any(|x| !actual.contains(x)) {
            return Err(invalid("Select accessible Audiobookshelf libraries."));
        }
    }
    let value = json!({"enabled":o["enabled"],"libraries":ids,"notifyImports":o["notifyImports"],"actorId":actor.id});
    save_setting(conn, POLICY_KEY, &value)?;
    conn.execute(
        "DELETE FROM inventory_item WHERE source='audiobookshelf'",
        [],
    )
    .map_err(internal)?;
    conn.execute(
        "DELETE FROM inventory_status WHERE source='audiobookshelf'",
        [],
    )
    .map_err(internal)?;
    Ok(
        json!({"ok":true,"message":"Audiobook libraries saved. Existing files and listening accounts were kept."}),
    )
}

pub fn status(
    conn: &Connection,
    actor: &User,
    _params: Value,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let p = policy(conn)?;
    let configured = service_settings(conn)?["api_key"]
        .as_str()
        .is_some_and(|x| !x.is_empty());
    let last: Option<(i64, String, i64)> = conn
        .query_row(
            "SELECT ok,checked_at,count FROM inventory_status WHERE source='audiobookshelf'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(internal)?;
    Ok(
        json!({"configured":configured,"settings":{"enabled":p["enabled"],"libraries":p["libraries"],"notifyImports":p["notifyImports"]},"operation":{"state":"idle","message":"Choose audiobook libraries to begin."},"lastSync":last.map(|x|json!({"ok":x.0!=0,"at":x.1,"count":x.2}))}),
    )
}

pub fn action<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let kind = body["action"].as_str().unwrap_or("");
    if !matches!(kind, "refresh" | "rescan") {
        return Err(invalid("Choose a supported audiobook action."));
    }
    if kind == "refresh" {
        return sync(conn, actor, body, t);
    }
    let selected: Vec<String> = policy(conn)?["libraries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect();
    let one = body["libraryId"].as_str().map(identifier).transpose()?;
    let targets = one.map(|x| vec![x]).unwrap_or(selected);
    for id in targets {
        if !policy(conn)?["libraries"]
            .as_array()
            .is_some_and(|x| x.iter().any(|v| v == &id))
        {
            return Err(invalid("Choose an approved audiobook library."));
        }
        request(
            t,
            "POST",
            &format!("/api/libraries/{id}/scan"),
            json!({}),
            Value::Null,
        )?;
    }
    Ok(
        json!({"queued":true,"message":"Audiobookshelf accepted the scan request. Sync the library after its scan finishes."}),
    )
}

pub fn books(conn: &Connection, actor: &User, params: Value) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let requested = params["page"].as_i64().unwrap_or(1).clamp(1, 100000);
    let key = signature(conn)?;
    let mut stmt=conn.prepare("SELECT identity,payload FROM inventory_item WHERE source='audiobookshelf' ORDER BY identity").map_err(internal)?;
    let mut rows = stmt.query([]).map_err(internal)?;
    let mut records = Vec::new();
    while let Some(r) = rows.next().map_err(internal)? {
        let id: String = r.get(0).map_err(internal)?;
        let raw: String = r.get(1).map_err(internal)?;
        let v: Value = serde_json::from_str(&raw).map_err(internal)?;
        if v["sourceKey"] == key {
            records.push(json!({"id":id,"title":v["title"],"authors":v["authors"],"narrators":v["narrators"],"duration":v["duration"],"audioTracks":v["audioTracks"],"mapped":v["mapped"]}))
        }
    }
    let pages = ((records.len() + 19) / 20).max(1);
    let page = (requested as usize).min(pages);
    let items = records
        .into_iter()
        .skip((page - 1) * 20)
        .take(20)
        .collect::<Vec<_>>();
    let total: usize = conn
        .query_row(
            "SELECT count(*) FROM inventory_item WHERE source='audiobookshelf'",
            [],
            |r| r.get(0),
        )
        .map_err(internal)?;
    Ok(json!({"page":page,"total":total,"totalPages":pages,"items":items}))
}

pub fn metadata_changes(value: &Value) -> Result<Map<String, Value>, AudiobookshelfError> {
    let o = value
        .as_object()
        .filter(|x| !x.is_empty())
        .ok_or_else(|| invalid("Choose supported audiobook metadata fields."))?;
    let mut out = Map::new();
    for (k, v) in o {
        let Some((_, max)) = EDITABLE.iter().find(|x| x.0 == k) else {
            return Err(invalid("Choose supported audiobook metadata fields."));
        };
        let s = v
            .as_str()
            .filter(|x| {
                x.len() <= *max
                    && !x.contains(['\0', '<', '>'])
                    && (k != "title" || !x.trim().is_empty())
            })
            .ok_or_else(|| invalid("Check the audiobook metadata values."))?;
        out.insert(k.clone(), json!(s.trim()));
    }
    Ok(out)
}
fn inventory_record(conn: &Connection, id: &str) -> Result<Value, AudiobookshelfError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT payload FROM inventory_item WHERE source='audiobookshelf' AND identity=?",
            [id],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    raw.map(|x| serde_json::from_str(&x).map_err(internal))
        .transpose()?
        .ok_or_else(|| invalid("Sync an enabled Audiobookshelf library before choosing this book."))
}

pub fn metadata<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    admin(actor)?;
    let id = identifier(body["identity"].as_str().unwrap_or(""))?;
    let record = inventory_record(conn, &id)?;
    let library = record["reader"]["libraryId"].as_str().ok_or_else(|| {
        invalid("Sync an enabled Audiobookshelf library before choosing this book.")
    })?;
    let path = format!("/api/items/{id}");
    let current = request(t, "GET", &path, json!({}), Value::Null)?;
    if current["id"] != id || current["libraryId"] != library || current["mediaType"] != "book" {
        return Err(service(
            "Audiobookshelf returned a different book or library.",
        ));
    }
    let meta = current["media"]["metadata"]
        .as_object()
        .ok_or_else(|| service("Audiobookshelf returned unreadable book metadata."))?;
    let mut before = Map::new();
    for (k, max) in EDITABLE {
        before.insert(
            k.into(),
            json!(
                meta.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .chars()
                    .take(max)
                    .collect::<String>()
            ),
        );
    }
    if body.get("changes").is_none() {
        return Ok(json!({"fields":before}));
    }
    let changes = metadata_changes(&body["changes"])?;
    let payload: Map<String, Value> = changes
        .into_iter()
        .filter(|(k, v)| before.get(k) != Some(v))
        .collect();
    if payload.is_empty() {
        return Err(invalid("Change at least one metadata field before saving."));
    }
    if body["confirm"] != true {
        return Ok(
            json!({"before":payload.keys().map(|k|(k.clone(),before[k].clone())).collect::<Map<_,_>>(),"after":payload,"preview":true}),
        );
    }
    let result = request(
        t,
        "PATCH",
        &format!("{path}/media"),
        json!({}),
        json!({"metadata":payload}),
    )?;
    for (k, v) in &payload {
        if result["media"]["metadata"].get(k) != Some(v) {
            return Err(service(
                "Audiobookshelf did not confirm every change. Check the book before trying again.",
            ));
        }
    }
    Ok(
        json!({"message":"Metadata saved in Audiobookshelf. Sync books to refresh the Stories on Hand catalog."}),
    )
}

pub fn progress_values(
    item: &Value,
    identity: &str,
) -> Result<Option<(f64, f64, bool, i64)>, AudiobookshelfError> {
    let Some(p) = item.get("userMediaProgress").filter(|x| !x.is_null()) else {
        return Ok(None);
    };
    if p["libraryItemId"] != identity || !p["episodeId"].is_null() {
        return Err(service(
            "Audiobookshelf returned progress for a different recording.",
        ));
    }
    let position = p["currentTime"].as_f64();
    let duration = p["duration"].as_f64();
    let finished = p["isFinished"].as_bool();
    let updated = p["lastUpdate"].as_i64();
    match (position, duration, finished, updated) {
        (Some(a), Some(b), Some(c), Some(d))
            if a >= 0.0
                && a <= b
                && b <= 31_536_000.0
                && (0..=9_999_999_999_999i64).contains(&d) =>
        {
            Ok(Some((a, b, c, d)))
        }
        _ => Err(service(
            "Audiobookshelf returned invalid listening progress.",
        )),
    }
}
fn source_key(conn: &Connection, library: &str) -> Result<String, AudiobookshelfError> {
    let base = service_settings(conn)?["url"]
        .as_str()
        .unwrap_or("")
        .to_string();
    Ok(Sha256::digest(
        serde_json::to_string(&json!([base, library]))
            .unwrap()
            .as_bytes(),
    )
    .iter()
    .map(|b| format!("{b:02x}"))
    .collect())
}

pub fn import_progress<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    active_user(conn, actor)?;
    let id = identifier(body["identity"].as_str().unwrap_or(""))?;
    let record = inventory_record(conn, &id)?;
    let library = record["reader"]["libraryId"].as_str().unwrap_or("");
    let key = body["key"]
        .as_str()
        .filter(|x| (16..=4096).contains(&x.len()) && x.bytes().all(|c| (33..=126).contains(&c)))
        .ok_or_else(|| invalid("Enter an Audiobookshelf key for your own listening account."))?;
    if service_settings(conn)?["api_key"] == key {
        return Err(invalid(
            "Use your own listening key, not the configured server key.",
        ));
    }
    let result = request(
        t,
        "GET",
        &format!("/api/items/{id}"),
        json!({"expanded":1,"include":"progress","key":key}),
        Value::Null,
    )?;
    let values = progress_values(&result, &id)?
        .ok_or_else(|| invalid("This listening account has no progress for this recording."))?;
    let source = source_key(conn, library)?;
    conn.execute("INSERT INTO audiobook_progress_snapshot VALUES(?,?,?,?,?,?,?) ON CONFLICT(user_id,source_key,item_id) DO UPDATE SET position=excluded.position,duration=excluded.duration,finished=excluded.finished,updated=excluded.updated WHERE excluded.updated>audiobook_progress_snapshot.updated",params![actor.id,source,id,values.0,values.1,values.2 as i64,values.3]).map_err(internal)?;
    Ok(
        json!({"progress":{"position":values.0,"duration":values.1,"finished":values.2,"updated":values.3},"nativePreview":Value::Null}),
    )
}

/// Explicitly push a validated local position to the caller's listening key.
pub fn push_progress<T: AudiobookshelfTransport + ?Sized>(
    conn: &Connection,
    actor: &User,
    body: Value,
    t: &T,
) -> Result<Value, AudiobookshelfError> {
    active_user(conn, actor)?;
    let id = identifier(body["identity"].as_str().unwrap_or(""))?;
    let key = body["key"]
        .as_str()
        .filter(|x| (16..=4096).contains(&x.len()))
        .ok_or_else(|| invalid("Enter an Audiobookshelf key for your own listening account."))?;
    let position = body["position"]
        .as_f64()
        .filter(|x| *x >= 0.0)
        .ok_or_else(|| invalid("Check the listening position."))?;
    let duration = body["duration"]
        .as_f64()
        .filter(|x| *x > 0.0 && position <= *x && *x <= 31_536_000.0)
        .ok_or_else(|| invalid("Check the listening position."))?;
    inventory_record(conn, &id)?;
    request(
        t,
        "POST",
        "/api/me/progress/batch/update",
        json!({"key":key}),
        json!({"libraryItemId":id,"currentTime":position,"duration":duration,"isFinished":body["finished"]==true}),
    )?;
    Ok(json!({"message":"Listening position saved in Audiobookshelf."}))
}

pub fn native_transfer(
    conn: &Connection,
    actor: &User,
    body: Value,
) -> Result<Value, AudiobookshelfError> {
    active_user(conn, actor)?;
    let catalog = body["catalogId"]
        .as_i64()
        .filter(|x| *x > 0)
        .ok_or_else(|| invalid("Import and review your source listening position first."))?;
    let editions = body["editions"]
        .as_array()
        .filter(|x| (1..=MAX_TRANSFER_PARTS).contains(&x.len()))
        .ok_or_else(|| invalid("This recording has an unsupported part timeline."))?;
    let durations = body["durations"]
        .as_array()
        .filter(|x| x.len() == editions.len())
        .ok_or_else(|| invalid("This recording has an unsupported part timeline."))?;
    let mut remaining = body["position"].as_f64().unwrap_or(-1.0);
    let source_duration = body["duration"].as_f64().unwrap_or(-1.0);
    let total: f64 = durations.iter().filter_map(Value::as_f64).sum();
    if remaining < 0.0
        || (total - source_duration).abs() > 1.0
        || durations
            .iter()
            .any(|x| x.as_f64().is_none_or(|d| d <= 0.0 || d > 31_536_000.0))
    {
        return Err(invalid(
            "The local recording duration does not match the source.",
        ));
    }
    if editions.iter().any(|e| {
        conn.query_row(
            "SELECT 1 FROM native_audio_position WHERE owner_id=? AND catalog_id=? AND edition=?",
            params![actor.id, catalog, e.as_str().unwrap_or("")],
            |_| Ok(()),
        )
        .optional()
        .ok()
        .flatten()
        .is_some()
    }) {
        return Err(invalid(
            "Existing Stories on Hand listening progress was kept.",
        ));
    }
    for (i, (edition, duration)) in editions.iter().zip(durations).enumerate() {
        let d = duration.as_f64().unwrap();
        let complete = body["finished"] == true || i + 1 < editions.len() && remaining >= d;
        let pos = if complete { d } else { remaining.min(d) };
        conn.execute(
            "INSERT INTO native_audio_position VALUES(?,?,?,?,?,?,?,?)",
            params![
                actor.id,
                catalog,
                edition.as_str().unwrap_or(""),
                pos,
                d,
                complete as i64,
                crate::auth::url_token(18),
                (now_secs() * 1e9) as i64 + i as i64
            ],
        )
        .map_err(internal)?;
        if !complete {
            break;
        }
        remaining = (remaining - d).max(0.0)
    }
    Ok(json!({"message":"Listening position saved to the Stories on Hand player."}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use tempfile::tempdir;
    #[derive(Default)]
    struct Fixture {
        responses: Mutex<HashMap<(String, String), Value>>,
        calls: Mutex<Vec<(String, String)>>,
    }
    impl Fixture {
        fn put(&self, m: &str, p: &str, v: Value) {
            self.responses
                .lock()
                .unwrap()
                .insert((m.into(), p.into()), v);
        }
    }
    impl AudiobookshelfTransport for Fixture {
        fn request(
            &self,
            m: &str,
            p: &str,
            _: &Value,
            _: &Value,
        ) -> Result<Value, AudiobookshelfError> {
            self.calls.lock().unwrap().push((m.into(), p.into()));
            self.responses
                .lock()
                .unwrap()
                .get(&(m.into(), p.into()))
                .cloned()
                .ok_or_else(|| service(format!("missing fixture {m} {p}")))
        }
    }
    fn user(admin: bool) -> User {
        User {
            id: 1,
            username: "owner".into(),
            display_name: "Owner".into(),
            is_admin: admin,
            can_request: true,
        }
    }
    fn db() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        initialize(&c).unwrap();
        c.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,disabled INTEGER,merged_into INTEGER);INSERT INTO gather_user VALUES(1,0,NULL);").unwrap();
        save_setting(
            &c,
            SERVICE_KEY,
            &json!({"url":"https://abs.test","api_key":"admin-key-123456789"}),
        )
        .unwrap();
        c
    }
    fn libs(f: &Fixture) {
        f.put("GET","/api/libraries",json!({"libraries":[{"id":"books","name":"Books","mediaType":"book"},{"id":"pod","name":"Pods","mediaType":"podcast"}]}));
    }
    #[test]
    fn validates_ids_policy_and_typed_status() {
        let c = db();
        assert!(identifier("ok_1-X").is_ok());
        assert_eq!(identifier("../x").unwrap_err().status(), 400);
        assert!(!active(&c).unwrap());
        assert_eq!(
            status(&c, &user(false), json!({})).unwrap_err().status(),
            403
        );
    }
    #[test]
    fn settings_status_and_rescan_are_db_backed() {
        let c = db();
        let f = Fixture::default();
        libs(&f);
        let saved = save_settings(
            &c,
            &user(true),
            json!({"enabled":true,"libraries":["books","books"],"notifyImports":true}),
            &f,
        )
        .unwrap();
        assert_eq!(saved["ok"], true);
        assert!(active(&c).unwrap());
        f.put("POST", "/api/libraries/books/scan", json!({}));
        let r = action(
            &c,
            &user(true),
            json!({"action":"rescan","libraryId":"books"}),
            &f,
        )
        .unwrap();
        assert_eq!(r["queued"], true);
    }
    #[test]
    fn maps_verified_audio_and_isbn() {
        let d = tempdir().unwrap();
        let file = d.path().join("book.m4b");
        std::fs::write(&file, b"audio").unwrap();
        let row = json!({"id":"b1","libraryId":"books","mediaType":"book","isMissing":false,"isInvalid":false,"media":{"numAudioFiles":1,"numTracks":1,"duration":60,"metadata":{"title":"A Book","authors":[{"name":"A. Author"}],"narrators":["N. Voice"],"isbn":"9780306406157"},"audioFiles":[{"metadata":{"path":"/remote/book.m4b","size":5}}]}});
        let mapped = map_item(
            &row,
            "books",
            &json!({"/remote":d.path().to_str().unwrap()}),
            "sig",
        )
        .unwrap()
        .unwrap();
        assert_eq!(mapped["mapped"], true);
        assert_eq!(mapped["isbn"], json!(["9780306406157"]));
    }
    #[test]
    fn sync_pages_expands_and_replaces_atomically() {
        let c = db();
        let f = Fixture::default();
        libs(&f);
        save_settings(
            &c,
            &user(true),
            json!({"enabled":true,"libraries":["books"],"notifyImports":false}),
            &f,
        )
        .unwrap();
        f.put(
            "GET",
            "/api/libraries/books/items",
            json!({"total":1,"results":[{"id":"b1","mediaType":"book","media":{"numTracks":1}}]}),
        );
        f.put("POST","/api/items/batch/get",json!({"libraryItems":[{"id":"b1","libraryId":"books","mediaType":"book","media":{"numAudioFiles":1,"numTracks":1,"duration":10,"metadata":{"title":"Book"},"audioFiles":[]}}]}));
        let out = sync(&c, &user(true), json!({}), &f).unwrap();
        assert_eq!(out["count"], 1);
        assert_eq!(
            books(&c, &user(true), json!({"page":1})).unwrap()["total"],
            1
        );
    }
    #[test]
    fn metadata_validates_and_updates_fixture() {
        let c = db();
        let f = Fixture::default();
        let key = signature(&c).unwrap();
        c.execute(
            "INSERT INTO inventory_item VALUES('audiobookshelf','b1',?)",
            [json!({"sourceKey":key,"reader":{"libraryId":"books"}}).to_string()],
        )
        .unwrap();
        f.put("GET","/api/items/b1",json!({"id":"b1","libraryId":"books","mediaType":"book","media":{"metadata":{"title":"Old"}}}));
        let preview = metadata(
            &c,
            &user(true),
            json!({"identity":"b1","changes":{"title":"New"}}),
            &f,
        )
        .unwrap();
        assert_eq!(preview["after"]["title"], "New");
        f.put("PATCH","/api/items/b1/media",json!({"id":"b1","libraryId":"books","mediaType":"book","media":{"metadata":{"title":"New"}}}));
        assert!(
            metadata(
                &c,
                &user(true),
                json!({"identity":"b1","changes":{"title":"New"},"confirm":true}),
                &f
            )
            .is_ok()
        );
    }
    #[test]
    fn imports_and_transfers_progress_without_network() {
        let c = db();
        let f = Fixture::default();
        c.execute(
            "INSERT INTO inventory_item VALUES('audiobookshelf','b1',?)",
            [json!({"reader":{"libraryId":"books"}}).to_string()],
        )
        .unwrap();
        f.put("GET","/api/items/b1",json!({"userMediaProgress":{"libraryItemId":"b1","episodeId":null,"currentTime":25,"duration":100,"isFinished":false,"lastUpdate":9}}));
        let out = import_progress(
            &c,
            &user(false),
            json!({"identity":"b1","key":"personal-key-123456"}),
            &f,
        )
        .unwrap();
        assert_eq!(out["progress"]["position"], 25.0);
        let done=native_transfer(&c,&user(false),json!({"catalogId":7,"editions":["a","b"],"durations":[40,60],"position":55,"duration":100,"finished":false})).unwrap();
        assert_eq!(
            done["message"],
            "Listening position saved to the Stories on Hand player."
        );
        let n: i64 = c
            .query_row("SELECT count(*) FROM native_audio_position", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(n, 2);
    }
}
