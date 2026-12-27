//! Sonarr/Radarr v3 API compatibility surface.
//!
//! Lets Sonarr/Radarr (and tools that speak their API) read Stories on Hand's
//! requested movies and shows, monitored episodes, queue and history. The
//! endpoints are read-only: SOH remains the source of truth and nothing here
//! can add requests, trigger downloads or modify the library.

use std::collections::BTreeMap;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

fn catalog_rows(conn: &Connection, kinds: &[&str]) -> Vec<(i64, i64, String, String, Value, Option<String>, String)> {
    let placeholders = kinds.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let identity = if conn.prepare("SELECT provider,provider_id FROM catalog LIMIT 0").is_ok() {
        "c.provider,CAST(c.provider_id AS TEXT)"
    } else { "NULL,NULL" };
    let sql = format!(
        "SELECT r.id, c.id, c.kind, c.title, c.metadata, (SELECT state FROM request_state s WHERE s.request_id=r.id), r.created_at, {identity}
         FROM request r JOIN catalog c ON c.id=r.catalog_id WHERE c.kind IN ({placeholders}) ORDER BY r.id"
    );
    let Ok(mut statement) = conn.prepare(&sql) else {
        return Vec::new();
    };
    let params: Vec<&dyn rusqlite::ToSql> = kinds.iter().map(|kind| kind as &dyn rusqlite::ToSql).collect();
    let rows = statement
        .query_map(params.as_slice(), |row| {
            let metadata_text: String = row.get(4).unwrap_or_else(|_| "{}".into());
            let mut metadata = serde_json::from_str::<Value>(&metadata_text).unwrap_or_else(|_| json!({}));
            let provider: Option<String> = row.get(7)?;
            let key: Option<String> = row.get(8)?;
            if let (Some(name), Some(identity), Some(fields)) = (provider, key, metadata.as_object_mut()) {
                let field = match name.as_str() { "tmdb" => Some("tmdbId"), "tvdb" => Some("tvdbId"), _ => None };
                if let (Some(field), Ok(id)) = (field, identity.parse::<i64>()) {
                    if id > 0 { fields.insert(field.to_string(), json!(id)); }
                }
            }
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                metadata,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, String>(6).unwrap_or_default(),
            ))
        })
        .map(|rows| rows.filter_map(Result::ok).collect::<Vec<_>>())
        .unwrap_or_default();
    rows
}

fn meta_str(metadata: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = metadata.get(*key) {
            if let Some(text) = value.as_str() {
                if !text.trim().is_empty() {
                    return text.trim().to_string();
                }
            }
            if let Some(number) = value.as_i64() {
                return number.to_string();
            }
        }
    }
    String::new()
}

fn meta_i64(metadata: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        match metadata.get(*key) {
            Some(Value::Number(number)) => {
                if let Some(value) = number.as_i64() {
                    return Some(value);
                }
            }
            Some(Value::String(text)) => {
                if let Ok(value) = text.trim().parse::<i64>() {
                    return Some(value);
                }
            }
            _ => {}
        }
    }
    None
}

fn year_of(metadata: &Value) -> i64 {
    meta_i64(metadata, &["year", "releaseYear"]).unwrap_or(0)
}

fn slugify(title: &str, id: i64) -> String {
    let slug: String = title
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>();
    let trimmed = slug.trim_matches('-').replace("--", "-");
    if trimmed.is_empty() {
        format!("soh-{id}")
    } else {
        format!("{trimmed}-{id}")
    }
}

fn status_flags(state: &Option<String>) -> (bool, bool) {
    let state = state.as_deref().unwrap_or("");
    let monitored = !matches!(state, "removed" | "deleted" | "cancelled" | "canceled" | "declined");
    let available = matches!(state, "available" | "completed" | "imported" | "fulfilled");
    (monitored, available)
}

fn image_list(metadata: &Value) -> Vec<Value> {
    let mut images = Vec::new();
    for key in ["poster", "backdrop", "fanart", "posterUrl", "backdropUrl"] {
        if let Some(url) = metadata.get(key).and_then(Value::as_str) {
            if url.starts_with("http") {
                let cover = if key.contains("poster") { "poster" } else { "fanart" };
                images.push(json!({"coverType": cover, "url": url, "remoteUrl": url}));
            }
        }
    }
    images
}

fn quality_profile_id(conn: &Connection, kind: &str) -> Value {
    let from_default: Option<i64> = conn
        .query_row("SELECT profile_id FROM profile_default WHERE kind=?", [kind], |row| row.get(0))
        .ok();
    if let Some(id) = from_default {
        return json!(id);
    }
    let fallback: Option<i64> = conn
        .query_row("SELECT id FROM quality_profile ORDER BY id LIMIT 1", [], |row| row.get(0))
        .ok();
    match fallback {
        Some(id) => json!(id),
        None => json!(1),
    }
}

pub fn system_status() -> Value {
    json!({
        "appName": "Stories on Hand",
        "instanceName": "Stories on Hand",
        "version": env!("CARGO_PKG_VERSION"),
        "branch": "soh-v3",
        "isProduction": true,
        "isDocker": false,
        "startTime": chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        "osName": "linux",
        "authentication": "none"
    })
}

pub fn quality_profiles(conn: &Connection) -> Value {
    let Ok(mut statement) = conn.prepare("SELECT id, name, description, media_types FROM quality_profile ORDER BY id") else {
        return json!([]);
    };
    let rows: Vec<Value> = statement
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let name: String = row.get(1)?;
            let description: String = row.get(2)?;
            Ok(json!({
                "id": id,
                "name": name,
                "description": description,
                "upgradeAllowed": false,
                "cutoff": 1,
                "items": [{"quality": {"id": 1, "name": "Any", "source": "unknown", "resolution": 0}, "items": [], "allowed": true}],
                "minFormatScore": 0,
                "cutoffFormatScore": 0,
                "minUpgradeFormatScore": 1,
                "formatItems": [],
                "language": {"id": 1, "name": "Any"}
            }))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    Value::Array(rows)
}

pub fn language_profiles() -> Value {
    json!([{"id": 1, "name": "Any", "nameLower": "any", "upgradeAllowed": false, "cutoff": 0, "languages": [], "language": {"id": 1, "name": "Any"}}])
}

pub fn root_folders(conn: &Connection) -> Value {
    let Ok(mut statement) = conn.prepare("SELECT id, name, path, kind FROM library_folder ORDER BY id") else {
        return json!([]);
    };
    let rows: Vec<Value> = statement
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let name: String = row.get(1)?;
            let path: String = row.get(2)?;
            let accessible = std::path::Path::new(&path).is_dir();
            Ok(json!({
                "id": id,
                "name": name,
                "path": path,
                "accessible": accessible,
                "freeSpace": 0,
                "unmappedFolders": [],
                "defaultQualityProfileId": 1,
                "defaultMetadataProfileId": 1,
                "isCalibreLibrary": false
            }))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    json!(rows)
}

pub fn tags(conn: &Connection) -> Value {
    let mut labels: Vec<String> = Vec::new();
    if let Ok(mut statement) = conn.prepare("SELECT routing_tags FROM library_folder") {
        if let Ok(rows) = statement.query_map([], |row| row.get::<_, String>(0)) {
            for text in rows.filter_map(Result::ok) {
                if let Ok(Value::Array(values)) = serde_json::from_str::<Value>(&text) {
                    for value in values {
                        if let Some(label) = value.as_str() {
                            if !labels.iter().any(|l| l == label) {
                                labels.push(label.to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    labels.sort();
    Value::Array(
        labels
            .into_iter()
            .enumerate()
            .map(|(index, label)| json!({"id": index as i64 + 1, "label": label}))
            .collect(),
    )
}

pub fn indexers(conn: &Connection) -> Value {
    let raw: Option<String> = conn
        .query_row("SELECT value FROM engine_setting WHERE key='native-indexers'", [], |row| row.get(0))
        .ok();
    let rows: Vec<Value> = raw
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| value.as_array().cloned())
        .unwrap_or_default();
    indexers_from(&rows)
}

pub fn indexers_from(rows_in: &[Value]) -> Value {
    let rows: Vec<Value> = rows_in
        .iter()
        .filter_map(|row| {
            let id = row.get("id").and_then(Value::as_i64)?;
            let kind = row.get("kind").and_then(Value::as_str).unwrap_or("newznab");
            Some(json!({
                "id": id,
                "name": row.get("name").cloned().unwrap_or(json!("Indexer")),
                "implementation": if kind == "cardigann" { "Cardigann" } else if kind == "torznab" { "Torznab" } else { "Newznab" },
                "implementationName": row.get("name").cloned().unwrap_or(json!("Indexer")),
                "configContract": if kind == "cardigann" { "CardigannSettings" } else if kind == "torznab" { "TorznabSettings" } else { "NewznabSettings" },
                "priority": row.get("priority").cloned().unwrap_or(json!(25)),
                "enable": row.get("enabled").and_then(Value::as_bool).unwrap_or(true),
                "protocol": if kind == "newznab" { "usenet" } else { "torrent" },
                "privacy": "private",
                "enableRss": true,
                "enableAutomaticSearch": true,
                "enableInteractiveSearch": true,
                "supportsRss": true,
                "supportsSearch": true,
                "tags": [],
                "fields": [
                    {"name": "baseUrl", "value": row.get("url").cloned().unwrap_or(json!(""))},
                    {"name": "apiKey", "value": ""},
                    {"name": "categories", "value": []}
                ]
            }))
        })
        .collect();
    Value::Array(rows)
}

// Explicit title policy bounds every view; a request-specific season or
// episode selection can narrow it, but cannot turn a disabled title back on.
fn title_monitored(conn: &Connection, catalog_id: i64, state: &Option<String>) -> bool {
    status_flags(state).0 && match crate::monitor::get(conn, catalog_id) {
        Ok(Some((policy, _))) => policy != "none",
        Ok(None) => true,
        Err(_) => false,
    }
}

fn scope_monitored(policy: Option<&Value>, season: i64, episode: Option<i64>) -> bool {
    let Some(policy) = policy else { return true };
    if policy.get("mode").is_some() || policy.get("episodes").is_some() || policy.get("excludedEpisodes").is_some() {
        return crate::seasons::includes(Some(policy), season, episode);
    }
    season_monitored(policy, season)
}

pub fn movies(conn: &Connection) -> Value {
    let rows = catalog_rows(conn, &["movie"]);
    let profile_id = quality_profile_id(conn, "movie");
    let root: String = conn
        .query_row("SELECT path FROM library_folder WHERE kind IN ('movie','movies') ORDER BY id LIMIT 1", [], |row| row.get(0))
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(request_id, catalog_id, _kind, title, metadata, state, created)| {
            movie_item(title_monitored(conn, catalog_id, &state), root.clone(), profile_id.clone(), request_id, catalog_id, title, metadata, state, created)
        })
        .collect();
    Value::Array(items)
}

fn movie_item(
    monitored: bool,
    root: String,
    profile_id: Value,
    request_id: i64,
    catalog_id: i64,
    title: String,
    metadata: Value,
    state: Option<String>,
    created: String,
) -> Value {
    let (_, available) = status_flags(&state);
    let tmdb = meta_i64(&metadata, &["tmdbId", "tmdb_id"]);
    let imdb = meta_str(&metadata, &["imdbId", "imdb_id"]);
    json!({
                "id": request_id,
                "title": title,
                "originalTitle": metadata.get("originalTitle").and_then(Value::as_str).unwrap_or(&title),
                "originalLanguage": {"id": 1, "name": "English"},
                "alternateTitles": [],
                "secondaryYearSourceId": 0,
                "sortTitle": title.to_lowercase(),
                "sizeOnDisk": 0,
                "status": if available { "released" } else { "announced" },
                "overview": metadata.get("overview").and_then(Value::as_str).unwrap_or(""),
                "inCinemas": metadata.get("releaseDate").and_then(Value::as_str).unwrap_or(""),
                "physicalRelease": metadata.get("physicalReleaseDate").and_then(Value::as_str).unwrap_or(""),
                "digitalRelease": metadata.get("digitalReleaseDate").or_else(|| metadata.get("streamingReleaseDate")).and_then(Value::as_str).unwrap_or(""),
                "images": image_list(&metadata),
                "year": year_of(&metadata),
                "hasFile": available,
                "youTubeTrailerId": "",
                "studio": metadata.get("studio").and_then(Value::as_str).unwrap_or(""),
                "path": if root.is_empty() { String::new() } else { format!("{}/{title} ({})", root.trim_end_matches('/'), year_of(&metadata)) },
                "qualityProfileId": profile_id,
                "monitored": monitored,
                "minimumAvailability": "released",
                "isAvailable": available,
                "folderName": if root.is_empty() { String::new() } else { format!("{}/{title} ({})", root.trim_end_matches('/'), year_of(&metadata)) },
                "runtime": meta_i64(&metadata, &["runtime"]).unwrap_or(0),
                "tmdbId": tmdb,
                "imdbId": imdb,
                "titleSlug": slugify(&title, catalog_id),
                "rootFolderPath": root,
                "folder": root,
                "certification": metadata.get("certification").and_then(Value::as_str).unwrap_or(""),
                "genres": metadata.get("genres").cloned().unwrap_or(json!([])),
                "ratings": {},
                "added": created,
                "addOptions": {"searchForMovie": false},
                "statistics": {"movieFileCount": 0, "sizeOnDisk": 0}
    })
}

pub fn series(conn: &Connection) -> Value {
    let rows = catalog_rows(conn, &["tv", "anime"]);
    let profile_id = quality_profile_id(conn, "tv");
    let root: String = conn
        .query_row("SELECT path FROM library_folder WHERE kind IN ('tv','anime') ORDER BY id LIMIT 1", [], |row| row.get(0))
        .unwrap_or_default();
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(request_id, catalog_id, _kind, title, metadata, state, created)| {
            let (_, available) = status_flags(&state);
            let monitored = title_monitored(conn, catalog_id, &state);
            let scope = monitored_seasons(conn, request_id);
            let seasons = episode_numbers(conn, catalog_id)
                .into_iter()
                .fold(BTreeMap::<i64, i64>::new(), |mut map, (season, _)| {
                    *map.entry(season).or_default() += 1;
                    map
                });
            let season_list: Vec<Value> = if seasons.is_empty() {
                vec![]
            } else {
                seasons
                    .into_iter()
                    .map(|(season, count)| {
                        json!({
                            "seasonNumber": season,
                            "monitored": monitored && scope_monitored(scope.as_ref(), season, None),
                            "statistics": {
                                "episodeFileCount": if available { count } else { 0 },
                                "episodeCount": count,
                                "totalEpisodeCount": count,
                                "sizeOnDisk": 0,
                                "percentOfEpisodes": if available { 100.0 } else { 0.0 }
                            }
                        })
                    })
                    .collect()
            };
            let season_list_len = season_list.len() as i64;
            let mut entry = json!({
                "id": request_id,
                "title": title,
                "alternateTitles": [],
                "sortTitle": title.to_lowercase(),
                "status": if available { "ended" } else { "continuing" },
                "ended": available,
                "overview": metadata.get("overview").and_then(Value::as_str).unwrap_or(""),
                "previousAiring": metadata.get("lastAirDate").and_then(Value::as_str).unwrap_or(""),
                "network": metadata.get("network").and_then(Value::as_str).unwrap_or(""),
                "airTime": "",
                "images": image_list(&metadata),
                "year": year_of(&metadata),
                "path": if root.is_empty() { String::new() } else { format!("{}/{title} ({})", root.trim_end_matches('/'), year_of(&metadata)) },
                "qualityProfileId": profile_id,
                "languageProfileId": 1,
                "seasonFolder": true,
                "monitored": monitored,
                "useSceneNumbering": false,
                "runtime": meta_i64(&metadata, &["runtime"]).unwrap_or(30),
                "tvdbId": meta_i64(&metadata, &["tvdbId", "tvdb_id"]),
                "tvRageId": 0,
                "tvMazeId": meta_i64(&metadata, &["tvMazeId"]).unwrap_or(0),
                "tmdbId": meta_i64(&metadata, &["tmdbId", "tmdb_id"]),
                "imdbId": meta_str(&metadata, &["imdbId", "imdb_id"])
            });
            let extra = json!({
                "firstAired": metadata.get("firstAirDate").and_then(Value::as_str).unwrap_or(""),
                "lastAired": metadata.get("lastAirDate").and_then(Value::as_str).unwrap_or(""),
                "seriesType": "standard",
                "cleanTitle": slugify(&title, catalog_id),
                "titleSlug": slugify(&title, catalog_id),
                "rootFolderPath": root,
                "folder": root,
                "certification": metadata.get("certification").and_then(Value::as_str).unwrap_or(""),
                "genres": metadata.get("genres").cloned().unwrap_or(json!([])),
                "tags": [],
                "added": created,
                "addOptions": {"searchForMissingEpisodes": false},
                "seasons": season_list,
                "statistics": {
                    "seasonCount": season_list_len,
                    "episodeFileCount": 0,
                    "episodeCount": season_list_len,
                    "totalEpisodeCount": season_list_len,
                    "sizeOnDisk": 0,
                    "percentOfEpisodes": 0.0
                }
            });
            if let (Some(target), Some(extra_map)) = (entry.as_object_mut(), extra.as_object()) {
                for (key, value) in extra_map {
                    target.insert(key.clone(), value.clone());
                }
            }
            if let Some(map) = entry.as_object_mut() {
                map.insert("nextAiring".to_string(), json!(next_airing(&metadata)));
            }
            entry
        })
        .collect();
    Value::Array(items)
}

/// Earliest future air date across a series' known episodes (`nextAiring` on
/// the upstream `/api/v3/series` item). Empty when nothing airs ahead.
fn next_airing(metadata: &Value) -> String {
    let today = crate::calendar::today_utc();
    episode_numbers_from_metadata(metadata)
        .into_iter()
        .filter_map(|(season, episode)| episode_air_date(metadata, season, episode))
        .filter(|date| date.as_str() > today.as_str())
        .min()
        .unwrap_or_default()
}

fn episode_numbers_from_metadata(metadata: &Value) -> Vec<(i64, i64)> {
    metadata
        .get("episodes")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|item| {
                    let season = item.get("season").and_then(Value::as_i64)?;
                    let episode = item.get("number").and_then(Value::as_i64)?;
                    Some((season, episode))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn episode_air_date(metadata: &Value, season: i64, episode: i64) -> Option<String> {
    let episodes = metadata.get("episodes").and_then(Value::as_array)?;
    episodes
        .iter()
        .find_map(|item| {
            if item.get("season").and_then(Value::as_i64) == Some(season)
                && item.get("number").and_then(Value::as_i64) == Some(episode)
            {
                item.get("airDate").and_then(Value::as_str).map(str::to_string)
            } else {
                None
            }
        })
}

fn episode_air_date_utc(metadata: &Value, season: i64, episode: i64) -> String {
    let episodes = metadata.get("episodes").and_then(Value::as_array);
    episodes
        .and_then(|list| {
            list.iter().find_map(|item| {
                if item.get("season").and_then(Value::as_i64) == Some(season)
                    && item.get("number").and_then(Value::as_i64) == Some(episode)
                {
                    item.get("airDateUtc").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
        })
        .unwrap_or_default()
}

fn episode_title(metadata: &Value, season: i64, episode: i64) -> String {
    let episodes = metadata.get("episodes").and_then(Value::as_array);
    episodes
        .and_then(|list| {
            list.iter().find_map(|item| {
                if item.get("season").and_then(Value::as_i64) == Some(season)
                    && item.get("number").and_then(Value::as_i64) == Some(episode)
                {
                    item.get("title").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
        })
        .unwrap_or_else(|| format!("S{season:02}E{episode:02}"))
}

fn in_window(date: &str, start: &str, end: &str) -> bool {
    let date = date.split('T').next().unwrap_or(date);
    if crate::calendar::parse_date(date).is_none()
        || crate::calendar::parse_date(start).is_none()
        || crate::calendar::parse_date(end).is_none()
    {
        return false;
    }
    date >= start && date <= end
}

/// Upstream `/api/v3/calendar` compatibility. Sonarr and Radarr share this one
/// route on the candidate, so the response contains both episode entries
/// (Sonarr clients) and movie entries (Radarr clients) whose release dates
/// fall inside the `[start, end]` window.
pub fn calendar(conn: &Connection, start: &str, end: &str, unmonitored: bool, include_series: bool) -> Value {
    let series_items = if include_series {
        series(conn).as_array().cloned().unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut out: Vec<Value> = Vec::new();
    for (request_id, catalog_id, _kind, title, metadata, state, created) in catalog_rows(conn, &["tv", "anime"]) {
        let (_, available) = status_flags(&state);
        let policy = monitored_seasons(conn, request_id);
        let enabled = title_monitored(conn, catalog_id, &state);
        let series_embed = if include_series {
            series_items
                .iter()
                .find(|item| item.get("id").and_then(Value::as_i64) == Some(request_id))
                .cloned()
        } else {
            None
        };
        let series_title = title.clone();
        for (season_number, episode_number) in episode_numbers(conn, catalog_id) {
            let monitored = enabled && scope_monitored(policy.as_ref(), season_number, Some(episode_number));
            if !monitored && !unmonitored {
                continue;
            }
            let Some(air_date) = episode_air_date(&metadata, season_number, episode_number) else {
                continue;
            };
            if !in_window(&air_date, start, end) {
                continue;
            }
            out.push(json!({
                "id": catalog_id * 100_000 + season_number * 1_000 + episode_number,
                "seriesId": request_id,
                "tvdbId": meta_i64(&metadata, &["tvdbId", "tvdb_id"]).unwrap_or(0),
                "seasonNumber": season_number,
                "seasonNumberRaw": season_number,
                "episodeNumber": episode_number,
                "title": episode_title(&metadata, season_number, episode_number),
                "airDate": air_date,
                "airDateUtc": episode_air_date_utc(&metadata, season_number, episode_number),
                "hasFile": available,
                "monitored": monitored,
                "unverifiedSceneNumbering": false,
                "seriesTitle": series_title,
                "series": series_embed.clone().unwrap_or(json!({
                    "id": request_id,
                    "title": title.clone(),
                    "tvdbId": meta_i64(&metadata, &["tvdbId", "tvdb_id"]).unwrap_or(0),
                    "year": year_of(&metadata)
                })),
                "added": created
            }));
        }
    }
    // Radarr-side movie releases in the same window.
    let profile_id = quality_profile_id(conn, "movie");
    let root: String = conn
        .query_row(
            "SELECT path FROM library_folder WHERE kind IN ('movie','movies') ORDER BY id LIMIT 1",
            [],
            |row| row.get(0),
        )
        .unwrap_or_default();
    for (request_id, catalog_id, _kind, title, metadata, state, created) in catalog_rows(conn, &["movie"]) {
        let monitored = title_monitored(conn, catalog_id, &state);
        if !monitored && !unmonitored {
            continue;
        }
        // Catalog metadata carries the flat keys used by the release-date
        // pipeline: `releaseDate` (cinema), `digitalReleaseDate`, `physicalReleaseDate`.
        let windows: [(&str, &[&str]); 3] = [
            ("inCinemas", &["releaseDate", "release_date", "theatricalReleaseDate"]),
            ("digitalRelease", &["digitalReleaseDate", "streamingReleaseDate"]),
            ("physicalRelease", &["physicalReleaseDate"]),
        ];
        let release = windows.iter().find_map(|(kind, keys)| {
            let date = keys.iter().find_map(|key| {
                metadata
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(|value| value.split('T').next().unwrap_or(value).to_string())
            })?;
            if in_window(&date, start, end) {
                Some((*kind, date))
            } else {
                None
            }
        });
        let Some((release_type, _)) = release else {
            continue;
        };
        let mut item = movie_item(monitored, root.clone(), profile_id.clone(), request_id, catalog_id, title, metadata, state, created);
        if let Some(map) = item.as_object_mut() {
            map.insert("calendarReleaseType".to_string(), json!(release_type));
        }
        out.push(item);
    }
    Value::Array(out)
}

fn episode_numbers(conn: &Connection, catalog_id: i64) -> Vec<(i64, i64)> {
    let Ok(mut statement) = conn.prepare("SELECT season, episode FROM episode_numbering WHERE catalog_id=? ORDER BY season, episode") else {
        return Vec::new();
    };
    statement
        .query_map([catalog_id], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)))
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default()
}

fn monitored_seasons(conn: &Connection, request_id: i64) -> Option<Value> {
    let policy: String = conn
        .query_row("SELECT policy FROM request_tv_scope WHERE request_id=?", [request_id], |row| row.get(0))
        .ok()?;
    serde_json::from_str::<Value>(&policy).ok()
}

fn season_monitored(policy: &Value, season: i64) -> bool {
    match policy {
        Value::String(text) => match text.as_str() {
            "all" | "future" => true,
            "first" => season == 1,
            "none" => false,
            _ => true,
        },
        Value::Array(list) => list.iter().any(|entry| {
            entry.as_i64() == Some(season)
                || entry.get("season").and_then(Value::as_i64) == Some(season)
                || entry.get("seasonNumber").and_then(Value::as_i64) == Some(season)
        }),
        Value::Object(map) => {
            if let Some(seasons) = map.get("seasons").and_then(Value::as_array) {
                return seasons.iter().any(|entry| {
                    entry.as_i64() == Some(season) || entry.get("seasonNumber").and_then(Value::as_i64) == Some(season)
                });
            }
            map.get("policy").is_some_and(|inner| season_monitored(inner, season)) || season == 1
        }
        _ => true,
    }
}

pub fn episodes(conn: &Connection, series_id: Option<i64>, season: Option<i64>) -> Value {
    let rows = catalog_rows(conn, &["tv", "anime"]);
    let mut out = Vec::new();
    for (request_id, catalog_id, _kind, title, metadata, state, created) in rows {
        if series_id.is_some_and(|wanted| wanted != request_id) {
            continue;
        }
        let (_, available) = status_flags(&state);
        let policy = monitored_seasons(conn, request_id);
        let enabled = title_monitored(conn, catalog_id, &state);
        for (season_number, episode_number) in episode_numbers(conn, catalog_id) {
            if season.is_some_and(|wanted| wanted != season_number) {
                continue;
            }
            let monitored = enabled && scope_monitored(policy.as_ref(), season_number, Some(episode_number));
            let origin = "SOH";
            out.push(json!({
                "id": catalog_id * 100_000 + season_number * 1_000 + episode_number,
                "seriesId": request_id,
                "tvdbId": meta_i64(&metadata, &["tvdbId", "tvdb_id"]).unwrap_or(0),
                "episodeFileId": 0,
                "seasonNumber": season_number,
                "seasonNumberRaw": season_number,
                "episodeNumber": episode_number,
                "unverifiedSceneNumbering": false,
                "seriesTitle": title.clone(),
                "title": format!("{title} S{season_number:02}E{episode_number:02}"),
                "airDate": metadata.get("firstAirDate").and_then(Value::as_str).unwrap_or(""),
                "airDateUtc": "",
                "overview": "",
                "hasFile": available,
                "monitored": monitored,
                "absoluteEpisodeNumber": episode_number,
                "unverifiedSceneNumbering": false,
                "series": {"id": request_id, "title": title, "titleSlug": slugify(&title, catalog_id)},
                "source": origin,
                "added": created
            }));
        }
    }
    Value::Array(out)
}

pub fn queue(conn: &Connection) -> Value {
    let Ok(mut statement) = conn.prepare(
        "SELECT j.id, j.request_id, j.catalog_id, j.state, j.progress, j.message, j.updated, c.title, j.selected_release
         FROM acquisition_job j LEFT JOIN catalog c ON c.id=j.catalog_id
         WHERE COALESCE(j.detached,0)=0 AND j.state IN ('queued','searching','downloading','paused','importing','held','uncertain')
         ORDER BY j.id",
    ) else {
        return json!({"page": 1, "pageSize": 50, "sortKey": "timeleft", "sortDirection": "ascending", "totalRecords": 0, "records": []});
    };
    let records: Vec<Value> = statement
        .query_map([], |row| {
            let id: i64 = row.get(0)?;
            let request_id: Option<i64> = row.get(1).ok();
            let catalog_id: i64 = row.get(2).unwrap_or(0);
            let state: String = row.get(3).unwrap_or_default();
            let progress: f64 = row.get(4).unwrap_or(0.0);
            let message: String = row.get(5).unwrap_or_default();
            let updated: String = row.get(6).unwrap_or_default();
            let title: Option<String> = row.get(7).ok();
            let release: Option<String> = row.get(8).ok();
            let release_title = release
                .as_deref()
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .and_then(|value| value.get("title").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_else(|| title.clone().unwrap_or_else(|| format!("Request {request_id:?}")));
            Ok(json!({
                "id": id,
                "movieId": request_id,
                "seriesId": request_id,
                "episodeId": catalog_id,
                "title": release_title,
                "status": match state.as_str() {
                    "downloading" => "downloading",
                    "importing" => "completed",
                    "paused" => "paused",
                    "held" | "uncertain" => "queued",
                    "queued" | "searching" => "queued",
                    _ => "queued"
                },
                "statusMessages": if message.is_empty() { json!([]) } else { json!([{"title": "SOH", "messages": [message]}]) },
                "size": 0,
                "sizeleft": ((1.0 - (progress / 100.0).clamp(0.0, 1.0)) * 0.0) as i64,
                "timeleft": "",
                "estimatedCompletionTime": updated,
                "protocol": "unknown",
                "downloadClient": "SOH",
                "indexer": "SOH",
                "outputPath": "",
                "downloadId": format!("soh-{id}"),
                "trackedDownloadStatus": if state == "held" || state == "uncertain" { "warning" } else { "ok" },
                "trackedDownloadState": "downloading",
                "added": updated
            }))
        })
        .map(|rows| rows.filter_map(Result::ok).collect())
        .unwrap_or_default();
    let total = records.len();
    json!({"page": 1, "pageSize": 50, "sortKey": "timeleft", "sortDirection": "ascending", "totalRecords": total, "records": records})
}

pub fn history(conn: &Connection) -> Value {
    let mut records: Vec<Value> = Vec::new();
    if let Ok(mut statement) = conn.prepare(
        "SELECT j.id, j.request_id, j.catalog_id, j.state, j.message, j.updated, c.title, c.kind
         FROM acquisition_job j LEFT JOIN catalog c ON c.id=j.catalog_id
         WHERE j.state IN ('imported','completed','failed') ORDER BY j.id DESC LIMIT 200",
    ) {
        if let Ok(rows) = statement.query_map([], |row| {
            let id: i64 = row.get(0)?;
            let request_id: Option<i64> = row.get(1).ok();
            let catalog_id: i64 = row.get(2).unwrap_or(0);
            let state: String = row.get(3).unwrap_or_default();
            let message: String = row.get(4).unwrap_or_default();
            let updated: String = row.get(5).unwrap_or_default();
            let title: Option<String> = row.get(6).ok();
            let kind: String = row.get(7).unwrap_or_default();
            Ok(json!({
                "id": id,
                "movieId": if kind == "movie" { json!(request_id) } else { Value::Null },
                "seriesId": if kind != "movie" { json!(request_id) } else { Value::Null },
                "episodeId": catalog_id,
                "sourceTitle": title.unwrap_or_default(),
                "quality": {"quality": {"id": 1, "name": "Any", "source": "unknown", "resolution": 0}},
                "languages": [],
                "date": updated,
                "eventType": if state == "failed" { "downloadFailed" } else { "downloadFolderImported" },
                "data": {"message": message},
                "downloadId": format!("soh-{id}")
            }))
        }) {
            records.extend(rows.filter_map(Result::ok));
        }
    }
    let total = records.len();
    json!({"page": 1, "pageSize": 200, "sortKey": "date", "sortDirection": "descending", "totalRecords": total, "records": records})
}

pub fn health(conn: &Connection) -> Value {
    let mut checks: Vec<Value> = Vec::new();
    if let Ok(mut statement) = conn.prepare("SELECT folder_id, kind FROM library_scan_only") {
        let _ = statement.query_map([], |row| row.get::<_, i64>(0)).map(|rows| rows.count());
    }
    let disconnected = indexers(conn)
        .as_array()
        .map(|rows| rows.iter().filter(|row| row.get("enable") != Some(&json!(true))).count())
        .unwrap_or(0);
    if disconnected > 0 {
        checks.push(json!({"source": "IndexerStatusCheck", "type": "warning", "message": format!("{disconnected} indexer(s) are disabled."), "wikiUrl": ""}));
    }
    Value::Array(checks)
}

pub fn empty_array() -> Value {
    Value::Array(Vec::new())
}

pub fn object_or_404(conn: &Connection, kind: &str, id: i64) -> Option<Value> {
    let list = match kind {
        "movie" => movies(conn),
        _ => series(conn),
    };
    list.as_array()
        .and_then(|rows| rows.iter().find(|row| row.get("id").and_then(Value::as_i64) == Some(id)))
        .cloned()
}

/// Live-event payload for a library change on an acquisition job, in the
/// Sonarr/Radarr SignalR `{"name","body":{"action","resource"}}` shape Bazarr's
/// feed handler consumes. `name` is `movie` or `series` and `resource` is the
/// same object the read-only `/api/v3` surface serves for the job's request.
/// Returns `None` when the job has no request row to describe yet.
pub fn library_event_for_job(conn: &Connection, job_id: i64, action: &str) -> Option<Value> {
    let (request_id, catalog_id, kind): (Option<i64>, i64, String) = conn
        .query_row(
            "SELECT j.request_id, j.catalog_id, c.kind FROM acquisition_job j JOIN catalog c ON c.id=j.catalog_id WHERE j.id=?1",
            [job_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok()?;
    library_event_payload(conn, request_id, catalog_id, &kind, action)
}

/// Same live-event payload keyed by a catalog item instead of an acquisition
/// job (used when a library title is removed).
pub fn library_event_for_catalog(conn: &Connection, catalog_id: i64, action: &str) -> Option<Value> {
    let kind: String = conn
        .query_row("SELECT kind FROM catalog WHERE id=?1", [catalog_id], |row| row.get(0))
        .ok()?;
    library_event_payload(conn, None, catalog_id, &kind, action)
}

fn library_event_payload(
    conn: &Connection,
    request_id: Option<i64>,
    catalog_id: i64,
    kind: &str,
    action: &str,
) -> Option<Value> {
    let request_id = request_id.or_else(|| {
        conn.query_row(
            "SELECT id FROM request WHERE catalog_id=?1 ORDER BY id LIMIT 1",
            [catalog_id],
            |row| row.get(0),
        )
        .ok()
    })?;
    let name = if kind == "movie" { "movie" } else { "series" };
    let resource = object_or_404(conn, name, request_id)?;
    Some(json!({
        "name": name,
        "body": {"action": action, "resource": resource}
    }))
}

/// SOH import list in the Radarr/Sonarr custom-list JSON shape, so Sonarr or
/// Radarr can also pull the requested library directly from SOH.
pub fn import_list(conn: &Connection, kind: &str) -> Value {
    let kinds: &[&str] = if kind == "movie" { &["movie"] } else { &["tv", "anime"] };
    let rows = catalog_rows(conn, kinds);
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(request_id, catalog_id, _kind, title, metadata, state, _created)| {
            let tmdb = meta_i64(&metadata, &["tmdbId", "tmdb_id"]).unwrap_or(0);
            let tvdb = meta_i64(&metadata, &["tvdbId", "tvdb_id"]).unwrap_or(0);
            let imdb = meta_str(&metadata, &["imdbId", "imdb_id"]);
            let monitored = title_monitored(conn, catalog_id, &state);
            let mut object = Map::new();
            object.insert("id".into(), json!(request_id));
            object.insert("title".into(), json!(title));
            object.insert("year".into(), json!(year_of(&metadata)));
            object.insert("overview".into(), json!(metadata.get("overview").and_then(Value::as_str).unwrap_or("")));
            object.insert("monitored".into(), json!(monitored));
            if kind == "movie" {
                object.insert("tmdbId".into(), json!(tmdb));
                object.insert("imdbId".into(), json!(imdb));
            } else {
                object.insert("tvdbId".into(), json!(tvdb));
                object.insert("tmdbId".into(), json!(tmdb));
                object.insert("seasons".into(), json!([{"seasonNumber": 1, "monitored": monitored}]));
            }
            object.insert("images".into(), json!(image_list(&metadata)));
            Value::Object(object)
        })
        .collect();
    json!({"name": "Stories on Hand", "kind": kind, "items": items})
}
