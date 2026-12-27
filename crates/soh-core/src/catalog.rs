//! Direct TMDB and Open Library catalog adapters used by search.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, LazyLock};

use regex::Regex;
use serde::Serialize;
use serde_json::{Value, json};
use thiserror::Error;
use url::Url;

use crate::auth::now_secs;
use crate::catalog_tags::{tmdb_fields, video_destination};

pub const VIDEO_KINDS: [&str; 3] = ["movie", "tv", "anime"];
pub const READING_KINDS: [&str; 6] = ["book", "audiobook", "manga", "manhwa", "comic", "webtoon"];
pub const ALL_KINDS: [&str; 9] = [
    "movie",
    "tv",
    "anime",
    "book",
    "audiobook",
    "manga",
    "manhwa",
    "comic",
    "webtoon",
];

const OPENLIBRARY_FIELDS: &str = "key,title,author_name,cover_i,first_publish_year,subject,ddc,editions,editions.key,editions.title,editions.language,editions.cover_i,editions.isbn";

static WORK_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^OL[1-9][0-9]*W$").unwrap());
static COMIC_SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:graphic novels?|comic books?|comic strips?|comics)\b").unwrap()
});
static ASIAN_COMIC_SUBJECT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:manga|manhwa|manhua)\b").unwrap());

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CatalogError {
    #[error("TMDB credential is missing")]
    MissingCredential,
    #[error("TMDB credential was rejected")]
    RejectedCredential,
    #[error("TMDB is busy")]
    Busy,
    #[error("TMDB is unreachable")]
    Unreachable,
    #[error("catalog provider is unavailable")]
    ProviderUnavailable,
    #[error("catalog provider returned invalid data")]
    InvalidResponse,
    #[error("choose a supported media type")]
    InvalidKind,
}

impl CatalogError {
    pub fn reason(&self) -> Option<&'static str> {
        match self {
            Self::MissingCredential => Some("tmdb_missing"),
            Self::RejectedCredential => Some("tmdb_rejected"),
            Self::Busy => Some("tmdb_busy"),
            Self::Unreachable => Some("tmdb_unreachable"),
            Self::ProviderUnavailable | Self::InvalidResponse | Self::InvalidKind => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportError {
    Unreachable,
    InvalidResponse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

pub trait CatalogTransport: Send + Sync {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

#[derive(Default)]
pub struct UreqTransport;

impl CatalogTransport for UreqTransport {
    fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let agent = match crate::outbound::agent(0, None) {
            Ok(agent) => agent,
            Err(_) => return Err(TransportError::Unreachable),
        };
        let mut call = agent
            .get(&request.url)
            .set("User-Agent", "Stories on Hand/0.1 private-test catalog");
        for (name, value) in &request.headers {
            call = call.set(name, value);
        }
        let response = match call.call() {
            Ok(response) => response,
            Err(ureq::Error::Status(_, response)) => response,
            Err(ureq::Error::Transport(_)) => return Err(TransportError::Unreachable),
        };
        let status = response.status();
        let body = response
            .into_string()
            .map_err(|_| TransportError::InvalidResponse)?;
        Ok(HttpResponse { status, body })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProviderStatus {
    pub name: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchResult {
    pub items: Vec<Value>,
    pub providers: Vec<ProviderStatus>,
}

#[derive(Clone)]
pub struct Catalog {
    pub tmdb_key: String,
    tmdb_base: String,
    openlibrary_base: String,
    metadata_language: String,
    metadata_region: String,
    transport: Arc<dyn CatalogTransport>,
    /// SQLite database holding `web_metadata_cache` rows, when caching is on.
    cache: Option<Arc<crate::db::Db>>,
}

impl Catalog {
    pub fn new(tmdb_key: String) -> Self {
        Self::with_transport(tmdb_key, Arc::new(UreqTransport))
    }

    pub fn with_transport(tmdb_key: String, transport: Arc<dyn CatalogTransport>) -> Self {
        Self {
            tmdb_key,
            tmdb_base: "https://api.themoviedb.org/3".to_string(),
            openlibrary_base: "https://openlibrary.org".to_string(),
            metadata_language: "en-US".to_string(),
            metadata_region: "US".to_string(),
            transport,
            cache: None,
        }
    }

    /// Stores successful provider responses in the SQLite metadata cache so
    /// repeated lookups reuse them until the configured `cacheSeconds` expires.
    /// Only attach this when no write transaction on `db` is held open across
    /// the catalog call.
    pub fn with_cache(mut self, db: Arc<crate::db::Db>) -> Self {
        self.cache = Some(db);
        self
    }

    /// Override provider bases, primarily for a local HTTP test service.
    pub fn with_http_bases(
        mut self,
        tmdb_base: impl Into<String>,
        openlibrary_base: impl Into<String>,
    ) -> Self {
        self.tmdb_base = tmdb_base.into().trim_end_matches('/').to_string();
        self.openlibrary_base = openlibrary_base.into().trim_end_matches('/').to_string();
        self
    }

    pub fn with_http_base(mut self, tmdb_base: impl Into<String>) -> Self {
        self.tmdb_base = tmdb_base.into().trim_end_matches('/').to_string();
        self
    }

    pub fn with_locale(mut self, language: impl Into<String>, region: impl Into<String>) -> Self {
        self.metadata_language = language.into();
        self.metadata_region = region.into();
        self
    }

    fn get_json(
        &self,
        provider: &str,
        mut url: Url,
        params: &[(&str, String)],
        headers: Vec<(String, String)>,
    ) -> Result<Value, CatalogError> {
        {
            let mut pairs = url.query_pairs_mut();
            for (key, value) in params {
                pairs.append_pair(key, value);
            }
        }
        let request = HttpRequest {
            url: url.into(),
            headers,
        };
        let now = now_secs() as i64;
        let ttl = crate::outbound::current().cache_ttl();
        let key = self
            .cache
            .as_ref()
            .map(|_| cache_key(provider, &request.url, &request.headers));
        if let (Some(db), Some(key)) = (&self.cache, &key) {
            if let Some(value) = cache_get(db, key, now, ttl) {
                return Ok(value);
            }
        }
        let response = self
            .transport
            .execute(&request)
            .map_err(|error| match error {
                TransportError::Unreachable if provider == "tmdb" => CatalogError::Unreachable,
                TransportError::Unreachable => CatalogError::ProviderUnavailable,
                TransportError::InvalidResponse => CatalogError::InvalidResponse,
            })?;
        if !(200..300).contains(&response.status) {
            return Err(map_http_error(provider, response.status));
        }
        if response.body.len() > 4_000_000 {
            return Err(CatalogError::InvalidResponse);
        }
        let value: Value = serde_json::from_str(&response.body).map_err(|_| CatalogError::InvalidResponse)?;
        if let (Some(db), Some(key)) = (&self.cache, &key) {
            cache_put(db, key, &value, now, ttl);
        }
        Ok(value)
    }

    pub(crate) fn tmdb(
        &self,
        path: &str,
        params: &[(&str, String)],
    ) -> Result<Value, CatalogError> {
        let credential = self.tmdb_key.trim();
        if credential.is_empty() {
            return Err(CatalogError::MissingCredential);
        }
        if credential
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n' | b'\0'))
        {
            return Err(CatalogError::RejectedCredential);
        }
        let bearer_prefix = credential
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "));
        let (token, bearer) = if bearer_prefix {
            (credential.get(7..).unwrap_or_default().trim(), true)
        } else {
            (credential, credential.matches('.').count() == 2)
        };
        if token.is_empty() {
            return Err(CatalogError::RejectedCredential);
        }
        let mut query = vec![
            ("language", self.metadata_language.clone()),
            ("region", self.metadata_region.clone()),
        ];
        let mut headers = Vec::new();
        if bearer {
            headers.push(("Authorization".to_string(), format!("Bearer {token}")));
        } else {
            query.push(("api_key", token.to_string()));
        }
        query.extend_from_slice(params);
        let url = Url::parse(&format!(
            "{}/{}",
            self.tmdb_base,
            path.trim_start_matches('/')
        ))
        .map_err(|_| CatalogError::Unreachable)?;
        self.get_json("tmdb", url, &query, headers)
    }

    pub fn import_list_page(&self, identifier: &str, page: usize) -> Result<Value, CatalogError> {
        if identifier.is_empty() || page == 0 || page > 25 {
            return Err(CatalogError::InvalidResponse);
        }
        self.tmdb(&format!("list/{identifier}"), &[("page", page.to_string())])
    }

    pub fn resolve_imdb(&self, imdb_id: &str) -> Result<Value, CatalogError> {
        self.tmdb(&format!("find/{imdb_id}"), &[("external_source", "imdb_id".into())])
    }

    pub fn import_video(&self, media: &str, identity: i64) -> Result<Option<Value>, CatalogError> {
        if !matches!(media, "movie" | "tv") || identity < 1 {
            return Err(CatalogError::InvalidKind);
        }
        let mut row = self.tmdb(&format!("{media}/{identity}"), &[])?;
        if row.get("genre_ids").is_none() {
            row["genre_ids"] = Value::Array(
                row.get("genres").and_then(Value::as_array).into_iter().flatten()
                    .filter_map(|genre| genre.get("id").cloned()).collect(),
            );
        }
        Ok(normalize_video(&row, Some(media)))
    }

    /// Full TMDB details for a movie or TV/anime title, normalized for the app.
    pub fn video_detail(&self, media: &str, identity: i64) -> Result<Option<Value>, CatalogError> {
        if !matches!(media, "movie" | "tv") || identity < 1 {
            return Err(CatalogError::InvalidKind);
        }
        let mut row = self.tmdb(
            &format!("{media}/{identity}"),
            &[(
                "append_to_response",
                "credits,keywords,videos,release_dates,content_ratings".to_string(),
            )],
        )?;
        if row.get("id").and_then(Value::as_i64) != Some(identity) {
            return Err(CatalogError::InvalidResponse);
        }
        if row.get("genre_ids").is_none() {
            row["genre_ids"] = Value::Array(
                row.get("genres")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|genre| genre.get("id").cloned())
                    .collect(),
            );
        }
        let Some(mut item) = normalize_video(&row, Some(media)) else {
            return Ok(None);
        };
        {
            let map = item.as_object_mut().expect("normalized video object");
            if let Some(genres) = row.get("genres").and_then(Value::as_array) {
                map.insert(
                    "genres".into(),
                    json!(genres
                        .iter()
                        .filter_map(|genre| genre.get("name").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect::<Vec<_>>()),
                );
            }
            let cast: Vec<Value> = row
                .pointer("/credits/cast")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .take(16)
                .filter_map(|person| {
                    let id = person.get("id").and_then(Value::as_i64)?;
                    let name = person.get("name").and_then(Value::as_str)?;
                    let character = person
                        .get("character")
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let image = person
                        .get("profile_path")
                        .and_then(Value::as_str)
                        .map(|path| format!("https://image.tmdb.org/t/p/w185{path}"));
                    Some(json!({"id": id, "name": name, "character": character, "image": image}))
                })
                .collect();
            map.insert("cast".into(), json!(cast));
            match row.get("belongs_to_collection").filter(|value| value.is_object()) {
                Some(collection) => {
                    map.insert(
                        "movieCollection".into(),
                        json!({
                            "id": collection.get("id").cloned().unwrap_or(Value::Null),
                            "name": collection.get("name").cloned().unwrap_or(Value::Null),
                            "cover": collection.get("poster_path").and_then(Value::as_str)
                                .map(|path| format!("https://image.tmdb.org/t/p/w342{path}"))
                        }),
                    );
                }
                None => {
                    map.insert("movieCollection".into(), Value::Null);
                }
            }
            if media == "tv" {
                map.insert(
                    "seasons".into(),
                    json!(row.get("number_of_seasons").and_then(Value::as_i64).unwrap_or(0)),
                );
                let season_list: Vec<Value> = row
                    .get("seasons")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|season| {
                        let number = season.get("season_number").and_then(Value::as_i64)?;
                        Some(json!({
                            "number": number,
                            "name": season.get("name").and_then(Value::as_str).unwrap_or(""),
                            "episodeCount": season.get("episode_count").and_then(Value::as_i64).unwrap_or(0),
                            "airDate": season.get("air_date").and_then(Value::as_str).unwrap_or(""),
                            "description": plain(season.get("overview").and_then(Value::as_str).unwrap_or("")),
                            "cover": season.get("poster_path").and_then(Value::as_str)
                                .map(|path| format!("https://image.tmdb.org/t/p/w185{path}"))
                        }))
                    })
                    .collect();
                map.insert("seasonList".into(), json!(season_list));
                let runtime = row
                    .get("episode_run_time")
                    .and_then(Value::as_array)
                    .and_then(|values| values.first())
                    .and_then(Value::as_i64);
                map.insert("runtime".into(), json!(runtime));
            } else {
                map.insert("seasons".into(), Value::Null);
                map.insert("seasonList".into(), json!([]));
                map.insert(
                    "runtime".into(),
                    json!(row.get("runtime").and_then(Value::as_i64)),
                );
            }
            map.insert("status".into(), row.get("status").cloned().unwrap_or(Value::Null));
            map.insert(
                "tagline".into(),
                json!(plain(row.get("tagline").and_then(Value::as_str).unwrap_or(""))),
            );
            let date = row
                .get("release_date")
                .or_else(|| row.get("first_air_date"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let year: String = date.chars().take(4).collect();
            map.insert(
                "originalYear".into(),
                if year.is_empty() { Value::Null } else { json!(year) },
            );
            map.insert(
                "releaseYears".into(),
                if year.is_empty() { json!([]) } else { json!([year]) },
            );
            let trailer = row
                .pointer("/videos/results")
                .and_then(Value::as_array)
                .and_then(|videos| {
                    videos
                        .iter()
                        .filter(|video| {
                            video.get("site").and_then(Value::as_str) == Some("YouTube")
                                && matches!(
                                    video.get("type").and_then(Value::as_str),
                                    Some("Trailer" | "Teaser")
                                )
                        })
                        .min_by_key(|video| {
                            if video.get("type").and_then(Value::as_str) == Some("Trailer") {
                                0
                            } else {
                                1
                            }
                        })
                        .and_then(|video| video.get("key").and_then(Value::as_str))
                        .map(|key| format!("https://www.youtube.com/watch?v={key}"))
                });
            map.insert(
                "trailer".into(),
                trailer.map(Value::String).unwrap_or(Value::Null),
            );
            let certification: Option<String> = if media == "tv" {
                row.pointer("/content_ratings/results")
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter()
                            .find(|row| row.get("iso_3166_1").and_then(Value::as_str) == Some("US"))
                            .and_then(|row| row.get("rating").and_then(Value::as_str))
                            .filter(|rating| !rating.is_empty())
                    })
                    .map(str::to_string)
            } else {
                row.pointer("/release_dates/results")
                    .and_then(Value::as_array)
                    .and_then(|rows| {
                        rows.iter()
                            .find(|row| row.get("iso_3166_1").and_then(Value::as_str) == Some("US"))
                            .and_then(|row| row.get("release_dates").and_then(Value::as_array))
                            .and_then(|dates| {
                                dates
                                    .iter()
                                    .filter_map(|date| {
                                        date.get("certification").and_then(Value::as_str)
                                    })
                                    .find(|rating| !rating.is_empty())
                            })
                    })
                    .map(str::to_string)
            };
            let us_ratings: Vec<String> = certification.iter().cloned().collect();
            map.insert(
                "certification".into(),
                certification.map(Value::String).unwrap_or(Value::Null),
            );
            map.insert("usRatings".into(), json!(us_ratings));
            map.insert("usRatingChecked".into(), json!(true));
            map.insert("usRatingCheckedAt".into(), json!(now_secs()));
            // Movie release dates are the backbone of release-date awareness:
            // acquisition gates on them and the release calendar reads them.
            if media == "movie" {
                if let Some(results) = row.pointer("/release_dates/results") {
                    let dates = crate::movie_availability::regional_dates(results);
                    if results.is_array() {
                        map.insert("regionalReleaseDates".into(), dates);
                        map.insert("releaseDatesCheckedAt".into(), json!(now_secs()));
                        map.insert("releaseDatesProviderId".into(), json!(identity.to_string()));
                        map.insert("releaseDatesRefreshFailed".into(), json!(false));
                        map.insert("releaseDatesFailures".into(), json!(0));
                    }
                }
            }
        }
        let item = tmdb_fields(&item, &row, true);
        Ok(Some(item))
    }

    /// Episodes for one TMDB season, normalized for pickers and request validation.
    pub fn season_episodes(&self, identity: i64, season: i64) -> Result<Vec<Value>, CatalogError> {
        if identity < 1 || !(0..=1000).contains(&season) {
            return Err(CatalogError::InvalidKind);
        }
        let row = self.tmdb(&format!("tv/{identity}/season/{season}"), &[])?;
        Ok(row
            .get("episodes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|episode| {
                let number = episode.get("episode_number").and_then(Value::as_i64)?;
                Some(json!({
                    "season": season,
                    "number": number,
                    "name": episode.get("name").and_then(Value::as_str).unwrap_or(""),
                    "airDate": episode.get("air_date").and_then(Value::as_str).unwrap_or(""),
                    "description": plain(episode.get("overview").and_then(Value::as_str).unwrap_or("")),
                    "runtime": episode.get("runtime").and_then(Value::as_i64),
                    "still": episode.get("still_path").and_then(Value::as_str)
                        .map(|path| format!("https://image.tmdb.org/t/p/w300{path}"))
                }))
            })
            .collect())
    }

    pub fn person_credits(&self, identity: i64, page: usize) -> Result<Value, CatalogError> {
        if identity < 1 || !(1..=100).contains(&page) {
            return Err(CatalogError::InvalidResponse);
        }
        let profile = self.tmdb(&format!("person/{identity}"), &[])?;
        if profile.get("adult").and_then(Value::as_bool) == Some(true)
            || profile.get("id").and_then(Value::as_i64) != Some(identity)
        {
            return Err(CatalogError::InvalidResponse);
        }
        let credits = self.tmdb(&format!("person/{identity}/combined_credits"), &[])?;
        let mut rows = credits
            .get("cast")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        rows.extend(
            credits
                .get("crew")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        rows.sort_by(|a, b| {
            b.get("popularity")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .partial_cmp(&a.get("popularity").and_then(Value::as_f64).unwrap_or(0.0))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut seen = std::collections::HashSet::new();
        let items = rows
            .into_iter()
            .take(3000)
            .filter_map(|r| {
                let media = r.get("media_type").and_then(Value::as_str)?;
                if !matches!(media, "movie" | "tv") {
                    return None;
                }
                let item = normalize_video(&r, Some(media))?;
                seen.insert(item.get("ref")?.as_str()?.to_string())
                    .then_some(item)
            })
            .collect::<Vec<_>>();
        let offset = (page - 1) * 40;
        Ok(
            json!({"name":plain(profile.get("name").and_then(Value::as_str).unwrap_or("")),"biography":plain(profile.get("biography").and_then(Value::as_str).unwrap_or("")),"items":items.iter().skip(offset).take(40).cloned().collect::<Vec<_>>(),"page":page,"hasMore":offset+40<items.len()}),
        )
    }

    pub fn video_search(&self, query: &str, kind: &str) -> Result<Vec<Value>, CatalogError> {
        if !matches!(kind, "all" | "movie" | "tv" | "anime") {
            return Err(CatalogError::InvalidKind);
        }
        let path = if matches!(kind, "movie" | "tv") {
            format!("search/{kind}")
        } else {
            "search/multi".to_string()
        };
        let result = self.tmdb(
            &path,
            &[
                ("query", query.to_string()),
                ("include_adult", "false".to_string()),
            ],
        )?;
        let forced = matches!(kind, "movie" | "tv").then_some(kind);
        Ok(result
            .get("results")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| normalize_video(row, forced))
            .filter(|item| {
                kind != "anime" || item.get("kind").and_then(Value::as_str) == Some("anime")
            })
            .collect())
    }

    pub fn book_search(&self, query: &str, kind: &str) -> Result<Vec<Value>, CatalogError> {
        if !matches!(kind, "book" | "audiobook" | "comic") {
            return Err(CatalogError::InvalidKind);
        }
        let query = if kind == "comic" {
            if query == "subject:comics" {
                query.to_string()
            } else {
                format!("({query}) AND subject:comics")
            }
        } else {
            query.to_string()
        };
        let url = Url::parse(&format!("{}/search.json", self.openlibrary_base))
            .map_err(|_| CatalogError::Unreachable)?;
        let result = self.get_json(
            "openlibrary",
            url,
            &[
                ("q", query),
                ("lang", "en".to_string()),
                (
                    "limit",
                    if kind == "comic" { "48" } else { "24" }.to_string(),
                ),
                ("fields", OPENLIBRARY_FIELDS.to_string()),
            ],
            Vec::new(),
        )?;
        Ok(result
            .get("docs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| kind != "comic" || is_western_comic(row))
            .filter_map(|row| normalize_book(row, kind))
            .collect())
    }

    pub fn search(
        &self,
        query: &str,
        kind: &str,
        allow_mature: bool,
        enabled_kinds: Option<&[&str]>,
    ) -> Result<SearchResult, CatalogError> {
        if kind != "all" && !ALL_KINDS.contains(&kind) {
            return Err(CatalogError::InvalidKind);
        }
        let enabled: HashSet<&str> = enabled_kinds
            .map(|kinds| {
                kinds
                    .iter()
                    .copied()
                    .filter(|value| ALL_KINDS.contains(value))
                    .collect()
            })
            .unwrap_or_else(|| ALL_KINDS.into_iter().collect());
        if kind != "all" && !enabled.contains(kind) {
            return Ok(SearchResult {
                items: Vec::new(),
                providers: Vec::new(),
            });
        }
        let mut items = Vec::new();
        let mut providers = Vec::new();
        if (kind == "all" && enabled.iter().any(|value| VIDEO_KINDS.contains(value)))
            || VIDEO_KINDS.contains(&kind)
        {
            match self.video_search(query, kind) {
                Ok(rows) => {
                    items.extend(rows);
                    providers.push(ProviderStatus {
                        name: "Movies and shows".to_string(),
                        available: true,
                    });
                }
                Err(_) => providers.push(ProviderStatus {
                    name: "Movies and shows".to_string(),
                    available: false,
                }),
            }
        }
        if (kind == "all"
            && enabled
                .iter()
                .any(|value| matches!(*value, "book" | "audiobook" | "comic")))
            || matches!(kind, "book" | "audiobook" | "comic")
        {
            let reading_kind = if kind == "all" {
                ["book", "audiobook", "comic"]
                    .into_iter()
                    .find(|value| enabled.contains(value))
                    .unwrap_or("book")
            } else {
                kind
            };
            match self.book_search(query, reading_kind) {
                Ok(rows) => {
                    items.extend(rows);
                    providers.push(ProviderStatus {
                        name: "Books".to_string(),
                        available: true,
                    });
                }
                Err(_) => providers.push(ProviderStatus {
                    name: "Books".to_string(),
                    available: false,
                }),
            }
        }
        items.retain(|item| {
            let visible = item
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|value| enabled.contains(value));
            let mature = item
                .get("isAdult")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || item
                    .get("requiresMature")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            visible && (allow_mature || !mature)
        });
        Ok(SearchResult {
            items: interleave_by_kind(items),
            providers,
        })
    }
}

/// Stable cache key for one provider request. The URL and headers (which may
/// carry credentials) are hashed so secrets never appear in the cache table.
fn cache_key(provider: &str, url: &str, headers: &[(String, String)]) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(provider.as_bytes());
    hasher.update(b"\n");
    hasher.update(url.as_bytes());
    for (name, value) in headers {
        hasher.update(b"\n");
        hasher.update(name.to_ascii_lowercase().as_bytes());
        hasher.update(b":");
        hasher.update(value.as_bytes());
    }
    let digest = hasher.finalize();
    let hex: String = digest.iter().take(16).map(|byte| format!("{byte:02x}")).collect();
    format!("catalog:{provider}:{hex}")
}

fn cache_get(db: &crate::db::Db, key: &str, now: i64, ttl: i64) -> Option<Value> {
    db.write(|conn| {
        let value = crate::web_media::MetadataCache::new(conn)
            .ok()
            .and_then(|cache| cache.get(key, now, ttl).ok().flatten());
        Ok(value)
    })
    .ok()
    .flatten()
}

fn cache_put(db: &crate::db::Db, key: &str, value: &Value, now: i64, ttl: i64) {
    let _ = db.write(|conn| {
        if let Ok(cache) = crate::web_media::MetadataCache::new(conn) {
            let _ = cache.put(key, value, now, ttl);
        }
        Ok(())
    });
}

pub fn map_http_error(provider: &str, status: u16) -> CatalogError {
    match (provider, status) {
        ("tmdb", 401 | 403) => CatalogError::RejectedCredential,
        ("tmdb", 429) => CatalogError::Busy,
        ("tmdb", 500 | 502 | 503 | 504) => CatalogError::Unreachable,
        _ => CatalogError::ProviderUnavailable,
    }
}

pub fn plain(value: impl AsRef<str>) -> String {
    let source: String = value.as_ref().chars().take(15_000).collect();
    let mut text = String::new();
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '<' {
            for next in chars.by_ref() {
                if next == '>' {
                    break;
                }
            }
            text.push(' ');
        } else if ch == '&' {
            let mut entity = String::new();
            while let Some(&next) = chars.peek() {
                if next == ';' {
                    chars.next();
                    break;
                }
                if entity.len() >= 12 || next.is_whitespace() || next == '<' {
                    entity.clear();
                    break;
                }
                entity.push(next);
                chars.next();
            }
            match decode_entity(&entity) {
                Some(decoded) => text.push(decoded),
                None => {
                    text.push('&');
                    text.push_str(&entity);
                    if !entity.is_empty() {
                        text.push(';');
                    }
                }
            }
        } else {
            text.push(ch);
        }
    }
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(5_000)
        .collect()
}

fn decode_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" | "#39" => Some('\''),
        "nbsp" => Some(' '),
        value if value.starts_with("#x") || value.starts_with("#X") => {
            u32::from_str_radix(&value[2..], 16)
                .ok()
                .and_then(char::from_u32)
        }
        value if value.starts_with('#') => value[1..].parse::<u32>().ok().and_then(char::from_u32),
        _ => None,
    }
}

pub fn destination(item: &Value) -> String {
    match item.get("kind").and_then(Value::as_str).unwrap_or("") {
        "book" => "Books".to_string(),
        "audiobook" => "Audiobooks".to_string(),
        "manga" => "Manga".to_string(),
        "manhwa" => "Manhwa".to_string(),
        "comic" => "Comics".to_string(),
        "webtoon" => "Webtoons".to_string(),
        _ => video_destination(item),
    }
}

pub fn r#ref(item: &Value) -> String {
    format!(
        "{}:{}:{}",
        item.get("provider").and_then(Value::as_str).unwrap_or(""),
        item.get("kind").and_then(Value::as_str).unwrap_or(""),
        value_as_text(item.get("providerId"))
    )
}

pub fn catalog_ref(item: &Value) -> String {
    r#ref(item)
}

fn value_as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Number(value)) => value.to_string(),
        Some(Value::Bool(value)) => value.to_string(),
        _ => String::new(),
    }
}

pub fn is_western_comic(document: &Value) -> bool {
    let subjects: Vec<String> = document
        .get("subject")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|value| value.as_str().map(str::to_lowercase))
        .filter(|value| !value.starts_with("nyt:"))
        .collect();
    let classifications: Vec<&str> = document
        .get("ddc")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .collect();
    if classifications
        .iter()
        .any(|value| value.starts_with("741.5952"))
        || subjects
            .iter()
            .any(|value| ASIAN_COMIC_SUBJECT.is_match(value))
        || classifications.iter().any(|value| value.starts_with('8'))
    {
        return false;
    }
    classifications
        .iter()
        .any(|value| value.starts_with("741.5"))
        && subjects.iter().any(|value| COMIC_SUBJECT.is_match(value))
}

pub(crate) fn normalize_video(row: &Value, forced_kind: Option<&str>) -> Option<Value> {
    let source_kind = forced_kind.or_else(|| row.get("media_type").and_then(Value::as_str))?;
    if !matches!(source_kind, "movie" | "tv")
        || row.get("adult").and_then(Value::as_bool).unwrap_or(false)
    {
        return None;
    }
    let anime = source_kind == "tv"
        && row.get("original_language").and_then(Value::as_str) == Some("ja")
        && row
            .get("genre_ids")
            .and_then(Value::as_array)
            .is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(16)));
    let kind = if anime { "anime" } else { source_kind };
    let id = value_as_text(row.get("id"));
    if id.is_empty() {
        return None;
    }
    let title = row
        .get("title")
        .and_then(Value::as_str)
        .or_else(|| row.get("name").and_then(Value::as_str))
        .unwrap_or("Untitled");
    let date = row
        .get("release_date")
        .and_then(Value::as_str)
        .or_else(|| row.get("first_air_date").and_then(Value::as_str))
        .unwrap_or("");
    let year: String = date.chars().take(4).collect();
    let cover = row
        .get("poster_path")
        .and_then(Value::as_str)
        .map(|path| format!("https://image.tmdb.org/t/p/w342{path}"));
    let backdrop = row
        .get("backdrop_path")
        .and_then(Value::as_str)
        .map(|path| format!("https://image.tmdb.org/t/p/w1280{path}"));
    let mut aliases = Vec::new();
    for field in ["original_title", "original_name"] {
        if let Some(value) = row.get(field).and_then(Value::as_str) {
            if !aliases.iter().any(|current| current == value) {
                aliases.push(value.to_string());
            }
        }
    }
    let item = json!({
        "provider":"tmdb", "providerId":id, "kind":kind, "title":title, "year":year,
        "cover":cover, "backdrop":backdrop, "description":plain(row.get("overview").and_then(Value::as_str).unwrap_or("")),
        "rating":row.get("vote_average").and_then(Value::as_f64).unwrap_or(0.0),
        "language":row.get("original_language").cloned().unwrap_or(Value::Null),
        "genreIds":row.get("genre_ids").cloned().unwrap_or_else(|| json!([])),
        "aliases":aliases, "sourceKind":source_kind
    });
    let mut item = tmdb_fields(&item, row, false);
    let reference = r#ref(&item);
    let target = destination(&item);
    let object = item.as_object_mut()?;
    object.insert("ref".to_string(), json!(reference));
    object.insert("destination".to_string(), json!(target));
    Some(item)
}

fn normalize_book(row: &Value, kind: &str) -> Option<Value> {
    let identity = row
        .get("key")
        .and_then(Value::as_str)
        .unwrap_or("")
        .strip_prefix("/works/")
        .unwrap_or_else(|| row.get("key").and_then(Value::as_str).unwrap_or(""));
    if !WORK_ID.is_match(identity) {
        return None;
    }
    let editions = row
        .get("editions")
        .and_then(|value| value.get("docs"))
        .and_then(Value::as_array);
    let edition = editions.and_then(|items| {
        items.iter().find(|item| {
            item.get("language")
                .and_then(Value::as_array)
                .is_some_and(|values| values.iter().any(|value| value.as_str() == Some("eng")))
        })
    });
    let title = edition
        .and_then(|item| item.get("title"))
        .and_then(Value::as_str)
        .or_else(|| row.get("title").and_then(Value::as_str))
        .unwrap_or("Untitled");
    let cover = edition
        .and_then(|item| item.get("cover_i"))
        .and_then(Value::as_i64)
        .or_else(|| row.get("cover_i").and_then(Value::as_i64));
    let authors = array_strings(row.get("author_name"), 5);
    let subjects = array_strings(row.get("subject"), 40);
    let isbns = edition
        .map(|item| array_strings(item.get("isbn"), 4))
        .unwrap_or_default();
    let year = row
        .get("first_publish_year")
        .map(|value| value_as_text(Some(value)))
        .unwrap_or_default();
    let edition_id = edition
        .and_then(|item| item.get("key"))
        .cloned()
        .unwrap_or(Value::Null);
    let mut aliases = Vec::new();
    for value in [
        row.get("title").and_then(Value::as_str),
        edition
            .and_then(|item| item.get("title"))
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    {
        if value != title && !aliases.iter().any(|current| current == value) {
            aliases.push(value.to_string());
        }
    }
    let mut item = json!({
        "provider":"openlibrary", "providerId":identity, "kind":kind, "title":title,
        "authors":authors, "year":year, "cover":cover.map(|id| format!("https://covers.openlibrary.org/b/id/{id}-M.jpg")),
        "description":"", "rating":0, "language":"en", "subjects":subjects,
        "editionId":edition_id, "isbn":isbns, "aliases":aliases
    });
    let reference = r#ref(&item);
    let target = destination(&item);
    let object = item.as_object_mut()?;
    object.insert("ref".to_string(), json!(reference));
    object.insert("destination".to_string(), json!(target));
    Some(item)
}

fn array_strings(value: Option<&Value>, limit: usize) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(limit)
        .map(str::to_string)
        .collect()
}

fn interleave_by_kind(items: Vec<Value>) -> Vec<Value> {
    let mut order = Vec::<String>::new();
    let mut groups = Vec::<VecDeque<Value>>::new();
    for item in items {
        let kind = item
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let index = order
            .iter()
            .position(|value| value == &kind)
            .unwrap_or_else(|| {
                order.push(kind);
                groups.push(VecDeque::new());
                groups.len() - 1
            });
        groups[index].push_back(item);
    }
    let mut result = Vec::new();
    while groups.iter().any(|group| !group.is_empty()) {
        for group in &mut groups {
            if let Some(item) = group.pop_front() {
                result.push(item);
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    #[derive(Default)]
    struct FixtureTransport {
        responses: Mutex<Vec<Result<HttpResponse, TransportError>>>,
        requests: Mutex<Vec<HttpRequest>>,
    }

    impl FixtureTransport {
        fn from_json(value: serde_json::Value) -> Self {
            Self {
                responses: Mutex::new(vec![Ok(HttpResponse {
                    status: 200,
                    body: value.to_string(),
                })]),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl CatalogTransport for FixtureTransport {
        fn execute(&self, request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            self.requests.lock().unwrap().push(request.clone());
            self.responses.lock().unwrap().remove(0)
        }
    }

    #[test]
    fn helpers_match_catalog_contract() {
        assert_eq!(
            plain("<p>Hello <b>world</b> &amp; friends</p>"),
            "Hello world & friends"
        );
        assert_eq!(plain("a   b\n c"), "a b c");
        let book = json!({"provider":"openlibrary","providerId":"OL1W","kind":"book"});
        assert_eq!(destination(&book), "Books");
        assert_eq!(catalog_ref(&book), "openlibrary:book:OL1W");
        assert_eq!(destination(&json!({"kind":"anime"})), "Anime");
    }

    #[test]
    fn tmdb_fixture_normalizes_movie_and_filters_adult() {
        let transport = Arc::new(FixtureTransport::from_json(json!({"results":[
            {"id":11,"media_type":"movie","title":"Arrival","original_title":"L'Arrivée","release_date":"2016-11-11","poster_path":"/p.jpg","backdrop_path":"/b.jpg","overview":"<b>First contact</b>","vote_average":7.6,"original_language":"en","genre_ids":[18,878],"adult":false,"origin_country":["US"]},
            {"id":12,"media_type":"movie","title":"Hidden","adult":true}
        ]})));
        let catalog = Catalog::with_transport("v3-key".into(), transport.clone());
        let rows = catalog.video_search("arrival", "all").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], "tmdb");
        assert_eq!(rows[0]["providerId"], "11");
        assert_eq!(rows[0]["kind"], "movie");
        assert_eq!(rows[0]["cover"], "https://image.tmdb.org/t/p/w342/p.jpg");
        assert_eq!(rows[0]["description"], "First contact");
        assert_eq!(rows[0]["genreIds"], json!([18, 878]));
        assert_eq!(rows[0]["originCountries"], json!(["US"]));
        assert_eq!(rows[0]["aliases"], json!(["L'Arrivée"]));
        assert_eq!(rows[0]["ref"], "tmdb:movie:11");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert!(request.url.contains("/search/multi"));
        assert!(request.url.contains("api_key=v3-key"));
        assert!(request.url.contains("include_adult=false"));
    }

    #[test]
    fn tmdb_bearer_and_anime_normalization_match_python() {
        let transport = Arc::new(FixtureTransport::from_json(json!({"results":[
            {"id":7,"media_type":"tv","name":"Anime","first_air_date":"2020-01-01","original_language":"ja","genre_ids":[16],"adult":false},
            {"id":8,"media_type":"tv","name":"Drama","original_language":"ja","genre_ids":[18],"adult":false}
        ]})));
        let catalog = Catalog::with_transport("a.b.c".into(), transport.clone());
        let rows = catalog.video_search("anime", "anime").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["kind"], "anime");
        assert_eq!(rows[0]["destination"], "Anime");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert_eq!(
            request
                .headers
                .iter()
                .find(|(k, _)| k == "Authorization")
                .unwrap()
                .1,
            "Bearer a.b.c"
        );
        assert!(!request.url.contains("api_key="));
    }

    #[test]
    fn openlibrary_fixture_normalizes_books_and_comic_evidence() {
        let fixture = json!({"docs":[
            {"key":"/works/OL123W","title":"Novel","author_name":["A"],"first_publish_year":1999,"cover_i":10,"subject":["Fiction"],"editions":{"docs":[{"key":"OL1M","title":"English Novel","language":["eng"],"cover_i":20,"isbn":["1","2"]}]}},
            {"key":"/works/not-valid","title":"Bad"}
        ]});
        let transport = Arc::new(FixtureTransport::from_json(fixture));
        let catalog = Catalog::with_transport(String::new(), transport.clone());
        let rows = catalog.book_search("novel", "book").unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["provider"], "openlibrary");
        assert_eq!(rows[0]["providerId"], "OL123W");
        assert_eq!(rows[0]["title"], "English Novel");
        assert_eq!(rows[0]["editionId"], "OL1M");
        assert_eq!(
            rows[0]["cover"],
            "https://covers.openlibrary.org/b/id/20-M.jpg"
        );
        assert_eq!(rows[0]["destination"], "Books");
        let request = transport.requests.lock().unwrap()[0].clone();
        assert!(request.url.contains("openlibrary"));
        assert!(request.url.contains("fields="));
    }

    #[test]
    fn comic_classifier_requires_graphic_class_and_subject() {
        assert!(is_western_comic(
            &json!({"ddc":["741.5"],"subject":["Comic books"]})
        ));
        assert!(!is_western_comic(
            &json!({"ddc":["741.5"],"subject":["Manga"]})
        ));
        assert!(!is_western_comic(
            &json!({"ddc":["813.6","741.5"],"subject":["Graphic novels"]})
        ));
        assert!(!is_western_comic(&json!({"subject":["Comics"]})));
    }

    #[test]
    fn errors_keep_tmdb_unavailable_reasons() {
        assert_eq!(
            map_http_error("tmdb", 401),
            CatalogError::RejectedCredential
        );
        assert_eq!(
            map_http_error("tmdb", 403),
            CatalogError::RejectedCredential
        );
        assert_eq!(map_http_error("tmdb", 429), CatalogError::Busy);
        assert_eq!(map_http_error("tmdb", 503), CatalogError::Unreachable);
        assert_eq!(
            map_http_error("openlibrary", 429),
            CatalogError::ProviderUnavailable
        );
        assert_eq!(CatalogError::ProviderUnavailable.reason(), None);
        assert_eq!(CatalogError::Unreachable.reason(), Some("tmdb_unreachable"));
        assert_eq!(
            Catalog::new(String::new())
                .video_search("x", "movie")
                .unwrap_err(),
            CatalogError::MissingCredential
        );
    }

    #[test]
    fn all_search_interleaves_enabled_kinds_and_reports_providers() {
        let transport = Arc::new(FixtureTransport {
            responses: Mutex::new(vec![
                Ok(HttpResponse {
                    status: 200,
                    body:
                        json!({"results":[{"id":1,"media_type":"movie","title":"M","adult":false}]})
                            .to_string(),
                }),
                Ok(HttpResponse {
                    status: 200,
                    body: json!({"docs":[{"key":"/works/OL1W","title":"B"}]}).to_string(),
                }),
            ]),
            requests: Mutex::new(Vec::new()),
        });
        let catalog = Catalog::with_transport("key".into(), transport);
        let result = catalog
            .search("x", "all", false, Some(&["movie", "book"]))
            .unwrap();
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0]["kind"], "movie");
        assert_eq!(result.items[1]["kind"], "book");
        assert_eq!(result.providers.len(), 2);
        assert!(result.providers.iter().all(|provider| provider.available));
    }

    #[derive(Default)]
    struct CountingTransport {
        calls: std::sync::atomic::AtomicUsize,
        fail_first: std::sync::atomic::AtomicBool,
    }

    impl CatalogTransport for CountingTransport {
        fn execute(&self, _request: &HttpRequest) -> Result<HttpResponse, TransportError> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if self.fail_first.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Err(TransportError::Unreachable);
            }
            Ok(HttpResponse {
                status: 200,
                body: json!({"results":[{"id":1,"media_type":"movie","title":format!("Dune {n}"),"adult":false}]}).to_string(),
            })
        }
    }

    fn cache_db() -> (tempfile::TempDir, Arc<crate::db::Db>) {
        let dir = tempfile::tempdir().unwrap();
        let db = crate::db::Db::open(dir.path().join("cache.sqlite3")).unwrap();
        (dir, Arc::new(db))
    }

    fn cache_count(db: &crate::db::Db) -> i64 {
        let conn = db.read().unwrap();
        let ttl = crate::outbound::current().cache_ttl();
        crate::web_media::MetadataCache::new(&conn)
            .unwrap()
            .count(now_secs() as i64, ttl)
            .unwrap()
    }

    #[test]
    fn catalog_cache_reuses_responses_until_cleared() {
        let (_guard, _restore) = crate::outbound::lock_for_test();
        crate::outbound::install(crate::outbound::Outbound::default());
        let (_dir, db) = cache_db();
        let transport = Arc::new(CountingTransport::default());
        let catalog = Catalog::with_transport("tmdb-secret-token".into(), transport.clone())
            .with_http_base("http://catalog.test/3")
            .with_cache(db.clone());
        let first = catalog.video_search("dune", "movie").unwrap();
        let second = catalog.video_search("dune", "movie").unwrap();
        assert_eq!(first[0]["title"], "Dune 1");
        assert_eq!(second[0]["title"], "Dune 1");
        assert_eq!(transport.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(cache_count(&db), 1);
        let conn = db.read().unwrap();
        let key: String = conn
            .query_row("SELECT cache_key FROM web_metadata_cache LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(key.starts_with("catalog:tmdb:"));
        assert!(!key.contains("tmdb-secret-token"));
        assert_eq!(crate::web_media::MetadataCache::new(&conn).unwrap().clear().unwrap(), 1);
        drop(conn);
        assert_eq!(cache_count(&db), 0);
        let third = catalog.video_search("dune", "movie").unwrap();
        assert_eq!(third[0]["title"], "Dune 2");
        assert_eq!(transport.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn catalog_cache_expires_after_the_configured_lifetime() {
        let (_guard, _restore) = crate::outbound::lock_for_test();
        crate::outbound::install(crate::outbound::Outbound {
            cache_seconds: 1,
            ..crate::outbound::Outbound::default()
        });
        let (_dir, db) = cache_db();
        let transport = Arc::new(CountingTransport::default());
        let catalog = Catalog::with_transport("token".into(), transport.clone())
            .with_http_base("http://catalog.test/3")
            .with_cache(db.clone());
        catalog.video_search("dune", "movie").unwrap();
        assert_eq!(transport.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let value = catalog.video_search("dune", "movie").unwrap();
        assert_eq!(value[0]["title"], "Dune 2");
        assert_eq!(transport.calls.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn catalog_cache_does_not_store_failed_fetches() {
        let (_guard, _restore) = crate::outbound::lock_for_test();
        crate::outbound::install(crate::outbound::Outbound::default());
        let (_dir, db) = cache_db();
        let transport = Arc::new(CountingTransport {
            calls: Default::default(),
            fail_first: true.into(),
        });
        let catalog = Catalog::with_transport("token".into(), transport.clone())
            .with_http_base("http://catalog.test/3")
            .with_cache(db.clone());
        assert!(catalog.video_search("dune", "movie").is_err());
        assert_eq!(cache_count(&db), 0);
        assert_eq!(catalog.video_search("dune", "movie").unwrap()[0]["title"], "Dune 2");
        assert_eq!(cache_count(&db), 1);
    }
}
