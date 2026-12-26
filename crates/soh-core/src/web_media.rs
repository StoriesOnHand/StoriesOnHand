//! Web-facing media helpers ported from the Python catalog modules.
//!
//! Remote fetching remains in [`crate::catalog::Catalog`] and its injected
//! transport. This module owns only aggregation, browsing transforms, local
//! availability, the bounded SQLite metadata cache, artwork policy and NFO XML.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use serde_json::{json, Value};
use thiserror::Error;
use url::Url;

use crate::catalog::{Catalog, ALL_KINDS, VIDEO_KINDS};

pub const MAX_CACHE_ENTRY_BYTES: usize = 8_000_000;
const MAX_CACHE_BYTES: i64 = 32 * 1024 * 1024;
const MAX_CACHE_ENTRIES: i64 = 128;
pub const COVER_HOSTS: [&str; 4] = [
    "assets.hardcover.app",
    "images.hardcover.app",
    "cdn.hardcover.app",
    "covers.openlibrary.org",
];

#[derive(Debug, Error)]
pub enum WebMediaError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("catalog provider is unavailable")]
    Provider,
    #[error("invalid video metadata: {0}")]
    Xml(String),
    #[error("database error: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

impl WebMediaError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) | Self::Xml(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Provider => 503,
            Self::Database(_) | Self::Io(_) => 500,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SearchPartState {
    Success(Vec<Value>),
    Supplement { items: Vec<Value>, providers: Vec<ProviderStatus> },
    Pending,
    Failed,
}

#[derive(Debug, Clone)]
pub struct SearchPart {
    pub name: String,
    pub state: SearchPartState,
}

impl SearchPart {
    pub fn success(name: impl Into<String>, items: Vec<Value>) -> Self {
        Self { name: name.into(), state: SearchPartState::Success(items) }
    }
    pub fn supplement(name: impl Into<String>, items: Vec<Value>, providers: Vec<ProviderStatus>) -> Self {
        Self { name: name.into(), state: SearchPartState::Supplement { items, providers } }
    }
    pub fn pending(name: impl Into<String>) -> Self {
        Self { name: name.into(), state: SearchPartState::Pending }
    }
    /// Failure details are deliberately discarded because provider errors can
    /// contain credentials in URLs.
    pub fn failed(_details: impl AsRef<str>) -> Self {
        Self { name: "Provider".into(), state: SearchPartState::Failed }
    }
    pub fn failed_provider(name: impl Into<String>) -> Self {
        Self { name: name.into(), state: SearchPartState::Failed }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderStatus {
    pub name: String,
    pub available: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchSnapshot {
    pub items: Vec<Value>,
    pub providers: Vec<ProviderStatus>,
    pub pending: bool,
    pub pending_providers: Vec<String>,
    pub retry_after_ms: u64,
    pub revision: String,
    pub unchanged: bool,
}

/// Select the provider jobs required by a query and execute them through the
/// catalog's injected transport. Web adapters can schedule these jobs and feed
/// their states to [`aggregate_search`] for progressive responses.
pub fn search_catalog(catalog: &Catalog, query: &str, kind: &str, enabled: &HashSet<String>) -> Result<Vec<SearchPart>, WebMediaError> {
    if kind != "all" && !ALL_KINDS.contains(&kind) {
        return Err(WebMediaError::Invalid("Choose a supported media type".into()));
    }
    if kind != "all" && !enabled.contains(kind) {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    if (kind == "all" && VIDEO_KINDS.iter().any(|k| enabled.contains(*k))) || VIDEO_KINDS.contains(&kind) {
        match catalog.video_search(query, kind) {
            Ok(items) => parts.push(SearchPart::success("Movies and shows", items)),
            Err(_) => parts.push(SearchPart::failed_provider("Movies and shows")),
        }
    }
    let reading = ["book", "audiobook", "comic"];
    if (kind == "all" && reading.iter().any(|k| enabled.contains(*k))) || reading.contains(&kind) {
        let selected = if kind == "all" { reading.iter().find(|k| enabled.contains(**k)).copied().unwrap_or("book") } else { kind };
        match catalog.book_search(query, selected) {
            Ok(items) => parts.push(SearchPart::success("Books", items)),
            Err(_) => parts.push(SearchPart::failed_provider("Books")),
        }
    }
    Ok(parts)
}

pub fn aggregate_search(parts: &[SearchPart], enabled: &HashSet<String>, since: Option<&str>) -> SearchSnapshot {
    let mut items = Vec::new();
    let mut supplements = Vec::new();
    let mut providers = Vec::new();
    let mut pending = Vec::new();
    for part in parts {
        match &part.state {
            SearchPartState::Success(rows) => {
                items.extend(rows.iter().cloned());
                providers.push(ProviderStatus { name: part.name.clone(), available: true });
            }
            SearchPartState::Supplement { items: rows, providers: statuses } => {
                supplements.extend(rows.iter().cloned());
                providers.extend(statuses.iter().cloned());
            }
            SearchPartState::Pending => pending.push(part.name.clone()),
            SearchPartState::Failed => providers.push(ProviderStatus { name: part.name.clone(), available: false }),
        }
    }
    // Preserve the Python merge contract: supplements fill absent refs but do
    // not replace the authoritative first provider's row.
    let mut known: HashSet<String> = items.iter().filter_map(item_identity).collect();
    for item in supplements {
        let key = item_identity(&item);
        if key.as_ref().is_none_or(|k| known.insert(k.clone())) {
            items.push(item);
        }
    }
    items.retain(|item| item.get("kind").and_then(Value::as_str).is_some_and(|k| enabled.contains(k)));
    let mut groups: Vec<VecDeque<Value>> = Vec::new();
    for item in items {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        if let Some(group) = groups.iter_mut().find(|g| g.front().and_then(|v| v.get("kind")).and_then(Value::as_str) == Some(kind)) {
            group.push_back(item);
        } else {
            groups.push(VecDeque::from([item]));
        }
    }
    let mut ordered = Vec::new();
    while groups.iter().any(|g| !g.is_empty()) {
        for group in &mut groups {
            if let Some(item) = group.pop_front() { ordered.push(item); }
        }
    }
    let mut kinds: Vec<_> = enabled.iter().cloned().collect();
    kinds.sort();
    let revision = format!("{}:{}", parts.len() - pending.len(), kinds.join(","));
    let unchanged = since.is_some_and(|old| old == revision);
    SearchSnapshot {
        items: if unchanged { Vec::new() } else { ordered },
        providers: if unchanged { Vec::new() } else { providers },
        pending: !pending.is_empty(),
        pending_providers: pending.clone(),
        retry_after_ms: if pending.is_empty() { 0 } else if unchanged { 700 } else { 350 },
        revision,
        unchanged,
    }
}

fn item_identity(item: &Value) -> Option<String> {
    item.get("ref").and_then(Value::as_str).map(str::to_owned).or_else(|| {
        Some(format!("{}:{}", item.get("kind")?.as_str()?, item.get("title")?.as_str()?.to_lowercase()))
    })
}

pub fn unique(items: Vec<Value>) -> Vec<Value> {
    let mut seen = HashSet::new();
    items.into_iter().filter(|item| {
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        let key = if matches!(kind, "book" | "audiobook" | "comic") {
            let authors = item.get("authors").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_lowercase).collect::<Vec<_>>().join("|");
            format!("{kind}:{}:{authors}", item.get("title").and_then(Value::as_str).unwrap_or_default().to_lowercase())
        } else {
            item.get("ref").and_then(Value::as_str).unwrap_or_default().to_string()
        };
        seen.insert(key)
    }).collect()
}

pub fn variety(items: Vec<Value>, kind: &str) -> Vec<Value> {
    if !matches!(kind, "book" | "audiobook" | "comic") { return items; }
    let mut order = Vec::new();
    let mut groups: HashMap<String, VecDeque<Value>> = HashMap::new();
    for item in items {
        let author = item.get("authors").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str)
            .or_else(|| item.get("ref").and_then(Value::as_str)).unwrap_or_default().to_string();
        if !groups.contains_key(&author) { order.push(author.clone()); }
        groups.entry(author).or_default().push_back(item);
    }
    let mut result = Vec::new();
    while !order.is_empty() {
        order.retain(|author| {
            if let Some(item) = groups.get_mut(author).and_then(VecDeque::pop_front) { result.push(item); }
            groups.get(author).is_some_and(|g| !g.is_empty())
        });
    }
    result
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Region { pub code: String, pub name: String }

pub fn fallback_regions() -> Vec<Region> {
    [("US","United States"),("GB","United Kingdom"),("CA","Canada"),("AU","Australia"),("JP","Japan"),("KR","South Korea"),("IN","India")]
        .into_iter().map(|(code,name)| Region { code: code.into(), name: name.into() }).collect()
}

pub fn validate_region(region: &str, regions: &[Region]) -> Result<(), WebMediaError> {
    if region == "world" || regions.iter().any(|r| r.code == region) { Ok(()) }
    else { Err(WebMediaError::Invalid("Choose a supported country.".into())) }
}

#[derive(Debug, Clone)]
struct NativeUnit { key: String, state: String, imported: Option<String> }

pub struct Availability {
    existing_root: PathBuf,
    library_root: PathBuf,
    test_root: PathBuf,
    requested: HashSet<String>,
    inventory: HashMap<String, Vec<String>>,
    native: HashMap<String, Vec<NativeUnit>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailabilityResult { pub in_library: bool, pub availability: String, pub requested_globally: bool }

impl Availability {
    pub fn load(conn: &Connection, existing_root: &Path, library_root: &Path, test_root: &Path, inventory: &[(String, Vec<String>)]) -> Result<Self, WebMediaError> {
        let mut requested = HashSet::new();
        let mut statement = conn.prepare("SELECT DISTINCT catalog_id FROM request")?;
        for row in statement.query_map([], |r| r.get::<_, String>(0))? { requested.insert(row?); }
        let mut native: HashMap<String, Vec<NativeUnit>> = HashMap::new();
        let has_jobs: bool = conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='acquisition_job')", [], |r| r.get(0))?;
        if has_jobs {
            let mut statement = conn.prepare("SELECT catalog_id,unit_key,state,imported FROM acquisition_job WHERE detached=0 AND unit_key NOT LIKE 'season-pack:%'")?;
            let rows = statement.query_map([], |r| Ok((r.get::<_,String>(0)?, NativeUnit { key:r.get(1)?, state:r.get(2)?, imported:r.get(3)? })))?;
            for row in rows { let (id, unit) = row?; native.entry(id).or_default().push(unit); }
        }
        let mut mapped: HashMap<String, Vec<String>> = HashMap::new();
        for (key, paths) in inventory {
            mapped.entry(key.split(':').take(3).collect::<Vec<_>>().join(":")).or_default().extend(paths.clone());
        }
        Ok(Self { existing_root: existing_root.to_path_buf(), library_root: library_root.to_path_buf(), test_root: test_root.to_path_buf(), requested, inventory: mapped, native })
    }

    pub fn get(&self, item: &Value, identity: &str) -> AvailabilityResult {
        let item_ref = item.get("ref").and_then(Value::as_str).unwrap_or_default();
        let mut found = self.inventory.get(item_ref).into_iter().flatten().any(|p| safe_file(&self.existing_root, p));
        let rows = self.native.get(identity).cloned().unwrap_or_default();
        let filtered: Vec<_> = rows.iter().filter(|r| r.key != "title").collect();
        let units: Vec<_> = if filtered.is_empty() { rows.iter().collect() } else { filtered };
        let mut ready = 0;
        for unit in &units {
            if unit.state != "available" { continue; }
            let Ok(data) = serde_json::from_str::<Value>(unit.imported.as_deref().unwrap_or("")) else { continue };
            let root = if data.get("existing").and_then(Value::as_bool) == Some(true) { &self.existing_root }
                else if data.get("root").and_then(Value::as_str) == Some("library") { &self.library_root } else { &self.test_root };
            if data.get("files").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).any(|p| safe_file(root, p)) { ready += 1; found = true; }
        }
        let mut complete = !units.is_empty() && ready == units.len() && !rows.iter().any(|r| r.state == "monitoring");
        let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
        if complete && matches!(kind, "tv" | "anime") {
            let expected: u64 = item.get("seasonList").and_then(Value::as_array).into_iter().flatten()
                .filter(|s| s.get("number").and_then(Value::as_i64).unwrap_or(0) > 0)
                .map(|s| s.get("episodeCount").and_then(Value::as_u64).unwrap_or(0)).sum();
            let available = units.iter().filter(|r| r.key != "title" && r.state == "available").map(|r| &r.key).collect::<HashSet<_>>().len() as u64;
            complete = expected > 0 && available >= expected;
        }
        let serial = matches!(kind, "tv" | "anime" | "manga" | "manhwa" | "webtoon");
        AvailabilityResult { in_library: found, availability: if found && (!serial || complete) { "available" } else if found { "partial" } else { "missing" }.into(), requested_globally: self.requested.contains(identity) }
    }
}

fn safe_file(root: &Path, relative: &str) -> bool {
    let Ok(root) = root.canonicalize() else { return false };
    let path = root.join(relative.trim_start_matches('/'));
    path.canonicalize().is_ok_and(|p| p.starts_with(&root) && p.is_file())
}

/// SQLite-backed catalog metadata cache. Entries live in `web_metadata_cache`
/// and expire against the *current* cache lifetime (instance `cacheSeconds`),
/// so changing the setting also shortens or extends entries that already exist.
pub struct MetadataCache<'a> { conn: &'a Connection }
impl<'a> MetadataCache<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, WebMediaError> {
        let exists: i64 = conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='web_metadata_cache'",
            [],
            |r| r.get(0),
        )?;
        if exists == 0 {
            conn.execute_batch("CREATE TABLE web_metadata_cache(cache_key TEXT PRIMARY KEY,payload TEXT NOT NULL,size INTEGER NOT NULL,written_at INTEGER NOT NULL,expires_at INTEGER NOT NULL,accessed_at INTEGER NOT NULL); CREATE INDEX web_metadata_cache_expiry ON web_metadata_cache(expires_at);")?;
        } else {
            let has_written: i64 = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('web_metadata_cache') WHERE name='written_at'",
                [],
                |r| r.get(0),
            )?;
            if has_written == 0 {
                conn.execute("ALTER TABLE web_metadata_cache ADD COLUMN written_at INTEGER NOT NULL DEFAULT 0", [])?;
            }
            conn.execute_batch("CREATE INDEX IF NOT EXISTS web_metadata_cache_expiry ON web_metadata_cache(expires_at);")?;
        }
        Ok(Self { conn })
    }
    pub fn get(&self, key: &str, now: i64, ttl: i64) -> Result<Option<Value>, WebMediaError> {
        let ttl = ttl.max(1);
        self.conn.execute("DELETE FROM web_metadata_cache WHERE written_at + ?2 <= ?1", params![now, ttl])?;
        let raw: Option<String> = self.conn.query_row("SELECT payload FROM web_metadata_cache WHERE cache_key=?1 AND written_at + ?2 > ?3", params![key, ttl, now], |r| r.get(0)).optional()?;
        if raw.is_some() { self.conn.execute("UPDATE web_metadata_cache SET accessed_at=?2 WHERE cache_key=?1", params![key, now])?; }
        raw.map(|text| serde_json::from_str(&text).map_err(|e| WebMediaError::Xml(e.to_string()))).transpose()
    }
    pub fn put(&self, key: &str, value: &Value, now: i64, ttl: i64) -> Result<bool, WebMediaError> {
        let payload = serde_json::to_string(value).map_err(|e| WebMediaError::Xml(e.to_string()))?;
        if payload.len() > MAX_CACHE_ENTRY_BYTES { return Ok(false); }
        let ttl = ttl.max(1);
        self.conn.execute("INSERT INTO web_metadata_cache(cache_key,payload,size,written_at,expires_at,accessed_at) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(cache_key) DO UPDATE SET payload=excluded.payload,size=excluded.size,written_at=excluded.written_at,expires_at=excluded.expires_at,accessed_at=excluded.accessed_at", params![key,payload,payload.len() as i64,now,now+ttl,now])?;
        loop {
            let (count, bytes): (i64,i64) = self.conn.query_row("SELECT COUNT(*),COALESCE(SUM(size),0) FROM web_metadata_cache", [], |r| Ok((r.get(0)?,r.get(1)?)))?;
            if count <= MAX_CACHE_ENTRIES && bytes <= MAX_CACHE_BYTES { break; }
            self.conn.execute("DELETE FROM web_metadata_cache WHERE cache_key=(SELECT cache_key FROM web_metadata_cache ORDER BY accessed_at LIMIT 1)", [])?;
        }
        Ok(true)
    }
    /// Removes expired entries and reports how many live entries remain.
    pub fn count(&self, now: i64, ttl: i64) -> Result<i64, WebMediaError> {
        let ttl = ttl.max(1);
        self.conn.execute("DELETE FROM web_metadata_cache WHERE written_at + ?2 <= ?1", params![now, ttl])?;
        Ok(self.conn.query_row("SELECT COUNT(*) FROM web_metadata_cache", [], |r| r.get(0))?)
    }
    /// Drops every cached entry and reports how many were removed.
    pub fn clear(&self) -> Result<usize, WebMediaError> {
        Ok(self.conn.execute("DELETE FROM web_metadata_cache", [])?)
    }
}

/// Number of live catalog cache entries, read without creating the table or
/// taking the writer lock. Used by the admin activity report.
pub fn cached_entries(conn: &Connection) -> Result<i64, WebMediaError> {
    let exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='web_metadata_cache'",
        [],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Ok(0);
    }
    let ttl = crate::outbound::current().cache_ttl();
    let now = crate::auth::now_secs() as i64;
    Ok(conn
        .query_row(
            "SELECT COUNT(*) FROM web_metadata_cache WHERE written_at + ?1 > ?2",
            params![ttl, now],
            |r| r.get(0),
        )
        .unwrap_or(0))
}

pub fn author_names(values: &[String]) -> Vec<String> {
    let originals: Vec<_> = values.iter().filter_map(|v| { let s=v.trim(); (!s.is_empty()).then(||s.to_string()) }).take(32).collect();
    let split = Regex::new(r";|,|(?i:\s+and\s+)|\s+&\s+").unwrap();
    let mut result = Vec::new();
    for value in &originals { for part in split.split(value).map(str::trim).filter(|p| !p.is_empty()) { if !result.iter().any(|v| v == part) { result.push(part.to_string()); } } }
    for value in originals { if !result.contains(&value) { result.push(value); } }
    result.truncate(64); result
}

pub fn allowed_artwork_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else { return false };
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.port().is_none()
        && url.host_str().is_some_and(|host| COVER_HOSTS.contains(&host.to_ascii_lowercase().as_str()))
}
pub fn sanitize_artwork_url(value: Option<&str>) -> Option<String> { value.filter(|v| allowed_artwork_url(v)).map(str::to_owned) }

pub fn nfo_enabled(conn: &Connection) -> Result<bool, WebMediaError> {
    Ok(conn.query_row("SELECT value FROM engine_setting WHERE key='video-write-nfo'", [], |r| r.get::<_,String>(0)).optional()?.as_deref() == Some("true"))
}

pub fn nfo_document(item: &Value, unit: &Value) -> Result<Option<Vec<u8>>, WebMediaError> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or_default();
    if !matches!(kind, "movie" | "tv" | "anime") { return Ok(None); }
    let movie = kind == "movie";
    let season = unit.get("season").and_then(Value::as_i64);
    let episode = unit.get("episode").and_then(Value::as_i64);
    if !movie && (season.is_none_or(|v| v < 0) || episode.is_none_or(|v| v < 1) || unit.get("episodeEnd").and_then(Value::as_i64).unwrap_or(episode.unwrap()) != episode.unwrap()) { return Ok(None); }
    let root = if movie { "movie" } else { "episodedetails" };
    let mut fields: Vec<(String,String,Vec<(String,String)>)> = Vec::new();
    let mut push = |label:&str, text:Option<String>, limit:usize, attrs:Vec<(String,String)>| {
        if let Some(text)=text { let clean=clean_xml(&text,limit); if !clean.is_empty() { fields.push((label.into(),clean,attrs)); } }
    };
    if movie {
        push("title", text(item,"title"),500,vec![]); push("plot",text(item,"description"),8000,vec![]);
        let year=text(item,"year"); if year.as_deref().is_some_and(|y| Regex::new(r"^[12][0-9]{3}$").unwrap().is_match(y)) { push("year",year,500,vec![]); }
        if let Some(runtime)=item.get("runtime").and_then(Value::as_i64).filter(|r|(1..1440).contains(r)) { push("runtime",Some(runtime.to_string()),500,vec![]); }
        if item.get("provider").and_then(Value::as_str)==Some("tmdb") {
            let id=text(item,"providerId"); if id.as_deref().is_some_and(|v| Regex::new(r"^[1-9][0-9]{0,15}$").unwrap().is_match(v)) { push("uniqueid",id,500,vec![("type".into(),"tmdb".into()),("default".into(),"true".into())]); }
        }
        for genre in item.get("genres").and_then(Value::as_array).into_iter().flatten().take(32).filter_map(Value::as_str) { push("genre",Some(genre.into()),100,vec![]); }
    } else {
        push("title",text(unit,"name"),500,vec![]); push("showtitle",text(item,"title"),500,vec![]); push("season",season.map(|v|v.to_string()),500,vec![]); push("episode",episode.map(|v|v.to_string()),500,vec![]);
        let aired=text(unit,"airDate"); if aired.as_deref().is_some_and(valid_date) { push("aired",aired,500,vec![]); }
    }
    let mut xml=format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<{root}>");
    for (label,value,attrs) in fields { let attrs=attrs.into_iter().map(|(k,v)|format!(" {k}=\"{}\"",escape_xml(&v))).collect::<String>(); xml.push_str(&format!("<{label}{attrs}>{}</{label}>",escape_xml(&value))); }
    xml.push_str(&format!("</{root}>")); Ok(Some(xml.into_bytes()))
}

pub fn parse_nfo(bytes: &[u8]) -> Result<Value, WebMediaError> {
    let text=std::str::from_utf8(bytes).map_err(|e|WebMediaError::Xml(e.to_string()))?;
    let doc=roxmltree::Document::parse(text).map_err(|e|WebMediaError::Xml(e.to_string()))?; let root=doc.root_element();
    if !matches!(root.tag_name().name(),"movie"|"episodedetails") { return Err(WebMediaError::Invalid("Unsupported NFO root".into())); }
    let get=|name:&str|root.children().find(|n|n.is_element()&&n.tag_name().name()==name).and_then(|n|n.text()).map(str::to_owned);
    let mut out=serde_json::Map::new(); out.insert("kind".into(),json!(if root.tag_name().name()=="movie"{"movie"}else{"episode"}));
    for key in ["title","plot","showtitle","year","runtime","aired"] { if let Some(v)=get(key){out.insert(key.into(),json!(v));} }
    for key in ["season","episode"] { if let Some(v)=get(key).and_then(|v|v.parse::<i64>().ok()){out.insert(key.into(),json!(v));} }
    if let Some(node)=root.children().find(|n|n.has_tag_name("uniqueid")&&n.attribute("type")==Some("tmdb")){if let Some(v)=node.text(){out.insert("provider".into(),json!("tmdb"));out.insert("providerId".into(),json!(v));}}
    let genres=root.children().filter(|n|n.has_tag_name("genre")).filter_map(|n|n.text()).map(|v|json!(v)).collect::<Vec<_>>(); if !genres.is_empty(){out.insert("genres".into(),Value::Array(genres));}
    Ok(Value::Object(out))
}

fn text(value:&Value,key:&str)->Option<String>{value.get(key).and_then(|v|if let Some(s)=v.as_str(){Some(s.into())}else if v.is_number(){Some(v.to_string())}else{None})}
fn clean_xml(value:&str,limit:usize)->String{value.chars().take(limit).filter(|&c|matches!(c,'\u{9}'|'\u{a}'|'\u{d}')||c>='\u{20}').collect::<String>().trim().to_string()}
fn escape_xml(value:&str)->String{value.replace('&',"&amp;").replace('<',"&lt;").replace('>',"&gt;").replace('"',"&quot;").replace('\'',"&apos;")}
fn valid_date(value:&str)->bool{let b=value.as_bytes();if b.len()!=10||b[4]!=b'-'||b[7]!=b'-'{return false}let(y,m,d)=(value[..4].parse::<i32>(),value[5..7].parse::<u32>(),value[8..].parse::<u32>());let(Ok(y),Ok(m),Ok(d))=(y,m,d)else{return false};let leap=y%4==0&&(y%100!=0||y%400==0);let max=match m{1|3|5|7|8|10|12=>31,4|6|9|11=>30,2=>if leap{29}else{28},_=>0};d>=1&&d<=max}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::HashSet;

    #[test]
    fn search_aggregation_filters_interleaves_and_tracks_revision() {
        let parts = vec![SearchPart::success("Movies and shows", vec![json!({"kind":"movie","title":"M"}), json!({"kind":"tv","title":"T"})]), SearchPart::success("Books", vec![json!({"kind":"book","title":"B"})]), SearchPart::pending("Illustrated series"), SearchPart::failed("Private provider error https://secret.invalid/token")];
        let enabled = HashSet::from(["movie".to_string(), "book".to_string()]);
        let result = aggregate_search(&parts, &enabled, None);
        assert_eq!(result.items.iter().map(|v| v["title"].as_str().unwrap()).collect::<Vec<_>>(), vec!["M", "B"]);
        assert_eq!(result.revision, "3:book,movie"); assert_eq!(result.pending_providers, vec!["Illustrated series"]); assert!(!result.providers.last().unwrap().available);
        let unchanged = aggregate_search(&parts, &enabled, Some(&result.revision)); assert!(unchanged.unchanged && unchanged.items.is_empty());
    }
    #[test]
    fn browse_deduplicates_and_varies_reading_authors() {
        let rows = vec![json!({"kind":"book","title":"Same","authors":["A"],"ref":"1"}),json!({"kind":"book","title":"same","authors":["A"],"ref":"2"}),json!({"kind":"book","title":"Second","authors":["A"],"ref":"3"}),json!({"kind":"book","title":"Other","authors":["B"],"ref":"4"})];
        let got = variety(unique(rows), "book"); assert_eq!(got.iter().map(|v| v["ref"].as_str().unwrap()).collect::<Vec<_>>(), vec!["1", "4", "3"]);
        assert_eq!(validate_region("us", &[Region { code: "US".into(), name: "United States".into() }]).unwrap_err().status(), 400);
    }
    #[test]
    fn availability_uses_safe_existing_files_and_complete_episode_count() {
        let dir=tempfile::tempdir().unwrap();std::fs::write(dir.path().join("one.mkv"),b"x").unwrap();let db=Connection::open_in_memory().unwrap();db.execute_batch("CREATE TABLE request(catalog_id TEXT); INSERT INTO request VALUES('tmdb:tv:7'); CREATE TABLE acquisition_job(catalog_id TEXT,unit_key TEXT,state TEXT,imported TEXT,detached INTEGER); INSERT INTO acquisition_job VALUES('tmdb:tv:7','s1e1','available','{\"existing\":true,\"files\":[\"one.mkv\"]}',0);").unwrap();
        let availability=Availability::load(&db,dir.path(),dir.path(),dir.path(),&[("tmdb:tv:7".into(),vec!["../escape.mkv".into()])]).unwrap();let got=availability.get(&json!({"ref":"tmdb:tv:7","kind":"tv","seasonList":[{"number":1,"episodeCount":2}]}),"tmdb:tv:7");assert!(got.in_library);assert_eq!(got.availability,"partial");assert!(got.requested_globally);
    }
    #[test]
    fn sqlite_metadata_cache_round_trips_and_expires() {
        let db = Connection::open_in_memory().unwrap();
        let cache = MetadataCache::new(&db).unwrap();
        assert!(cache.put("key", &json!({"title":"Arrival"}), 100, 20).unwrap());
        assert_eq!(cache.get("key", 110, 20).unwrap().unwrap()["title"], "Arrival");
        assert!(cache.get("key", 121, 20).unwrap().is_none());
        assert!(!cache.put("large", &json!("x".repeat(MAX_CACHE_ENTRY_BYTES + 1)), 100, 20).unwrap());
    }
    #[test]
    fn sqlite_metadata_cache_honors_lifetime_changes_and_clear() {
        let db = Connection::open_in_memory().unwrap();
        let cache = MetadataCache::new(&db).unwrap();
        cache.put("a", &json!({"title":"A"}), 100, 600).unwrap();
        cache.put("b", &json!({"title":"B"}), 100, 600).unwrap();
        assert_eq!(cache.count(101, 600).unwrap(), 2);
        // Shortening the configured lifetime applies to entries already stored.
        assert!(cache.get("a", 110, 5).unwrap().is_none());
        assert_eq!(cache.count(110, 5).unwrap(), 0);
        cache.put("c", &json!({"title":"C"}), 200, 600).unwrap();
        cache.put("d", &json!({"title":"D"}), 200, 600).unwrap();
        assert_eq!(cache.clear().unwrap(), 2);
        assert_eq!(cache.count(200, 600).unwrap(), 0);
        assert_eq!(cache.clear().unwrap(), 0);
    }
    #[test]
    fn artwork_only_allows_https_allowlisted_urls(){assert_eq!(author_names(&["Doe, Jane & Roe, John".into()]),vec!["Doe","Jane","Roe","John","Doe, Jane & Roe, John"]);assert!(allowed_artwork_url("https://covers.openlibrary.org/b/id/1-L.jpg"));assert!(!allowed_artwork_url("http://covers.openlibrary.org/b/id/1-L.jpg"));assert!(!allowed_artwork_url("https://covers.openlibrary.org.evil.test/x"));assert!(sanitize_artwork_url(Some("javascript:alert(1)")).is_none());}
    #[test]
    fn nfo_generates_and_parses_movies_and_episodes(){let movie=json!({"kind":"movie","title":"Arrival","description":"First contact\u{0}","year":"2016","runtime":116,"provider":"tmdb","providerId":"329865","genres":["Drama","Science Fiction"]});let xml=nfo_document(&movie,&json!({})).unwrap().unwrap();let parsed=parse_nfo(&xml).unwrap();assert_eq!(parsed["kind"],"movie");assert_eq!(parsed["title"],"Arrival");assert_eq!(parsed["providerId"],"329865");let episode=nfo_document(&json!({"kind":"tv","title":"Show"}),&json!({"season":1,"episode":2,"name":"Part Two","airDate":"2024-02-29"})).unwrap().unwrap();assert_eq!(parse_nfo(&episode).unwrap()["episode"],2);assert!(nfo_document(&json!({"kind":"tv"}),&json!({"season":1,"episode":2,"episodeEnd":3})).unwrap().is_none());}
}
