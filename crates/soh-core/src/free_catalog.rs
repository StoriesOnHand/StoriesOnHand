//! Public-domain and open-license catalog browsing with persistent SQLite cache.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use url::Url;

use crate::catalog::plain;

const STANDARD: &str = "https://standardebooks.org";
const ARCHIVE: &str = "https://archive.org";
const GUTENDEX: &str = "https://gutendex.com";
const GUTENBERG: &str = "https://www.gutenberg.org";
const MIRROR: &str = "https://gutenberg.pglaf.org";
const CC: &str = "https://creativecommons.org/";
const MAX_BODY: usize = 4_000_000;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS free_catalog_cache(cache_key TEXT PRIMARY KEY,body TEXT NOT NULL,expires_at INTEGER NOT NULL);";

static STANDARD_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^/ebooks/[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6}$").unwrap());
static STANDARD_SLUG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[a-z0-9_-]+(?:/[a-z0-9_-]+){1,6}$").unwrap());
static ARCHIVE_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}$").unwrap());
static SHA1: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-f0-9]{40}$").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FreeCatalogError {
    Invalid(String),
    Unavailable(String),
    Internal(String),
}
impl FreeCatalogError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Unavailable(v) | Self::Internal(v) => v,
        }
    }
}
fn internal(error: impl std::fmt::Display) -> FreeCatalogError {
    FreeCatalogError::Internal(error.to_string())
}
fn unavailable() -> FreeCatalogError {
    FreeCatalogError::Unavailable("The free catalog is temporarily unavailable.".into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}
pub trait FreeCatalogTransport: Send + Sync {
    fn get(&self, url: &str) -> Result<HttpResponse, FreeCatalogError>;
}

#[derive(Default)]
pub struct UreqFreeCatalogTransport;
impl FreeCatalogTransport for UreqFreeCatalogTransport {
    fn get(&self, url: &str) -> Result<HttpResponse, FreeCatalogError> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(9))
            .build();
        let response = match agent
            .get(url)
            .set("User-Agent", "Stories on Hand/0.1 public-catalog browser")
            .call()
        {
            Ok(v) => v,
            Err(ureq::Error::Status(_, v)) => v,
            Err(_) => return Err(unavailable()),
        };
        let status = response.status();
        let body = response.into_string().map_err(|_| unavailable())?;
        Ok(HttpResponse { status, body })
    }
}

static COVER_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^https://(?:standardebooks\.org/images/covers/[a-z0-9_/-]+/[a-f0-9]{40}/cover(?:@2x)?\.jpg|archive\.org/services/img/[A-Za-z0-9][A-Za-z0-9_.-]{0,99})$").unwrap()
});
const MAX_COVER: u64 = 3_000_000;

/// Only the two public cover origins are ever fetched server-side.
fn cover_url_allowed(url: &str) -> bool {
    COVER_URL.is_match(url)
}

/// Same-origin URL that serves a free-catalog cover through the app. Standard
/// Ebooks rejects hotlinked browser image requests (403 on cross-site fetches),
/// so the server fetches and re-serves covers itself.
pub fn cover_proxy_path(url: &str) -> Option<String> {
    if !cover_url_allowed(url) {
        return None;
    }
    let encoded: String = url::form_urlencoded::byte_serialize(url.as_bytes()).collect();
    Some(format!("/api/free-cover?u={encoded}"))
}

/// Rewrites every item cover in a catalog response to its same-origin proxy
/// path. Covers that are missing or not from an allowed origin become null so
/// the client renders the standard fallback placeholder.
pub fn proxy_covers(data: &mut Value) {
    if let Some(items) = data.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            if let Some(object) = item.as_object_mut() {
                let proxied = object
                    .get("cover")
                    .and_then(Value::as_str)
                    .and_then(cover_proxy_path);
                object.insert(
                    "cover".into(),
                    proxied.map(Value::String).unwrap_or(Value::Null),
                );
            }
        }
    }
}

/// Fetches one allowed cover image server-side. Returns (content type, bytes).
pub fn fetch_cover(url: &str) -> Result<(String, Vec<u8>), FreeCatalogError> {
    if !cover_url_allowed(url) {
        return Err(FreeCatalogError::Invalid("Choose a cover.".into()));
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(10))
        .build();
    let response = match agent
        .get(url)
        .set("User-Agent", "Stories on Hand/0.1 public-catalog browser")
        .call()
    {
        Ok(v) => v,
        Err(ureq::Error::Status(_, v)) => v,
        Err(_) => return Err(unavailable()),
    };
    if response.status() != 200 {
        return Err(unavailable());
    }
    let mime = response
        .content_type()
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !matches!(
        mime.as_str(),
        "image/jpeg" | "image/png" | "image/webp" | "image/gif"
    ) {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    response
        .into_reader()
        .take(MAX_COVER + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_COVER {
        return Err(unavailable());
    }
    Ok((mime, bytes))
}

pub struct FreeCatalog<'a> {
    conn: &'a Connection,
    transport: Arc<dyn FreeCatalogTransport>,
}
impl<'a> FreeCatalog<'a> {
    pub fn new(conn: &'a Connection) -> Result<Self, FreeCatalogError> {
        Self::with_transport(conn, Arc::new(UreqFreeCatalogTransport))
    }
    pub fn with_transport(
        conn: &'a Connection,
        transport: Arc<dyn FreeCatalogTransport>,
    ) -> Result<Self, FreeCatalogError> {
        conn.execute_batch(SCHEMA).map_err(internal)?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS catalog(id INTEGER PRIMARY KEY,kind TEXT NOT NULL,provider TEXT NOT NULL,provider_id TEXT NOT NULL,title TEXT NOT NULL,metadata TEXT NOT NULL DEFAULT '{}',UNIQUE(kind,provider,provider_id));").map_err(internal)?;
        Ok(Self { conn, transport })
    }

    fn get(&self, url: Url) -> Result<String, FreeCatalogError> {
        let response = self.transport.get(url.as_str())?;
        if response.status != 200 || response.body.len() > MAX_BODY {
            return Err(unavailable());
        }
        Ok(response.body)
    }
    fn get_json(&self, url: Url) -> Result<Value, FreeCatalogError> {
        serde_json::from_str(&self.get(url)?).map_err(|_| unavailable())
    }

    pub fn browse(
        &self,
        source: &str,
        query: &str,
        page: i64,
        language: &str,
    ) -> Result<Value, FreeCatalogError> {
        if !matches!(source, "standard" | "gutenberg" | "archive" | "featured") {
            return Err(FreeCatalogError::Invalid(
                "Choose a free book or film catalog.".into(),
            ));
        }
        if query.chars().count() > 150 || query.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
            return Err(FreeCatalogError::Invalid(
                "Keep your search under 150 characters.".into(),
            ));
        }
        if !(1..=500).contains(&page) {
            return Err(FreeCatalogError::Invalid(
                "Choose a catalog page from 1 to 500.".into(),
            ));
        }
        if language.len() != 2 || !language.bytes().all(|b| b.is_ascii_lowercase()) {
            return Err(FreeCatalogError::Invalid(
                "Choose a two-letter book language.".into(),
            ));
        }
        let key = serde_json::to_string(&json!(["free-catalog-v1", source, query, page, language]))
            .unwrap();
        let now = now();
        if let Some(body) = self
            .conn
            .query_row(
                "SELECT body FROM free_catalog_cache WHERE cache_key=? AND expires_at>?",
                params![key, now],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(internal)?
        {
            return serde_json::from_str(&body).map_err(internal);
        }
        let mut data = match source {
            "featured" => {
                json!({"items":crate::free_sources::catalog(query,"all").map_err(FreeCatalogError::Invalid)?,"hasMore":false,"total":null,"source":"Featured publishers"})
            }
            "standard" => self.standard(query, page)?,
            "gutenberg" => self.gutenberg(query, page, language)?,
            _ => self.films(query, page)?,
        };
        let object = data.as_object_mut().unwrap();
        object.insert("page".into(), json!(page));
        object.insert("sourceId".into(), json!(source));
        object.insert("advertising".into(), json!(false));
        object.insert("subscriptionRequired".into(), json!(false));
        object.insert("automaticImports".into(), json!(false));
        object.insert("rightsNote".into(),json!("Check the source’s rights statement for your country. Open licenses can require attribution; streaming access alone is never treated as download permission."));
        self.persist_items(data["items"].as_array().unwrap_or(&Vec::new()))?;
        let body = serde_json::to_string(&data).map_err(internal)?;
        self.conn.execute("INSERT INTO free_catalog_cache VALUES(?,?,?) ON CONFLICT(cache_key) DO UPDATE SET body=excluded.body,expires_at=excluded.expires_at",params![key,body,now+900]).map_err(internal)?;
        Ok(data)
    }

    fn persist_items(&self, items: &[Value]) -> Result<(), FreeCatalogError> {
        for item in items {
            let (Some(kind), Some(provider), Some(provider_id), Some(title)) = (
                item.get("kind").and_then(Value::as_str),
                item.get("provider").and_then(Value::as_str),
                item.get("providerId").and_then(Value::as_str),
                item.get("title").and_then(Value::as_str),
            ) else {
                continue;
            };
            self.conn.execute("INSERT INTO catalog(kind,provider,provider_id,title,metadata) VALUES(?,?,?,?,?) ON CONFLICT(kind,provider,provider_id) DO UPDATE SET title=excluded.title,metadata=excluded.metadata",params![kind,provider,provider_id,title,item.to_string()]).map_err(internal)?;
        }
        Ok(())
    }

    fn standard(&self, query: &str, page: i64) -> Result<Value, FreeCatalogError> {
        let mut url = Url::parse(&format!("{STANDARD}/ebooks")).unwrap();
        url.query_pairs_mut()
            .append_pair("query", query)
            .append_pair("page", &page.to_string());
        let body = self.get(url)?;
        let doc = parse_standard(&body)?;
        let rows = standard_books(&doc);
        let more = doc.descendants().any(|n| {
            n.is_element() && n.tag_name().name() == "a" && n.attribute("rel") == Some("next")
        });
        Ok(json!({"items":rows,"hasMore":more,"total":null,"source":"Standard Ebooks"}))
    }
    fn gutenberg(&self, query: &str, page: i64, language: &str) -> Result<Value, FreeCatalogError> {
        let mut url = Url::parse(&format!("{GUTENDEX}/books/")).unwrap();
        url.query_pairs_mut()
            .append_pair("search", query)
            .append_pair("page", &page.to_string())
            .append_pair("languages", language)
            .append_pair("copyright", "false")
            .append_pair("mime_type", "application/epub");
        let data = self.get_json(url)?;
        let rows = data
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(32)
            .filter_map(|b| gutenberg_book(b, Some(language)))
            .collect::<Vec<_>>();
        Ok(
            json!({"items":rows,"hasMore":data.get("next").is_some_and(|v|!v.is_null()),"total":data.get("count").cloned().unwrap_or(Value::Null),"source":"Project Gutenberg · metadata via Gutendex"}),
        )
    }
    fn films(&self, query: &str, page: i64) -> Result<Value, FreeCatalogError> {
        let terms = Regex::new(r"[^\W_]+")
            .unwrap()
            .find_iter(query)
            .take(20)
            .map(|m| m.as_str())
            .collect::<Vec<_>>();
        let licenses = license_map();
        let mut clauses = Vec::new();
        for scheme in ["http", "https"] {
            for key in licenses.keys() {
                clauses.push(format!(
                    "licenseurl:\"{scheme}://creativecommons.org/{key}/\""
                ));
            }
        }
        let mut search = format!(
            "mediatype:movies AND (collection:feature_films OR collection:prelinger) AND ({})",
            clauses.join(" OR ")
        );
        if !terms.is_empty() {
            search.push_str(&format!(
                " AND ({})",
                terms
                    .iter()
                    .map(|t| format!("\"{t}\""))
                    .collect::<Vec<_>>()
                    .join(" AND ")
            ));
        }
        let mut url = Url::parse(&format!("{ARCHIVE}/advancedsearch.php")).unwrap();
        url.query_pairs_mut()
            .append_pair("q", &search)
            .append_pair("output", "json")
            .append_pair("page", &page.to_string())
            .append_pair("rows", "24")
            .append_pair(
                "fl[]",
                "identifier,title,creator,year,licenseurl,description",
            )
            .append_pair("sort[]", "downloads desc");
        let data = self.get_json(url)?;
        let response = data.get("response").and_then(Value::as_object);
        let mut rows = Vec::new();
        for film in response
            .and_then(|r| r.get("docs"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(24)
        {
            let Some(identity) = film
                .get("identifier")
                .and_then(Value::as_str)
                .filter(|v| ARCHIVE_ID.is_match(v))
            else {
                continue;
            };
            let Some(rights) = public_license(film.get("licenseurl").unwrap_or(&Value::Null))
            else {
                continue;
            };
            let authors = strings(film.get("creator"), 10);
            let key = format!("archive:{identity}");
            let title = plain(film.get("title").and_then(Value::as_str).unwrap_or(""));
            rows.push(json!({"id":key,"kind":"movie","provider":"free-source","providerId":key,"ref":format!("free-source:movie:{key}"),"title":title,"authors":authors,"year":year(film.get("year")),"language":null,"cover":format!("{ARCHIVE}/services/img/{identity}"),"description":plain(film.get("description").and_then(Value::as_str).unwrap_or("")).chars().take(3000).collect::<String>(),"source":"Internet Archive","sourceUrl":format!("{ARCHIVE}/details/{identity}"),"rightsUrl":rights["url"],"rightsLabel":format!("{} · source declaration",rights["label"].as_str().unwrap()),"rightsRegion":"Check your country","format":"Openly licensed or public-domain film","attribution":format!("{} · Internet Archive",authors.join("; ")),"actionLabel":"Watch or download"}));
        }
        let count = response
            .and_then(|r| r.get("numFound"))
            .cloned()
            .unwrap_or(json!(0));
        let more = count.as_i64().is_some_and(|n| page * 24 < n);
        Ok(
            json!({"items":rows,"hasMore":more,"total":count,"source":"Internet Archive · open film collections"}),
        )
    }

    pub fn resolve(&self, identity: &str) -> Result<(Value, Value), FreeCatalogError> {
        if identity.chars().count() > 250 {
            return Err(FreeCatalogError::Invalid(
                "Choose a free catalog title.".into(),
            ));
        }
        if let Some(number) = identity.strip_prefix("gutenberg:") {
            if !Regex::new(r"^[1-9]\d{0,9}$").unwrap().is_match(number) {
                return Err(FreeCatalogError::Invalid(
                    "Choose a cataloged Gutenberg ebook.".into(),
                ));
            }
            let item=gutenberg_book(&self.get_json(Url::parse(&format!("{GUTENDEX}/books/{number}/")).unwrap())?,None).filter(|v|v["id"]==identity&&v["importSupported"]==true).ok_or_else(||FreeCatalogError::Invalid("This Gutenberg record does not verify a public-domain text, language and supported EPUB. Open its publisher page for available options.".into()))?;
            let listing =
                self.get(Url::parse(&format!("{MIRROR}/cache/epub/{number}/")).unwrap())?;
            let url = gutenberg_mirror_file(number.parse().unwrap(), &listing)?;
            return Ok((
                item,
                json!({"url":url,"maximum":64*1024*1024,"extension":".epub","hosts":["gutenberg.pglaf.org"]}),
            ));
        }
        if let Some(slug) = identity.strip_prefix("standard:") {
            if !STANDARD_SLUG.is_match(slug) {
                return Err(FreeCatalogError::Invalid(
                    "Choose a cataloged ebook.".into(),
                ));
            }
            let path = format!("/ebooks/{slug}");
            let body = self.get(Url::parse(&format!("{STANDARD}{path}")).unwrap())?;
            let doc = parse_standard(&body)?;
            let rows = standard_books(&doc)
                .into_iter()
                .filter(|v| v["id"] == identity)
                .collect::<Vec<_>>();
            if rows.len() != 1 {
                return Err(unavailable());
            }
            let links = doc
                .descendants()
                .filter(|n| n.is_element() && n.tag_name().name() == "a")
                .filter_map(|n| n.attribute("href"))
                .filter(|h| {
                    h.starts_with(&format!("{path}/downloads/"))
                        && h.ends_with(".epub")
                        && !h.ends_with(".kepub.epub")
                        && !h.ends_with("_advanced.epub")
                })
                .filter(|h| {
                    Regex::new(&format!(
                        r"^{}/downloads/[a-z0-9_-]+\.epub$",
                        regex::escape(&path)
                    ))
                    .unwrap()
                    .is_match(h)
                })
                .collect::<HashSet<_>>();
            if links.len() != 1 {
                return Err(unavailable());
            }
            return Ok((
                rows[0].clone(),
                json!({"url":format!("{STANDARD}{}",links.into_iter().next().unwrap()),"maximum":64*1024*1024,"extension":".epub","hosts":["standardebooks.org"]}),
            ));
        }
        if let Some(code) = identity.strip_prefix("archive:") {
            return self.resolve_archive(identity, code);
        }
        Err(FreeCatalogError::Invalid("Automatic import is supported for verified Standard Ebooks, Gutenberg mirror editions and openly licensed Archive films. Other titles open at their publisher.".into()))
    }

    fn resolve_archive(
        &self,
        identity: &str,
        code: &str,
    ) -> Result<(Value, Value), FreeCatalogError> {
        if !ARCHIVE_ID.is_match(code) {
            return Err(FreeCatalogError::Invalid("Choose a cataloged film.".into()));
        }
        let data = self.get_json(Url::parse(&format!("{ARCHIVE}/metadata/{code}")).unwrap())?;
        let meta = data
            .get("metadata")
            .and_then(Value::as_object)
            .ok_or_else(unavailable)?;
        let rights = public_license(meta.get("licenseurl").unwrap_or(&Value::Null));
        let collections = strings(meta.get("collection"), 100);
        let restricted = meta.get("access-restricted-item");
        let unrestricted = restricted.is_none()
            || matches!(restricted, Some(Value::Bool(false)))
            || restricted
                .and_then(Value::as_str)
                .is_some_and(|v| v == "false" || v == "0");
        if data.get("is_dark").and_then(Value::as_bool) == Some(true)
            || meta.get("mediatype").and_then(Value::as_str) != Some("movies")
            || !unrestricted
            || rights.is_none()
            || !collections
                .iter()
                .any(|v| v == "feature_films" || v == "prelinger")
        {
            return Err(FreeCatalogError::Invalid(
                "This film has no supported, unrestricted open-license download.".into(),
            ));
        }
        let rights = rights.unwrap();
        let mut candidates = Vec::new();
        for file in data
            .get("files")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(2000)
        {
            let Some(name) = file.get("name").and_then(Value::as_str).filter(|n| {
                n.len() <= 200
                    && !n.contains('/')
                    && !n.contains('\\')
                    && n.to_lowercase().ends_with(".mp4")
                    && !n.chars().any(|c| matches!(c, '\0' | '\r' | '\n'))
            }) else {
                continue;
            };
            let Some(size) = file.get("size").and_then(|v| {
                v.as_str().or_else(|| v.as_u64().map(|_| "")).and_then(|s| {
                    if s.is_empty() {
                        file.get("size").and_then(Value::as_u64)
                    } else {
                        s.parse().ok()
                    }
                })
            }) else {
                continue;
            };
            if !(101..=4 * 1024_u64.pow(3)).contains(&size)
                || matches!(file.get("private"), Some(Value::Bool(true)))
                || file.get("private").and_then(Value::as_str) == Some("true")
                || !matches!(
                    file.get("format").and_then(Value::as_str),
                    Some("MPEG4" | "h.264" | "h.264 IA" | "512Kb MPEG4")
                )
            {
                continue;
            }
            candidates.push((file, name, size));
        }
        let (file, name, size) = candidates
            .into_iter()
            .min_by_key(|(f, _, s)| (f.get("format").and_then(Value::as_str) != Some("MPEG4"), *s))
            .ok_or_else(|| {
                FreeCatalogError::Invalid(
                    "No supported free MP4 download is available for this film.".into(),
                )
            })?;
        let creators = strings(meta.get("creator"), 10);
        let title = plain(meta.get("title").and_then(Value::as_str).unwrap_or(""));
        let raw_lang = meta
            .get("language")
            .and_then(|v| v.as_array().and_then(|a| a.first()).or(Some(v)))
            .unwrap_or(&Value::Null);
        let item = json!({"id":identity,"kind":"movie","provider":"free-source","providerId":identity,"ref":format!("free-source:movie:{identity}"),"title":title,"authors":creators,"year":year(meta.get("year")),"cover":format!("{ARCHIVE}/services/img/{code}"),"source":"Internet Archive","sourceUrl":format!("{ARCHIVE}/details/{code}"),"description":plain(meta.get("description").and_then(Value::as_str).unwrap_or("")).chars().take(3000).collect::<String>(),"rightsUrl":rights["url"],"rightsLabel":format!("{} · source declaration",rights["label"].as_str().unwrap()),"rightsRegion":"Check your country","attribution":format!("{} · Internet Archive",creators.join("; ")),"format":"MP4","language":crate::languages::language(raw_lang)});
        let checksum = file
            .get("sha1")
            .and_then(Value::as_str)
            .filter(|s| SHA1.is_match(s));
        let encoded = url::form_urlencoded::byte_serialize(name.as_bytes()).collect::<String>();
        Ok((
            item,
            json!({"url":format!("{ARCHIVE}/download/{code}/{encoded}"),"maximum":size,"expectedSize":size,"sha1":checksum,"extension":".mp4","hosts":["archive.org","*.archive.org"]}),
        ))
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
fn license_map() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        ("publicdomain/mark/1.0", "Public Domain Mark"),
        ("publicdomain/zero/1.0", "CC0 public-domain dedication"),
        ("licenses/publicdomain", "Public-domain dedication"),
        ("licenses/by/3.0", "CC BY 3.0"),
        ("licenses/by/4.0", "CC BY 4.0"),
        ("licenses/by-sa/3.0", "CC BY-SA 3.0"),
        ("licenses/by-sa/4.0", "CC BY-SA 4.0"),
    ])
}
pub fn public_license(value: &Value) -> Option<Value> {
    let values = value
        .as_array()
        .cloned()
        .unwrap_or_else(|| vec![value.clone()]);
    for text in values.iter().filter_map(Value::as_str) {
        let Ok(parsed) = Url::parse(text) else {
            continue;
        };
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str() != Some("creativecommons.org")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || !matches!(parsed.port(), None | Some(80) | Some(443))
        {
            continue;
        }
        let key = parsed.path().trim_matches('/');
        if let Some(label) = license_map().get(key) {
            return Some(json!({"url":format!("{CC}{key}/"),"label":label}));
        }
    }
    None
}
fn strings(value: Option<&Value>, limit: usize) -> Vec<String> {
    match value {
        Some(Value::Array(a)) => a
            .iter()
            .filter_map(Value::as_str)
            .take(limit)
            .map(plain)
            .collect(),
        Some(Value::String(s)) => vec![plain(s)],
        _ => Vec::new(),
    }
}
fn year(value: Option<&Value>) -> String {
    value
        .map(|v| {
            v.as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string())
        })
        .unwrap_or_default()
        .chars()
        .take(4)
        .collect()
}
fn gutenberg_format(book: &Value) -> bool {
    let Some(id) = book
        .get("id")
        .and_then(Value::as_i64)
        .filter(|v| (1..=9_999_999_999).contains(v))
    else {
        return false;
    };
    let Some(raw) = book
        .get("formats")
        .and_then(|v| v.get("application/epub+zip"))
        .and_then(Value::as_str)
        .filter(|v| v.len() <= 1000 && !v.chars().any(|c| c < '!' || c == '\u{7f}'))
    else {
        return false;
    };
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.scheme() != "https"
        || !matches!(url.host_str(), Some("www.gutenberg.org" | "gutenberg.org"))
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return false;
    }
    let n = id.to_string();
    Regex::new(&format!(r"^/ebooks/{n}\.epub(?:3)?\.(?:images|noimages)$|^/cache/(?:epub|generated)/{n}/pg{n}(?:-images(?:-3)?|-noimages)?\.epub$")).unwrap().is_match(url.path())
}
pub fn gutenberg_book(book: &Value, preferred_language: Option<&str>) -> Option<Value> {
    let obj = book.as_object()?;
    let id = obj
        .get("id")?
        .as_i64()
        .filter(|v| (1..=9_999_999_999).contains(v))?;
    let title = obj
        .get("title")?
        .as_str()
        .filter(|v| !v.trim().is_empty())?;
    if obj.get("copyright")?.as_bool() != Some(false)
        || obj.get("media_type")?.as_str() != Some("Text")
    {
        return None;
    }
    let mut languages = Vec::new();
    for language in obj
        .get("languages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if language.len() == 2
            && language.bytes().all(|b| b.is_ascii_lowercase())
            && !languages.contains(&language.to_string())
        {
            languages.push(language.to_string())
        }
    }
    let language = preferred_language
        .filter(|v| languages.iter().any(|l| l == v))
        .map(str::to_string)
        .or_else(|| (languages.len() == 1).then(|| languages[0].clone()));
    let authors = obj
        .get("authors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(10)
        .filter_map(|a| a.get("name").and_then(Value::as_str))
        .filter(|s| !s.trim().is_empty())
        .map(plain)
        .collect::<Vec<_>>();
    let description = obj
        .get("summaries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(1)
        .filter_map(Value::as_str)
        .map(plain)
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(3000)
        .collect::<String>();
    let key = format!("gutenberg:{id}");
    let supported = languages.len() == 1 && language.is_some() && gutenberg_format(book);
    Some(
        json!({"id":key,"kind":"book","provider":"free-source","providerId":key,"ref":format!("free-source:book:{key}"),"title":plain(title).chars().take(500).collect::<String>(),"authors":authors,"year":"","language":language,"languages":languages,"cover":null,"description":description,"source":"Project Gutenberg","sourceUrl":format!("{GUTENBERG}/ebooks/{id}"),"rightsUrl":format!("{GUTENBERG}/policy/permission.html"),"rightsLabel":"Cataloged as public domain in the United States","rightsRegion":"US","format":"EPUB","attribution":"Project Gutenberg; catalog metadata via Gutendex. The original ebook and its included license are preserved.","actionLabel":"Read ebook","importSupported":supported}),
    )
}
fn node_text(node: roxmltree::Node<'_, '_>) -> String {
    node.descendants()
        .filter_map(|child| child.text().filter(|_| child.is_text()))
        .collect::<String>()
}

fn parse_standard(body: &str) -> Result<roxmltree::Document<'_>, FreeCatalogError> {
    roxmltree::Document::parse_with_options(
        body,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|_| unavailable())
}

fn standard_books(doc: &roxmltree::Document<'_>) -> Vec<Value> {
    let mut rows = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.attribute("typeof") == Some("schema:Book"))
    {
        let path = node.attribute("about").unwrap_or("");
        if !STANDARD_PATH.is_match(path) {
            continue;
        }
        let author_nodes = node
            .descendants()
            .filter(|n| n.is_element() && n.attribute("property") == Some("schema:author"))
            .collect::<Vec<_>>();
        let authors = author_nodes
            .iter()
            .map(|n| plain(node_text(*n)))
            .map(|s| s.trim().to_string())
            .collect::<Vec<_>>();
        let title_node = node.descendants().find(|n| {
            n.is_element()
                && n.attribute("property") == Some("schema:name")
                && !author_nodes
                    .iter()
                    .any(|a| a.descendants().any(|d| d == *n))
        });
        let Some(title_node) = title_node else {
            continue;
        };
        let title = plain(node_text(title_node));
        let cover = node
            .descendants()
            .find(|n| {
                n.is_element()
                    && n.tag_name().name() == "img"
                    && n.attribute("property") == Some("schema:image")
            })
            .and_then(|n| n.attribute("src"))
            .filter(|v| {
                Regex::new(r"^/images/covers/[a-z0-9_/-]+/[a-f0-9]{40}/cover(?:@2x)?\.jpg$")
                    .unwrap()
                    .is_match(v)
            })
            .map(|v| format!("{STANDARD}{v}"));
        let identity = format!("standard:{}", path.trim_start_matches("/ebooks/"));
        rows.push(json!({"id":identity,"provider":"free-source","providerId":identity,"ref":format!("free-source:book:{identity}"),"kind":"book","title":title,"authors":authors,"year":"","language":"en","cover":cover,"source":"Standard Ebooks","sourceUrl":format!("{STANDARD}{path}"),"rightsUrl":format!("{STANDARD}/uncopyright"),"rightsLabel":"Public domain in the United States","rightsRegion":"US","format":"EPUB","description":"","attribution":format!("{}; ebook edition by Standard Ebooks",authors.join("; ")),"actionLabel":"Read ebook"}));
    }
    rows
}
pub fn gutenberg_mirror_file(identity: i64, html: &str) -> Result<String, FreeCatalogError> {
    let number = identity.to_string();
    let directory = format!("/cache/epub/{number}/");
    let href = Regex::new(r#"(?i)<a\b[^>]*\bhref\s*=\s*["']([^"']+)["']"#).unwrap();
    let mut candidates = Vec::new();
    for value in href
        .captures_iter(html)
        .take(1000)
        .filter_map(|c| c.get(1).map(|m| m.as_str()))
    {
        if value.len() > 1000 || value.chars().any(|c| c < '!' || c == '\u{7f}') {
            continue;
        }
        let Ok(parsed) =
            Url::parse(&format!("{MIRROR}{directory}")).and_then(|base| base.join(value))
        else {
            continue;
        };
        if parsed.scheme() != "https"
            || parsed.host_str() != Some("gutenberg.pglaf.org")
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            continue;
        }
        let pattern = Regex::new(&format!(
            r"^{}pg{}(-images-3|-images|-noimages)?\.epub$",
            regex::escape(&directory),
            number
        ))
        .unwrap();
        if let Some(cap) = pattern.captures(parsed.path()) {
            let rank = match cap.get(1).map(|m| m.as_str()) {
                Some("-images-3") => 0,
                Some("-images") => 1,
                None => 2,
                Some("-noimages") => 3,
                _ => 4,
            };
            candidates.push((rank, format!("{MIRROR}{}", parsed.path())));
        }
    }
    candidates.into_iter().min().map(|(_,v)|v).ok_or_else(||FreeCatalogError::Invalid("The Gutenberg mirror does not list a supported EPUB for this edition. Open its publisher page or try again later.".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;
    use serde_json::json;
    use std::collections::VecDeque;
    use std::sync::Mutex;
    struct Fixture {
        replies: Mutex<VecDeque<(String, HttpResponse)>>,
    }
    impl Fixture {
        fn new(rows: Vec<(&str, &str)>) -> Self {
            Self {
                replies: Mutex::new(
                    rows.into_iter()
                        .map(|(url, body)| {
                            (
                                url.into(),
                                HttpResponse {
                                    status: 200,
                                    body: body.into(),
                                },
                            )
                        })
                        .collect(),
                ),
            }
        }
    }
    impl FreeCatalogTransport for Fixture {
        fn get(&self, url: &str) -> Result<HttpResponse, FreeCatalogError> {
            let (expected, response) = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| FreeCatalogError::Unavailable("unexpected request".into()))?;
            assert_eq!(url, expected);
            Ok(response)
        }
    }
    fn db() -> Connection {
        Connection::open_in_memory().unwrap()
    }
    #[test]
    fn normalizes_public_licenses_and_gutenberg_records() {
        assert_eq!(
            public_license(&json!("https://creativecommons.org/licenses/by/4.0/")).unwrap()["label"],
            "CC BY 4.0"
        );
        assert!(public_license(&json!("https://evil.example/licenses/by/4.0/")).is_none());
        let item=gutenberg_book(&json!({"id":12,"title":" A <b>Book</b> ","copyright":false,"media_type":"Text","languages":["en"],"authors":[{"name":"Writer"}],"summaries":["<i>Summary</i>"],"formats":{"application/epub+zip":"https://www.gutenberg.org/ebooks/12.epub.images"}}),Some("en")).unwrap();
        assert_eq!(item["title"], "A Book");
        assert_eq!(item["importSupported"], true);
    }
    #[test]
    fn browses_gutenberg_through_fixture_and_persists_cache_and_catalog() {
        let db = db();
        let body=json!({"count":1,"next":null,"results":[{"id":12,"title":"Book","copyright":false,"media_type":"Text","languages":["en"],"authors":[],"summaries":[],"formats":{"application/epub+zip":"https://www.gutenberg.org/ebooks/12.epub.images"}}]}).to_string();
        let url = "https://gutendex.com/books/?search=book&page=1&languages=en&copyright=false&mime_type=application%2Fepub";
        let fixture = Arc::new(Fixture::new(vec![(url, &body)]));
        let catalog = FreeCatalog::with_transport(&db, fixture).unwrap();
        let result = catalog.browse("gutenberg", "book", 1, "en").unwrap();
        assert_eq!(result["items"][0]["id"], "gutenberg:12");
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM free_catalog_cache", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(
            db.query_row("SELECT provider_id FROM catalog", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "gutenberg:12"
        );
        assert_eq!(
            catalog.browse("gutenberg", "book", 1, "en").unwrap(),
            result
        );
    }
    #[test]
    fn browses_standard_xml_and_validates_inputs() {
        let db = db();
        let xml = r#"<html><body><article typeof="schema:Book" about="/ebooks/jane-austen/pride-and-prejudice"><h2 property="schema:name">Pride &amp; Prejudice</h2><span property="schema:author">Jane Austen</span><img property="schema:image" src="/images/covers/a/bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb/cover.jpg"/></article><a rel="next" href="?page=2"/></body></html>"#;
        let fixture = Arc::new(Fixture::new(vec![(
            "https://standardebooks.org/ebooks?query=pride&page=1",
            xml,
        )]));
        let catalog = FreeCatalog::with_transport(&db, fixture).unwrap();
        let result = catalog.browse("standard", "pride", 1, "en").unwrap();
        assert_eq!(result["items"][0]["title"], "Pride & Prejudice");
        assert_eq!(result["hasMore"], true);
        assert_eq!(
            catalog.browse("bad", "", 1, "en").unwrap_err().status(),
            400
        );
        assert!(catalog.browse("standard", "x\n", 1, "en").is_err());
    }
    #[test]
    fn resolves_gutenberg_using_declared_mirror_listing() {
        let db = db();
        let record=json!({"id":12,"title":"Book","copyright":false,"media_type":"Text","languages":["en"],"authors":[],"summaries":[],"formats":{"application/epub+zip":"https://www.gutenberg.org/ebooks/12.epub.images"}}).to_string();
        let fixture = Arc::new(Fixture::new(vec![
            ("https://gutendex.com/books/12/", &record),
            (
                "https://gutenberg.pglaf.org/cache/epub/12/",
                "<a href=\"pg12-noimages.epub\">plain</a><a href=\"pg12-images.epub\">images</a>",
            ),
        ]));
        let catalog = FreeCatalog::with_transport(&db, fixture).unwrap();
        let (_, transfer) = catalog.resolve("gutenberg:12").unwrap();
        assert_eq!(
            transfer["url"],
            "https://gutenberg.pglaf.org/cache/epub/12/pg12-images.epub"
        );
        assert_eq!(transfer["maximum"], 64 * 1024 * 1024);
    }

    #[test]
    fn cover_proxy_only_allows_source_origins_and_rewrites_items() {
        assert!(cover_proxy_path(
            "https://standardebooks.org/images/covers/j-j-connington/nemesis-at-raynham-parva/642656d136e1f51fd777863d4f2e7abeb0ddebe4/cover@2x.jpg"
        )
        .is_some());
        assert!(cover_proxy_path("https://archive.org/services/img/BigBuckBunny_124").is_some());
        assert!(cover_proxy_path("https://evil.example/x.jpg").is_none());
        assert!(cover_proxy_path("http://standardebooks.org/images/covers/a/b/cover.jpg").is_none());
        assert!(cover_proxy_path("javascript:alert(1)").is_none());
        let mut data = json!({"items":[
            {"cover":"https://standardebooks.org/images/covers/j-j-connington/nemesis/642656d136e1f51fd777863d4f2e7abeb0ddebe4/cover@2x.jpg"},
            {"cover":null},
            {"cover":"https://evil.example/x.jpg"}
        ]});
        proxy_covers(&mut data);
        assert!(data["items"][0]["cover"]
            .as_str()
            .unwrap()
            .starts_with("/api/free-cover?u=https%3A%2F%2Fstandardebooks.org%2F"));
        assert!(data["items"][1]["cover"].is_null());
        assert!(data["items"][2]["cover"].is_null());
    }
}
