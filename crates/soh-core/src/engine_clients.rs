//! Blocking Prowlarr and download-client transports used by the engine worker.
//! API calls use bounded timeouts and never follow redirects.

use crate::services::{self, ServiceError, ServiceResult};
use base64::Engine as _;
use serde_json::{json, Value};
use std::time::Duration;

fn agent(timeout: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(3))
        .timeout(Duration::from_secs(timeout))
        .build()
}
fn base(cfg: &Value) -> ServiceResult<&str> {
    cfg.get("url")
        .and_then(Value::as_str)
        .map(|v| v.trim_end_matches('/'))
        .ok_or_else(|| ServiceError::Rejected("The service connection is incomplete.".into()))
}
fn response_json(
    result: Result<ureq::Response, ureq::Error>,
    message: &str,
) -> ServiceResult<Value> {
    let response = result.map_err(|_| ServiceError::Rejected(message.into()))?;
    if response.status() != 200 {
        return Err(ServiceError::Rejected(message.into()));
    }
    let text = response
        .into_string()
        .map_err(|_| ServiceError::Rejected(message.into()))?;
    serde_json::from_str(&text).map_err(|_| ServiceError::Rejected(message.into()))
}

#[derive(Debug, Clone, Default)]
pub struct ProwlarrSearchOptions {
    /// Explicit Prowlarr category IDs (top-level includes children).
    pub categories: Vec<i64>,
    /// Typed ID parameters, e.g. `tmdbid=603`.
    pub typed: Vec<(String, String)>,
    /// Optional explicit query override (bounded to 200 chars).
    pub query: Option<String>,
}

/// Validate and normalize a typed ID query for Prowlarr. Returns `(param, value)`.
pub fn typed_query_param(provider: &str, id: &str) -> Result<Option<(String, String)>, String> {
    let Some(provider) = crate::external_ids::normalize_provider(provider) else {
        return Err("Choose a supported ID type: isbn, asin, goodreads, tmdb, imdb, tvdb, anilist or musicbrainz.".into());
    };
    let normalized = crate::external_ids::normalize_id(provider, id)?;
    let key = match provider {
        "tmdb" => "tmdbid",
        "imdb" => "imdbid",
        "tvdb" => "tvdbid",
        "isbn" => "isbn",
        "asin" => "asin",
        "anilist" => "anilistid",
        "goodreads" => "goodreadsid",
        "musicbrainz" => "musicbrainzid",
        _ => return Ok(None),
    };
    Ok(Some((key.to_string(), normalized)))
}

/// Parse a comma/space separated category list into bounded Prowlarr IDs.
pub fn parse_categories(raw: &str) -> Result<Vec<i64>, String> {
    let mut categories = Vec::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let value = part
            .parse::<i64>()
            .ok()
            .filter(|v| (1..=10_000_000).contains(v))
            .ok_or_else(|| "Choose valid Prowlarr category IDs such as 2000 or 5000.".to_string())?;
        if !categories.contains(&value) {
            categories.push(value);
        }
        if categories.len() > 20 {
            return Err("Choose up to twenty Prowlarr categories.".into());
        }
    }
    Ok(categories)
}

pub fn prowlarr_search(config: &Value, item: &Value, unit: &Value) -> ServiceResult<Vec<Value>> {
    prowlarr_search_with(config, item, unit, &ProwlarrSearchOptions::default())
}

pub fn prowlarr_search_with(
    config: &Value,
    item: &Value,
    unit: &Value,
    options: &ProwlarrSearchOptions,
) -> ServiceResult<Vec<Value>> {
    let cfg = config.get("indexer_connector").ok_or_else(|| {
        ServiceError::Rejected("Connect Prowlarr in your server configuration first.".into())
    })?;
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let kind = item.get("kind").and_then(Value::as_str).unwrap_or("");
    let default_category = match kind {
        "movie" => 2000,
        "tv" | "anime" => 5000,
        "audiobook" => 3030,
        "book" => 7020,
        _ => 7030,
    };
    let category = if options.categories.is_empty() {
        default_category.to_string()
    } else {
        options
            .categories
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    };
    let mut queries = services::search_queries(item, unit)?;
    if let Some(query) = options
        .query
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= 200)
    {
        queries = vec![query.to_string()];
    }
    let mut all = Vec::new();
    let mut responded = false;
    for query in queries {
        let mut request = agent(12)
            .get(&format!("{url}/api/v1/search"))
            .set("X-Api-Key", key)
            .query("query", &query)
            .query("type", "search")
            .query("categories", &category);
        for (name, value) in &options.typed {
            request = request.query(name, value);
        }
        let result = request.call();
        let Ok(response) = result else { continue };
        if response.status() != 200 {
            continue;
        }
        let Ok(text) = response.into_string() else {
            continue;
        };
        let Ok(payload) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        responded = true;
        let fetched = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs_f64();
        all.extend(services::parse_prowlarr_results(
            cfg, item, unit, &payload, fetched,
        ));
        if all
            .iter()
            .any(|r| r.pointer("/assessment/eligible").and_then(Value::as_bool) == Some(true))
        {
            break;
        }
    }
    if !responded {
        return Err(ServiceError::Rejected(
            "Prowlarr search is unavailable. Check the connector and try again.".into(),
        ));
    }
    let mut unique = std::collections::HashMap::new();
    for row in all {
        let key = (
            row["providerId"].to_string(),
            row["protocol"].to_string(),
            row["guid"].to_string(),
        );
        unique.insert(key, row);
    }
    let mut rows: Vec<Value> = unique.into_values().collect();
    rows.sort_by_key(|r| {
        (
            !r.pointer("/assessment/eligible")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            r["protocol"] != "usenet",
            -r.pointer("/assessment/score")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        )
    });
    Ok(rows)
}

fn qb_login(cfg: &Value) -> ServiceResult<(ureq::Agent, String, String)> {
    let base = base(cfg)?.to_string();
    let a = agent(15);
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    let response = a
        .post(&format!("{base}/api/v2/auth/login"))
        .set("Origin", &base)
        .set("Referer", &format!("{base}/"))
        .send_form(&[("username", username), ("password", password)])
        .map_err(|_| {
            ServiceError::DownloadClientUnavailable("qBittorrent could not be reached.".into())
        })?;
    let cookie = response
        .headers_names()
        .into_iter()
        .filter(|n| n.eq_ignore_ascii_case("set-cookie"))
        .filter_map(|n| response.header(&n))
        .filter_map(|v| v.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let text = response.into_string().unwrap_or_default();
    if text.trim() != "Ok." || cookie.is_empty() {
        return Err(ServiceError::DownloadClientUnavailable(
            "qBittorrent rejected its saved sign-in.".into(),
        ));
    }
    Ok((a, base, cookie))
}

pub fn submit(config: &Value, release: &Value, job_id: i64) -> ServiceResult<String> {
    submit_with_controls(config, release, job_id, &default_controls())
}

/// Normalized download-routing controls saved by the administrator.
pub fn default_controls() -> Value {
    json!({
        "sabCategory": "gather",
        "sabPriority": -100,
        "qbCategory": "gather",
        "startPaused": false,
        "removeCompleted": false,
        "seedRatio": 0.0,
        "preferredProtocol": "",
        "usenetClient": "",
        "torrentClient": ""
    })
}

pub fn validate_controls(value: &Value) -> Result<Value, String> {
    let defaults = default_controls();
    let mut out = defaults.clone();
    let category = |key: &str| -> Result<String, String> {
        let raw = value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or(defaults[key].as_str().unwrap_or("gather"))
            .trim();
        if raw.is_empty() || raw.chars().count() > 64 {
            return Err("Use a download category of 1–64 characters.".to_string());
        }
        if !raw
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '_' | '-' | '.'))
        {
            return Err("Download categories can use letters, numbers, spaces, dots, dashes and underscores.".to_string());
        }
        Ok(raw.to_string())
    };
    out["sabCategory"] = json!(category("sabCategory")?);
    out["qbCategory"] = json!(category("qbCategory")?);
    let priority = value
        .get("sabPriority")
        .and_then(Value::as_i64)
        .unwrap_or(-100);
    if ![-100, 0, 1, 2].contains(&priority) {
        return Err("Choose a Usenet priority: Default, Normal, High or Force.".to_string());
    }
    out["sabPriority"] = json!(priority);
    let boolean = |key: &str| -> bool {
        value
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(defaults[key].as_bool().unwrap_or(false))
    };
    out["startPaused"] = json!(boolean("startPaused"));
    out["removeCompleted"] = json!(boolean("removeCompleted"));
    let seed_ratio = match value.get("seedRatio") {
        None | Some(Value::Null) => 0.0,
        Some(Value::Number(number)) => number.as_f64().unwrap_or(-1.0),
        Some(_) => return Err("Use a seed ratio between 0 and 100, or 0 for the client default.".into()),
    };
    if !seed_ratio.is_finite() || !(0.0..=100.0).contains(&seed_ratio) {
        return Err("Use a seed ratio between 0 and 100, or 0 for the client default.".to_string());
    }
    // Stored with one decimal so repeated validation is byte-stable.
    out["seedRatio"] = json!((seed_ratio * 10.0).round() / 10.0);
    let protocol = value
        .get("preferredProtocol")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !["", "usenet", "torrent"].contains(&protocol) {
        return Err("Choose Usenet-first, Torrent-first or no protocol preference.".to_string());
    }
    out["preferredProtocol"] = json!(protocol);
    let client = |key: &str, allowed: &[&str], message: &str| -> Result<String, String> {
        let raw = value
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !allowed.contains(&raw) {
            return Err(message.to_string());
        }
        Ok(raw.to_string())
    };
    out["usenetClient"] = json!(client(
        "usenetClient",
        &["", "sabnzbd", "nzbget"],
        "Choose SABnzbd, NZBGet or automatic for Usenet downloads."
    )?);
    out["torrentClient"] = json!(client(
        "torrentClient",
        &["", "qbittorrent", "transmission"],
        "Choose qBittorrent, Transmission or automatic for torrent downloads."
    )?);
    Ok(out)
}

/// True when a download client section has a usable server URL.
pub fn client_configured_key(config: &Value, key: &str) -> bool {
    config
        .pointer(&format!("/download_clients/{key}/url"))
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim().is_empty())
}

/// Choose the Usenet client for a submission, honouring an explicit control
/// when that client is connected and otherwise preferring SABnzbd then NZBGet.
pub fn usenet_client(config: &Value, controls: &Value) -> Option<&'static str> {
    let preferred = controls
        .get("usenetClient")
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(preferred, "sabnzbd" | "nzbget") && client_configured_key(config, preferred) {
        return Some(if preferred == "nzbget" { "nzbget" } else { "sabnzbd" });
    }
    if client_configured_key(config, "sabnzbd") {
        Some("sabnzbd")
    } else if client_configured_key(config, "nzbget") {
        Some("nzbget")
    } else {
        None
    }
}

/// Choose the torrent client for a submission, honouring an explicit control
/// when that client is connected and otherwise preferring qBittorrent then
/// Transmission.
pub fn torrent_client(config: &Value, controls: &Value) -> Option<&'static str> {
    let preferred = controls
        .get("torrentClient")
        .and_then(Value::as_str)
        .unwrap_or("");
    if matches!(preferred, "qbittorrent" | "transmission")
        && client_configured_key(config, preferred)
    {
        return Some(if preferred == "transmission" {
            "transmission"
        } else {
            "qbittorrent"
        });
    }
    if client_configured_key(config, "qbittorrent") {
        Some("qbittorrent")
    } else if client_configured_key(config, "transmission") {
        Some("transmission")
    } else {
        None
    }
}

fn basic_auth(cfg: &Value) -> Option<String> {
    let username = cfg.get("username").and_then(Value::as_str).unwrap_or("");
    let password = cfg.get("password").and_then(Value::as_str).unwrap_or("");
    if username.is_empty() && password.is_empty() {
        return None;
    }
    Some(format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"))
    ))
}

fn nzbget_rpc(cfg: &Value, method: &str, params: Value) -> ServiceResult<Value> {
    let base = base(cfg)?.to_string();
    let mut request = agent(15)
        .post(&format!("{base}/jsonrpc"))
        .set("Content-Type", "application/json")
        .set("Accept", "application/json");
    if let Some(auth) = basic_auth(cfg) {
        request = request.set("Authorization", &auth);
    }
    let payload = json!({"version": "1.1", "method": method, "params": params});
    let response = request
        .send_string(&payload.to_string())
        .map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "NZBGet could not be reached. The selected release will be retried.".into(),
            )
        })?;
    if response.status() != 200 {
        return Err(ServiceError::DownloadClientUnavailable(format!(
            "NZBGet returned HTTP {}. The selected release will be retried.",
            response.status()
        )));
    }
    let text = response.into_string().map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "NZBGet did not return a readable response. The selected release will be retried."
                .into(),
        )
    })?;
    let data: Value = serde_json::from_str(&text).map_err(|_| {
        ServiceError::DownloadClientUnavailable(
            "NZBGet returned an unexpected response. The selected release will be retried.".into(),
        )
    })?;
    if data
        .get("error")
        .is_some_and(|error| !error.is_null() && error != &json!(""))
    {
        return Err(ServiceError::Rejected(
            "NZBGet did not accept this request.".into(),
        ));
    }
    Ok(data.get("result").cloned().unwrap_or(Value::Null))
}

fn nzbget_editqueue(cfg: &Value, command: &str, ids: &[i64]) -> ServiceResult<Value> {
    nzbget_rpc(
        cfg,
        "editqueue",
        json!([command, 0, ids.iter().map(|id| id.to_string()).collect::<Vec<_>>()]),
    )
}

fn transmission_call(cfg: &Value, method: &str, arguments: Value) -> ServiceResult<Value> {
    let base = base(cfg)?.to_string();
    let auth = basic_auth(cfg);
    let mut session_id: Option<String> = None;
    for attempt in 0..2 {
        let mut request = agent(15)
            .post(&format!("{base}/transmission/rpc"))
            .set("Content-Type", "application/json")
            .set("Accept", "application/json");
        if let Some(auth) = &auth {
            request = request.set("Authorization", auth);
        }
        if let Some(session) = &session_id {
            request = request.set("X-Transmission-Session-Id", session);
        }
        let payload = json!({"method": method, "arguments": arguments});
        let result = request.send_string(&payload.to_string());
        let response = match result {
            Ok(response) => response,
            Err(ureq::Error::Status(409, response)) if attempt == 0 => {
                session_id = response
                    .header("X-Transmission-Session-Id")
                    .map(str::to_string);
                if session_id.is_none() {
                    return Err(ServiceError::DownloadClientUnavailable(
                        "Transmission did not provide its session id.".into(),
                    ));
                }
                continue;
            }
            Err(ureq::Error::Status(code, _)) => {
                return Err(ServiceError::DownloadClientUnavailable(format!(
                    "Transmission returned HTTP {code}."
                )));
            }
            Err(_) => {
                return Err(ServiceError::DownloadClientUnavailable(
                    "Transmission could not be reached. The selected release will be retried."
                        .into(),
                ));
            }
        };
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "Transmission returned HTTP {}.",
                response.status()
            )));
        }
        let text = response.into_string().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Transmission did not return a readable response.".into(),
            )
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "Transmission returned an unexpected response.".into(),
            )
        })?;
        if data.get("result").and_then(Value::as_str) != Some("success") {
            return Err(ServiceError::Rejected(
                "Transmission did not accept this request.".into(),
            ));
        }
        return Ok(data.get("arguments").cloned().unwrap_or_else(|| json!({})));
    }
    Err(ServiceError::DownloadClientUnavailable(
        "Transmission did not accept its session handshake.".into(),
    ))
}

pub fn download_controls(conn: &rusqlite::Connection) -> Value {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM engine_setting WHERE key='download-controls'",
            [],
            |row| row.get(0),
        )
        .ok();
    raw.and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| validate_controls(&value).ok())
        .unwrap_or_else(default_controls)
}

pub fn submit_with_controls(
    config: &Value,
    release: &Value,
    job_id: i64,
    controls: &Value,
) -> ServiceResult<String> {
    let qb_category = controls
        .get("qbCategory")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("gather");
    let sab_category = controls
        .get("sabCategory")
        .and_then(Value::as_str)
        .filter(|v| !v.trim().is_empty())
        .unwrap_or("gather");
    let sab_priority = controls
        .get("sabPriority")
        .and_then(Value::as_i64)
        .unwrap_or(-100);
    let start_paused = controls
        .get("startPaused")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let seed_ratio = controls
        .get("seedRatio")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let protocol = release
        .get("protocol")
        .and_then(Value::as_str)
        .unwrap_or("");
    if protocol == "torrent" {
        let Some(client) = torrent_client(config, controls) else {
            return Err(ServiceError::DownloadClientUnavailable(
                "qBittorrent and Transmission are not connected. The selected release will be retried.".into(),
            ));
        };
        let url = release.get("url").and_then(Value::as_str).unwrap_or("");
        if !url.starts_with("magnet:") {
            return Err(ServiceError::Rejected(
                "Provider did not return a supported torrent link.".into(),
            ));
        }
        if client == "transmission" {
            let cfg = &config["download_clients"]["transmission"];
            let mut arguments = json!({
                "filename": url,
                "paused": start_paused,
            });
            let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
            if !save.is_empty() {
                arguments["download-dir"] = json!(save);
            }
            arguments["labels"] = json!(["stories-on-hand", format!("gather-{job_id}")]);
            let result = match transmission_call(cfg, "torrent-add", arguments.clone()) {
                Ok(value) => value,
                // Older Transmission builds reject unknown arguments such as
                // labels; retry once without cosmetic labels.
                Err(ServiceError::Rejected(_)) => {
                    arguments.as_object_mut().map(|map| map.remove("labels"));
                    transmission_call(cfg, "torrent-add", arguments)?
                }
                Err(error) => return Err(error),
            };
            let added = result
                .get("torrent-added")
                .or_else(|| result.get("torrent-duplicate"));
            let id = added
                .and_then(|row| row.get("id"))
                .and_then(Value::as_i64)
                .filter(|id| *id >= 0);
            let Some(id) = id else {
                return Err(ServiceError::SubmissionUncertain(
                    "Transmission did not confirm one job identity.".into(),
                ));
            };
            return Ok(format!("transmission:{id}"));
        }
        let cfg = &config["download_clients"]["qbittorrent"];
        if !cfg
            .get("url")
            .and_then(Value::as_str)
            .is_some_and(|v| !v.trim().is_empty())
        {
            return Err(ServiceError::DownloadClientUnavailable(
                "qBittorrent is not connected. The selected release will be retried.".into(),
            ));
        }
        let (a, base, cookie) = qb_login(cfg)?;
        let tag = format!("gather-{job_id}");
        let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("");
        // qBittorrent 4.x reads `paused`, 5.x reads `stopped`; sending both
        // keeps paused-start behaviour consistent across versions.
        let paused = if start_paused { "true" } else { "false" };
        let mut form: Vec<(String, String)> = vec![
            ("urls".into(), url.to_string()),
            ("category".into(), qb_category.to_string()),
            ("tags".into(), tag.clone()),
            ("savepath".into(), save.to_string()),
            ("autoTMM".into(), "false".to_string()),
            ("paused".into(), paused.to_string()),
            ("stopped".into(), paused.to_string()),
        ];
        if seed_ratio > 0.0 {
            form.push(("ratioLimit".into(), format!("{seed_ratio:.1}")));
        }
        let pairs: Vec<(&str, &str)> = form
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect();
        let response = a
            .post(&format!("{base}/api/v2/torrents/add"))
            .set("Cookie", &cookie)
            .send_form(&pairs)
            .map_err(|_| {
                ServiceError::SubmissionUncertain("qBittorrent did not confirm submission.".into())
            })?;
        let status = response.status();
        let text = response.into_string().unwrap_or_default();
        if status != 200 {
            return Err(ServiceError::SubmissionUncertain(
                "qBittorrent did not confirm submission.".into(),
            ));
        }
        if text.trim() == "Fails." {
            return Err(ServiceError::Rejected(
                "qBittorrent did not accept this release.".into(),
            ));
        }
        return Ok(format!("qbittorrent:{tag}"));
    }
    if protocol == "usenet" {
        let Some(client) = usenet_client(config, controls) else {
            return Err(ServiceError::DownloadClientUnavailable(
                "SABnzbd and NZBGet are not connected. The selected release will be retried.".into(),
            ));
        };
        if client == "nzbget" {
            let cfg = &config["download_clients"]["nzbget"];
            let name = format!("Stories on Hand-{job_id}");
            let release_url = release.get("url").and_then(Value::as_str).unwrap_or("");
            let priority = match sab_priority {
                -100 => -100,
                0 => 0,
                1 => 50,
                2 => 900,
                _ => 0,
            };
            let result = nzbget_rpc(
                cfg,
                "append",
                json!([
                    name,
                    release_url,
                    sab_category,
                    priority,
                    false,
                    false,
                    start_paused,
                    "",
                    0,
                    "SCORE"
                ]),
            )?;
            let id = result
                .as_i64()
                .or_else(|| result.as_str().and_then(|text| text.parse::<i64>().ok()))
                .filter(|id| *id > 0);
            let Some(id) = id else {
                return Err(ServiceError::SubmissionUncertain(
                    "NZBGet did not confirm one job identity.".into(),
                ));
            };
            return Ok(format!("nzbget:{id}"));
        }
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = cfg
            .get("url")
            .and_then(Value::as_str)
            .map(|v| v.trim_end_matches('/'))
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable(
                    "SABnzbd is not connected. The selected release will be retried.".into(),
                )
            })?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let name = format!("Stories on Hand-{job_id}");
        let release_url = release.get("url").and_then(Value::as_str).unwrap_or("");
        let request = agent(15)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "addurl")
            .query("name", release_url)
            .query("cat", sab_category)
            .query("priority", &sab_priority.to_string())
            .query("nzbname", &name)
            .call();
        let response = request.map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd could not be reached. The selected release will be retried.".into(),
            )
        })?;
        if response.status() != 200 {
            return Err(ServiceError::DownloadClientUnavailable(format!(
                "SABnzbd returned HTTP {}. The selected release will be retried.",
                response.status()
            )));
        }
        let text = response.into_string().map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd did not return a readable response. The selected release will be retried.".into(),
            )
        })?;
        let data: Value = serde_json::from_str(&text).map_err(|_| {
            ServiceError::DownloadClientUnavailable(
                "SABnzbd returned an unexpected response. The selected release will be retried.".into(),
            )
        })?;
        if data.get("status").and_then(Value::as_bool) != Some(true) {
            return Err(ServiceError::Rejected(
                "SABnzbd did not accept this release.".into(),
            ));
        }
        let ids = data
            .get("nzo_ids")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                ServiceError::SubmissionUncertain(
                    "SABnzbd did not confirm one job identity.".into(),
                )
            })?;
        if ids.len() != 1 {
            return Err(ServiceError::SubmissionUncertain(
                "SABnzbd did not confirm one job identity.".into(),
            ));
        }
        let id = ids[0].as_str().unwrap_or("");
        if id.is_empty()
            || id.len() > 256
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(ServiceError::SubmissionUncertain(
                "SABnzbd returned an invalid job identity.".into(),
            ));
        }
        if start_paused {
            // SABnzbd has no per-add paused flag; pause the queued job right
            // after the identity is confirmed.
            let pause = agent(10)
                .get(&format!("{url}/api"))
                .query("apikey", key)
                .query("output", "json")
                .query("mode", "queue")
                .query("name", "pause")
                .query("value", id)
                .call();
            match response_json(pause, "SABnzbd did not confirm the paused start.") {
                Ok(data) if data.get("status").and_then(Value::as_bool) == Some(true) => {}
                _ => {
                    return Err(ServiceError::SubmissionUncertain(
                        "SABnzbd accepted the job but did not confirm the paused start.".into(),
                    ));
                }
            }
        }
        return Ok(format!("sabnzbd:{id}"));
    }
    Err(ServiceError::Rejected(
        "This release protocol is unsupported.".into(),
    ))
}

fn sab_call(cfg: &Value, mode: &str, id: &str) -> ServiceResult<Value> {
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let request = agent(10)
        .get(&format!("{url}/api"))
        .query("apikey", key)
        .query("output", "json")
        .query("mode", mode)
        .query("nzo_ids", id)
        .query("limit", "20")
        .call();
    response_json(request, "SABnzbd could not confirm the job status.")
}

/// Remove a failed job owned by Stories on Hand from its download client.
/// Cleanup is best-effort at the runtime boundary so a client outage cannot
/// prevent the release from being blocklisted and retried.
pub fn cleanup(config: &Value, identity: &str) -> ServiceResult<()> {
    let (client, id) = identity
        .split_once(':')
        .ok_or_else(|| ServiceError::Rejected("Unknown download client.".into()))?;
    if client == "nzbget" {
        let cfg = &config["download_clients"]["nzbget"];
        let id = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("NZBGet returned an invalid job identity.".into())
        })?;
        // Active groups and completed history entries are separate stores in
        // NZBGet; try the active queue first, then history.
        for command in ["GroupDelete", "HistoryDelete"] {
            if nzbget_editqueue(cfg, command, &[id]).is_ok() {
                return Ok(());
            }
        }
        return Ok(());
    }
    if client == "transmission" {
        let cfg = &config["download_clients"]["transmission"];
        let id = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("Transmission returned an invalid job identity.".into())
        })?;
        transmission_call(
            cfg,
            "torrent-remove",
            json!({"ids": [id], "delete-local-data": true}),
        )?;
        return Ok(());
    }
    if client == "sabnzbd" {
        let cfg = &config["download_clients"]["sabnzbd"];
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        // Completed jobs move from queue to history; try both so post-import
        // cleanup and failed-download cleanup remove the entry wherever it is.
        let mut last_error = None;
        for mode in ["queue", "history"] {
            let response = agent(10)
                .get(&format!("{url}/api"))
                .query("apikey", key)
                .query("output", "json")
                .query("mode", mode)
                .query("name", "delete")
                .query("value", id)
                .query("del_files", "1")
                .call();
            match response_json(response, "SABnzbd could not remove the failed job.") {
                Ok(value) if value.get("status").and_then(Value::as_bool) != Some(false) => {
                    return Ok(());
                }
                Ok(_) => {
                    last_error = Some(ServiceError::Rejected(
                        "SABnzbd did not remove the job.".into(),
                    ));
                }
                Err(error) => last_error = Some(error),
            }
        }
        if let Some(error) = last_error {
            return Err(error);
        }
        return Ok(());
    }
    if client == "qbittorrent" {
        let cfg = &config["download_clients"]["qbittorrent"];
        let (agent, base, cookie) = qb_login(cfg)?;
        let rows = response_json(
            agent
                .get(&format!("{base}/api/v2/torrents/info"))
                .set("Cookie", &cookie)
                .query("tag", id)
                .call(),
            "qBittorrent could not locate the failed torrent.",
        )?;
        let hashes = rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row.get("tags")
                    .and_then(Value::as_str)
                    .is_some_and(|tags| tags.split(',').any(|tag| tag.trim() == id))
            })
            .filter_map(|row| row.get("hash").and_then(Value::as_str))
            .filter(|hash| hash.len() == 40 && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .collect::<Vec<_>>();
        if hashes.is_empty() {
            return Ok(());
        }
        agent
            .post(&format!("{base}/api/v2/torrents/delete"))
            .set("Cookie", &cookie)
            .send_form(&[("hashes", &hashes.join("|")), ("deleteFiles", "true")])
            .map_err(|_| {
                ServiceError::DownloadClientUnavailable(
                    "qBittorrent could not remove the failed torrent.".into(),
                )
            })?;
        return Ok(());
    }
    Ok(())
}

pub fn progress(config: &Value, identity: &str) -> ServiceResult<Value> {
    let (client, id) = identity
        .split_once(':')
        .ok_or_else(|| ServiceError::Rejected("Unknown download client.".into()))?;
    if client == "nzbget" {
        let cfg = &config["download_clients"]["nzbget"];
        let id_num = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("NZBGet returned an invalid job identity.".into())
        })?;
        let groups = nzbget_rpc(cfg, "listgroups", json!([]))?;
        let group = groups
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get("NZBID").and_then(Value::as_i64) == Some(id_num))
            })
            .cloned();
        if let Some(slot) = group {
            let remaining = slot
                .get("RemainingSizeMB")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(0.0);
            let total = slot
                .get("FileSizeMB")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .max(remaining);
            let percent = if total > 0.0 {
                ((total - remaining) / total * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };
            let status = slot
                .get("Status")
                .and_then(Value::as_str)
                .unwrap_or("DOWNLOADING");
            let paused = status.eq_ignore_ascii_case("PAUSED");
            return Ok(json!({
                "state": if paused { "downloading" } else { "downloading" },
                "progress": percent,
                "paused": paused,
                "message": if paused { "Paused in NZBGet" } else { "Downloading in NZBGet" }
            }));
        }
        let history = nzbget_rpc(cfg, "history", json!([]))?;
        let slot = history
            .as_array()
            .and_then(|rows| {
                rows.iter()
                    .find(|row| row.get("NZBID").and_then(Value::as_i64) == Some(id_num))
            })
            .cloned()
            .ok_or_else(|| {
                ServiceError::DownloadNotPresent(
                    "NZBGet returned neither a queued nor historical job.".into(),
                )
            })?;
        let status = slot
            .get("Status")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_uppercase();
        return Ok(match status.as_str() {
            "SUCCESS" | "SUCCESS/ALL" => json!({
                "state": "importing",
                "progress": 100,
                "path": slot.get("DestDir").or_else(|| slot.get("FinalDir")).cloned().unwrap_or(Value::Null),
                "message": "Checking downloaded files"
            }),
            "FAILURE" | "FAILURE/PAR" | "DELETED" => json!({
                "state": "failed",
                "progress": 0,
                "message": "Download failed. An admin can choose another release."
            }),
            _ => json!({
                "state": "downloading",
                "progress": 100,
                "message": "NZBGet is still processing the download."
            }),
        });
    }
    if client == "transmission" {
        let cfg = &config["download_clients"]["transmission"];
        let id_num = id.parse::<i64>().map_err(|_| {
            ServiceError::Rejected("Transmission returned an invalid job identity.".into())
        })?;
        let result = transmission_call(
            cfg,
            "torrent-get",
            json!({
                "ids": [id_num],
                "fields": ["id","name","status","percentDone","totalSize","leftUntilDone","eta","error","errorString","downloadDir","labels"]
            }),
        )?;
        let rows = result
            .get("torrents")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let slot = rows
            .iter()
            .find(|row| row.get("id").and_then(Value::as_i64) == Some(id_num))
            .cloned()
            .ok_or_else(|| {
                ServiceError::DownloadNotPresent(
                    "Transmission did not return the tracked torrent.".into(),
                )
            })?;
        let error = slot.get("error").and_then(Value::as_i64).unwrap_or(0);
        if error != 0 {
            return Ok(json!({
                "state": "blocked",
                "progress": (slot.get("percentDone").and_then(Value::as_f64).unwrap_or(0.0) * 100.0).round(),
                "message": "Transmission reports an error. Fix it in the client, then retry import."
            }));
        }
        let progress = slot
            .get("percentDone")
            .and_then(Value::as_f64)
            .filter(|value| (0.0..=1.0).contains(value))
            .ok_or_else(|| {
                ServiceError::Rejected("Transmission returned an invalid progress value.".into())
            })?;
        let status = slot.get("status").and_then(Value::as_i64).unwrap_or(0);
        let done = progress >= 1.0 && matches!(status, 0 | 5 | 6);
        if done {
            let dir = slot
                .get("downloadDir")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim_end_matches('/');
            let name = slot.get("name").and_then(Value::as_str).unwrap_or("");
            let path = if dir.is_empty() || name.is_empty() {
                Value::Null
            } else {
                json!(format!("{dir}/{name}"))
            };
            return Ok(json!({
                "state": "importing",
                "progress": 100,
                "path": path,
                "message": "Checking downloaded files"
            }));
        }
        return Ok(json!({
            "state": "downloading",
            "progress": (progress * 100.0).round(),
            "eta_seconds": slot.get("eta").and_then(Value::as_i64).filter(|v| *v > 0 && *v < 8_640_000).map(Value::from).unwrap_or(Value::Null),
            "message": "Downloading in Transmission"
        }));
    }
    if client == "sabnzbd" {
        let cfg = &config["download_clients"]["sabnzbd"];
        let queue = sab_call(cfg, "queue", id)?;
        if let Some(slot) = services::sab_job(&queue, "queue", id)? {
            let value = slot
                .get("percentage")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str()?.trim_end_matches('%').parse().ok())
                })
                .filter(|v| (0.0..=100.0).contains(v))
                .ok_or_else(|| {
                    ServiceError::Rejected("SABnzbd returned an invalid progress value.".into())
                })?;
            return Ok(
                json!({"state":"downloading","progress":value,"message":"Downloading in SABnzbd"}),
            );
        }
        let history = sab_call(cfg, "history", id)?;
        let Some(slot) = services::sab_job(&history, "history", id)? else {
            return Err(ServiceError::DownloadNotPresent(
                "SABnzbd returned neither a queued nor historical job.".into(),
            ));
        };
        return Ok(match slot.get("status").and_then(Value::as_str) {
            Some("Completed") => {
                json!({"state":"importing","progress":100,"path":slot.get("storage").cloned().unwrap_or(Value::Null),"message":"Checking downloaded files"})
            }
            Some("Failed") => {
                json!({"state":"failed","progress":0,"message":"Download failed. An admin can choose another release."})
            }
            _ => {
                json!({"state":"downloading","progress":100,"message":"SABnzbd is still processing the download."})
            }
        });
    }
    if client == "qbittorrent" || client == "qbittorrent-shared" {
        let cfg = &config["download_clients"]["qbittorrent"];
        let (a, base, cookie) = qb_login(cfg)?;
        let key = if client == "qbittorrent-shared" {
            "hashes"
        } else {
            "tag"
        };
        let rows = response_json(
            a.get(&format!("{base}/api/v2/torrents/info"))
                .set("Cookie", &cookie)
                .query(key, id)
                .call(),
            "qBittorrent could not confirm the torrent status.",
        )?;
        return services::qb_progress(client, id, &rows);
    }
    Err(ServiceError::Rejected("Unknown download client.".into()))
}

fn sab_identity_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 256
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn client_configured(cfg: Option<&Value>) -> bool {
    cfg.and_then(|c| c.get("url"))
        .and_then(Value::as_str)
        .is_some_and(|v| !v.trim().is_empty())
}

fn sab_owned_queue(cfg: &Value, account: &[&str]) -> ServiceResult<Vec<Value>> {
    let url = base(cfg)?;
    let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
    let data = response_json(
        agent(10)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "queue")
            .query("limit", "200")
            .call(),
        "SABnzbd queue could not be read.",
    )?;
    let slots = data
        .pointer("/queue/slots")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for slot in slots {
        let name = slot.get("filename").and_then(Value::as_str).unwrap_or("");
        let id = slot.get("nzo_id").and_then(Value::as_str).unwrap_or("");
        // Only the jobs this app submitted (names are prefixed at submission).
        if !account.iter().any(|prefix| name.starts_with(prefix)) || !sab_identity_ok(id) {
            continue;
        }
        let number = |key: &str| -> f64 {
            slot.get(key)
                .and_then(Value::as_str)
                .and_then(|v| v.parse::<f64>().ok())
                .or_else(|| slot.get(key).and_then(Value::as_f64))
                .unwrap_or(0.0)
        };
        out.push(json!({
            "client": "sabnzbd",
            "id": id,
            "name": name,
            "status": slot.get("status").cloned().unwrap_or(Value::Null),
            "progress": number("percentage"),
            "sizeBytes": (number("mb").max(0.0) * 1_048_576.0).round() as i64,
            "remainingBytes": (number("mbleft").max(0.0) * 1_048_576.0).round() as i64,
            "eta": slot.get("timeleft").cloned().unwrap_or(Value::Null),
            "category": slot.get("category").cloned().unwrap_or(Value::Null),
            "priority": slot.get("priority").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn qb_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let (agent, base, cookie) = qb_login(cfg)?;
    let rows = response_json(
        agent
            .get(&format!("{base}/api/v2/torrents/info"))
            .set("Cookie", &cookie)
            .call(),
        "qBittorrent queue could not be read.",
    )?;
    let mut out = Vec::new();
    for row in rows.as_array().cloned().unwrap_or_default() {
        let hash = row.get("hash").and_then(Value::as_str).unwrap_or("");
        let tags = row.get("tags").and_then(Value::as_str).unwrap_or("");
        let owned = hash.len() == 40
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && tags.split(',').any(|tag| {
                tag.trim()
                    .strip_prefix("gather-")
                    .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
            });
        if !owned {
            continue;
        }
        out.push(json!({
            "client": "qbittorrent",
            "id": hash.to_ascii_lowercase(),
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "status": row.get("state").cloned().unwrap_or(Value::Null),
            "progress": (row.get("progress").and_then(Value::as_f64).unwrap_or(0.0) * 100.0).round(),
            "sizeBytes": row.get("size").cloned().unwrap_or(json!(0)),
            "remainingBytes": row.get("amount_left").cloned().unwrap_or(json!(0)),
            "eta": row.get("eta").cloned().unwrap_or(Value::Null),
            "category": row.get("category").cloned().unwrap_or(Value::Null),
            "tags": row.get("tags").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn nzbget_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let groups = nzbget_rpc(cfg, "listgroups", json!([]))?;
    let rows = groups
        .as_array()
        .cloned()
        .ok_or_else(|| ServiceError::Rejected("NZBGet queue could not be read.".into()))?;
    let mut out = Vec::new();
    for slot in rows {
        let name = slot.get("NZBName").and_then(Value::as_str).unwrap_or("");
        let id = slot
            .get("NZBID")
            .and_then(Value::as_i64)
            .filter(|id| *id > 0);
        if !name.starts_with("Stories on Hand-") {
            continue;
        }
        let Some(id) = id else { continue };
        let remaining = slot
            .get("RemainingSizeMB")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(0.0);
        let total = slot
            .get("FileSizeMB")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            .max(remaining);
        let progress = if total > 0.0 {
            ((total - remaining) / total * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        out.push(json!({
            "client": "nzbget",
            "id": id.to_string(),
            "name": name,
            "status": slot.get("Status").cloned().unwrap_or(Value::Null),
            "progress": progress.round(),
            "sizeBytes": (total * 1_048_576.0).round() as i64,
            "remainingBytes": (remaining * 1_048_576.0).round() as i64,
            "eta": slot.get("RemainingTimeSec").or_else(|| slot.get("TimeLeftSec")).cloned().unwrap_or(Value::Null),
            "category": slot.get("Category").cloned().unwrap_or(Value::Null),
            "priority": slot.get("Priority").cloned().unwrap_or(Value::Null)
        }));
    }
    Ok(out)
}

fn transmission_owned_queue(cfg: &Value) -> ServiceResult<Vec<Value>> {
    let save = cfg.get("save_path").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
    let result = transmission_call(
        cfg,
        "torrent-get",
        json!({
            "fields": ["id","hashString","name","status","percentDone","totalSize","leftUntilDone","eta","downloadDir","labels"]
        }),
    )?;
    let rows = result
        .get("torrents")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| ServiceError::Rejected("Transmission queue could not be read.".into()))?;
    let mut out = Vec::new();
    for row in rows {
        let labels = row
            .get("labels")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let labeled = labels.iter().filter_map(Value::as_str).any(|label| {
            label
                .strip_prefix("gather-")
                .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        });
        let dir = row.get("downloadDir").and_then(Value::as_str).unwrap_or("").trim_end_matches('/');
        let owned = labeled || (!save.is_empty() && dir == save);
        if !owned {
            continue;
        }
        let Some(id) = row.get("id").and_then(Value::as_i64).filter(|id| *id >= 0) else {
            continue;
        };
        let status = match row.get("status").and_then(Value::as_i64).unwrap_or(0) {
            0 => "stopped",
            1 | 2 => "checking",
            3 | 4 => "downloading",
            5 | 6 => "seeding",
            _ => "unknown",
        };
        out.push(json!({
            "client": "transmission",
            "id": id.to_string(),
            "hash": row.get("hashString").cloned().unwrap_or(Value::Null),
            "name": row.get("name").cloned().unwrap_or(Value::Null),
            "status": status,
            "progress": ((row.get("percentDone").and_then(Value::as_f64).unwrap_or(0.0)) * 100.0).round(),
            "sizeBytes": row.get("totalSize").cloned().unwrap_or(json!(0)),
            "remainingBytes": row.get("leftUntilDone").cloned().unwrap_or(json!(0)),
            "eta": row.get("eta").cloned().unwrap_or(Value::Null),
            "category": row.get("downloadDir").cloned().unwrap_or(Value::Null),
            "labels": json!(labels)
        }));
    }
    Ok(out)
}

/// List the jobs this app owns in the connected download clients. Each client
/// reports its own availability so one outage does not hide the other queue.
pub fn queue(config: &Value) -> Value {
    let mut items: Vec<Value> = Vec::new();
    let mut clients = serde_json::Map::new();
    let sab = config.pointer("/download_clients/sabnzbd");
    if client_configured(sab) {
        match sab_owned_queue(sab.unwrap(), &["Stories on Hand-"]) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("sabnzbd".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("sabnzbd".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("sabnzbd".into(), json!({"ok": false, "message": "SABnzbd is not connected."}));
    }
    let qb = config.pointer("/download_clients/qbittorrent");
    if client_configured(qb) {
        match qb_owned_queue(qb.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("qbittorrent".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("qbittorrent".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("qbittorrent".into(), json!({"ok": false, "message": "qBittorrent is not connected."}));
    }
    let nzbget = config.pointer("/download_clients/nzbget");
    if client_configured(nzbget) {
        match nzbget_owned_queue(nzbget.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("nzbget".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("nzbget".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("nzbget".into(), json!({"ok": false, "message": "NZBGet is not connected."}));
    }
    let transmission = config.pointer("/download_clients/transmission");
    if client_configured(transmission) {
        match transmission_owned_queue(transmission.unwrap()) {
            Ok(rows) => {
                items.extend(rows);
                clients.insert("transmission".into(), json!({"ok": true}));
            }
            Err(error) => {
                clients.insert("transmission".into(), json!({"ok": false, "message": error.to_string()}));
            }
        }
    } else {
        clients.insert("transmission".into(), json!({"ok": false, "message": "Transmission is not connected."}));
    }
    json!({"items": items, "clients": clients})
}

/// Pause, resume or remove one owned queue item in its download client.
pub fn queue_action(
    config: &Value,
    client: &str,
    id: &str,
    action: &str,
) -> ServiceResult<()> {
    if !["pause", "resume", "remove"].contains(&action) {
        return Err(ServiceError::Rejected("Unknown queue action.".into()));
    }
    if client == "nzbget" {
        let cfg = config
            .pointer("/download_clients/nzbget")
            .filter(|_| client_configured_key(config, "nzbget"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("NZBGet is not connected.".into())
            })?;
        let id_num = id
            .parse::<i64>()
            .ok()
            .filter(|id| *id > 0)
            .ok_or_else(|| ServiceError::Rejected("Unknown download job.".into()))?;
        let command = match action {
            "pause" => "GroupPause",
            "resume" => "GroupResume",
            _ => "GroupDelete",
        };
        if nzbget_editqueue(cfg, command, &[id_num]).is_ok() {
            return Ok(());
        }
        if action == "remove" {
            nzbget_editqueue(cfg, "HistoryDelete", &[id_num])?;
            return Ok(());
        }
        return Err(ServiceError::Rejected(
            "NZBGet did not accept the queue change.".into(),
        ));
    }
    if client == "transmission" {
        let cfg = config
            .pointer("/download_clients/transmission")
            .filter(|_| client_configured_key(config, "transmission"))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("Transmission is not connected.".into())
            })?;
        let id_num = id
            .parse::<i64>()
            .ok()
            .filter(|id| *id >= 0)
            .ok_or_else(|| ServiceError::Rejected("Unknown download job.".into()))?;
        let (method, arguments) = match action {
            "pause" => ("torrent-stop", json!({"ids": [id_num]})),
            "resume" => ("torrent-start", json!({"ids": [id_num]})),
            _ => (
                "torrent-remove",
                json!({"ids": [id_num], "delete-local-data": true}),
            ),
        };
        transmission_call(cfg, method, arguments)?;
        return Ok(());
    }
    if client == "sabnzbd" {
        let cfg = config
            .pointer("/download_clients/sabnzbd")
            .filter(|_| client_configured(config.pointer("/download_clients/sabnzbd")))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("SABnzbd is not connected.".into())
            })?;
        if !sab_identity_ok(id) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let url = base(cfg)?;
        let key = cfg.get("api_key").and_then(Value::as_str).unwrap_or("");
        let mode = match action {
            "pause" => "pause",
            "resume" => "resume",
            _ => "delete",
        };
        let mut request = agent(10)
            .get(&format!("{url}/api"))
            .query("apikey", key)
            .query("output", "json")
            .query("mode", "queue")
            .query("name", mode)
            .query("value", id);
        if action == "remove" {
            request = request.query("del_files", "1");
        }
        let data = response_json(
            request.call(),
            "SABnzbd did not accept the queue change.",
        )?;
        if data.get("status").and_then(Value::as_bool) != Some(true) {
            return Err(ServiceError::Rejected(
                "SABnzbd did not accept the queue change.".into(),
            ));
        }
        return Ok(());
    }
    if client == "qbittorrent" {
        let cfg = config
            .pointer("/download_clients/qbittorrent")
            .filter(|_| client_configured(config.pointer("/download_clients/qbittorrent")))
            .ok_or_else(|| {
                ServiceError::DownloadClientUnavailable("qBittorrent is not connected.".into())
            })?;
        let hash = id.to_ascii_lowercase();
        if hash.len() != 40 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ServiceError::Rejected("Unknown download job.".into()));
        }
        let (agent, base, cookie) = qb_login(cfg)?;
        let post = |path: &str, form: &[(&str, &str)]| -> bool {
            agent
                .post(&format!("{base}/api/v2/torrents/{path}"))
                .set("Cookie", &cookie)
                .send_form(form)
                .map(|response| response.status() == 200)
                .unwrap_or(false)
        };
        let ok = match action {
            "pause" => {
                post("stop", &[("hashes", &hash)]) || post("pause", &[("hashes", &hash)])
            }
            "resume" => {
                post("start", &[("hashes", &hash)]) || post("resume", &[("hashes", &hash)])
            }
            _ => post("delete", &[("hashes", &hash), ("deleteFiles", "true")]),
        };
        if !ok {
            return Err(ServiceError::Rejected(
                "qBittorrent did not accept the queue change.".into(),
            ));
        }
        return Ok(());
    }
    Err(ServiceError::Rejected("Unknown download client.".into()))
}

#[cfg(test)]
mod control_tests {
    use super::*;

    #[test]
    fn download_controls_validate_and_default() {
        assert_eq!(
            validate_controls(&json!({"sabCategory": "Movies", "sabPriority": 1, "qbCategory": "torrents-4k"})).unwrap(),
            json!({
                "sabCategory": "Movies",
                "sabPriority": 1,
                "qbCategory": "torrents-4k",
                "startPaused": false,
                "removeCompleted": false,
                "seedRatio": 0.0,
                "preferredProtocol": "",
                "usenetClient": "",
                "torrentClient": ""
            })
        );
        assert_eq!(validate_controls(&json!({})).unwrap(), default_controls());
        assert!(validate_controls(&json!({"usenetClient": "transmission"})).is_err());
        assert!(validate_controls(&json!({"torrentClient": "nzbget"})).is_err());
        assert_eq!(
            validate_controls(&json!({"usenetClient": "nzbget", "torrentClient": "transmission"})).unwrap()
                ["torrentClient"],
            json!("transmission")
        );
        assert!(validate_controls(&json!({"sabCategory": ""})).is_err());
        assert!(validate_controls(&json!({"qbCategory": "a/b"})).is_err());
        assert!(validate_controls(&json!({"sabPriority": -1})).is_err());
        assert!(validate_controls(&json!({"sabPriority": 5})).is_err());
        assert!(validate_controls(&json!({"preferredProtocol": "ftp"})).is_err());
        assert!(validate_controls(&json!({"seedRatio": -1})).is_err());
        assert!(validate_controls(&json!({"seedRatio": 101})).is_err());
        assert!(validate_controls(&json!({"seedRatio": "x"})).is_err());
        let custom = validate_controls(&json!({
            "startPaused": true,
            "removeCompleted": true,
            "seedRatio": 1.56,
            "preferredProtocol": "torrent"
        }))
        .unwrap();
        assert_eq!(custom["startPaused"], json!(true));
        assert_eq!(custom["removeCompleted"], json!(true));
        assert_eq!(custom["seedRatio"], json!(1.6));
        assert_eq!(custom["preferredProtocol"], json!("torrent"));
    }

    #[test]
    fn download_controls_read_from_settings_with_fallback() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE engine_setting(key TEXT PRIMARY KEY, value TEXT NOT NULL);").unwrap();
        assert_eq!(download_controls(&conn), default_controls());
        conn.execute(
            "INSERT INTO engine_setting VALUES('download-controls', ?)",
            [json!({"sabCategory": "shows", "sabPriority": 0, "qbCategory": "shows"}).to_string()],
        )
        .unwrap();
        assert_eq!(
            download_controls(&conn),
            json!({
                "sabCategory": "shows",
                "sabPriority": 0,
                "qbCategory": "shows",
                "startPaused": false,
                "removeCompleted": false,
                "seedRatio": 0.0,
                "preferredProtocol": "",
                "usenetClient": "",
                "torrentClient": ""
            })
        );
        conn.execute("UPDATE engine_setting SET value='{\"sabCategory\":\"bad/cat\"}' WHERE key='download-controls'", []).unwrap();
        // Corrupt or invalid stored settings fall back to safe defaults.
        assert_eq!(download_controls(&conn), default_controls());
    }

    #[test]
    fn qbittorrent_submission_honours_paused_and_seed_ratio() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut captured = String::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let head = &text[..pos];
                        let length = head
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                if text.contains("/api/v2/auth/login") {
                    write!(stream, "HTTP/1.1 200 OK\r\nSet-Cookie: SID=abc; Path=/\r\nContent-Length: 3\r\nConnection: close\r\n\r\nOk.").unwrap();
                } else {
                    captured = text;
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nOk.").unwrap();
                }
            }
            captured
        });
        let config = json!({"download_clients":{"qbittorrent":{"url":format!("http://{address}"),"username":"u","password":"p"}}});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:abcdef","title":"Book"});
        let controls = validate_controls(&json!({"startPaused":true,"seedRatio":2.5})).unwrap();
        let identity = submit_with_controls(&config, &release, 9, &controls).unwrap();
        assert_eq!(identity, "qbittorrent:gather-9");
        let captured = server.join().unwrap();
        assert!(captured.contains("paused=true"), "{captured}");
        assert!(captured.contains("stopped=true"), "{captured}");
        assert!(captured.contains("ratioLimit=2.5"), "{captured}");
        assert!(captured.contains("category=gather"), "{captured}");
    }

    #[test]
    fn sabnzbd_submission_pauses_queued_job_when_requested() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                        break;
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                requests.push(text.clone());
                let body = if text.contains("mode=addurl") {
                    r#"{"status":true,"nzo_ids":["SAB123"]}"#
                } else {
                    r#"{"status":true}"#
                };
                write!(stream,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
            }
            requests
        });
        let config = json!({"download_clients":{"sabnzbd":{"url":format!("http://{address}"),"api_key":"k"}}});
        let release = json!({"protocol":"usenet","url":"https://example.test/file.nzb","title":"Book"});
        let controls = validate_controls(&json!({"startPaused":true})).unwrap();
        let identity = submit_with_controls(&config, &release, 9, &controls).unwrap();
        assert_eq!(identity, "sabnzbd:SAB123");
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].contains("mode=addurl"));
        assert!(requests[1].contains("mode=queue"));
        assert!(requests[1].contains("name=pause"));
        assert!(requests[1].contains("value=SAB123"));
    }

    #[test]
    fn typed_id_and_category_parameters_are_validated() {
        assert_eq!(
            typed_query_param("tmdbId", "603").unwrap(),
            Some(("tmdbid".into(), "603".into()))
        );
        assert_eq!(
            typed_query_param("imdb", "tt0133093").unwrap(),
            Some(("imdbid".into(), "tt0133093".into()))
        );
        assert_eq!(
            typed_query_param("isbn", "978-0-441-01359-3").unwrap(),
            Some(("isbn".into(), "9780441013593".into()))
        );
        assert_eq!(
            typed_query_param("goodreads", "123").unwrap(),
            Some(("goodreadsid".into(), "123".into()))
        );
        assert!(typed_query_param("bogus", "1").is_err());
        assert!(typed_query_param("tmdb", "abc").is_err());
        assert_eq!(parse_categories("2000, 5030 2000").unwrap(), vec![2000, 5030]);
        assert!(parse_categories("0").is_err());
        assert!(parse_categories("abc").is_err());
    }

    #[test]
    fn nzbget_submission_uses_selected_client_and_priority() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
                let text = String::from_utf8_lossy(&buf).to_string();
                if let Some(pos) = text.find("\r\n\r\n") {
                    let length = text[..pos]
                        .lines()
                        .find_map(|line| {
                            line.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .and_then(|v| v.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buf.len() >= pos + 4 + length {
                        break;
                    }
                }
            }
            let text = String::from_utf8_lossy(&buf).to_string();
            let body = r#"{"jsonrpc":"2.0","id":1,"result":42}"#;
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
            text
        });
        let config = json!({"download_clients":{
            "sabnzbd":{"url":"http://127.0.0.1:9","api_key":"k"},
            "nzbget":{"url":format!("http://{address}"),"username":"nzb","password":"pw","save_path":"/data/downloads/gather"}
        }});
        let release = json!({"protocol":"usenet","url":"https://example.test/file.nzb","title":"Book"});
        let controls = validate_controls(&json!({
            "sabCategory":"books","sabPriority":2,"startPaused":true,"usenetClient":"nzbget"
        })).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, "nzbget:42");
        let captured = server.join().unwrap();
        assert!(captured.contains("\"method\":\"append\""), "{captured}");
        assert!(captured.contains("Stories on Hand-7"), "{captured}");
        assert!(captured.contains("\"books\""), "{captured}");
        assert!(captured.contains("900"), "{captured}");
        assert!(captured.contains("true"), "{captured}");
        assert!(captured.contains("Authorization: Basic"), "{captured}");
        assert_eq!(usenet_client(&config, &controls), Some("nzbget"));
        assert_eq!(usenet_client(&config, &validate_controls(&json!({})).unwrap()), Some("sabnzbd"));
    }

    #[test]
    fn transmission_submission_handles_session_handshake_and_labels() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let mut captured = Vec::new();
            for index in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(pos) = text.find("\r\n\r\n") {
                        let length = text[..pos]
                            .lines()
                            .find_map(|line| {
                                line.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if buf.len() >= pos + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&buf).to_string();
                captured.push(text);
                if index == 0 {
                    write!(stream, "HTTP/1.1 409 Conflict\r\nX-Transmission-Session-Id: sess-1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                } else {
                    let body = r#"{"result":"success","arguments":{"torrent-added":{"id":5,"hashString":"abc","name":"Book"}}}"#;
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).unwrap();
                }
            }
            captured
        });
        let config = json!({"download_clients":{
            "qbittorrent":{"url":"http://127.0.0.1:9","username":"u","password":"p"},
            "transmission":{"url":format!("http://{address}"),"username":"u","password":"p","save_path":"/data/downloads/gather"}
        }});
        let release = json!({"protocol":"torrent","url":"magnet:?xt=urn:btih:abcdef","title":"Book"});
        let controls = validate_controls(&json!({
            "startPaused":true,"seedRatio":1.0,"torrentClient":"transmission"
        })).unwrap();
        let identity = submit_with_controls(&config, &release, 7, &controls).unwrap();
        assert_eq!(identity, "transmission:5");
        let captured = server.join().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured[0].contains("\"method\":\"torrent-add\""), "{}", captured[0]);
        assert!(captured[1].contains("X-Transmission-Session-Id: sess-1"), "{}", captured[1]);
        assert!(captured[1].contains("\"paused\":true"), "{}", captured[1]);
        assert!(captured[1].contains("gather-7"), "{}", captured[1]);
        assert!(captured[1].contains("/data/downloads/gather"), "{}", captured[1]);
        assert_eq!(torrent_client(&config, &controls), Some("transmission"));
        assert_eq!(torrent_client(&config, &validate_controls(&json!({})).unwrap()), Some("qbittorrent"));
    }

    #[test]
    fn queue_reports_unconfigured_clients_without_network() {
        let result = queue(&json!({}));
        assert_eq!(result["items"], json!([]));
        assert_eq!(result["clients"]["sabnzbd"]["ok"], json!(false));
        assert_eq!(result["clients"]["nzbget"]["ok"], json!(false));
        assert_eq!(result["clients"]["qbittorrent"]["ok"], json!(false));
        assert_eq!(result["clients"]["transmission"]["ok"], json!(false));
        assert!(queue_action(&json!({}), "sabnzbd", "abc", "pause").is_err());
        let config = json!({"download_clients": {"sabnzbd": {"url": "http://127.0.0.1:9", "api_key": "k"}}});
        assert!(queue_action(&config, "sabnzbd", "bad id/with space", "pause").is_err());
        assert!(queue_action(&config, "sabnzbd", "abc", "explode").is_err());
        assert!(queue_action(&config, "nope", "abc", "pause").is_err());
    }
}
