//! Service health, release search shaping, download identity validation,
//! recovery, and progress parsing ported from `storiesonhand_web/services.py`.
//! Credential values are only used for probes and never returned in results.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use regex::Regex;
use serde_json::{Value, json};
use url::Url;

/// Failures exposed by the download/search service boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServiceError {
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    SubmissionUncertain(String),
    #[error("{0}")]
    DownloadClientUnavailable(String),
    #[error("{0}")]
    DownloadNotPresent(String),
    #[error("{0}")]
    InvalidDownload(String),
    #[error("{0}")]
    DownloadLanguageMismatch(String),
    #[error("{0}")]
    ReadingTitleNotFound(String),
}

pub type ServiceResult<T> = std::result::Result<T, ServiceError>;

fn rejected(message: &str) -> ServiceError {
    ServiceError::Rejected(message.to_string())
}

/// Return the client's estimate in seconds only while it is transferring.
pub fn download_eta(client: &str, slot: &Value) -> Option<i64> {
    let value = if client == "sabnzbd" {
        if !slot
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| s.eq_ignore_ascii_case("downloading"))
        {
            return None;
        }
        let captures = Regex::new(r"^(\d{1,4}):([0-5]\d):([0-5]\d)$")
            .ok()?
            .captures(slot.get("timeleft")?.as_str()?)?;
        captures[1].parse::<i64>().ok()? * 3600
            + captures[2].parse::<i64>().ok()? * 60
            + captures[3].parse::<i64>().ok()?
    } else {
        let state = slot.get("state").and_then(Value::as_str)?;
        if !["downloading", "forcedDL", "metaDL", "forcedMetaDL"].contains(&state) {
            return None;
        }
        let eta = slot.get("eta")?;
        if !eta.is_i64() && !eta.is_u64() {
            return None;
        }
        let eta = eta.as_i64()?;
        if eta >= 8_640_000 {
            return None;
        }
        eta
    };
    (value > 0).then_some(value)
}

/// Allow magnets only for torrents and ordinary links only on the configured
/// provider origin. Embedded URL credentials are never accepted.
pub fn safe_link(provider: &Value, link: &str) -> bool {
    let Ok(parsed) = Url::parse(link) else {
        return false;
    };
    if parsed.scheme() == "magnet" {
        return provider.get("protocol").and_then(Value::as_str) == Some("torrent")
            && parsed
                .query_pairs()
                .any(|(key, value)| key == "xt" && !value.is_empty());
    }
    let Some(origin_text) = provider.get("url").and_then(Value::as_str) else {
        return false;
    };
    let Ok(origin) = Url::parse(origin_text) else {
        return false;
    };
    parsed.scheme() == origin.scheme()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str() == origin.host_str()
        && parsed.port_or_known_default() == origin.port_or_known_default()
}

fn valid_info_hash(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Verify either an owned per-job tag or a shared torrent hash.
pub fn matches_torrent(row: &Value, identity: &str, shared: bool) -> bool {
    let Some(row) = row.as_object() else {
        return false;
    };
    let Some(hash) = row
        .get("hash")
        .and_then(Value::as_str)
        .filter(|h| valid_info_hash(h))
    else {
        return false;
    };
    if shared {
        return hash.eq_ignore_ascii_case(identity);
    }
    identity.starts_with("gather-")
        && row.get("category").and_then(Value::as_str) == Some("gather")
        && row
            .get("tags")
            .and_then(Value::as_str)
            .is_some_and(|tags| tags.split(',').any(|tag| tag.trim() == identity))
}

fn push_unique(rows: &mut Vec<String>, value: String) {
    if !rows.contains(&value) {
        rows.push(value);
    }
}

/// Build Prowlarr queries in the same priority order as Python `search`.
pub fn search_queries(item: &Value, unit: &Value) -> ServiceResult<Vec<String>> {
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let title = item.get("title").and_then(Value::as_str).unwrap_or("");
    let mut titles = vec![title];
    if let Some(aliases) = item.get("aliases").and_then(Value::as_array) {
        for alias in aliases.iter().filter_map(Value::as_str) {
            if !titles.contains(&alias) {
                titles.push(alias);
            }
        }
    }
    titles.truncate(4);
    let pack_range = if unit.get("_pack").is_some() {
        crate::season_packs::search_range(unit)
    } else {
        String::new()
    };
    let mut queries = Vec::new();
    for candidate in titles {
        if crate::acquisition::normalize(candidate).is_empty() {
            continue;
        }
        let mut suffix = String::new();
        if let Some(episode) = unit.get("episode").and_then(Value::as_i64) {
            suffix = format!(
                " S{:02}E{:02}",
                unit.get("season").and_then(Value::as_i64).unwrap_or(0),
                episode
            );
        } else if kind == "movie" {
            if let Some(year) = item
                .get("originalYear")
                .or_else(|| item.get("year"))
                .and_then(Value::as_i64)
            {
                suffix = format!(" {year}");
            }
        }
        if unit.get("_pack").is_some() {
            suffix = pack_range.clone();
            if suffix.is_empty() {
                let alternate = unit
                    .get("_pack")
                    .and_then(Value::as_array)
                    .is_some_and(|rows| {
                        rows.iter().any(|r| {
                            r.get("_numberingScheme").and_then(Value::as_str) == Some("alternate")
                        })
                    });
                let mut seasons: Vec<i64> = unit
                    .get("_pack")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|row| {
                        if alternate {
                            row.get("scene")?.get("season")?.as_i64()
                        } else {
                            row.get("season")?.as_i64()
                        }
                    })
                    .collect();
                seasons.sort_unstable();
                seasons.dedup();
                if let Some(first) = seasons.first() {
                    suffix = if seasons.len() > 1 {
                        format!(" S{first:02}-S{:02}", seasons.last().unwrap())
                    } else {
                        format!(" S{first:02}")
                    };
                }
            }
        } else if unit.get("_numberingScheme").and_then(Value::as_str) == Some("alternate") {
            suffix = unit
                .get("scene")
                .and_then(Value::as_object)
                .map(|scene| {
                    format!(
                        " S{:02}E{:02}",
                        scene.get("season").and_then(Value::as_i64).unwrap_or(0),
                        scene.get("episode").and_then(Value::as_i64).unwrap_or(0)
                    )
                })
                .unwrap_or_default();
        }
        if matches!(kind, "book" | "audiobook") {
            if let Some(author) = item
                .get("authors")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_str)
            {
                suffix = format!(" {author}");
            }
        }
        push_unique(
            &mut queries,
            format!("{candidate}{suffix}").trim().to_string(),
        );
        if kind == "anime" {
            if let Some(absolute) = unit.get("absolute").and_then(Value::as_i64) {
                push_unique(&mut queries, format!("{candidate} {absolute}"));
            }
        }
        if let Some(scene) = unit.get("scene") {
            if let (Some(season), Some(episode)) = (
                scene.get("season").and_then(Value::as_i64),
                scene.get("episode").and_then(Value::as_i64),
            ) {
                push_unique(
                    &mut queries,
                    format!("{candidate} S{season:02}E{episode:02}"),
                );
            }
        }
        if unit.get("dateUnique").and_then(Value::as_bool) == Some(true) {
            if let Some(date) = unit.get("airDate").and_then(Value::as_str) {
                push_unique(&mut queries, format!("{candidate} {date}"));
            }
        }
    }
    if let Some(episode) = unit.get("episode").and_then(Value::as_i64) {
        push_unique(
            &mut queries,
            format!(
                "{title} {}x{episode:02}",
                unit.get("season").and_then(Value::as_i64).unwrap_or(0)
            ),
        );
    } else {
        push_unique(&mut queries, title.to_string());
    }
    if matches!(kind, "book" | "audiobook") {
        let edition = item.get("wantedEdition").unwrap_or(&Value::Null);
        if let Some(isbn) = edition
            .get("isbn")
            .and_then(Value::as_array)
            .and_then(|v| v.first())
            .and_then(Value::as_str)
        {
            queries.insert(0, isbn.to_string());
        }
        if let (Some(first), Some(narrator)) = (
            queries.first().cloned(),
            edition
                .get("narrators")
                .and_then(Value::as_array)
                .and_then(|v| v.first())
                .and_then(Value::as_str),
        ) {
            queries.insert(1, format!("{first} {narrator}"));
        }
    }
    if let Some(preferred) = unit
        .get("_language")
        .and_then(|v| v.get("language"))
        .and_then(Value::as_str)
    {
        if let Some((_, name)) = crate::admin::LANGUAGES
            .iter()
            .find(|(code, _)| *code == preferred)
        {
            if let Some(first) = queries.first().cloned() {
                queries.insert(1, format!("{first} {name}"));
            }
        }
    }
    let mut seen = HashSet::new();
    queries.retain(|q| seen.insert(q.clone()));
    let fallback = (kind == "movie" || unit.get("_pack").is_some()).then_some(title);
    if let Some(fallback) = fallback.filter(|f| queries.iter().any(|q| q == f)) {
        queries.retain(|q| q != fallback);
        queries.truncate(3);
        queries.push(fallback.to_string());
    } else {
        queries.truncate(4);
    }
    if queries.is_empty() || queries[0].is_empty() {
        return Err(rejected("A searchable catalog title is required."));
    }
    Ok(queries)
}

/// Validate an ID-filtered SAB queue/history response and return its sole row.
pub fn sab_job(payload: &Value, mode: &str, identifier: &str) -> ServiceResult<Option<Value>> {
    let rows = payload
        .get(mode)
        .and_then(|v| v.get("slots"))
        .and_then(Value::as_array)
        .ok_or_else(|| rejected("SABnzbd did not return an unambiguous job status."))?;
    if rows.len() > 1
        || rows.iter().any(|row| {
            !row.is_object() || row.get("nzo_id").and_then(Value::as_str) != Some(identifier)
        })
    {
        return Err(rejected(
            "SABnzbd did not return an unambiguous job status.",
        ));
    }
    Ok(rows.first().cloned())
}

/// Convert one qBittorrent status response to the engine progress contract.
pub fn qb_progress(client: &str, identifier: &str, slots: &Value) -> ServiceResult<Value> {
    let rows = slots
        .as_array()
        .filter(|rows| rows.iter().all(Value::is_object))
        .ok_or_else(|| rejected("qBittorrent returned an incomplete torrent status."))?;
    if rows.is_empty() {
        return Err(ServiceError::DownloadNotPresent(
            "qBittorrent did not return the tracked torrent.".into(),
        ));
    }
    let shared = client == "qbittorrent-shared";
    if rows.len() != 1 || !matches_torrent(&rows[0], identifier, shared) {
        return Ok(
            json!({"state":"blocked", "progress":0, "message":"Could not identify this torrent. An admin must check the client."}),
        );
    }
    let slot = &rows[0];
    let value = slot
        .get("progress")
        .and_then(Value::as_f64)
        .filter(|v| (0.0..=1.0).contains(v) && v.is_finite())
        .ok_or_else(|| rejected("qBittorrent returned an invalid progress value."))?;
    let state = slot.get("state").and_then(Value::as_str).unwrap_or("");
    if matches!(state, "error" | "missingFiles") {
        return Ok(
            json!({"state":"blocked", "progress":value*100.0, "eta_seconds":Value::Null,
            "message":"qBittorrent reports an error or missing files. Fix it in the client, then retry import."}),
        );
    }
    let done = value == 1.0
        && [
            "uploading",
            "pausedUP",
            "stoppedUP",
            "queuedUP",
            "stalledUP",
            "forcedUP",
        ]
        .contains(&state);
    let path = done
        .then(|| slot.get("content_path").and_then(Value::as_str))
        .flatten();
    if done && path.is_none_or(|p| p.trim().is_empty()) {
        return Ok(
            json!({"state":"blocked", "progress":100, "eta_seconds":Value::Null,
            "message":"qBittorrent completed this job without a file location. Check its folders, then retry import."}),
        );
    }
    let message = if done {
        "Checking downloaded files"
    } else if value == 1.0 {
        "Waiting for qBittorrent to finish checking or moving files"
    } else {
        "Downloading in qBittorrent"
    };
    Ok(
        json!({"state":if done {"importing"} else {"downloading"}, "progress":value*100.0,
        "eta_seconds":if value == 1.0 {Value::Null} else {download_eta(client, slot).map(Value::from).unwrap_or(Value::Null)},
        "path":path, "message":message}),
    )
}

/// Convert bounded Prowlarr JSON into safe assessed release records.
pub fn parse_prowlarr_results(
    connector: &Value,
    item: &Value,
    unit: &Value,
    payload: &Value,
    fetched: f64,
) -> Vec<Value> {
    let Some(rows) = payload.as_array() else {
        return Vec::new();
    };
    let mut releases = Vec::new();
    let mut positions: HashMap<(String, String, String), usize> = HashMap::new();
    for row in rows.iter().take(2000) {
        let Some(protocol) = row
            .get("protocol")
            .and_then(Value::as_str)
            .filter(|p| matches!(*p, "usenet" | "torrent"))
        else {
            continue;
        };
        let link = row
            .get("magnetUrl")
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .or_else(|| row.get("downloadUrl").and_then(Value::as_str))
            .unwrap_or("");
        let mut provider = connector.clone();
        if let Some(map) = provider.as_object_mut() {
            map.insert("protocol".into(), json!(protocol));
        }
        if !safe_link(&provider, link) {
            continue;
        }
        let title: String = row
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(500)
            .collect();
        let guid = row
            .get("guid")
            .and_then(Value::as_str)
            .unwrap_or(link)
            .to_string();
        let provider_name = row
            .get("indexer")
            .and_then(Value::as_str)
            .unwrap_or("Prowlarr")
            .to_string();
        let provider_id = row.get("indexerId").cloned().unwrap_or(Value::Null);
        let mut release = json!({
            "provider":provider_name, "providerId":provider_id, "protocol":protocol,
            "title":title, "size":row.get("size").and_then(Value::as_i64).unwrap_or(0),
            "seeders":row.get("seeders").and_then(Value::as_i64).unwrap_or(0),
            "url":link, "guid":guid, "infoHash":row.get("infoHash").cloned().unwrap_or(Value::Null),
            "fetched":fetched,
            "published":crate::release_timing::published_at(row.get("publishDate").unwrap_or(&Value::Null)),
        });
        if let Some(map) = release.as_object_mut() {
            for field in ["languages", "language", "subtitleLanguages", "isbn"] {
                if row
                    .get(field)
                    .is_some_and(|v| v.is_array() || v.is_string())
                {
                    map.insert(field.into(), row[field].clone());
                }
            }
            if row.get("indexerFlags").is_some_and(|v| {
                v.as_u64().is_some_and(|n| n <= u32::MAX as u64)
                    || v.as_array().is_some_and(|a| a.len() <= 64)
            }) {
                map.insert("indexerFlags".into(), row["indexerFlags"].clone());
            }
            for field in ["releaseGroup", "edition"] {
                if row
                    .get(field)
                    .and_then(Value::as_str)
                    .is_some_and(|v| v.len() <= 160)
                {
                    map.insert(field.into(), row[field].clone());
                }
            }
        }
        let assessment = crate::acquisition::assess(&release, item, unit, None);
        release
            .as_object_mut()
            .unwrap()
            .insert("assessment".into(), assessment);
        let key = (provider_id.to_string(), protocol.to_string(), guid);
        if let Some(index) = positions.get(&key).copied() {
            releases[index] = release;
        } else {
            positions.insert(key, releases.len());
            releases.push(release);
        }
    }
    releases.sort_by(|a, b| {
        let key = |row: &Value| {
            (
                !row.get("assessment")
                    .and_then(|v| v.get("eligible"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                row.get("protocol").and_then(Value::as_str) != Some("usenet"),
                -row.get("assessment")
                    .and_then(|v| v.get("score"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                -row.get("assessment")
                    .and_then(|v| v.get("correction"))
                    .and_then(|v| v.get("revision"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            )
        };
        key(a).cmp(&key(b))
    });
    releases
}

fn valid_sab_identity(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

/// Read-only recovery for a uniquely named owned SAB submission.
pub fn recover_sab_submission(
    queue: &Value,
    history: &Value,
    job_id: i64,
) -> ServiceResult<Option<String>> {
    let unclear =
        "The client response is incomplete or ambiguous. Check the client before trying again.";
    let name = format!("Stories on Hand-{job_id}");
    let mut found = HashSet::new();
    for (mode, payload) in [("queue", queue), ("history", history)] {
        let rows = payload
            .get(mode)
            .and_then(|v| v.get("slots"))
            .and_then(Value::as_array)
            .filter(|rows| rows.len() < 1000)
            .ok_or_else(|| rejected(unclear))?;
        for row in rows {
            let label_key = if mode == "queue" { "filename" } else { "name" };
            let category_key = if mode == "queue" { "cat" } else { "category" };
            let (Some(label), Some(category), Some(identity)) = (
                row.get(label_key)
                    .and_then(Value::as_str)
                    .filter(|v| !v.is_empty()),
                row.get(category_key).and_then(Value::as_str),
                row.get("nzo_id")
                    .and_then(Value::as_str)
                    .filter(|v| valid_sab_identity(v)),
            ) else {
                return Err(rejected(unclear));
            };
            if label != name {
                continue;
            }
            if category != "gather" {
                return Err(rejected(unclear));
            }
            found.insert(identity.to_string());
        }
    }
    if found.len() > 1 {
        return Err(rejected(unclear));
    }
    Ok(found.into_iter().next().map(|id| format!("sabnzbd:{id}")))
}

/// Read-only recovery for one per-job-tagged qBittorrent submission.
pub fn recover_qb_submission(
    rows: &Value,
    job_id: i64,
    expected_hash: Option<&str>,
) -> ServiceResult<Option<String>> {
    let unclear =
        "The client response is incomplete or ambiguous. Check the client before trying again.";
    let rows = rows
        .as_array()
        .filter(|rows| rows.len() <= 1)
        .ok_or_else(|| rejected(unclear))?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let tag = format!("gather-{job_id}");
    if !matches_torrent(row, &tag, false)
        || expected_hash.is_some_and(|expected| {
            row.get("hash")
                .and_then(Value::as_str)
                .is_none_or(|hash| !hash.eq_ignore_ascii_case(expected))
        })
    {
        return Err(rejected(unclear));
    }
    Ok(Some(format!("qbittorrent:{tag}")))
}

fn client() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(8))
        .build()
}

fn trim_end(url: &str) -> &str {
    url.trim_end_matches('/')
}

fn sab_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("sabnzbd"))
        .ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let response = client()
        .post(&format!("{}/api", trim_end(url)))
        .send_form(&[("apikey", key), ("output", "json"), ("mode", "version")])
        .map_err(|_| ())?;
    if response.status() != 200 {
        return Err(());
    }
    let text = response.into_string().map_err(|_| ())?;
    let data: Value = serde_json::from_str(&text).map_err(|_| ())?;
    data.get("version")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(|_| ())
        .ok_or(())
}

fn basic_auth(username: &str, password: &str) -> Option<String> {
    if username.is_empty() && password.is_empty() {
        return None;
    }
    Some(format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
    ))
}

fn nzbget_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("nzbget"))
        .ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let mut request = client()
        .post(&format!("{}/jsonrpc", trim_end(url)))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
    if let Some(auth) = basic_auth(username, password) {
        request = request.set("Authorization", &auth);
    }
    let response = request
        .send_string(&json!({"version":"1.1","method":"version","params":[]}).to_string())
        .map_err(|_| ())?;
    if response.status() != 200 {
        return Err(());
    }
    let text = response.into_string().map_err(|_| ())?;
    let data: Value = serde_json::from_str(&text).map_err(|_| ())?;
    data.get("result")
        .filter(|value| !value.is_null())
        .map(|_| ())
        .ok_or(())
}

fn deluge_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("deluge"))
        .ok_or(())?;
    let url = trim_end(cfg.get("url").and_then(Value::as_str).ok_or(())?);
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let response = client()
        .post(&format!("{url}/json"))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json")
        .send_string(&json!({"method":"auth.login","params":[password],"id":1}).to_string())
        .map_err(|_| ())?;
    if response.status() != 200 {
        return Err(());
    }
    let text = response.into_string().map_err(|_| ())?;
    let data: Value = serde_json::from_str(&text).map_err(|_| ())?;
    if data.get("result").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(())
    }
}

fn rtorrent_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("rtorrent"))
        .ok_or(())?;
    let base = trim_end(cfg.get("url").and_then(Value::as_str).ok_or(())?);
    let endpoint = if base.ends_with("/RPC2") || base.ends_with("/rpc") {
        base.to_string()
    } else {
        format!("{base}/RPC2")
    };
    let body = "<?xml version=\"1.0\" encoding=\"UTF-8\"?><methodCall><methodName>system.client_version</methodName><params></params></methodCall>";
    let mut request = client()
        .post(&endpoint)
        .set("Content-Type", "text/xml")
        .set("Accept", "text/xml");
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    if let Some(auth) = basic_auth(username, password) {
        request = request.set("Authorization", &auth);
    }
    let response = request.send_string(body).map_err(|_| ())?;
    if response.status() != 200 {
        return Err(());
    }
    let text = response.into_string().map_err(|_| ())?;
    let doc = roxmltree::Document::parse(&text).map_err(|_| ())?;
    if doc
        .descendants()
        .any(|node| node.is_element() && node.tag_name().name() == "fault")
    {
        return Err(());
    }
    let version = doc
        .descendants()
        .find(|node| node.is_element() && node.tag_name().name() == "string")
        .and_then(|node| node.text())
        .unwrap_or("");
    if version.is_empty() {
        Err(())
    } else {
        Ok(())
    }
}

fn transmission_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("transmission"))
        .ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let auth = basic_auth(username, password);
    let agent = client();
    let payload = json!({"method":"session-get","arguments":{}}).to_string();
    let mut session: Option<String> = None;
    for attempt in 0..2 {
        let mut request = agent
            .post(&format!("{}/transmission/rpc", trim_end(url)))
            .set("Content-Type", "application/json")
            .set("Accept", "application/json");
        if let Some(auth) = &auth {
            request = request.set("Authorization", auth);
        }
        if let Some(session) = &session {
            request = request.set("X-Transmission-Session-Id", session);
        }
        let response = match request.send_string(&payload) {
            Ok(response) => response,
            Err(ureq::Error::Status(409, response)) if attempt == 0 => {
                session = response
                    .header("x-transmission-session-id")
                    .map(str::to_string);
                if session.is_none() {
                    return Err(());
                }
                continue;
            }
            Err(_) => return Err(()),
        };
        let status = response.status();
        if status != 200 {
            return Err(());
        }
        let text = response.into_string().map_err(|_| ())?;
        let data: Value = serde_json::from_str(&text).map_err(|_| ())?;
        return if data.get("result").and_then(Value::as_str) == Some("success") {
            Ok(())
        } else {
            Err(())
        };
    }
    Err(())
}

fn qb_version(config: &Value) -> Result<(), ()> {
    let cfg = config
        .get("download_clients")
        .and_then(|c| c.get("qbittorrent"))
        .ok_or(())?;
    let base = trim_end(cfg.get("url").and_then(Value::as_str).ok_or(())?);
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let agent = client();
    let response = agent
        .post(&format!("{base}/api/v2/auth/login"))
        .set("Origin", base)
        .set("Referer", &format!("{base}/"))
        .send_form(&[("username", username), ("password", password)])
        .map_err(|_| ())?;
    let status = response.status();
    let cookie: Vec<String> = response
        .headers_names()
        .into_iter()
        .filter(|name| name.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|name| response.header(&name).map(str::to_string))
        .flat_map(|value| {
            value
                .split(';')
                .next()
                .map(|pair| pair.trim().to_string())
                .into_iter()
                .collect::<Vec<_>>()
        })
        .filter(|pair| {
            let name = pair.split('=').next().unwrap_or("");
            let value = pair.split_once('=').map(|(_, v)| v).unwrap_or("");
            !value.is_empty()
                && (name == "SID"
                    || (name.starts_with("QBT_SID_")
                        && name[8..].bytes().all(|b| b.is_ascii_digit())))
        })
        .collect();
    let text = response.into_string().map_err(|_| ())?;
    let authenticated = (status == 200 && text == "Ok.") || (status == 204 && !cookie.is_empty());
    if !authenticated {
        return Err(());
    }
    let response = agent
        .get(&format!("{base}/api/v2/app/version"))
        .set("Cookie", &cookie.join("; "))
        .call()
        .map_err(|_| ())?;
    if response.status() == 200 {
        Ok(())
    } else {
        Err(())
    }
}

fn prowlarr_status(config: &Value) -> Result<(), ()> {
    let cfg = config.get("indexer_connector").ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let response = client()
        .get(&format!("{}/api/v1/system/status", trim_end(url)))
        .set("X-Api-Key", key)
        .call()
        .map_err(|_| ())?;
    if response.status() == 200 {
        Ok(())
    } else {
        Err(())
    }
}

fn service_reachable(config: &Value, key: &str) -> Result<String, ()> {
    let cfg = config.get("services").and_then(|s| s.get(key)).ok_or(())?;
    let url = cfg.get("url").and_then(Value::as_str).ok_or(())?;
    let path = cfg
        .get("health_path")
        .and_then(Value::as_str)
        .unwrap_or("/");
    let mut request = client().get(&format!("{}{}", trim_end(url), path));
    if let Some(headers) = cfg.get("headers").and_then(Value::as_object) {
        for (name, value) in headers {
            if let Some(value) = value.as_str() {
                request = request.set(name, value);
            }
        }
    }
    let response = request.call().map_err(|_| ())?;
    if !matches!(response.status(), 200 | 301 | 302 | 303 | 307 | 308 | 401) {
        return Err(());
    }
    Ok(cfg
        .get("health_description")
        .and_then(Value::as_str)
        .unwrap_or("Service reachable; sign in there to use your library.")
        .to_string())
}

struct Target {
    id: &'static str,
    name: &'static str,
    group: &'static str,
    description: String,
}

fn targets(config: &Value) -> Vec<Target> {
    let mut rows = Vec::new();
    if let Some(clients) = config.get("download_clients").and_then(Value::as_object) {
        if clients.contains_key("sabnzbd") {
            rows.push(Target {
                id: "sabnzbd",
                name: "SABnzbd",
                group: "Downloads",
                description: "Preferred downloads over Usenet.".into(),
            });
        }
        if clients.contains_key("nzbget") {
            rows.push(Target {
                id: "nzbget",
                name: "NZBGet",
                group: "Downloads",
                description: "Alternative Usenet downloads.".into(),
            });
        }
        if clients.contains_key("qbittorrent") {
            rows.push(Target {
                id: "qbittorrent",
                name: "qBittorrent",
                group: "Downloads",
                description: "Torrent fallback; existing seeding is preserved.".into(),
            });
        }
        if clients.contains_key("transmission") {
            rows.push(Target {
                id: "transmission",
                name: "Transmission",
                group: "Downloads",
                description: "Alternative torrent downloads; existing seeding is preserved.".into(),
            });
        }
        if clients.contains_key("deluge") {
            rows.push(Target {
                id: "deluge",
                name: "Deluge",
                group: "Downloads",
                description: "Alternative torrent downloads through the Deluge Web UI.".into(),
            });
        }
        if clients.contains_key("rtorrent") {
            rows.push(Target {
                id: "rtorrent",
                name: "rTorrent",
                group: "Downloads",
                description: "Alternative torrent downloads through rTorrent XML-RPC.".into(),
            });
        }
    }
    if config
        .get("indexer_connector")
        .is_some_and(|v| !v.is_null())
    {
        rows.push(Target {
            id: "prowlarr",
            name: "Prowlarr",
            group: "Search connector",
            description:
                "One connection for all your search providers. Manage indexers in Prowlarr.".into(),
        });
    }
    for (key, title) in [
        ("plex", "Plex"),
        ("emby", "Emby"),
        ("jellyfin", "Jellyfin"),
    ] {
        let Some(services) = config.get("services").and_then(Value::as_object) else {
            break;
        };
        let Some(entry) = services.get(key) else {
            continue;
        };
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("Your existing library service.");
        rows.push(Target {
            id: key,
            name: title,
            group: "Libraries & playback",
            description: description.to_string(),
        });
    }
    rows
}

fn check(config: &Value, target: &Target) -> Value {
    let probe = match target.id {
        "sabnzbd" => sab_version(config).map(|_| "Connection verified.".to_string()),
        "nzbget" => nzbget_version(config).map(|_| "Connection verified.".to_string()),
        "qbittorrent" => qb_version(config).map(|_| "Connection verified.".to_string()),
        "transmission" => transmission_version(config).map(|_| "Connection verified.".to_string()),
        "deluge" => deluge_version(config).map(|_| "Connection verified.".to_string()),
        "rtorrent" => rtorrent_version(config).map(|_| "Connection verified.".to_string()),
        "prowlarr" => prowlarr_status(config).map(|_| "Connection verified.".to_string()),
        key => service_reachable(config, key),
    };
    match probe {
        Ok(message) => json!({
            "id": target.id,
            "name": target.name,
            "group": target.group,
            "description": target.description,
            "status": "connected",
            "message": message,
        }),
        Err(()) => json!({
            "id": target.id,
            "name": target.name,
            "group": target.group,
            "description": target.description,
            "status": "error",
            "message": "Connection unavailable. Your other services are unaffected.",
        }),
    }
}

/// `Services.health()` — one row per configured connection, order preserved.
pub fn health(config: &Value) -> Vec<Value> {
    let rows = Arc::new(targets(config));
    let config = Arc::new(config.clone());
    let mut handles = Vec::new();
    for index in 0..rows.len() {
        let rows = rows.clone();
        let config = config.clone();
        handles.push(std::thread::spawn(move || check(&config, &rows[index])));
    }
    handles
        .into_iter()
        .map(|handle| {
            handle.join().unwrap_or_else(|_| {
                json!({"status": "error", "message": "Connection unavailable. Your other services are unaffected."})
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_match_python_order_and_defaults() {
        let config = json!({
            "download_clients": {"sabnzbd": {"url": "http://s"}, "qbittorrent": {"url": "http://q"}},
            "indexer_connector": {"url": "http://p"},
            "services": {
                "plex": {"url": "http://x"},
                "emby": {"url": "http://e"},
                "jellyfin": {"url": "http://j"},
                "bazarr": {"url": "http://b", "description": "Subtitles"}
            }
        });
        let rows = targets(&config);
        let ids: Vec<&str> = rows.iter().map(|t| t.id).collect();
        assert_eq!(
            ids,
            vec!["sabnzbd", "qbittorrent", "prowlarr", "plex", "emby", "jellyfin"]
        );
        assert_eq!(rows[3].description, "Your existing library service.");
    }

    #[test]
    fn download_eta_matches_client_sentinels() {
        assert_eq!(
            download_eta(
                "sabnzbd",
                &json!({"status":"Downloading","timeleft":"12:34:56"})
            ),
            Some(45_296)
        );
        assert_eq!(
            download_eta("sabnzbd", &json!({"status":"Paused","timeleft":"00:01:00"})),
            None
        );
        assert_eq!(
            download_eta("qbittorrent", &json!({"state":"forcedMetaDL","eta":42})),
            Some(42)
        );
        assert_eq!(
            download_eta("qbittorrent", &json!({"state":"downloading","eta":8640000})),
            None
        );
    }

    #[test]
    fn safe_link_restricts_downloads_to_provider_origin() {
        let provider = json!({"url":"https://prowlarr.test:9696/base", "protocol":"usenet"});
        assert!(safe_link(
            &provider,
            "https://prowlarr.test:9696/api/v1/download"
        ));
        assert!(!safe_link(
            &provider,
            "https://user@prowlarr.test:9696/api/v1/download"
        ));
        assert!(!safe_link(
            &provider,
            "https://prowlarr.test/api/v1/download"
        ));
        assert!(safe_link(
            &json!({"url":"https://p", "protocol":"torrent"}),
            "magnet:?xt=urn:btih:abc"
        ));
        assert!(!safe_link(
            &json!({"url":"https://p", "protocol":"usenet"}),
            "magnet:?xt=urn:btih:abc"
        ));
    }

    #[test]
    fn torrent_identity_requires_valid_hash_and_owned_tag() {
        let hash = "0123456789abcdef0123456789abcdef01234567";
        let row = json!({"hash":hash, "category":"gather", "tags":"other, gather-7"});
        assert!(matches_torrent(&row, "gather-7", false));
        assert!(matches_torrent(&row, &hash.to_uppercase(), true));
        assert!(!matches_torrent(&row, "other", false));
        assert!(!matches_torrent(
            &json!({"hash":"bad", "category":"gather", "tags":"gather-7"}),
            "gather-7",
            false
        ));
    }

    #[test]
    fn search_queries_preserve_specific_and_broad_fallbacks() {
        let item = json!({"kind":"movie", "title":"Example", "aliases":["Alt"], "year":2024, "originalYear":2023});
        let queries = search_queries(&item, &json!({"_language":{"language":"fr"}})).unwrap();
        assert_eq!(
            queries,
            vec!["Example 2023", "Example 2023 French", "Alt 2023", "Example"]
        );
    }

    #[test]
    fn progress_parsers_validate_identity_and_terminal_paths() {
        assert_eq!(
            sab_job(
                &json!({"queue":{"slots":[{"nzo_id":"abc","status":"Downloading"}]}}),
                "queue",
                "abc"
            )
            .unwrap()
            .unwrap()["status"],
            "Downloading"
        );
        assert!(
            sab_job(
                &json!({"queue":{"slots":[{"nzo_id":"wrong"}]}}),
                "queue",
                "abc"
            )
            .is_err()
        );
        let complete = qb_progress("qbittorrent", "gather-7", &json!([{
            "hash":"0123456789abcdef0123456789abcdef01234567", "category":"gather", "tags":"gather-7",
            "progress":1.0, "state":"uploading", "content_path":"/downloads/file.mkv"
        }])).unwrap();
        assert_eq!(complete["state"], "importing");
        assert_eq!(complete["path"], "/downloads/file.mkv");
    }

    #[test]
    fn prowlarr_fixture_is_sanitized_assessed_and_deduplicated() {
        let connector = json!({"url":"https://prowlarr.test", "api_key":"secret"});
        let item = json!({"kind":"movie", "title":"Example", "year":2024});
        let unit = json!({});
        let rows = json!([
            {"protocol":"usenet", "downloadUrl":"https://prowlarr.test/api/download/1", "indexer":"A", "indexerId":3,
             "title":"Example 2024 1080p WEB-DL", "size":1000, "guid":"same", "publishDate":"2026-01-01T00:00:00Z"},
            {"protocol":"usenet", "downloadUrl":"https://prowlarr.test/api/download/2", "indexer":"A", "indexerId":3,
             "title":"Example 2024 720p WEB-DL", "size":900, "guid":"same"},
            {"protocol":"usenet", "downloadUrl":"https://evil.test/file", "title":"Example 2024"}
        ]);
        let releases = parse_prowlarr_results(&connector, &item, &unit, &rows, 123.0);
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0]["provider"], "A");
        assert_eq!(releases[0]["fetched"], 123.0);
        assert!(releases[0]["assessment"].is_object());
    }

    #[test]
    fn recovery_parsers_refuse_ambiguous_or_foreign_jobs() {
        let queue = json!({"queue":{"slots":[{"filename":"Stories on Hand-9","cat":"gather","nzo_id":"one"}]}});
        let history = json!({"history":{"slots":[]}});
        assert_eq!(
            recover_sab_submission(&queue, &history, 9)
                .unwrap()
                .as_deref(),
            Some("sabnzbd:one")
        );
        let foreign = json!({"queue":{"slots":[{"filename":"Stories on Hand-9","cat":"other","nzo_id":"one"}]}});
        assert!(recover_sab_submission(&foreign, &history, 9).is_err());
        let hash = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            recover_qb_submission(
                &json!([{"hash":hash,"category":"gather","tags":"gather-9"}]),
                9,
                Some(hash)
            )
            .unwrap()
            .as_deref(),
            Some("qbittorrent:gather-9")
        );
    }
}
