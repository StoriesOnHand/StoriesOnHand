//! Bounded Prowlarr RSS discovery plus a DB-backed, filterable release feed.
//! Network access is isolated behind `FeedTransport`; stored-feed tests never
//! open sockets.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

use regex::Regex;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::acquisition::normalize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReleaseFeedError {
    Invalid(String),
    Service(String),
    Internal(String),
}
impl ReleaseFeedError {
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v) | Self::Service(v) | Self::Internal(v) => v,
        }
    }
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Service(_) => 503,
            Self::Internal(_) => 500,
        }
    }
}
fn invalid(message: &str) -> ReleaseFeedError {
    ReleaseFeedError::Invalid(message.into())
}
fn service(message: &str) -> ReleaseFeedError {
    ReleaseFeedError::Service(message.into())
}
fn internal<E: std::fmt::Display>(e: E) -> ReleaseFeedError {
    ReleaseFeedError::Internal(e.to_string())
}

pub trait FeedTransport: Send + Sync {
    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Vec<u8>, ReleaseFeedError>;
}

pub struct ProwlarrTransport {
    base: String,
    api_key: String,
}
impl ProwlarrTransport {
    pub fn new(
        base: impl Into<String>,
        api_key: impl Into<String>,
    ) -> Result<Self, ReleaseFeedError> {
        let base = base.into().trim_end_matches('/').to_string();
        let api_key = api_key.into();
        let parsed =
            url::Url::parse(&base).map_err(|_| invalid("Check the Prowlarr connection."))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || api_key.is_empty()
            || api_key.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0))
        {
            return Err(invalid("Check the Prowlarr connection."));
        }
        Ok(Self { base, api_key })
    }
}
impl FeedTransport for ProwlarrTransport {
    fn get(&self, path: &str, params: &[(&str, String)]) -> Result<Vec<u8>, ReleaseFeedError> {
        let mut url = url::Url::parse(&format!("{}/{}", self.base, path.trim_start_matches('/')))
            .map_err(|_| service("Prowlarr release feeds are unavailable."))?;
        {
            let mut query = url.query_pairs_mut();
            for (k, v) in params {
                query.append_pair(k, v);
            }
        }
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(3))
            .timeout(Duration::from_secs(12))
            .build();
        let response = agent
            .get(url.as_str())
            .set("X-Api-Key", &self.api_key)
            .call()
            .map_err(|_| service("Prowlarr release feeds are unavailable."))?;
        if response.status() != 200 {
            return Err(service("Prowlarr release feeds are unavailable."));
        }
        let mut reader = response.into_reader().take(4_000_001);
        let mut body = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut body)
            .map_err(|_| service("Prowlarr release feeds are unavailable."))?;
        if body.len() > 4_000_000 {
            return Err(service("The release feed response is too large."));
        }
        Ok(body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedSource {
    pub id: i64,
    pub name: String,
    pub protocol: String,
    pub minimum_seeders: i64,
}

pub fn discover_sources(
    transport: &dyn FeedTransport,
) -> Result<Vec<FeedSource>, ReleaseFeedError> {
    let profiles: Value = serde_json::from_slice(&transport.get("/api/v1/appprofile", &[])?)
        .map_err(|_| service("Check the Prowlarr connection."))?;
    let indexers: Value = serde_json::from_slice(&transport.get("/api/v1/indexer", &[])?)
        .map_err(|_| service("Check the Prowlarr connection."))?;
    let profiles = profiles
        .as_array()
        .ok_or_else(|| service("Check the Prowlarr connection."))?;
    let rows = indexers
        .as_array()
        .ok_or_else(|| service("Check the Prowlarr connection."))?;
    let mut allowed = HashMap::new();
    for profile in profiles.iter().take(200) {
        if profile.get("enableRss").and_then(Value::as_bool) == Some(true) {
            if let Some(id) = profile.get("id").and_then(Value::as_i64) {
                let minimum = profile
                    .get("minimumSeeders")
                    .and_then(Value::as_i64)
                    .filter(|v| (0..=100_000).contains(v))
                    .unwrap_or(1);
                allowed.insert(id, minimum);
            }
        }
    }
    let mut result = Vec::new();
    for row in rows.iter().take(500) {
        let Some(profile) = row
            .get("appProfileId")
            .and_then(Value::as_i64)
            .and_then(|id| allowed.get(&id))
            .copied()
        else {
            continue;
        };
        let Some(id) = row.get("id").and_then(Value::as_i64).filter(|v| *v > 0) else {
            continue;
        };
        let protocol = row.get("protocol").and_then(Value::as_str).unwrap_or("");
        if row.get("enable").and_then(Value::as_bool) != Some(true)
            || row.get("supportsRss").and_then(Value::as_bool) != Some(true)
            || !matches!(protocol, "usenet" | "torrent")
        {
            continue;
        }
        result.push(FeedSource {
            id,
            name: row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("Prowlarr")
                .chars()
                .take(100)
                .collect(),
            protocol: protocol.into(),
            minimum_seeders: profile,
        });
        if result.len() == 100 {
            break;
        }
    }
    Ok(result)
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}
fn tag_text(node: &str, tag: &str) -> String {
    let re = Regex::new(&format!(r"(?is)<{tag}(?:\s[^>]*)?>(.*?)</{tag}\s*>")).unwrap();
    re.captures(node)
        .map(|c| xml_unescape(c[1].trim()))
        .unwrap_or_default()
}
fn attr(tag: &str, name: &str) -> String {
    let re = Regex::new(&format!(
        r#"(?i)\b{}\s*=\s*["']([^"']*)["']"#,
        regex::escape(name)
    ))
    .unwrap();
    re.captures(tag)
        .map(|c| xml_unescape(&c[1]))
        .unwrap_or_default()
}
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}
fn parse_date(value: &str) -> Option<f64> {
    let value = value
        .split_once(',')
        .map(|(_, r)| r.trim())
        .unwrap_or(value.trim());
    let parts: Vec<_> = value.split_whitespace().collect();
    if parts.len() < 5 {
        return None;
    }
    let d = parts[0].parse::<i64>().ok()?;
    let m = match &parts[1].to_lowercase()[..] {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let y = parts[2].parse::<i64>().ok()?;
    let time: Vec<_> = parts[3].split(':').collect();
    if time.len() != 3 {
        return None;
    }
    let h = time[0].parse::<i64>().ok()?;
    let min = time[1].parse::<i64>().ok()?;
    let sec = time[2].parse::<i64>().ok()?;
    let zone = parts[4];
    let offset = if zone.eq_ignore_ascii_case("gmt")
        || zone.eq_ignore_ascii_case("utc")
        || zone == "+0000"
    {
        0
    } else {
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        if zone.len() != 5 {
            return None;
        }
        sign * ((zone[1..3].parse::<i64>().ok()?) * 3600 + (zone[3..5].parse::<i64>().ok()?) * 60)
    };
    Some((days_from_civil(y, m, d) * 86400 + h * 3600 + min * 60 + sec - offset) as f64)
}

/// Parse at most 200 Prowlarr RSS items. `safe_link` is supplied by the server
/// so connector-specific URL policy is enforced without coupling core to it.
pub fn parse_rss<F>(
    data: &[u8],
    source: &FeedSource,
    now: f64,
    mut safe_link: F,
) -> Result<Vec<Value>, ReleaseFeedError>
where
    F: FnMut(&str, &str) -> bool,
{
    let xml =
        std::str::from_utf8(data).map_err(|_| service("The release feed could not be read."))?;
    let root = Regex::new(r"(?is)^\s*(?:<\?xml[^>]*>\s*)?<rss(?:\s|>)").unwrap();
    if !root.is_match(xml) {
        return Err(service("Prowlarr did not return a release feed."));
    }
    let item_re = Regex::new(r"(?is)<item(?:\s[^>]*)?>(.*?)</item\s*>").unwrap();
    let enclosure_re = Regex::new(r"(?is)<enclosure\b[^>]*>").unwrap();
    let attr_re = Regex::new(r"(?is)<(?:[\w.-]+:)?attr\b[^>]*>").unwrap();
    let mut result = Vec::new();
    for item in item_re.captures_iter(xml).take(200) {
        let node = &item[1];
        let title = tag_text(node, "title");
        let guid = tag_text(node, "guid");
        let enclosure = enclosure_re.find(node).map(|m| m.as_str()).unwrap_or("");
        let link = if enclosure.is_empty() {
            tag_text(node, "link")
        } else {
            attr(enclosure, "url")
        };
        let mut attrs = BTreeMap::new();
        for tag in attr_re.find_iter(node) {
            attrs.insert(attr(tag.as_str(), "name"), attr(tag.as_str(), "value"));
        }
        let size = attrs
            .get("size")
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| attr(enclosure, "length"))
            .parse::<i64>()
            .unwrap_or(0);
        let seeders = attrs
            .get("seeders")
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        let Some(published) = parse_date(&tag_text(node, "pubDate")) else {
            continue;
        };
        if !(published > 0.0 && published <= now + 86400.0)
            || title.is_empty()
            || title.chars().count() > 500
            || guid.is_empty()
            || guid.chars().count() > 4000
            || !(1..=500_i64 * 1024 * 1024 * 1024).contains(&size)
            || !safe_link(&link, &source.protocol)
            || (source.protocol == "torrent" && seeders < std::cmp::max(1, source.minimum_seeders))
        {
            continue;
        }
        let mut release = json!({"title":title,"guid":guid,"url":link,"size":size,"seeders":seeders,"provider":source.name,"providerId":source.id,"protocol":source.protocol,"fetched":now,"published":published});
        for field in ["language", "languages", "subtitleLanguages"] {
            if let Some(value) = attrs.get(field).filter(|v| !v.is_empty()) {
                release[field] = json!(value.chars().take(500).collect::<String>());
            }
        }
        result.push(release)
    }
    Ok(result)
}

pub fn fetch_source<F>(
    transport: &dyn FeedTransport,
    source: &FeedSource,
    now: f64,
    safe_link: F,
) -> Result<Vec<Value>, ReleaseFeedError>
where
    F: FnMut(&str, &str) -> bool,
{
    let path = format!("/{}/api", source.id);
    let data = transport.get(
        &path,
        &[
            ("t", "search".into()),
            ("extended", "1".into()),
            ("limit", "200".into()),
        ],
    )?;
    parse_rss(&data, source, now, safe_link)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FeedFilter {
    pub query: Option<String>,
    pub protocols: Vec<String>,
    pub provider_ids: Vec<i64>,
    pub minimum_seeders: Option<i64>,
    pub published_after: Option<i64>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FeedPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
}

fn matches_filter(release: &Value, filter: &FeedFilter) -> bool {
    if let Some(query) = filter
        .query
        .as_ref()
        .map(|v| normalize(v))
        .filter(|v| !v.is_empty())
    {
        let title = normalize(release.get("title").and_then(Value::as_str).unwrap_or(""));
        if !format!(" {title} ").contains(&format!(" {query} ")) {
            return false;
        }
    }
    if !filter.protocols.is_empty()
        && !release
            .get("protocol")
            .and_then(Value::as_str)
            .is_some_and(|v| filter.protocols.iter().any(|p| p == v))
    {
        return false;
    }
    if !filter.provider_ids.is_empty()
        && !release
            .get("providerId")
            .and_then(Value::as_i64)
            .is_some_and(|v| filter.provider_ids.contains(&v))
    {
        return false;
    }
    if filter.minimum_seeders.is_some_and(|minimum| {
        release.get("seeders").and_then(Value::as_i64).unwrap_or(0) < minimum
    }) {
        return false;
    }
    if filter.published_after.is_some_and(|after| {
        release
            .get("published")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            < after as f64
    }) {
        return false;
    }
    true
}
fn cursor_of(release: &Value, id: i64) -> String {
    format!(
        "{}:{id}",
        release
            .get("published")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    )
}
fn parse_cursor(cursor: Option<&str>) -> Result<Option<(f64, i64)>, ReleaseFeedError> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let Some((a, b)) = cursor.split_once(':') else {
        return Err(invalid("Choose a valid release-feed cursor."));
    };
    let published = a
        .parse()
        .map_err(|_| invalid("Choose a valid release-feed cursor."))?;
    let id = b
        .parse()
        .map_err(|_| invalid("Choose a valid release-feed cursor."))?;
    Ok(Some((published, id)))
}

/// Page sanitized releases already persisted by the acquisition engine.
pub fn page_stored(
    conn: &Connection,
    filter: &FeedFilter,
    cursor: Option<&str>,
    limit: usize,
) -> Result<FeedPage, ReleaseFeedError> {
    if !(1..=100).contains(&limit) {
        return Err(invalid("Choose one to 100 releases per page."));
    }
    let cursor = parse_cursor(cursor)?;
    let mut stmt = conn
        .prepare("SELECT id,payload FROM acquisition_release WHERE rejected=0 ORDER BY id")
        .map_err(internal)?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
        .map_err(internal)?;
    let mut releases = Vec::new();
    for row in rows {
        let (id, payload) = row.map_err(internal)?;
        let value: Value = serde_json::from_str(&payload).map_err(internal)?;
        if matches_filter(&value, filter) {
            releases.push((id, value));
        }
    }
    releases.sort_by(|a, b| {
        let ap = a.1.get("published").and_then(Value::as_f64).unwrap_or(0.0);
        let bp = b.1.get("published").and_then(Value::as_f64).unwrap_or(0.0);
        bp.total_cmp(&ap).then_with(|| b.0.cmp(&a.0))
    });
    if let Some((published, id)) = cursor {
        releases.retain(|(row_id, row)| {
            let stamp = row.get("published").and_then(Value::as_f64).unwrap_or(0.0);
            stamp < published || (stamp == published && *row_id < id)
        });
    }
    let has_more = releases.len() > limit;
    releases.truncate(limit);
    let next_cursor = if has_more {
        releases.last().map(|(id, row)| cursor_of(row, *id))
    } else {
        None
    };
    Ok(FeedPage {
        items: releases.into_iter().map(|(_, row)| row).collect(),
        next_cursor,
    })
}

/// Filter and page freshly fetched releases without persistence.
pub fn page_external(
    rows: impl IntoIterator<Item = Value>,
    filter: &FeedFilter,
    cursor: Option<&str>,
    limit: usize,
) -> Result<FeedPage, ReleaseFeedError> {
    let conn = Connection::open_in_memory().map_err(internal)?;
    conn.execute_batch("CREATE TABLE acquisition_release(id INTEGER PRIMARY KEY,payload TEXT NOT NULL,rejected INTEGER NOT NULL DEFAULT 0)").map_err(internal)?;
    for row in rows {
        conn.execute(
            "INSERT INTO acquisition_release(payload) VALUES(?)",
            [row.to_string()],
        )
        .map_err(internal)?;
    }
    page_stored(&conn, filter, cursor, limit)
}

pub struct ReleaseFeed {
    transport: Arc<dyn FeedTransport>,
}
impl ReleaseFeed {
    pub fn new(transport: Arc<dyn FeedTransport>) -> Self {
        Self { transport }
    }
    pub fn sources(&self) -> Result<Vec<FeedSource>, ReleaseFeedError> {
        discover_sources(self.transport.as_ref())
    }
    pub fn fetch<F>(
        &self,
        source: &FeedSource,
        now: f64,
        safe_link: F,
    ) -> Result<Vec<Value>, ReleaseFeedError>
    where
        F: FnMut(&str, &str) -> bool,
    {
        fetch_source(self.transport.as_ref(), source, now, safe_link)
    }
}
