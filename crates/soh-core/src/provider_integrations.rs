//! Bounded provider adapters and route-shaped core handlers.
//! Network and filesystem access are injected so unit tests remain offline.

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use crate::auth::User;
use crate::collections::{CollectionTransport, CollectionTransportError};
use crate::reading_access::{ReadingAccess, ReadingAccessError};
use crate::reading_identity::isbn;

pub const SEARCH_FIELD_OPTIONS_QUERY: &str = r#"query FindBookCandidates($query: String!, $queryType: String!, $page: Int!, $limit: Int!, $fields: String, $weights: String) { search(query_type: $queryType, query: $query, fields: $fields, weights: $weights, page: $page, per_page: $limit) { results error } }"#;
pub const SERIES_BOOKS_BY_ID_QUERY: &str = r#"query GetSeriesBooks($seriesId: Int!, $offset: Int!, $limit: Int!) { series(where: {id: {_eq: $seriesId}}) { id primary_books_count book_series(offset: $offset, limit: $limit, order_by: [{position: asc_nulls_last}, {book_id: asc}], where: {book: {state: {_in: [\"normalized\", \"normalizing\"]}, canonical_id: {_is_null: true}}}) { compilation position book { ...MatchedWork } } } } fragment MatchedWork on books { id title alternative_titles canonical_id compilation users_count release_date rating description cached_image cached_tags contributions(where: {contribution: {_eq: \"Author\"}}) { author { name } } editions(limit: 24, order_by: [{users_count: desc}, {id: asc}]) { isbn_13 isbn_10 title original_book_id compilation language { code2 code3 } } }"#;
pub const AUTHOR_BOOKS_BY_ID_QUERY: &str = r#"query AuthorWorks($authorId: Int!, $offset: Int!, $limit: Int!) { authors(where: {id: {_eq: $authorId}}) { id contributions_aggregate(where: {contributable_type: {_eq: \"Book\"}, _or: [{contribution: {_eq: \"Author\"}}, {contribution: {_is_null: true}}], book: {state: {_in: [\"normalized\", \"normalizing\"]}, canonical_id: {_is_null: true}}}) { aggregate { count } } contributions(limit: $limit, offset: $offset, where: {contributable_type: {_eq: \"Book\"}, _or: [{contribution: {_eq: \"Author\"}}, {contribution: {_is_null: true}}], book: {state: {_in: [\"normalized\", \"normalizing\"]}, canonical_id: {_is_null: true}}}, order_by: [{book: {id: asc}}, {id: asc}]) { contribution book { ...MatchedWork } } } } fragment MatchedWork on books { id title alternative_titles canonical_id compilation users_count release_date rating description cached_image cached_tags contributions(where: {contribution: {_eq: \"Author\"}}) { author { name } } editions(limit: 24, order_by: [{users_count: desc}, {id: asc}]) { isbn_13 isbn_10 title original_book_id compilation language { code2 code3 } } }"#;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TypedError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Unprocessable(String),
    #[error("{0}")]
    RateLimited(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Internal(String),
}
impl TypedError {
    pub fn status(&self) -> u16 {
        match self {
            Self::Invalid(_) => 400,
            Self::Forbidden(_) => 403,
            Self::NotFound(_) => 404,
            Self::Conflict(_) => 409,
            Self::Unprocessable(_) => 422,
            Self::RateLimited(_) => 429,
            Self::Unavailable(_) => 503,
            Self::Internal(_) => 500,
        }
    }
    pub fn message(&self) -> &str {
        match self {
            Self::Invalid(v)
            | Self::Forbidden(v)
            | Self::NotFound(v)
            | Self::Conflict(v)
            | Self::Unprocessable(v)
            | Self::RateLimited(v)
            | Self::Unavailable(v)
            | Self::Internal(v) => v,
        }
    }
}
impl From<ReadingAccessError> for TypedError {
    fn from(value: ReadingAccessError) -> Self {
        match value {
            ReadingAccessError::Invalid(v) => Self::Invalid(v),
            ReadingAccessError::Forbidden(v) => Self::Forbidden(v),
            ReadingAccessError::Internal(v) => Self::Internal(v),
        }
    }
}
fn invalid(message: &str) -> TypedError {
    TypedError::Invalid(message.into())
}
fn unavailable(message: &str) -> TypedError {
    TypedError::Unavailable(message.into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmdbAuthentication {
    pub headers: Vec<(String, String)>,
    pub params: Vec<(String, String)>,
}
pub fn tmdb_authentication(value: &str) -> Result<TmdbAuthentication, TypedError> {
    let value = value.trim();
    if value.is_empty() || value.bytes().any(|b| matches!(b, b'\r' | b'\n' | b'\0')) {
        return Err(invalid("Enter a TMDB API key or API Read Access Token."));
    }
    let bearer = value
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("bearer "));
    let token = if bearer {
        value.get(7..).unwrap_or("").trim()
    } else {
        value
    };
    if token.is_empty() {
        return Err(invalid("Enter a TMDB API key or API Read Access Token."));
    }
    if bearer || token.matches('.').count() == 2 {
        Ok(TmdbAuthentication {
            headers: vec![("Authorization".into(), format!("Bearer {token}"))],
            params: vec![],
        })
    } else {
        Ok(TmdbAuthentication {
            headers: vec![],
            params: vec![("api_key".into(), token.into())],
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub params: Value,
    pub body: Option<Value>,
}

pub fn release_key(value: &str) -> String {
    static EXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\.(?:mkv|mp4|avi|srt)$").unwrap());
    EXT.replace(value, "")
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}
fn valid_language(language: &str) -> bool {
    Regex::new(r"^[a-z]{2,3}(?:-[a-z]{2,3})?$")
        .unwrap()
        .is_match(language)
}
fn positive_i64(value: Option<&Value>) -> Option<i64> {
    value.and_then(Value::as_i64).filter(|v| *v > 0)
}

pub fn opensubtitles_request(
    identity: &Value,
    language: &str,
    hearing: &str,
    forced: bool,
) -> Result<ProviderRequest, TypedError> {
    if !valid_language(language) {
        return Err(invalid("Choose a supported subtitle language."));
    }
    let episode = positive_i64(identity.get("episode"));
    let mut p = Map::new();
    p.insert("languages".into(), json!(language));
    p.insert(
        "type".into(),
        json!(if episode.is_some() {
            "episode"
        } else {
            "movie"
        }),
    );
    p.insert(
        "foreign_parts_only".into(),
        json!(if forced { "only" } else { "exclude" }),
    );
    if hearing == "exclude" {
        p.insert("hearing_impaired".into(), json!("exclude"));
    }
    let imdb = identity
        .get("imdbId")
        .and_then(Value::as_str)
        .filter(|v| Regex::new(r"^tt\d{5,12}$").unwrap().is_match(v));
    if let Some(v) = imdb {
        p.insert(
            if episode.is_some() {
                "parent_imdb_id"
            } else {
                "imdb_id"
            }
            .into(),
            json!(v[2..].parse::<i64>().unwrap()),
        );
    } else if let Some(v) = positive_i64(identity.get("tmdbId")) {
        p.insert(
            if episode.is_some() {
                "parent_tmdb_id"
            } else {
                "tmdb_id"
            }
            .into(),
            json!(v),
        );
    } else {
        return Err(invalid("A verified IMDb or TMDB identity is required."));
    }
    if let Some(ep) = episode {
        let season = positive_i64(identity.get("season"))
            .ok_or_else(|| invalid("A verified season and episode are required."))?;
        p.insert("season_number".into(), json!(season));
        p.insert("episode_number".into(), json!(ep));
    }
    if let Some(hash) = identity.get("hash").and_then(Value::as_str) {
        p.insert("moviehash".into(), json!(hash));
    }
    Ok(ProviderRequest {
        method: "GET",
        url: "https://api.opensubtitles.com/api/v1/subtitles".into(),
        headers: vec![],
        params: Value::Object(p),
        body: None,
    })
}

pub fn parse_opensubtitles(
    identity: &Value,
    language: &str,
    hearing: &str,
    forced: bool,
    data: &Value,
) -> Result<Vec<Value>, TypedError> {
    let req = opensubtitles_request(identity, language, hearing, forced)?;
    let p = req.params.as_object().unwrap();
    let rows = data
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| unavailable("The subtitle provider returned an invalid result list."))?;
    let mut out = Vec::new();
    for row in rows.iter().take(200) {
        let Some(a) = row.get("attributes").and_then(Value::as_object) else {
            continue;
        };
        let feature = a.get("feature_details").and_then(Value::as_object);
        if a.get("language").and_then(Value::as_str) != Some(language)
            || a.get("foreign_parts_only")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                != forced
            || (hearing == "exclude"
                && a.get("hearing_impaired").and_then(Value::as_bool) == Some(true))
        {
            continue;
        }
        let matches = if let Some(ep) = positive_i64(identity.get("episode")) {
            feature.is_some_and(|f| {
                positive_i64(f.get("season_number")) == positive_i64(identity.get("season"))
                    && positive_i64(f.get("episode_number")) == Some(ep)
                    && ((p.get("parent_tmdb_id").is_some()
                        && f.get("parent_tmdb_id") == p.get("parent_tmdb_id"))
                        || (p.get("parent_imdb_id").is_some()
                            && f.get("parent_imdb_id") == p.get("parent_imdb_id")))
            })
        } else {
            feature.is_some_and(|f| {
                (p.get("tmdb_id").is_some() && f.get("tmdb_id") == p.get("tmdb_id"))
                    || (p.get("imdb_id").is_some() && f.get("imdb_id") == p.get("imdb_id"))
            })
        };
        if !matches {
            continue;
        }
        let Some(files) = a
            .get("files")
            .and_then(Value::as_array)
            .filter(|v| v.len() == 1)
        else {
            continue;
        };
        let Some(fid) = positive_i64(files[0].get("file_id")) else {
            continue;
        };
        let release = a
            .get("release")
            .and_then(Value::as_str)
            .or_else(|| files[0].get("file_name").and_then(Value::as_str))
            .unwrap_or("")
            .chars()
            .take(500)
            .collect::<String>();
        let hashed = identity.get("hash").is_some()
            && a.get("moviehash_match").and_then(Value::as_bool) == Some(true);
        let exact = identity
            .get("release")
            .and_then(Value::as_str)
            .is_some_and(|v| release_key(v) == release_key(&release));
        out.push(json!({"provider":"opensubtitles","fileId":fid,"release":release,"language":language,"hearingImpaired":a.get("hearing_impaired").and_then(Value::as_bool).unwrap_or(false),"forced":forced,"exact":exact||hashed,"hashMatch":hashed,"downloads":a.get("download_count").and_then(Value::as_i64).unwrap_or(0).clamp(0,1_000_000_000)}));
    }
    Ok(out)
}

pub fn subdl_request(
    identity: &Value,
    language: &str,
    hearing: &str,
    forced: bool,
) -> Result<ProviderRequest, TypedError> {
    if forced {
        return Err(invalid("SubDL does not identify forced-only subtitles."));
    }
    if !valid_language(language) {
        return Err(invalid("Choose a supported subtitle language."));
    }
    let episode = positive_i64(identity.get("episode"));
    let mut p = Map::new();
    p.insert(
        "type".into(),
        json!(if episode.is_some() { "tv" } else { "movie" }),
    );
    p.insert("languages".into(), json!(language));
    p.insert("unpack".into(), json!(1));
    p.insert("subs_per_page".into(), json!(30));
    if let Some(v) = identity
        .get("imdbId")
        .and_then(Value::as_str)
        .filter(|v| Regex::new(r"^tt\d{5,12}$").unwrap().is_match(v))
    {
        p.insert("imdb_id".into(), json!(v));
    } else if let Some(v) = positive_i64(identity.get("tmdbId")) {
        p.insert("tmdb_id".into(), json!(v));
    } else {
        return Err(invalid("A verified IMDb or TMDB identity is required."));
    }
    if let Some(ep) = episode {
        p.insert(
            "season".into(),
            identity.get("season").cloned().unwrap_or(Value::Null),
        );
        p.insert("episode".into(), json!(ep));
    }
    if hearing == "exclude" {
        p.insert("hi".into(), json!(0));
    }
    Ok(ProviderRequest {
        method: "GET",
        url: "https://api.subdl.com/api/v2/subtitles/search".into(),
        headers: vec![],
        params: Value::Object(p),
        body: None,
    })
}

pub fn parse_subdl(
    identity: &Value,
    language: &str,
    hearing: &str,
    data: &Value,
) -> Result<Vec<Value>, TypedError> {
    if data.get("status").and_then(Value::as_bool) != Some(true) {
        return Err(unavailable(
            "SubDL could not complete the search. Check its connection and allowance.",
        ));
    }
    let titles = data
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| unavailable("SubDL returned an invalid result list."))?;
    let rows = data
        .get("subtitles")
        .and_then(Value::as_array)
        .ok_or_else(|| unavailable("SubDL returned an invalid result list."))?;
    let req = subdl_request(identity, language, hearing, false)?;
    let p = req.params.as_object().unwrap();
    let Some(first) = titles.first().and_then(Value::as_object) else {
        return Ok(vec![]);
    };
    if first.get("type") != p.get("type")
        || (p.get("imdb_id").is_some() && first.get("imdb_id") != p.get("imdb_id"))
        || (p.get("tmdb_id").is_some()
            && first.get("tmdb_id").map(Value::to_string) != p.get("tmdb_id").map(Value::to_string))
    {
        return Ok(vec![]);
    }
    let path = Regex::new(r"^/subtitle/([A-Za-z0-9_-]{1,100})/([A-Za-z0-9_-]{1,100})$").unwrap();
    let parent_re = Regex::new(r"^/subtitle/([A-Za-z0-9_-]{1,100})\.zip$").unwrap();
    let mut seen = HashSet::new();
    let mut out = vec![];
    for row in rows.iter().take(100) {
        let Some(o) = row.as_object() else { continue };
        let parent = o
            .get("n_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| {
                o.get("url")
                    .and_then(Value::as_str)
                    .and_then(|v| parent_re.captures(v).map(|c| c[1].to_string()))
            });
        let Some(parent) = parent else { continue };
        let Some(files) = o.get("unpack_files").and_then(Value::as_array) else {
            continue;
        };
        for f in files.iter().take(300) {
            let Some(uri) = f.get("url").and_then(Value::as_str) else {
                continue;
            };
            let Some(c) = path.captures(uri) else {
                continue;
            };
            if c[1] != parent
                || f.get("file_n_id").and_then(Value::as_str) != Some(&c[2])
                || !seen.insert(uri.to_string())
                || f.get("format")
                    .and_then(Value::as_str)
                    .is_none_or(|v| !v.eq_ignore_ascii_case("srt"))
                || f.get("language")
                    .and_then(Value::as_str)
                    .is_none_or(|v| !v.eq_ignore_ascii_case(language))
            {
                continue;
            }
            let size = positive_i64(f.get("size"));
            if size.is_none_or(|v| v > 4_000_000) {
                continue;
            }
            if positive_i64(identity.get("episode")).is_some()
                && (f.get("season") != identity.get("season")
                    || f.get("episode") != identity.get("episode"))
            {
                continue;
            }
            let Some(hi) = f.get("hi").and_then(Value::as_bool) else {
                continue;
            };
            if hearing == "exclude" && hi {
                continue;
            }
            let release = f
                .get("release_name")
                .and_then(Value::as_str)
                .or_else(|| f.get("name").and_then(Value::as_str))
                .unwrap_or("")
                .chars()
                .take(500)
                .collect::<String>();
            let exact = identity
                .get("release")
                .and_then(Value::as_str)
                .is_some_and(|v| release_key(v) == release_key(&release));
            out.push(json!({"provider":"subdl","fileId":&c[2],"uri":uri,"release":release,"language":language,"hearingImpaired":hi,"forced":false,"exact":exact,"hashMatch":false,"downloads":0}));
            if out.len() == 100 {
                return Ok(out);
            }
        }
    }
    Ok(out)
}

/// Builds a validated direct SubDL file URL from a candidate `uri`.
/// The base defaults to SubDL's download host; callers may override it in tests.
pub fn subdl_download_url(base: &str, uri: &str) -> Result<String, TypedError> {
    let path = Regex::new(r"^/subtitle/[A-Za-z0-9_-]{1,100}/[A-Za-z0-9_-]{1,100}$").unwrap();
    if !path.is_match(uri) {
        return Err(invalid("The subtitle download address is invalid."));
    }
    let base = base.trim().trim_end_matches('/');
    if !(base.starts_with("https://") || base.starts_with("http://")) || base.len() > 200 {
        return Err(invalid("Configure a valid SubDL download address."));
    }
    Ok(format!("{base}{uri}"))
}

pub fn parse_gestdown(
    identity: &Value,
    language: &str,
    hearing: &str,
    show_id: &str,
    data: &Value,
) -> Result<Vec<Value>, TypedError> {
    if !Regex::new(r"^[A-Za-z0-9-]{1,80}$")
        .unwrap()
        .is_match(show_id)
    {
        return Err(invalid("The show identity is invalid."));
    }
    let id=Regex::new(r"^(?:[A-Za-z0-9-]{1,100}|sp_[A-Za-z0-9-]{1,80}_ep_\d{1,5}|sp_[A-Za-z0-9]{1,80}_entry_[A-Za-z0-9]{1,80})$").unwrap();
    let mut out = vec![];
    for row in data
        .get("matchingSubtitles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(200)
    {
        let Some(rid) = row.get("subtitleId").and_then(Value::as_str) else {
            continue;
        };
        let uri = row.get("downloadUri").and_then(Value::as_str).unwrap_or("");
        if row.get("completed").and_then(Value::as_bool) != Some(true)
            || !id.is_match(rid)
            || uri != format!("/subtitles/download/{rid}")
            || (hearing == "exclude"
                && row.get("hearingImpaired").and_then(Value::as_bool) == Some(true))
        {
            continue;
        }
        let release = row
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(500)
            .collect::<String>();
        let exact = identity
            .get("release")
            .and_then(Value::as_str)
            .is_some_and(|v| release.split(',').any(|x| release_key(x) == release_key(v)));
        out.push(json!({"provider":"gestdown","fileId":rid,"uri":uri,"release":release,"language":language,"hearingImpaired":row.get("hearingImpaired").and_then(Value::as_bool).unwrap_or(false),"forced":false,"exact":exact,"hashMatch":false,"downloads":0}));
    }
    Ok(out)
}

pub fn clean_srt(content: &[u8]) -> Result<Vec<u8>, TypedError> {
    if content.is_empty() || content.len() > 4_000_000 {
        return Err(unavailable("The subtitle file is empty or too large."));
    }
    let mut text = std::str::from_utf8(content)
        .map_err(|_| {
            unavailable("This subtitle is not a supported UTF-8 SRT file. Choose another result.")
        })?
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    text = text.trim().to_string();
    let lower = text.to_lowercase();
    if text.contains('\0')
        || ["<html", "<script", "<iframe", "<svg", "<body"]
            .iter()
            .any(|v| lower.contains(v))
    {
        return Err(unavailable(
            "The provider returned a webpage instead of a subtitle file.",
        ));
    }
    let timing =
        Regex::new(r"^(\d{2}):(\d{2}):(\d{2}),(\d{3})\s+-->\s+(\d{2}):(\d{2}):(\d{2}),(\d{3})$")
            .unwrap();
    let tags = Regex::new(r"<[^<>]*>").unwrap();
    let mut previous = -1i64;
    let mut out = vec![];
    for block in Regex::new(r"\n\s*\n").unwrap().split(&text) {
        let lines = block.lines().collect::<Vec<_>>();
        if lines.len() < 3 || lines[0].trim().parse::<u64>().is_err() {
            return Err(unavailable(
                "The subtitle timing or text is invalid. Choose another result.",
            ));
        }
        let Some(c) = timing.captures(lines[1].trim()) else {
            return Err(unavailable(
                "The subtitle timing or text is invalid. Choose another result.",
            ));
        };
        let stamp = |n: usize| -> Option<i64> {
            let h = c[n].parse::<i64>().ok()?;
            let m = c[n + 1].parse::<i64>().ok()?;
            let s = c[n + 2].parse::<i64>().ok()?;
            let ms = c[n + 3].parse::<i64>().ok()?;
            (h <= 47 && m <= 59 && s <= 59).then_some(((h * 60 + m) * 60 + s) * 1000 + ms)
        };
        let (start, end) = (stamp(1), stamp(5));
        if start.is_none()
            || end.is_none()
            || start.unwrap() < previous
            || end.unwrap() <= start.unwrap()
        {
            return Err(unavailable(
                "The subtitle timing or text is invalid. Choose another result.",
            ));
        }
        previous = start.unwrap();
        let caption = tags
            .replace_all(&lines[2..].join("\n"), "")
            .chars()
            .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
            .collect::<String>();
        let caption = caption
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if caption.is_empty() || caption.len() > 10000 {
            return Err(unavailable(
                "The subtitle timing or text is invalid. Choose another result.",
            ));
        }
        out.push(format!(
            "{}\n{}\n{}",
            out.len() + 1,
            lines[1].trim(),
            caption
        ));
    }
    Ok((out.join("\n\n") + "\n").into_bytes())
}

pub fn hardcover_query(
    transport: &dyn CollectionTransport,
    key: &str,
    query: &str,
    variables: &Value,
) -> Result<Value, TypedError> {
    let key = key
        .trim()
        .strip_prefix("Bearer ")
        .unwrap_or(key.trim())
        .trim();
    if key.is_empty() {
        return Err(unavailable(
            "Connect Hardcover in Settings to find complete book series and author collections.",
        ));
    }
    transport.query(key, query, variables).map_err(|e| match e {
        CollectionTransportError::Unreachable => {
            unavailable("Book metadata is unavailable. Try again shortly.")
        }
        CollectionTransportError::InvalidResponse => {
            unavailable("Hardcover returned an invalid response.")
        }
    })
}
pub fn hardcover_series(
    transport: &dyn CollectionTransport,
    key: &str,
    series_id: i64,
    offset: i64,
    limit: i64,
) -> Result<Value, TypedError> {
    if series_id < 1 || offset < 0 || !(1..=100).contains(&limit) {
        return Err(invalid("Check the Hardcover series query fields."));
    }
    hardcover_query(
        transport,
        key,
        SERIES_BOOKS_BY_ID_QUERY,
        &json!({"seriesId":series_id,"offset":offset,"limit":limit}),
    )
}
pub fn hardcover_author(
    transport: &dyn CollectionTransport,
    key: &str,
    author_id: i64,
    offset: i64,
    limit: i64,
) -> Result<Value, TypedError> {
    if author_id < 1 || offset < 0 || !(1..=100).contains(&limit) {
        return Err(invalid("Check the Hardcover author query fields."));
    }
    hardcover_query(
        transport,
        key,
        AUTHOR_BOOKS_BY_ID_QUERY,
        &json!({"authorId":author_id,"offset":offset,"limit":limit}),
    )
}
pub fn hardcover_search(
    transport: &dyn CollectionTransport,
    key: &str,
    query: &str,
    query_type: &str,
    page: i64,
    limit: i64,
    fields: Option<&str>,
    weights: Option<&str>,
) -> Result<Value, TypedError> {
    if query.trim().is_empty() || page < 1 || !(1..=100).contains(&limit) {
        return Err(invalid("Check the Hardcover search fields."));
    }
    hardcover_query(
        transport,
        key,
        SEARCH_FIELD_OPTIONS_QUERY,
        &json!({"query":query,"queryType":query_type,"page":page,"limit":limit,"fields":fields,"weights":weights}),
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlexCall {
    pub path: String,
    pub params: Value,
    pub authenticated: bool,
}
pub trait PlexTransport {
    fn get(&self, call: &PlexCall) -> Result<Value, TypedError>;
}
pub trait PathResolver {
    fn local_path(&self, provider: &str, path: &str) -> Option<String>;
}
fn plex_number(v: &Value, max: i64) -> Result<i64, TypedError> {
    if let Some(n) = v.as_i64().filter(|n| *n >= 0 && *n <= max) {
        return Ok(n);
    }
    if let Some(s) = v
        .as_str()
        .filter(|s| Regex::new(r"^\d{1,10}$").unwrap().is_match(s))
    {
        let n = s.parse().unwrap();
        if n <= max {
            return Ok(n);
        }
    }
    Err(unavailable(
        "Plex returned invalid inventory pagination or episode numbers.",
    ))
}
pub fn plex_tmdb(row: &Value) -> Option<String> {
    let mut ids = BTreeSet::new();
    let mut values = vec![];
    if let Some(v) = row.get("guid").and_then(Value::as_str) {
        values.push(v)
    }
    for v in row
        .get("Guid")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.get("id").and_then(Value::as_str))
    {
        values.push(v)
    }
    let re = Regex::new(r"^tmdb://(\d{1,10})$").unwrap();
    let legacy =
        Regex::new(r"^com\.plexapp\.agents\.themoviedb://(\d{1,10})(?:\?[^#\s]*)?$").unwrap();
    for v in values {
        if let Some(c) = re.captures(v).or_else(|| legacy.captures(v)) {
            ids.insert(c[1].to_string());
        }
    }
    (ids.len() == 1).then(|| ids.into_iter().next().unwrap())
}
fn plex_paths(row: &Value, resolver: &dyn PathResolver) -> (Vec<String>, Map<String, Value>) {
    let mut paths = vec![];
    let mut video = Map::new();
    for media in row
        .get("Media")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(100)
    {
        let mut metadata = Map::new();
        for key in ["height", "width", "bitrate"] {
            if let Ok(n) = plex_number(&media[key], 100_000_000) {
                metadata.insert(key.into(), json!(n));
            }
        }
        if let Some(c) = media
            .get("videoCodec")
            .and_then(Value::as_str)
            .filter(|c| Regex::new(r"^[a-zA-Z0-9_-]{1,30}$").unwrap().is_match(c))
        {
            metadata.insert("codec".into(), json!(c));
        }
        for part in media
            .get("Part")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(100)
        {
            if let Some(local) = part
                .get("file")
                .and_then(Value::as_str)
                .and_then(|p| resolver.local_path("plex", p))
            {
                if !paths.contains(&local) {
                    paths.push(local.clone());
                    video.insert(local, Value::Object(metadata.clone()));
                }
            }
        }
    }
    (paths, video)
}
fn plex_pages(
    transport: &dyn PlexTransport,
    path: &str,
    filter: Value,
) -> Result<Vec<Value>, TypedError> {
    let mut offset = 0i64;
    let mut seen = HashSet::new();
    let mut all = vec![];
    loop {
        let mut params = filter.as_object().cloned().unwrap_or_default();
        params.insert("includeGuids".into(), json!(1));
        params.insert("X-Plex-Container-Start".into(), json!(offset));
        params.insert("X-Plex-Container-Size".into(), json!(500));
        let c = transport.get(&PlexCall {
            path: path.into(),
            params: Value::Object(params),
            authenticated: true,
        })?;
        let rows = c
            .get("Metadata")
            .and_then(Value::as_array)
            .ok_or_else(|| unavailable("Plex returned an unsupported inventory page."))?;
        if rows.len() > 500 {
            return Err(unavailable("Plex returned an unsupported inventory page."));
        }
        if let Some(v) = c.get("offset") {
            if plex_number(v, 50000)? != offset {
                return Err(unavailable("Plex repeated an inventory page."));
            }
        }
        let total = c
            .get("totalSize")
            .map(|v| plex_number(v, 50000))
            .transpose()?;
        for row in rows {
            let id = row.get("ratingKey").and_then(Value::as_str).unwrap_or("");
            if !Regex::new(r"^\d{1,20}$").unwrap().is_match(id) || !seen.insert(id.to_string()) {
                return Err(unavailable(
                    "Plex repeated an item or returned an invalid identity.",
                ));
            }
            all.push(row.clone());
        }
        offset += rows.len() as i64;
        if all.len() > 50000 {
            return Err(unavailable(
                "Plex library exceeds the bounded inventory size.",
            ));
        }
        if total.is_some_and(|n| offset == n) || (total.is_none() && rows.len() < 500) {
            break;
        }
        if rows.is_empty() {
            return Err(unavailable(
                "Plex returned an incomplete inventory snapshot.",
            ));
        }
    }
    Ok(all)
}
pub fn fetch_plex_inventory(
    transport: &dyn PlexTransport,
    resolver: &dyn PathResolver,
    server_id: &str,
) -> Result<Vec<(String, Value)>, TypedError> {
    let identity = transport.get(&PlexCall {
        path: "/identity".into(),
        params: json!({}),
        authenticated: false,
    })?;
    if identity.get("machineIdentifier").and_then(Value::as_str) != Some(server_id) {
        return Err(unavailable(
            "The Plex server identity changed; review the connection.",
        ));
    }
    let sections = transport.get(&PlexCall {
        path: "/library/sections".into(),
        params: json!({}),
        authenticated: true,
    })?;
    let dirs = sections
        .get("Directory")
        .and_then(Value::as_array)
        .ok_or_else(|| unavailable("Plex returned an unsupported library list."))?;
    if dirs.len() > 500 {
        return Err(unavailable("Plex returned an unsupported library list."));
    }
    let mut result = vec![];
    for section in dirs {
        let Some(kind) = section
            .get("type")
            .and_then(Value::as_str)
            .filter(|v| matches!(*v, "movie" | "show"))
        else {
            continue;
        };
        let key = section.get("key").and_then(Value::as_str).unwrap_or("");
        if !Regex::new(r"^\d{1,20}$").unwrap().is_match(key) {
            return Err(unavailable("Plex returned an invalid library identity."));
        }
        let rows = plex_pages(
            transport,
            &format!("/library/sections/{key}/all"),
            json!({"type":if kind=="movie"{1}else{2}}),
        )?;
        let mut shows = HashMap::new();
        for row in rows {
            if row.get("type").and_then(Value::as_str) != Some(kind) {
                continue;
            }
            let Some(tmdb) = plex_tmdb(&row) else {
                continue;
            };
            if kind == "show" {
                shows.insert(row["ratingKey"].as_str().unwrap().to_string(), tmdb);
            } else {
                let (paths, video) = plex_paths(&row, resolver);
                if !paths.is_empty() {
                    let id = row["ratingKey"].as_str().unwrap();
                    result.push((id.into(),json!({"kind":"movie","refs":[format!("tmdb:movie:{tmdb}")],"paths":paths,"video":video,"ratingItemId":id,"edition":row.get("editionTitle").and_then(Value::as_str).unwrap_or("").chars().take(160).collect::<String>()})));
                }
            }
        }
        if kind == "show" {
            for row in plex_pages(
                transport,
                &format!("/library/sections/{key}/allLeaves"),
                json!({}),
            )? {
                let Some(tmdb) = row
                    .get("grandparentRatingKey")
                    .and_then(Value::as_str)
                    .and_then(|v| shows.get(v))
                else {
                    continue;
                };
                if row.get("type").and_then(Value::as_str) != Some("episode") {
                    continue;
                }
                let season = plex_number(&row["parentIndex"], 1000);
                let episode = plex_number(&row["index"], 10000);
                if season.is_err() || episode.is_err() {
                    continue;
                }
                let (season, episode) = (season.unwrap(), episode.unwrap());
                let end = row
                    .get("indexEnd")
                    .map(|v| plex_number(v, 10000))
                    .transpose()
                    .ok()
                    .flatten()
                    .unwrap_or(episode);
                if end < episode || end - episode > 20 {
                    continue;
                }
                let (paths, video) = plex_paths(&row, resolver);
                if paths.is_empty() {
                    continue;
                }
                let mut refs = vec![];
                for media in ["tv", "anime"] {
                    refs.push(format!("tmdb:{media}:{tmdb}"));
                    for e in episode..=end {
                        refs.push(format!("tmdb:{media}:{tmdb}:s{season:02}e{e:02}"));
                    }
                }
                result.push((row["ratingKey"].as_str().unwrap().into(),json!({"kind":"tv","refs":refs,"paths":paths,"video":video,"ratingItemId":row["grandparentRatingKey"]})));
            }
        }
    }
    Ok(result)
}

pub trait WatchlistCatalog {
    fn resolve_tmdb(&self, kind: &str, id: &str) -> Option<Value>;
}
pub fn fetch_plex_watchlist(
    transport: &dyn PlexTransport,
    catalog: &dyn WatchlistCatalog,
    offset: i64,
) -> Result<(Vec<(String, Value)>, i64), TypedError> {
    if !(0..10000).contains(&offset) {
        return Err(invalid("Check the Plex watchlist offset."));
    }
    let container = transport.get(&PlexCall {
        path: "/library/sections/watchlist/all".into(),
        params: json!({"X-Plex-Container-Start":offset,"X-Plex-Container-Size":20}),
        authenticated: true,
    })?;
    let rows = container
        .get("Metadata")
        .and_then(Value::as_array)
        .ok_or_else(|| unavailable("Plex returned an unsupported watchlist page."))?;
    if rows.len() > 20 {
        return Err(unavailable("Plex returned an unsupported watchlist page."));
    }
    let mut items = vec![];
    for row in rows {
        let key = row.get("ratingKey").and_then(Value::as_str).unwrap_or("");
        let kind = row.get("type").and_then(Value::as_str).unwrap_or("");
        if !Regex::new(r"^[A-Za-z0-9_-]{1,100}$").unwrap().is_match(key)
            || !matches!(kind, "movie" | "show")
        {
            continue;
        }
        let metadata = if row.get("Guid").is_some() {
            row.clone()
        } else {
            let detail = transport.get(&PlexCall {
                path: format!("/library/metadata/{key}"),
                params: json!({}),
                authenticated: true,
            })?;
            detail
                .get("Metadata")
                .and_then(Value::as_array)
                .and_then(|v| v.first())
                .cloned()
                .unwrap_or(Value::Null)
        };
        let ids = metadata
            .get("Guid")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|g| g.get("id").and_then(Value::as_str))
            .filter_map(|g| {
                Regex::new(r"^tmdb://(\d{1,8})$")
                    .unwrap()
                    .captures(g)
                    .map(|c| c[1].to_string())
            })
            .collect::<BTreeSet<_>>();
        if ids.len() != 1 {
            continue;
        }
        let id = ids.into_iter().next().unwrap();
        if let Some(item) = catalog.resolve_tmdb(if kind == "movie" { "movie" } else { "tv" }, &id)
        {
            items.push((key.into(), item));
        }
    }
    let total = container.get("totalSize").and_then(Value::as_i64);
    let next = if total.is_some_and(|n| offset + (rows.len() as i64) < n)
        || (total.is_none() && rows.len() == 20)
    {
        let n = offset + rows.len() as i64;
        if n < 10000 { n } else { 0 }
    } else {
        0
    };
    Ok((items, next))
}

#[derive(Debug, Clone)]
pub struct CalibreBook {
    pub id: i64,
    pub title: String,
    pub directory: String,
    pub formats: Vec<(String, String)>,
    pub authors: Vec<String>,
    pub isbns: Vec<String>,
}
pub trait CalibreTransport {
    fn books(&self) -> Result<Vec<CalibreBook>, TypedError>;
}
pub trait CalibreFiles {
    fn canonical_file(&self, relative: &Path) -> Option<PathBuf>;
}
pub fn calibre_format_path(
    root: &Path,
    directory: &str,
    name: &str,
    extension: &str,
    files: &dyn CalibreFiles,
) -> Option<String> {
    let extension = extension.to_lowercase();
    if !["epub", "pdf", "azw", "azw3", "mobi", "fb2", "kepub"].contains(&extension.as_str())
        || directory.is_empty()
        || directory.len() > 1800
        || name.is_empty()
        || name.len() > 250
        || name.contains(['/', '\\'])
    {
        return None;
    }
    let mut relative = PathBuf::new();
    for part in directory
        .replace('\\', "/")
        .split('/')
        .chain(std::iter::once(name))
    {
        if part.is_empty()
            || matches!(part, "." | "..")
            || part.eq_ignore_ascii_case(".storiesonhand-recycle")
            || part.contains(':')
            || part.chars().any(char::is_control)
        {
            return None;
        }
        relative.push(part);
    }
    relative.set_extension(extension);
    let path = files.canonical_file(&relative)?;
    path.starts_with(root)
        .then(|| path.to_string_lossy().to_string())
}
pub fn fetch_calibre_inventory(
    transport: &dyn CalibreTransport,
    files: &dyn CalibreFiles,
    root: &Path,
) -> Result<Vec<(String, Value)>, TypedError> {
    let books = transport.books()?;
    if books.len() > 100000 {
        return Err(unavailable(
            "Calibre inventory work limit reached. The previous inventory was kept.",
        ));
    }
    let mut owners: HashMap<String, Option<i64>> = HashMap::new();
    let mut details = HashMap::new();
    for book in books {
        if book.id < 1 || book.title.trim().is_empty() || book.title.trim().chars().count() > 500 {
            continue;
        }
        for (name, format) in &book.formats {
            if let Some(path) = calibre_format_path(root, &book.directory, name, format, files) {
                owners
                    .entry(path)
                    .and_modify(|v| {
                        if *v != Some(book.id) {
                            *v = None
                        }
                    })
                    .or_insert(Some(book.id));
            }
        }
        let mut codes = vec![];
        for raw in &book.isbns {
            if raw.len() <= 32 {
                if let Some(v) = isbn(&json!(raw)) {
                    if !codes.contains(&v) {
                        codes.push(v)
                    }
                }
                let raw: String = raw
                    .to_uppercase()
                    .chars()
                    .filter(|c| c.is_ascii_digit() || *c == 'X')
                    .collect();
                if !codes.contains(&raw) {
                    codes.push(raw)
                }
            }
        }
        details.insert(book.id,json!({"title":book.title.trim(),"authors":book.authors.into_iter().take(100).map(|v|v.replace('|',",")).collect::<Vec<_>>(),"isbn":codes,"kind":"book","refs":[],"source":"calibre","calibreId":book.id}));
    }
    let mut out = vec![];
    for (path, owner) in owners {
        if let Some(id) = owner {
            if let Some(mut data) = details.get(&id).cloned() {
                data["paths"] = json!([path]);
                out.push((path, data));
            }
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, PartialEq)]
pub struct CalibreWriteCall {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Value,
    /// When present the request carries raw cover image bytes instead of JSON.
    pub cover: Option<Vec<u8>>,
}

pub trait CalibreWriteTransport {
    fn send(&self, call: &CalibreWriteCall) -> Result<u16, TypedError>;
}

/// Blocking HTTP transport for pushing metadata to a Calibre Content Server.
pub struct HttpCalibreWriteTransport;

impl CalibreWriteTransport for HttpCalibreWriteTransport {
    fn send(&self, call: &CalibreWriteCall) -> Result<u16, TypedError> {
        let agent = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(std::time::Duration::from_secs(3))
            .timeout(std::time::Duration::from_secs(10))
            .build();
        let mut request = match call.method {
            "PUT" => agent.put(&call.url),
            "POST" => agent.post(&call.url),
            _ => return Err(invalid("Unsupported Calibre write method.")),
        };
        for (name, value) in &call.headers {
            request = request.set(name, value);
        }
        let response = match &call.cover {
            Some(bytes) => request
                .set("Content-Type", "image/jpeg")
                .send_bytes(bytes),
            None => request
                .set("Content-Type", "application/json")
                .send_string(&call.body.to_string()),
        };
        match response {
            Ok(response) => Ok(response.status()),
            Err(ureq::Error::Status(status, _)) => Ok(status),
            Err(_) => Err(unavailable("Calibre could not be reached.")),
        }
    }
}

fn reading_kind(kind: &str) -> bool {
    matches!(
        kind,
        "book" | "audiobook" | "manga" | "manhwa" | "comic" | "webtoon"
    )
}

fn text_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(rows)) => rows
            .iter()
            .filter_map(|row| match row {
                Value::String(text) => Some(text.trim().to_string()),
                Value::Object(object) => object
                    .get("name")
                    .or_else(|| object.get("author"))
                    .and_then(Value::as_str)
                    .map(|text| text.trim().to_string()),
                _ => None,
            })
            .filter(|text| !text.is_empty())
            .take(100)
            .collect(),
        Some(Value::String(text)) if !text.trim().is_empty() => {
            vec![text.trim().to_string()]
        }
        _ => Vec::new(),
    }
}

/// Build the metadata payload a Calibre Content Server accepts for a book.
pub fn calibre_metadata_payload(item: &Value) -> Result<Value, TypedError> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    if !reading_kind(kind) {
        return Err(invalid("Calibre write-back is only available for reading items."));
    }
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty() && text.chars().count() <= 500)
        .ok_or_else(|| invalid("This reading item has no usable title."))?;
    let authors = text_list(item.get("authors").or_else(|| item.get("author")));
    let tags = text_list(item.get("subjects").or_else(|| item.get("tags")));
    let identifiers = item.get("identifiers").cloned().unwrap_or_else(|| json!({}));
    let isbn = item
        .get("isbn")
        .cloned()
        .or_else(|| item.get("isbn13").cloned())
        .or_else(|| identifiers.get("isbn").cloned());
    let mut payload = json!({
        "title": title,
        "authors": authors,
        "tags": tags,
    });
    if let Some(isbn) = isbn.filter(|value| !value.is_null()) {
        payload["identifiers"] = json!({ "isbn": isbn });
    }
    if let Some(value) = item
        .get("description")
        .or_else(|| item.get("overview"))
        .or_else(|| item.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
    {
        payload["comments"] = json!(value);
    }
    for (target, keys) in [
        ("publisher", &["publisher"][..]),
        ("series", &["series", "seriesName"][..]),
        ("pubdate", &["releaseDate", "publishedDate", "pubdate"][..]),
        ("language", &["language"][..]),
    ] {
        if let Some(value) = keys
            .iter()
            .find_map(|key| item.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|text| !text.is_empty())
        {
            payload[target] = json!(value);
        }
    }
    Ok(payload)
}

/// Push verified reading metadata to a Calibre Content Server book record.
pub fn push_calibre_metadata(
    transport: &dyn CalibreWriteTransport,
    base: &str,
    token: &str,
    book_id: i64,
    item: &Value,
) -> Result<Value, TypedError> {
    if book_id < 1 {
        return Err(invalid("Enter a positive Calibre book id."));
    }
    let base = base.trim().trim_end_matches('/');
    let parsed = url::Url::parse(base).map_err(|_| invalid("Enter a valid Calibre server URL."))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(invalid("Enter a valid Calibre server URL."));
    }
    let token = token.trim();
    if token.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | b'\0')) {
        return Err(invalid("The Calibre token is invalid."));
    }
    let payload = calibre_metadata_payload(item)?;
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if !token.is_empty() {
        headers.push(("X-Calibre-Token".to_string(), token.to_string()));
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    let call = CalibreWriteCall {
        method: "PUT",
        url: format!("{base}/ajax/books/{book_id}"),
        headers,
        body: payload,
        cover: None,
    };
    let status = transport.send(&call)?;
    if !(200..300).contains(&status) {
        return Err(unavailable(&format!(
            "Calibre rejected the metadata update (HTTP {status})."
        )));
    }
    Ok(json!({
        "ok": true,
        "calibreId": book_id,
        "status": status,
        "message": "Metadata sent to Calibre."
    }))
}

/// Push cover image bytes to a Calibre Content Server book record using the
/// modern `/cdb/set-cover/{id}` endpoint. The image must be JPEG or PNG and at
/// most 5 MB; the caller supplies bytes so automatic fetches stay bounded.
pub fn push_calibre_cover(
    transport: &dyn CalibreWriteTransport,
    base: &str,
    token: &str,
    book_id: i64,
    bytes: &[u8],
) -> Result<Value, TypedError> {
    if book_id < 1 {
        return Err(invalid("Enter a positive Calibre book id."));
    }
    let base = base.trim().trim_end_matches('/');
    let parsed = url::Url::parse(base).map_err(|_| invalid("Enter a valid Calibre server URL."))?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(invalid("Enter a valid Calibre server URL."));
    }
    let token = token.trim();
    if token.bytes().any(|byte| matches!(byte, b'\r' | b'\n' | b'\0')) {
        return Err(invalid("The Calibre token is invalid."));
    }
    if bytes.is_empty() {
        return Err(invalid("The cover image is empty."));
    }
    if bytes.len() > 5 * 1024 * 1024 {
        return Err(invalid("The cover image is larger than 5 MB."));
    }
    let is_jpeg = bytes.starts_with(&[0xFF, 0xD8]);
    let is_png = bytes.starts_with(&[0x89, b'P', b'N', b'G']);
    if !is_jpeg && !is_png {
        return Err(invalid("Covers must be JPEG or PNG images."));
    }
    let mut headers = vec![("Accept".to_string(), "application/json".to_string())];
    if !token.is_empty() {
        headers.push(("X-Calibre-Token".to_string(), token.to_string()));
        headers.push(("Authorization".to_string(), format!("Bearer {token}")));
    }
    let call = CalibreWriteCall {
        method: "POST",
        url: format!("{base}/cdb/set-cover/{book_id}"),
        headers,
        body: Value::Null,
        cover: Some(bytes.to_vec()),
    };
    let status = transport.send(&call)?;
    if !(200..300).contains(&status) {
        return Err(unavailable(&format!(
            "Calibre rejected the cover update (HTTP {status})."
        )));
    }
    Ok(json!({
        "ok": true,
        "calibreId": book_id,
        "status": status,
        "coverBytes": bytes.len(),
        "message": "Cover sent to Calibre."
    }))
}

pub const MOVIE_RATINGS: [(&str, i64); 5] =
    [("G", 0), ("PG", 1), ("PG-13", 2), ("R", 3), ("NC-17", 4)];
pub const TV_RATINGS: [(&str, i64); 7] = [
    ("TV-Y", 0),
    ("TV-G", 1),
    ("TV-Y7", 2),
    ("TV-Y7-FV", 2),
    ("TV-PG", 3),
    ("TV-14", 4),
    ("TV-MA", 5),
];
pub fn digest(value: &Value) -> String {
    let normalized = canonical_json(value);
    format!("{:x}", Sha256::digest(normalized.as_bytes()))
}
fn canonical_json(v: &Value) -> String {
    match v {
        Value::Object(o) => {
            let mut keys = o.keys().collect::<Vec<_>>();
            keys.sort();
            format!(
                "{{{}}}",
                keys.into_iter()
                    .map(|k| format!(
                        "{}:{}",
                        serde_json::to_string(k).unwrap(),
                        canonical_json(&o[k])
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical_json).collect::<Vec<_>>().join(",")
        ),
        _ => v.to_string(),
    }
}
pub fn conservative_score(policy: &Value, ratings: &Value) -> Result<i64, TypedError> {
    let rows = ratings
        .as_array()
        .filter(|v| v.len() <= 5000)
        .ok_or_else(|| invalid("The server did not report a usable US rating map."))?;
    let mut valid = HashMap::new();
    for row in rows {
        let Some(mut name) = row.get("Name").and_then(Value::as_str) else {
            continue;
        };
        let Some(score) = row
            .get("Value")
            .and_then(Value::as_i64)
            .filter(|v| (0..=1000).contains(v))
        else {
            continue;
        };
        if let Some(v) = name.strip_prefix("US-") {
            name = v
        }
        if valid
            .insert(name.to_string(), score)
            .is_some_and(|v| v != score)
        {
            return Err(invalid("This server reports conflicting rating scores."));
        }
    }
    let mut ceilings = vec![];
    for (key, scale) in [
        ("movieRating", MOVIE_RATINGS.as_slice()),
        ("tvRating", TV_RATINGS.as_slice()),
    ] {
        let Some(cap) = policy
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
        else {
            continue;
        };
        if !scale
            .iter()
            .filter(|(n, _)| *n != "TV-Y7-FV")
            .all(|(n, _)| valid.contains_key(*n))
            || !valid.contains_key(cap)
        {
            return Err(invalid(
                "The server did not report a complete US movie and TV rating map.",
            ));
        }
        let rank = scale
            .iter()
            .find(|(n, _)| *n == cap)
            .map(|v| v.1)
            .ok_or_else(|| {
                invalid("The server did not report a complete US movie and TV rating map.")
            })?;
        let mut c = valid[cap];
        for (name, r) in scale {
            if *r > rank {
                c = c.min(valid[*name] - 1)
            }
        }
        ceilings.push(c);
    }
    let value = ceilings
        .into_iter()
        .min()
        .filter(|v| *v >= 0)
        .ok_or_else(|| invalid("Set a movie or TV rating cap in Stories on Hand first."))?;
    Ok(value)
}
pub fn audience_plex_title_plan(
    item: &Value,
    remote: &Value,
    rating_item_id: &str,
) -> Result<Value, TypedError> {
    if !matches!(
        item.get("kind").and_then(Value::as_str),
        Some("movie" | "tv" | "anime")
    ) || item.get("provider").and_then(Value::as_str) != Some("tmdb")
        || item.get("usRatingChecked").and_then(Value::as_bool) != Some(true)
    {
        return Err(invalid(
            "Only titles with a verified TMDB video rating can be sent.",
        ));
    }
    let target = item
        .get("usRating")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .ok_or_else(|| invalid("This title does not have a verified US video certificate."))?;
    let kind = if item.get("kind").and_then(Value::as_str) == Some("movie") {
        "movie"
    } else {
        "show"
    };
    if remote.get("ratingKey").and_then(Value::as_str) != Some(rating_item_id)
        || remote.get("type").and_then(Value::as_str) != Some(kind)
        || plex_tmdb(remote).as_deref() != item.get("providerId").and_then(Value::as_str)
    {
        return Err(unavailable("Plex did not verify the exact title identity."));
    }
    let existing = remote
        .get("contentRating")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty());
    if existing.is_some_and(|v| v != target) {
        return Err(invalid(
            "Plex already has a different rating. Review it in Plex instead of overwriting it.",
        ));
    }
    let locked = remote
        .get("Field")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|f| {
            f.get("name").and_then(Value::as_str) == Some("contentRating")
                && matches!(
                    f.get("locked").and_then(|v| if let Some(s) = v.as_str() {
                        Some(s.eq_ignore_ascii_case("true") || s == "1")
                    } else {
                        v.as_bool()
                    }),
                    Some(true)
                )
        });
    if locked && existing != Some(target) {
        return Err(invalid("Plex has locked this title’s rating."));
    }
    Ok(json!({"currentRating":existing,"rating":target,"alreadyApplied":existing==Some(target)}))
}

pub fn audience_linked_policy_plan(
    policy: &Value,
    current: &Value,
    ratings: &Value,
) -> Result<Value, TypedError> {
    if current.get("IsAdministrator").and_then(Value::as_bool) != Some(false)
        || current.get("IsDisabled").and_then(Value::as_bool) != Some(false)
    {
        return Err(invalid(
            "Administrator or disabled accounts cannot receive restrictions.",
        ));
    }
    if current
        .get("IncludeTags")
        .is_some_and(|v| !v.is_null() && v != "")
        || current
            .get("AllowedTags")
            .is_some_and(|v| !v.is_null() && v != "")
        || (current
            .get("IsTagBlockingModeInclusive")
            .and_then(Value::as_bool)
            == Some(true)
            && current
                .get("BlockedTags")
                .is_some_and(|v| !v.as_array().is_none_or(Vec::is_empty)))
    {
        return Err(invalid(
            "This account has a tag-based exception. Review its parental controls on the server first.",
        ));
    }
    let score = conservative_score(policy, ratings)?;
    let existing = current.get("MaxParentalRating").and_then(Value::as_i64);
    if current
        .get("MaxParentalRating")
        .is_some_and(|v| !v.is_null() && existing.is_none())
        || existing.is_some_and(|v| v < 0)
    {
        return Err(invalid(
            "The server returned an unsupported current rating ceiling.",
        ));
    }
    let unknown = current
        .get("BlockUnratedItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if unknown.iter().any(|v| !v.is_string()) {
        return Err(invalid(
            "This server’s unrated settings require manual review.",
        ));
    }
    let mut blocked = unknown;
    for (kind, key) in [("Movie", "movieRating"), ("Series", "tvRating")] {
        if policy
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|v| !v.is_empty())
            && !blocked.iter().any(|v| v.as_str() == Some(kind))
        {
            blocked.push(json!(kind));
        }
    }
    let target = existing.map_or(score, |v| v.min(score));
    let mut updated = current.clone();
    updated["MaxParentalRating"] = json!(target);
    updated["BlockUnratedItems"] = Value::Array(blocked.clone());
    Ok(
        json!({"currentCeiling":existing,"ceiling":target,"blockUnrated":blocked,"alreadyApplied":updated==*current,"updated":updated}),
    )
}

pub fn plex_candidates(conn: &Connection, item: &Value) -> Result<String, TypedError> {
    let reference = item.get("ref").and_then(Value::as_str).unwrap_or("");
    let mut stmt=conn.prepare("SELECT identity,payload FROM inventory_item WHERE source='plex' ORDER BY identity LIMIT 1001").map_err(|e|TypedError::Internal(e.to_string()))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| TypedError::Internal(e.to_string()))?;
    let mut matches = BTreeSet::new();
    for row in rows {
        let (identity, raw) = row.map_err(|e| TypedError::Internal(e.to_string()))?;
        let data: Value =
            serde_json::from_str(&raw).map_err(|e| TypedError::Internal(e.to_string()))?;
        if !data
            .get("refs")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|v| v.as_str() == Some(reference)))
        {
            continue;
        }
        let target = data
            .get("ratingItemId")
            .and_then(Value::as_str)
            .or_else(|| {
                (item.get("kind").and_then(Value::as_str) == Some("movie"))
                    .then_some(identity.as_str())
            });
        if let Some(v) = target.filter(|v| Regex::new(r"^[1-9][0-9]{0,19}$").unwrap().is_match(v)) {
            matches.insert(v.to_string());
        }
    }
    if matches.len() != 1 {
        return Err(invalid(
            "Exactly one Plex title must match. Refresh the Plex library inventory or resolve duplicate editions.",
        ));
    }
    Ok(matches.pop_first().unwrap())
}

fn exact_params<'a>(
    params: &'a Value,
    keys: &[&str],
) -> Result<&'a Map<String, Value>, TypedError> {
    let o = params
        .as_object()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    if o.len() != keys.len() || !keys.iter().all(|k| o.contains_key(*k)) {
        return Err(invalid("Check the reading access fields."));
    }
    Ok(o)
}
pub fn reading_access_overview(
    conn: &Connection,
    actor: &User,
    _params: &Value,
) -> Result<Value, TypedError> {
    Ok(ReadingAccess::new(conn)?.overview(actor)?)
}
pub fn grant_reading_folder(
    conn: &Connection,
    actor: &User,
    params: &Value,
) -> Result<Value, TypedError> {
    let p = exact_params(params, &["userId", "folderId"])?;
    let user = p["userId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    let folder = p["folderId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    Ok(ReadingAccess::new(conn)?.grant_folder(actor, user, folder)?)
}
pub fn revoke_reading_folder(
    conn: &Connection,
    actor: &User,
    params: &Value,
) -> Result<Value, TypedError> {
    let p = exact_params(params, &["grantId"])?;
    let id = p["grantId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    Ok(ReadingAccess::new(conn)?.revoke_folder(actor, id)?)
}
pub fn save_reading_exception(
    conn: &Connection,
    actor: &User,
    params: &Value,
) -> Result<Value, TypedError> {
    let p = exact_params(params, &["userId", "catalogId", "effect"])?;
    let user = p["userId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    let catalog = p["catalogId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    let effect = p["effect"]
        .as_str()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    Ok(ReadingAccess::new(conn)?.save_exception(actor, user, catalog, effect)?)
}
pub fn revoke_reading_exception(
    conn: &Connection,
    actor: &User,
    params: &Value,
) -> Result<Value, TypedError> {
    let p = exact_params(params, &["exceptionId"])?;
    let id = p["exceptionId"]
        .as_i64()
        .ok_or_else(|| invalid("Check the reading access fields."))?;
    Ok(ReadingAccess::new(conn)?.revoke_exception(actor, id)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    struct FixtureCollection {
        requests: Mutex<Vec<(String, Value)>>,
        response: Value,
    }
    impl CollectionTransport for FixtureCollection {
        fn query(&self, _: &str, q: &str, v: &Value) -> Result<Value, CollectionTransportError> {
            self.requests.lock().unwrap().push((q.into(), v.clone()));
            Ok(self.response.clone())
        }
    }
    struct FixturePlex {
        calls: Mutex<Vec<PlexCall>>,
        responses: Mutex<Vec<Value>>,
    }
    impl PlexTransport for FixturePlex {
        fn get(&self, c: &PlexCall) -> Result<Value, TypedError> {
            self.calls.lock().unwrap().push(c.clone());
            Ok(self.responses.lock().unwrap().remove(0))
        }
    }
    struct Resolver;
    impl PathResolver for Resolver {
        fn local_path(&self, _: &str, p: &str) -> Option<String> {
            Some(p.replace("/remote", "/local"))
        }
    }
    struct WatchCatalog;
    impl WatchlistCatalog for WatchCatalog {
        fn resolve_tmdb(&self, k: &str, id: &str) -> Option<Value> {
            Some(json!({"kind":k,"provider":"tmdb","providerId":id}))
        }
    }
    struct CalibreFixture;
    impl CalibreTransport for CalibreFixture {
        fn books(&self) -> Result<Vec<CalibreBook>, TypedError> {
            Ok(vec![CalibreBook {
                id: 1,
                title: "Book".into(),
                directory: "Author/Book".into(),
                formats: vec![("Book".into(), "EPUB".into())],
                authors: vec!["Last| First".into()],
                isbns: vec!["9780306406157".into()],
            }])
        }
    }
    struct Files {
        root: PathBuf,
    }
    impl CalibreFiles for Files {
        fn canonical_file(&self, r: &Path) -> Option<PathBuf> {
            Some(self.root.join(r))
        }
    }
    fn user(id: i64, admin: bool) -> User {
        User {
            id,
            username: format!("u{id}"),
            display_name: format!("U{id}"),
            is_admin: admin,
            can_request: true,
        }
    }
    #[test]
    fn tmdb_and_subtitle_contracts() {
        assert_eq!(
            tmdb_authentication(" key ").unwrap().params,
            vec![("api_key".into(), "key".into())]
        );
        assert_eq!(
            tmdb_authentication("a.b.c").unwrap().headers[0].1,
            "Bearer a.b.c"
        );
        assert_eq!(release_key("Movie.2024.mkv"), "movie2024");
        assert_eq!(
            String::from_utf8(
                clean_srt(b"1\n00:00:01,000 --> 00:00:02,000\n<i>Hello</i>\n").unwrap()
            )
            .unwrap(),
            "1\n00:00:01,000 --> 00:00:02,000\nHello\n"
        );
        let r = opensubtitles_request(&json!({"imdbId":"tt1234567"}), "en", "any", false).unwrap();
        assert_eq!(r.params["imdb_id"], 1234567);
    }
    #[test]
    fn subtitle_response_fixtures_are_strict() {
        let identity = json!({"tmdbId":7,"release":"Movie.2024.mkv"});
        let rows=parse_opensubtitles(&identity,"en","any",false,&json!({"data":[{"attributes":{"language":"en","foreign_parts_only":false,"feature_details":{"tmdb_id":7},"files":[{"file_id":9,"file_name":"Movie 2024.srt"}],"download_count":4}}]})).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["exact"], true);
        let req = subdl_request(&identity, "en", "exclude", false).unwrap();
        assert_eq!(req.params["hi"], 0);
        let sub=parse_subdl(&identity,"en","exclude",&json!({"status":true,"results":[{"type":"movie","tmdb_id":7}],"subtitles":[{"n_id":"p","unpack_files":[{"format":"srt","language":"en","url":"/subtitle/p/f","file_n_id":"f","size":50,"hi":false,"name":"Movie 2024"}]}]})).unwrap();
        assert_eq!(sub.len(), 1);
    }
    #[test]
    fn hardcover_transport_receives_exact_queries() {
        let f = FixtureCollection {
            requests: Mutex::new(vec![]),
            response: json!({"series":[]}),
        };
        assert_eq!(
            hardcover_series(&f, "Bearer secret", 4, 0, 24).unwrap(),
            json!({"series":[]})
        );
        let calls = f.requests.lock().unwrap();
        assert!(calls[0].0.contains("GetSeriesBooks"));
        assert_eq!(calls[0].1["seriesId"], 4);
    }
    #[test]
    fn plex_inventory_and_watchlist_use_fixture_transport() {
        let plex = FixturePlex {
            calls: Mutex::new(vec![]),
            responses: Mutex::new(vec![
                json!({"machineIdentifier":"server"}),
                json!({"Directory":[{"key":"1","type":"movie"}]}),
                json!({"Metadata":[{"ratingKey":"10","type":"movie","Guid":[{"id":"tmdb://7"}],"Media":[{"height":"1080","Part":[{"file":"/remote/movie.mkv"}]}]}],"totalSize":1}),
            ]),
        };
        let rows = fetch_plex_inventory(&plex, &Resolver, "server").unwrap();
        assert_eq!(rows[0].1["paths"], json!(["/local/movie.mkv"]));
        let watch = FixturePlex {
            calls: Mutex::new(vec![]),
            responses: Mutex::new(vec![
                json!({"Metadata":[{"ratingKey":"abc","type":"movie","Guid":[{"id":"tmdb://7"}]}],"totalSize":1}),
            ]),
        };
        let (items, next) = fetch_plex_watchlist(&watch, &WatchCatalog, 0).unwrap();
        assert_eq!(items[0].1["providerId"], "7");
        assert_eq!(next, 0);
    }
    #[test]
    fn calibre_fixture_and_audience_logic() {
        let root = PathBuf::from("/library");
        let rows =
            fetch_calibre_inventory(&CalibreFixture, &Files { root: root.clone() }, &root).unwrap();
        assert_eq!(rows[0].1["authors"], json!(["Last, First"]));
        assert_eq!(conservative_score(&json!({"movieRating":"PG-13"}),&json!([{"Name":"G","Value":1},{"Name":"PG","Value":2},{"Name":"PG-13","Value":3},{"Name":"R","Value":4},{"Name":"NC-17","Value":5}])).unwrap(),3);
        let ratings = json!([{"Name":"G","Value":1},{"Name":"PG","Value":2},{"Name":"PG-13","Value":3},{"Name":"R","Value":4},{"Name":"NC-17","Value":5}]);
        let title=audience_plex_title_plan(&json!({"kind":"movie","provider":"tmdb","providerId":"7","usRatingChecked":true,"usRating":"PG-13"}),&json!({"ratingKey":"10","type":"movie","Guid":[{"id":"tmdb://7"}],"Field":[]}),"10").unwrap();
        assert_eq!(title["rating"], "PG-13");
        let plan = audience_linked_policy_plan(
            &json!({"movieRating":"PG-13"}),
            &json!({"IsAdministrator":false,"IsDisabled":false,"BlockUnratedItems":[]}),
            &ratings,
        )
        .unwrap();
        assert_eq!(plan["ceiling"], 3);
        assert_eq!(plan["blockUnrated"], json!(["Movie"]));
        assert_eq!(digest(&json!({"b":2,"a":1})), digest(&json!({"a":1,"b":2})));
    }
    struct CalibreWriteFixture {
        calls: Mutex<Vec<CalibreWriteCall>>,
        status: u16,
    }
    impl CalibreWriteTransport for CalibreWriteFixture {
        fn send(&self, call: &CalibreWriteCall) -> Result<u16, TypedError> {
            self.calls.lock().unwrap().push(call.clone());
            Ok(self.status)
        }
    }
    #[test]
    fn calibre_write_back_builds_put_and_checks_scope() {
        let fixture = CalibreWriteFixture {
            calls: Mutex::new(vec![]),
            status: 200,
        };
        let item = json!({
            "kind": "book",
            "title": "  Dune  ",
            "authors": ["Frank Herbert"],
            "subjects": ["Science Fiction"],
            "isbn": "9780441013593",
            "description": "Desert planet",
            "publisher": "Ace",
            "series": "Dune",
            "releaseDate": "1965-08-01"
        });
        let result =
            push_calibre_metadata(&fixture, "http://calibre.local:8080/", "secret-token", 7, &item)
                .unwrap();
        assert_eq!(result["calibreId"], json!(7));
        let calls = fixture.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.method, "PUT");
        assert_eq!(call.url, "http://calibre.local:8080/ajax/books/7");
        assert!(call
            .headers
            .iter()
            .any(|(name, value)| name == "X-Calibre-Token" && value == "secret-token"));
        assert_eq!(call.body["title"], json!("Dune"));
        assert_eq!(call.body["authors"], json!(["Frank Herbert"]));
        assert_eq!(call.body["tags"], json!(["Science Fiction"]));
        assert_eq!(call.body["identifiers"]["isbn"], json!("9780441013593"));
        assert_eq!(call.body["comments"], json!("Desert planet"));
        assert_eq!(call.body["series"], json!("Dune"));
        drop(calls);

        // Non-reading items and invalid inputs are rejected before any call.
        let movie = json!({"kind": "movie", "title": "Film"});
        assert!(push_calibre_metadata(&fixture, "http://calibre.local", "t", 7, &movie).is_err());
        assert!(push_calibre_metadata(&fixture, "ftp://calibre.local", "t", 7, &item).is_err());
        assert!(push_calibre_metadata(&fixture, "http://calibre.local", "t", 0, &item).is_err());
        let missing_title = json!({"kind": "book", "title": " "});
        assert!(calibre_metadata_payload(&missing_title).is_err());
        let failing = CalibreWriteFixture {
            calls: Mutex::new(vec![]),
            status: 500,
        };
        assert!(push_calibre_metadata(&failing, "http://calibre.local", "t", 7, &item).is_err());

        // Cover sync posts raw JPEG bytes to the modern set-cover endpoint.
        let cover_fixture = CalibreWriteFixture {
            calls: Mutex::new(vec![]),
            status: 200,
        };
        let jpeg = b"\xFF\xD8\xFF\xE0cover-bytes";
        let result = push_calibre_cover(&cover_fixture, "http://calibre.local:8080/", "secret-token", 7, jpeg).unwrap();
        assert_eq!(result["coverBytes"], json!(jpeg.len()));
        let calls = cover_fixture.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let call = &calls[0];
        assert_eq!(call.method, "POST");
        assert_eq!(call.url, "http://calibre.local:8080/cdb/set-cover/7");
        assert_eq!(call.cover.as_deref(), Some(jpeg.as_slice()));
        assert!(call.headers.iter().any(|(name, value)| name == "X-Calibre-Token" && value == "secret-token"));
        drop(calls);
        assert!(push_calibre_cover(&cover_fixture, "http://calibre.local", "t", 0, jpeg).is_err());
        assert!(push_calibre_cover(&cover_fixture, "http://calibre.local", "t", 7, b"").is_err());
        assert!(push_calibre_cover(&cover_fixture, "http://calibre.local", "t", 7, b"not-an-image").is_err());
        assert!(push_calibre_cover(&failing, "http://calibre.local", "t", 7, jpeg).is_err());
    }
    #[test]
    fn reading_route_handlers_validate_shape_and_delegate() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE gather_user(id INTEGER PRIMARY KEY,username TEXT,display_name TEXT,is_admin INTEGER,disabled INTEGER,merged_into INTEGER);CREATE TABLE catalog(id INTEGER PRIMARY KEY,title TEXT,kind TEXT);INSERT INTO gather_user VALUES(1,'admin','Admin',1,0,NULL),(2,'member','Member',0,0,NULL);INSERT INTO catalog VALUES(10,'Book','book');").unwrap();
        let access = ReadingAccess::new(&conn).unwrap();
        conn.execute(
            "INSERT INTO library_folder(name,path,kind) VALUES('Books','/books','book')",
            [],
        )
        .unwrap();
        drop(access);
        let grant =
            grant_reading_folder(&conn, &user(1, true), &json!({"userId":2,"folderId":1})).unwrap();
        assert_eq!(grant["userId"], 2);
        assert_eq!(
            grant_reading_folder(&conn, &user(1, true), &json!({"userId":2}))
                .unwrap_err()
                .status(),
            400
        );
        let saved = save_reading_exception(
            &conn,
            &user(1, true),
            &json!({"userId":2,"catalogId":10,"effect":"allow"}),
        )
        .unwrap();
        assert_eq!(saved["effect"], "allow");
    }
}
