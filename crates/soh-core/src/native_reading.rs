//! Pure native-reading source validation, metadata extraction and SQLite settings.
//! Network transfer remains an adapter concern; this module validates every identity
//! before an adapter may fetch it.

use std::collections::{BTreeSet, HashMap};

use regex::Regex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;

#[derive(Debug, Clone, PartialEq)]
pub enum NativeReadingError {
    Invalid(String),
    Forbidden(String),
    Unprocessable(String),
    RateLimited(String),
    Internal(String),
}
impl NativeReadingError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::Unprocessable(_) => 422,
            Self::RateLimited(_) => 429,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::Unprocessable(v)
            | Self::RateLimited(v)
            | Self::Internal(v) => v,
        }
    }
}
fn service(v: &str) -> NativeReadingError {
    NativeReadingError::Unprocessable(v.into())
}
fn internal<E: std::fmt::Display>(e: E) -> NativeReadingError {
    NativeReadingError::Internal(e.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Webtoon,
    Toonily,
    Mangadex,
}
impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::Webtoon => "webtoon",
            Self::Toonily => "toonily",
            Self::Mangadex => "mangadex",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Webtoon => "WEBTOON",
            Self::Toonily => "Toonily",
            Self::Mangadex => "MangaDex",
        }
    }
    pub fn kind(self) -> &'static str {
        match self {
            Self::Webtoon => "webtoon",
            Self::Toonily => "manhwa",
            Self::Mangadex => "manga",
        }
    }
    fn base(self) -> &'static str {
        match self {
            Self::Webtoon => "https://www.webtoons.com",
            Self::Toonily => "https://toonily.com",
            Self::Mangadex => "https://mangadex.org",
        }
    }
    fn hosts(self) -> &'static [&'static str] {
        match self {
            Self::Webtoon => &["www.webtoons.com", "m.webtoons.com"],
            Self::Toonily => &["toonily.com", "www.toonily.com"],
            Self::Mangadex => &["mangadex.org", "api.mangadex.org"],
        }
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceBinding {
    pub source: Source,
    pub url: String,
    pub key: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChapterIdentity {
    pub id: String,
    pub number: Option<f64>,
    pub url: String,
    pub source: Source,
    pub series: String,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeSettings {
    pub sources: Vec<Source>,
    pub mangadex_data_saver: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedSeries {
    pub title: String,
    pub description: String,
    pub canonical: String,
    pub cover: Option<String>,
}
pub const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS native_source_check(owner_id INTEGER PRIMARY KEY REFERENCES gather_user(id) ON DELETE CASCADE,checked REAL NOT NULL);";
const MANGADEX_ID: &str = r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}";

fn allowed_url(value: &str, hosts: &[&str]) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && url.host_str().is_some_and(|h| hosts.contains(&h))
}

pub fn series_url(value: &str) -> Result<(Source, String), NativeReadingError> {
    if value.len() > 1000 {
        return Err(service("Use a supported series or chapter address."));
    }
    let url = Url::parse(value)
        .map_err(|_| service("Use a WEBTOON English, Toonily or MangaDex series address."))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
    {
        return Err(service(
            "Use a WEBTOON English, Toonily or MangaDex series address.",
        ));
    }
    let host = url.host_str().unwrap_or("");
    let path = url.path();
    if host == "mangadex.org" {
        let re = Regex::new(&format!(r"^/title/({})(?:/[^/]{{0,200}})?/?$", MANGADEX_ID)).unwrap();
        if let Some(c) = re.captures(path) {
            return Ok((
                Source::Mangadex,
                format!("https://mangadex.org/title/{}", &c[1]),
            ));
        }
    }
    if Source::Toonily.hosts().contains(&host) {
        let re = Regex::new(
            r"^/(?:serie|webtoon)/([A-Za-z0-9_-]{1,200})(?:/(?:chapter-[A-Za-z0-9_.-]+)?)?/?$",
        )
        .unwrap();
        if let Some(c) = re.captures(path) {
            return Ok((
                Source::Toonily,
                format!("https://toonily.com/serie/{}/", &c[1]),
            ));
        }
    }
    if Source::Webtoon.hosts().contains(&host) {
        let re=Regex::new(r"^/en/([a-z0-9_-]{1,80})/([a-z0-9_-]{1,200})/(?:[A-Za-z0-9_-]{1,200}/)?(?:list|viewer)/?$").unwrap();
        let nums: Vec<_> = url
            .query_pairs()
            .filter(|(k, _)| k == "title_no")
            .map(|(_, v)| v.into_owned())
            .collect();
        if let Some(c) = re.captures(path) {
            if nums.len() == 1 && Regex::new(r"^[1-9]\d{0,9}$").unwrap().is_match(&nums[0]) {
                return Ok((
                    Source::Webtoon,
                    format!(
                        "https://www.webtoons.com/en/{}/{}/list?title_no={}",
                        &c[1], &c[2], nums[0]
                    ),
                ));
            }
        }
    }
    Err(service(
        "Use a WEBTOON English, Toonily or MangaDex series address.",
    ))
}
pub fn series_key(source: Source, url: &str) -> String {
    format!(
        "{}-{}",
        source.id(),
        &format!("{:x}", Sha256::digest(url.as_bytes()))[..24]
    )
}
fn short_hash(value: &str) -> String {
    format!("{:x}", Sha256::digest(value.as_bytes()))[..24].into()
}

pub fn chapter_identity(
    source: Source,
    series: &str,
    link: &str,
) -> Result<ChapterIdentity, NativeReadingError> {
    if !allowed_url(link, source.hosts()) {
        return Err(service("Invalid chapter origin."));
    }
    if source == Source::Mangadex {
        let re = Regex::new(&format!(r"^https://mangadex\.org/chapter/{}$", MANGADEX_ID)).unwrap();
        if !re.is_match(link) {
            return Err(service("Invalid chapter identity."));
        }
        return Ok(ChapterIdentity {
            id: short_hash(link),
            number: None,
            url: link.into(),
            source,
            series: series.into(),
        });
    }
    let parsed = Url::parse(link).map_err(|_| service("Invalid chapter identity."))?;
    if source == Source::Webtoon {
        let (parent, canonical) = series_url(link)?;
        if parent != source
            || canonical != series
            || !parsed.path().trim_end_matches('/').ends_with("/viewer")
        {
            return Err(service("Invalid chapter parent."));
        }
        let nums: Vec<_> = parsed
            .query_pairs()
            .filter(|(k, _)| k == "episode_no")
            .map(|(_, v)| v.into_owned())
            .collect();
        if nums.len() != 1 || !Regex::new(r"^\d{1,6}$").unwrap().is_match(&nums[0]) {
            return Err(service("Invalid episode identity."));
        }
        let number = nums[0].parse::<u32>().map_err(internal)?;
        let title = Url::parse(series)
            .unwrap()
            .query_pairs()
            .find(|(k, _)| k == "title_no")
            .unwrap()
            .1
            .into_owned();
        let url = format!(
            "{}{}?title_no={}&episode_no={}",
            source.base(),
            parsed.path(),
            title,
            number
        );
        return Ok(ChapterIdentity {
            id: short_hash(&url),
            number: Some(number as f64),
            url,
            source,
            series: series.into(),
        });
    }
    let mut path = parsed.path().replace("/webtoon/", "/serie/");
    if !path.ends_with('/') {
        path.push('/');
    }
    let prefix = Url::parse(series).map_err(internal)?.path().to_string();
    let re = Regex::new(&format!(
        r"^{}chapter-(\d{{1,6}}(?:\.\d{{1,3}})?)/$",
        regex::escape(&prefix)
    ))
    .unwrap();
    let c = re
        .captures(&path)
        .ok_or_else(|| service("Invalid chapter parent."))?;
    let number = c[1].parse::<f64>().map_err(internal)?;
    let url = format!("{}{}", source.base(), path);
    Ok(ChapterIdentity {
        id: short_hash(&url),
        number: Some(number),
        url,
        source,
        series: series.into(),
    })
}

fn entities(v: &str) -> String {
    v.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
}
fn plain(v: &str) -> String {
    let stripped = Regex::new(r"(?is)<[^>]+>").unwrap().replace_all(v, " ");
    entities(&stripped)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn attributes(tag: &str) -> HashMap<String, String> {
    Regex::new(r#"([:\w-]+)\s*=\s*["']([^"']*)["']"#)
        .unwrap()
        .captures_iter(tag)
        .map(|c| (c[1].to_ascii_lowercase(), entities(&c[2])))
        .collect()
}
fn meta(html: &str, key: &str) -> String {
    let re = Regex::new(r"(?is)<meta\b[^>]*>").unwrap();
    for m in re.find_iter(html) {
        let a = attributes(m.as_str());
        if a.get("property")
            .or(a.get("name"))
            .is_some_and(|v| v.eq_ignore_ascii_case(key))
        {
            return a.get("content").cloned().unwrap_or_default();
        }
    }
    String::new()
}
fn title_tag(html: &str) -> String {
    Regex::new(r"(?is)<title\b[^>]*>(.*?)</title>")
        .unwrap()
        .captures(html)
        .map(|c| plain(&c[1]))
        .unwrap_or_default()
}
fn canonical_link(html: &str) -> String {
    let re = Regex::new(r"(?is)<link\b[^>]*>").unwrap();
    for m in re.find_iter(html) {
        let a = attributes(m.as_str());
        if a.get("rel").is_some_and(|v| {
            v.split_whitespace()
                .any(|x| x.eq_ignore_ascii_case("canonical"))
        }) {
            return a.get("href").cloned().unwrap_or_default();
        }
    }
    String::new()
}

pub fn extract_series(source: Source, html: &str) -> Result<ExtractedSeries, NativeReadingError> {
    if html.len() > 4 * 1024 * 1024 {
        return Err(service("This source page exceeds the parsing limit."));
    }
    let lower = html.to_ascii_lowercase();
    let title = title_tag(html);
    let challenges = [
        "challenge-form",
        "cf-challenge-running",
        "cf-chl-widget",
        "login_required",
        "age_gate",
        "age-gate",
        "agegate",
        "episode_paywall",
        "viewer_locked",
        "fast_pass",
        "daily_pass",
    ];
    if matches!(
        title.to_ascii_lowercase().as_str(),
        "just a moment..."
            | "just a moment…"
            | "access denied"
            | "attention required! | cloudflare"
            | "verify you are human"
            | "login required"
    ) || challenges.iter().any(|v| lower.contains(v))
    {
        return Err(service(
            "This source requires a sign-in, age verification, payment or browser challenge. The native adapter cannot bypass it.",
        ));
    }
    let title = plain(meta(html, "og:title").split(" | ").next().unwrap_or(""));
    if title.is_empty() {
        return Err(service(
            "The source did not return a verified series title.",
        ));
    }
    let canonical = {
        let m = meta(html, "og:url");
        if m.is_empty() {
            canonical_link(html)
        } else {
            m
        }
    };
    let (found, canonical) = series_url(&canonical)?;
    if found != source {
        return Err(service(
            "The source did not verify the requested series identity.",
        ));
    }
    let cover = {
        let v = meta(html, "og:image");
        if v.is_empty() {
            None
        } else {
            let hosts = match source {
                Source::Webtoon => &[
                    "webtoon-phinf.pstatic.net",
                    "webtoon-phinf.pstatic.net.nheos.com",
                    "www.webtoons.com",
                ][..],
                Source::Toonily => &[
                    "toonily.com",
                    "www.toonily.com",
                    "static.tnlycdn.com",
                    "data.tnlycdn.com",
                ][..],
                Source::Mangadex => &["uploads.mangadex.org"][..],
            };
            allowed_url(&v, hosts).then_some(v)
        }
    };
    let description = {
        let v = meta(html, "og:description");
        if v.is_empty() {
            plain(&meta(html, "description"))
        } else {
            plain(&v)
        }
    };
    Ok(ExtractedSeries {
        title: title.chars().take(300).collect(),
        description: description.chars().take(4000).collect(),
        canonical,
        cover,
    })
}

pub fn mangadex_ratings(allow_mature: bool) -> Vec<&'static str> {
    if allow_mature {
        vec!["safe", "suggestive", "erotica"]
    } else {
        vec!["safe", "suggestive"]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeChapter {
    pub identity: ChapterIdentity,
    pub name: String,
}

/// Extract and verify public chapter anchors from an already-fetched source page.
pub fn extract_chapter_list(
    source: Source,
    series: &str,
    html: &str,
) -> Result<Vec<NativeChapter>, NativeReadingError> {
    if html.len() > 4 * 1024 * 1024 {
        return Err(service("This source page exceeds the parsing limit."));
    }
    let anchor = Regex::new(r#"(?is)<a\b([^>]*)>(.*?)</a>"#).unwrap();
    let mut rows: Vec<NativeChapter> = Vec::new();
    for capture in anchor.captures_iter(html) {
        let attributes = attributes(&capture[1]);
        let Some(href) = attributes.get("href") else {
            continue;
        };
        let Ok(identity) = chapter_identity(source, series, href) else {
            continue;
        };
        if let Some(number) = identity.number {
            if let Some(previous) = rows.iter().find(|row| row.identity.number == Some(number)) {
                if previous.identity.id != identity.id {
                    return Err(service(
                        "The source lists conflicting chapter identities at one number. No ambiguous chapter was selected.",
                    ));
                }
                continue;
            }
        }
        let name = plain(&capture[2]);
        let fallback = identity
            .number
            .map(|v| format!("Chapter {v}"))
            .unwrap_or_else(|| "Chapter".to_string());
        rows.push(NativeChapter {
            identity,
            name: if name.is_empty() {
                fallback
            } else {
                name.chars().take(250).collect()
            },
        });
        if rows.len() > 3000 {
            return Err(service("This source page exceeds the parsing limit."));
        }
    }
    rows.sort_by(|a, b| {
        a.identity
            .number
            .partial_cmp(&b.identity.number)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    if rows.is_empty() {
        return Err(service(
            "No public chapter list was verified. The source may require a reader login or an unsupported page layout.",
        ));
    }
    Ok(rows)
}

/// Extract source-host-scoped image URLs without downloading any bytes.
pub fn extract_image_urls(source: Source, html: &str) -> Result<Vec<String>, NativeReadingError> {
    if html.len() > 4 * 1024 * 1024 {
        return Err(service("This source page exceeds the parsing limit."));
    }
    let hosts: &[&str] = match source {
        Source::Webtoon => &[
            "webtoon-phinf.pstatic.net",
            "webtoon-phinf.pstatic.net.nheos.com",
            "www.webtoons.com",
        ],
        Source::Toonily => &[
            "toonily.com",
            "www.toonily.com",
            "static.tnlycdn.com",
            "data.tnlycdn.com",
        ],
        Source::Mangadex => &["uploads.mangadex.org"],
    };
    let image = Regex::new(r"(?is)<img\b[^>]*>").unwrap();
    let mut urls = Vec::new();
    for tag in image.find_iter(html) {
        let attributes = attributes(tag.as_str());
        let value = ["data-url", "data-src", "data-lazy-src", "src"]
            .iter()
            .find_map(|name| attributes.get(*name))
            .map(|v| v.trim())
            .unwrap_or("");
        if allowed_url(value, hosts) && !urls.iter().any(|known| known == value) {
            urls.push(value.to_string());
            if urls.len() > 300 {
                return Err(service(
                    "A complete public chapter image list could not be verified.",
                ));
            }
        }
    }
    if urls.is_empty() {
        return Err(service(
            "A complete public chapter image list could not be verified.",
        ));
    }
    Ok(urls)
}
pub fn load_settings(db: &Connection) -> Result<NativeSettings, NativeReadingError> {
    let sources: Option<String> = db
        .query_row(
            "SELECT value FROM engine_setting WHERE key='native-reading-sources'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let saver: Option<String> = db
        .query_row(
            "SELECT value FROM engine_setting WHERE key='mangadex-data-saver'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    let mut selected = Vec::new();
    if let Some(raw) = sources {
        if let Ok(values) = serde_json::from_str::<Vec<String>>(&raw) {
            for v in values {
                let s = match v.as_str() {
                    "webtoon" => Some(Source::Webtoon),
                    "toonily" => Some(Source::Toonily),
                    "mangadex" => Some(Source::Mangadex),
                    _ => None,
                };
                if let Some(s) = s {
                    if !selected.contains(&s) {
                        selected.push(s)
                    }
                }
            }
        }
    }
    Ok(NativeSettings {
        sources: selected,
        mangadex_data_saver: saver.as_deref() == Some("true"),
    })
}
pub fn save_settings(db: &Connection, settings: &NativeSettings) -> Result<(), NativeReadingError> {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    for s in &settings.sources {
        names.insert(s.id());
    }
    let encoded =
        serde_json::to_string(&names.into_iter().collect::<Vec<_>>()).map_err(internal)?;
    db.execute("INSERT INTO engine_setting(key,value) VALUES('native-reading-sources',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[encoded]).map_err(internal)?;
    db.execute("INSERT INTO engine_setting(key,value) VALUES('mangadex-data-saver',?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[if settings.mangadex_data_saver{"true"}else{"false"}]).map_err(internal)?;
    Ok(())
}
pub fn check_source_rate(db: &Connection, owner: i64, now: f64) -> Result<(), NativeReadingError> {
    db.execute_batch(SCHEMA).map_err(internal)?;
    let previous: Option<f64> = db
        .query_row(
            "SELECT checked FROM native_source_check WHERE owner_id=?",
            [owner],
            |r| r.get(0),
        )
        .optional()
        .map_err(internal)?;
    if previous.is_some_and(|v| now - v < 15.0) {
        return Err(NativeReadingError::RateLimited(
            "Wait a few seconds before checking another source link.".into(),
        ));
    }
    db.execute("INSERT INTO native_source_check(owner_id,checked) VALUES(?,?) ON CONFLICT(owner_id) DO UPDATE SET checked=excluded.checked",params![owner,now]).map_err(internal)?;
    Ok(())
}

pub fn mangadex_item(row: &Value) -> Result<Option<Value>, NativeReadingError> {
    let Some(obj) = row.as_object() else {
        return Ok(None);
    };
    let id = obj.get("id").and_then(Value::as_str).unwrap_or("");
    if !Regex::new(&format!(r"^{}$", MANGADEX_ID))
        .unwrap()
        .is_match(id)
    {
        return Ok(None);
    }
    let a = obj
        .get("attributes")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let titles = a.get("title").and_then(Value::as_object);
    let title = titles
        .and_then(|v| v.get("en"))
        .and_then(Value::as_str)
        .or_else(|| titles.and_then(|v| v.values().find_map(Value::as_str)))
        .unwrap_or("");
    let title = plain(title);
    if title.is_empty() {
        return Ok(None);
    }
    let kind = if a.get("originalLanguage").and_then(Value::as_str) == Some("ko") {
        "manhwa"
    } else {
        "manga"
    };
    let url = format!("https://mangadex.org/title/{id}");
    let key = series_key(Source::Mangadex, &url);
    let description = plain(
        a.get("description")
            .and_then(Value::as_object)
            .and_then(|v| v.get("en"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let classification = a.get("contentRating").and_then(Value::as_str).unwrap_or("");
    let mut authors = Vec::new();
    if let Some(rels) = obj.get("relationships").and_then(Value::as_array) {
        for rel in rels {
            if matches!(
                rel.get("type").and_then(Value::as_str),
                Some("author" | "artist")
            ) {
                if let Some(name) = rel.pointer("/attributes/name").and_then(Value::as_str) {
                    if !authors.iter().any(|v| v == name) && authors.len() < 4 {
                        authors.push(name.to_string())
                    }
                }
            }
        }
    }
    Ok(Some(
        json!({"provider":"native-reading","providerId":key,"kind":kind,"title":title.chars().take(300).collect::<String>(),"ref":format!("native-reading:{kind}:{key}"),"description":description.chars().take(4000).collect::<String>(),"authors":authors,"year":a.get("year").cloned().unwrap_or(Value::String(String::new())),"rating":0,"language":"en","categories":[kind],"nativeSource":{"source":"mangadex","url":url,"key":key},"sourceBindings":[],"requiresMature":classification=="erotica","readingFormat":"Pages","catalogComplete":false,"publicationStatus":a.get("status").and_then(Value::as_str).unwrap_or("unknown").to_ascii_uppercase()}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn canonical_addresses_and_keys_match() {
        let (s, u) =
            series_url("https://mangadex.org/title/00000000-0000-4000-8000-000000000001/name")
                .unwrap();
        assert_eq!(s, Source::Mangadex);
        assert_eq!(
            u,
            "https://mangadex.org/title/00000000-0000-4000-8000-000000000001"
        );
        assert_eq!(series_key(s, &u).len(), 33);
        assert!(
            series_url("http://mangadex.org/title/00000000-0000-4000-8000-000000000001").is_err()
        );
    }
    #[test]
    fn html_extraction_rejects_challenges() {
        let html = r#"<html><head><title>Story</title><meta property="og:title" content="Story | WEBTOON"><meta property="og:url" content="https://www.webtoons.com/en/fantasy/story/list?title_no=12"><meta property="og:description" content="A &amp; B"></head></html>"#;
        let x = extract_series(Source::Webtoon, html).unwrap();
        assert_eq!(x.title, "Story");
        assert_eq!(x.description, "A & B");
        assert_eq!(
            extract_series(Source::Webtoon, "<title>Just a moment...</title>")
                .unwrap_err()
                .status(),
            422
        );
    }
    #[test]
    fn chapter_ids_are_canonical() {
        let series = "https://www.webtoons.com/en/fantasy/story/list?title_no=12";
        let c = chapter_identity(
            Source::Webtoon,
            series,
            "https://www.webtoons.com/en/fantasy/story/viewer?title_no=12&episode_no=7",
        )
        .unwrap();
        assert_eq!(c.number, Some(7.0));
        assert_eq!(c.id.len(), 24);
        assert!(
            chapter_identity(
                Source::Webtoon,
                series,
                "https://evil.test/viewer?episode_no=7"
            )
            .is_err()
        );
    }
    #[test]
    fn settings_and_rate_limit_use_python_tables() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY);INSERT INTO gather_user VALUES(4);CREATE TABLE engine_setting(key TEXT PRIMARY KEY,value TEXT NOT NULL);").unwrap();
        let s = NativeSettings {
            sources: vec![Source::Mangadex, Source::Webtoon],
            mangadex_data_saver: true,
        };
        save_settings(&db, &s).unwrap();
        assert_eq!(load_settings(&db).unwrap(), s);
        check_source_rate(&db, 4, 100.0).unwrap();
        assert_eq!(check_source_rate(&db, 4, 110.0).unwrap_err().status(), 429);
        check_source_rate(&db, 4, 116.0).unwrap();
    }
    #[test]
    fn mangadex_metadata_is_bounded() {
        let row = json!({"id":"00000000-0000-4000-8000-000000000001","attributes":{"title":{"en":"Fixture"},"description":{"en":"Summary"},"originalLanguage":"ko","contentRating":"safe","status":"ongoing","year":2024},"relationships":[]});
        let item = mangadex_item(&row).unwrap().unwrap();
        assert_eq!(item["kind"], "manhwa");
        assert_eq!(mangadex_ratings(false), vec!["safe", "suggestive"]);
    }
    #[test]
    fn chapter_and_image_extraction_is_host_scoped() {
        let series = "https://toonily.com/serie/story/";
        let html = r#"<div class="wp-manga-chapter"><a href="https://toonily.com/serie/story/chapter-2/">Second</a><a href="https://evil.test/serie/story/chapter-3/">Bad</a></div>"#;
        let rows = extract_chapter_list(Source::Toonily, series, html).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].identity.number, Some(2.0));
        let viewer = r#"<div class="reading-content"><img class="wp-manga-chapter-img" data-src="https://static.tnlycdn.com/page-1.jpg"><img src="https://evil.test/page.jpg"></div>"#;
        assert_eq!(
            extract_image_urls(Source::Toonily, viewer).unwrap(),
            vec!["https://static.tnlycdn.com/page-1.jpg"]
        );
    }
}
